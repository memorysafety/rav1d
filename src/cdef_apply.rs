#![deny(unsafe_code)]

use std::cmp;
use std::ffi::{c_int, c_uint};
use std::iter::zip;

use bitflags::bitflags;
use libc::ptrdiff_t;

use crate::align::{Align16, AlignedVec64};
use crate::cdef::CdefEdgeFlags;
use crate::disjoint_mut::DisjointMut;
use crate::include::common::bitdepth::{BitDepth, BPC};
use crate::include::common::intops::ulog2;
use crate::include::dav1d::headers::Rav1dPixelLayout;
use crate::include::dav1d::picture::{PixelBlocks, Rav1dPictureDataComponentOffset};
use crate::internal::{Rav1dContext, Rav1dFrameData, Rav1dTaskContext};
use crate::pic_or_buf::PicOrBuf;
use crate::strided::{Strided as _, WithStride};
use crate::with_offset::WithOffset;

bitflags! {
    #[derive(Clone, Copy)]
    struct Backup2x8Flags: u8 {
        const Y = 1 << 0;
        const UV = 1 << 1;
    }
}

impl Backup2x8Flags {
    pub const fn select(&self, select: bool) -> Self {
        if select {
            *self
        } else {
            Self::empty()
        }
    }
}

/// `dst_buf` is a buffer of [`BitDepth::Pixel`] elements.
fn backup2lines<BD: BitDepth>(
    dst_buf: &DisjointMut<AlignedVec64<u8>>,
    dst_off: [usize; 3],
    src: [Rav1dPictureDataComponentOffset; 3],
    layout: Rav1dPixelLayout,
) {
    let y_stride = src[0].pixel_stride::<BD>();
    let y_len = 2 * y_stride.unsigned_abs();
    let y_strides = if y_stride < 0 { 1 } else { 0 };
    let y_src = src[0] + (6 + y_strides) * y_stride;
    let y_dst_offset = dst_off[0].wrapping_add_signed(y_strides * y_stride);
    BD::pixel_copy(
        &mut dst_buf.mut_slice_as((y_dst_offset.., ..y_len)),
        &y_src.slice::<BD>(y_len),
        y_len,
    );

    if layout == Rav1dPixelLayout::I400 {
        return;
    }

    for pl in 1..3 {
        let uv_stride = src[pl].pixel_stride::<BD>();
        let uv_len = 2 * uv_stride.unsigned_abs();
        let uv_strides = if uv_stride < 0 { 1 } else { 0 };
        let uv_src_strides = match layout {
            Rav1dPixelLayout::I420 => 2,
            _ => 6,
        };
        let uv_src = src[pl] + (uv_src_strides + uv_strides) * uv_stride;
        let uv_dst_offset = dst_off[pl].wrapping_add_signed(uv_strides * uv_stride);
        BD::pixel_copy(
            &mut dst_buf.mut_slice_as((uv_dst_offset.., ..uv_len)),
            &uv_src.slice::<BD>(uv_len),
            uv_len,
        );
    }
}

/// The chroma rows that belong to a row of 8x8 luma blocks.
enum UvRows<'a, BD: BitDepth> {
    I400,
    I420([PixelBlocks<'a, BD, 2, 4>; 2]),
    I422([PixelBlocks<'a, BD, 2, 8>; 2]),
    I444([PixelBlocks<'a, BD, 2, 8>; 2]),
}

/// Back up the 2 columns of pixels to the left of `x_off` (in luma pixels)
/// of the 8 luma rows (and the corresponding chroma rows).
#[inline(never)]
fn backup2x8<BD: BitDepth>(
    [dst_y, dst_uv @ ..]: &mut [[[BD::Pixel; 2]; 8]; 3],
    y: &PixelBlocks<BD, 2, 8>,
    uv: &UvRows<BD>,
    x_off: c_int,
    flag: Backup2x8Flags,
) {
    let x_off = x_off as usize;

    if flag.contains(Backup2x8Flags::Y) {
        y.copy_to(x_off - 2, dst_y);
    }

    if !flag.contains(Backup2x8Flags::UV) {
        return;
    }

    match uv {
        UvRows::I400 => {}
        UvRows::I420(uv) => {
            for (dst, uv) in zip(dst_uv, uv) {
                uv.copy_to((x_off >> 1) - 2, dst.first_chunk_mut().unwrap());
            }
        }
        UvRows::I422(uv) => {
            for (dst, uv) in zip(dst_uv, uv) {
                uv.copy_to((x_off >> 1) - 2, dst);
            }
        }
        UvRows::I444(uv) => {
            for (dst, uv) in zip(dst_uv, uv) {
                uv.copy_to(x_off - 2, dst);
            }
        }
    }
}

fn adjust_strength(strength: u8, var: c_uint) -> c_int {
    if var == 0 {
        return 0;
    }

    let i = if var >> 6 != 0 {
        cmp::min(ulog2(var >> 6), 12 as c_int)
    } else {
        0
    };

    strength as c_int * (4 + i) + 8 >> 4
}

pub(crate) fn rav1d_cdef_brow<BD: BitDepth>(
    c: &Rav1dContext,
    tc: &mut Rav1dTaskContext,
    f: &Rav1dFrameData,
    p: [Rav1dPictureDataComponentOffset; 3],
    lflvl_offset: i32,
    by_start: c_int,
    by_end: c_int,
    sbrow_start: bool,
    sby: c_int,
) {
    let bd = BD::from_c(f.bitdepth_max);

    let bitdepth_min_8 = match BD::BPC {
        BPC::BPC8 => 0,
        BPC::BPC16 => f.cur.p.bpc - 8,
    };
    let mut edges: CdefEdgeFlags = if by_start > 0 {
        CdefEdgeFlags::HAVE_BOTTOM | CdefEdgeFlags::HAVE_TOP
    } else {
        CdefEdgeFlags::HAVE_BOTTOM
    };
    let mut ptrs = p;
    let sbsz = 16;
    let sb64w = f.sb128w << 1;
    let frame_hdr = &***f.frame_hdr.as_ref().unwrap();
    let damping = frame_hdr.cdef.damping + bitdepth_min_8;
    let layout: Rav1dPixelLayout = f.cur.p.layout;
    let uv_idx = (Rav1dPixelLayout::I444 as c_uint).wrapping_sub(layout as c_uint) as c_int;
    let ss_ver = (layout == Rav1dPixelLayout::I420) as c_int;
    let ss_hor = (layout != Rav1dPixelLayout::I444) as c_int;

    static UV_DIRS: [[u8; 8]; 2] = [[0, 1, 2, 3, 4, 5, 6, 7], [7, 0, 2, 4, 5, 6, 6, 6]];
    let uv_dir: &[u8; 8] = &UV_DIRS[(layout == Rav1dPixelLayout::I422) as usize];

    let have_tt = c.tc.len() > 1;
    let sb128 = f.seq_hdr.as_ref().unwrap().sb128;
    let resize = frame_hdr.size.width[0] != frame_hdr.size.width[1];
    let y_stride: ptrdiff_t = BD::pxstride(f.cur.stride[0]);
    let uv_stride: ptrdiff_t = BD::pxstride(f.cur.stride[1]);

    let bw = f.bw;

    // Load the filter functions once instead of for every call.
    let cdef_dir = f.dsp.cdef.dir;
    let cdef_fb_y = f.dsp.cdef.fb[0];
    // There is no chroma to filter for `I400` (where `uv_idx` is out of bounds), so this is unused then.
    let cdef_fb_uv = match layout {
        Rav1dPixelLayout::I400 => cdef_fb_y,
        _ => f.dsp.cdef.fb[uv_idx as usize],
    };

    // Bounds check the superblocks of this row once instead of for every 64x64 superblock.
    let lflvl = &f.lf.mask[lflvl_offset as usize..][..(sb64w as usize + 1) / 2];

    let mut bit = false;

    // In C, this is declared uninitialized inside the loop,
    // so it doesn't matter what it is initialized to in Rust as long as it is initialized,
    // which means we can hoist it out of the loop to safely avoid re-initializing it.
    let mut lr_bak = Align16([[[[0.into(); 2 /* x */]; 8 /* y */]; 3 /* plane */ ]; 2 /* idx */]);

    for by in (by_start..by_end).step_by(2) {
        let tf = tc.top_pre_cdef_toggle != 0;
        let by_idx = (by & 30) >> 1;
        if by + 2 >= f.bh {
            edges.remove(CdefEdgeFlags::HAVE_BOTTOM);
        }

        if (!have_tt || sbrow_start || (by + 2) < by_end)
            && edges.contains(CdefEdgeFlags::HAVE_BOTTOM)
        {
            // backup pre-filter data for next iteration
            let cdef_top_bak = [
                f.lf.cdef_line[!tf as usize][0]
                    .wrapping_add_signed(have_tt as isize * sby as isize * 4 * y_stride),
                f.lf.cdef_line[!tf as usize][1]
                    .wrapping_add_signed(have_tt as isize * sby as isize * 8 * uv_stride),
                f.lf.cdef_line[!tf as usize][2]
                    .wrapping_add_signed(have_tt as isize * sby as isize * 8 * uv_stride),
            ];
            backup2lines::<BD>(&f.lf.cdef_line_buf, cdef_top_bak, ptrs, layout);
        }

        // Bounds check the rows that `backup2x8` reads from once per row of blocks.
        let y_w = bw as usize * 4;
        let y_rows = ptrs[0].rows::<BD>(8, y_w).blocks();
        let uv_ptrs = [ptrs[1], ptrs[2]];
        let uv_rows = match layout {
            Rav1dPixelLayout::I400 => UvRows::I400,
            Rav1dPixelLayout::I420 => {
                UvRows::I420(uv_ptrs.map(|ptr| ptr.rows::<BD>(4, y_w / 2).blocks()))
            }
            Rav1dPixelLayout::I422 => {
                UvRows::I422(uv_ptrs.map(|ptr| ptr.rows::<BD>(8, y_w / 2).blocks()))
            }
            Rav1dPixelLayout::I444 => {
                UvRows::I444(uv_ptrs.map(|ptr| ptr.rows::<BD>(8, y_w).blocks()))
            }
        };
        edges.remove(CdefEdgeFlags::HAVE_LEFT);
        edges.insert(CdefEdgeFlags::HAVE_RIGHT);
        let mut prev_flag = Backup2x8Flags::empty();
        let mut last_skip = true;
        let mut sbx = 0;
        loop {
            // Skip superblocks without CDEF in a tight loop,
            // so that everything else is only calculated for superblocks that are filtered.
            let found = loop {
                if sbx >= sb64w {
                    break None;
                }
                let lflvl = &lflvl[(sbx >> 1) as usize];
                let sb64_idx = ((by & sbsz) >> 3) + (sbx & 1);
                let cdef_idx = lflvl.cdef_idx[sb64_idx as usize].get() as c_int;
                if cdef_idx != -1
                    && (frame_hdr.cdef.y_strength[cdef_idx as usize] != 0
                        || frame_hdr.cdef.uv_strength[cdef_idx as usize] != 0)
                {
                    break Some((lflvl, cdef_idx));
                }
                last_skip = true;
                sbx += 1;
            };
            let Some((lflvl, cdef_idx)) = found else {
                break;
            };
            if sbx > 0 {
                edges.insert(CdefEdgeFlags::HAVE_LEFT);
            }
            {
                // Create a complete 32-bit mask for the sb row ahead of time.
                let noskip_row = &lflvl.noskip_mask[by_idx as usize];
                let noskip_mask = (noskip_row[1].get() as u32) << 16 | noskip_row[0].get() as u32;

                let y_lvl = frame_hdr.cdef.y_strength[cdef_idx as usize];
                // There is no chroma to back up or filter for `I400`,
                // which is checked here once per superblock instead of for every block.
                let uv_lvl = match layout {
                    Rav1dPixelLayout::I400 => 0,
                    _ => frame_hdr.cdef.uv_strength[cdef_idx as usize],
                };
                let flag =
                    Backup2x8Flags::Y.select(y_lvl != 0) | Backup2x8Flags::UV.select(uv_lvl != 0);

                let y_pri_lvl = (y_lvl >> 2) << bitdepth_min_8;
                let mut y_sec_lvl = y_lvl & 3;
                y_sec_lvl += (y_sec_lvl == 3) as u8;
                y_sec_lvl <<= bitdepth_min_8;

                let uv_pri_lvl = (uv_lvl >> 2) << bitdepth_min_8;
                let mut uv_sec_lvl = uv_lvl & 3;
                uv_sec_lvl += (uv_sec_lvl == 3) as u8;
                uv_sec_lvl <<= bitdepth_min_8;

                let bx_end = cmp::min((sbx + 1) * sbsz, bw);
                let bx_start = sbx * sbsz;
                // Only visit the 8x8 blocks that have any coded coefficients
                // by iterating over the set bits of the mask instead of over all blocks.
                // Bit `2 * i` is set if either of the two 4x4 columns of 8x8 block `i` is set.
                let blocks = (noskip_mask | noskip_mask >> 1) & 0x5555_5555;
                // `sb64w` is rounded up to a multiple of 128 pixels,
                // so the last 64x64 superblock can start past the frame edge.
                let nb = cmp::max(bx_end - bx_start, 0);
                let mut blocks = (blocks >> (bx_start & 30)) & ((1 << nb) - 1);
                // The block after the last filtered (i.e. not skipped) block.
                let mut next_bx = bx_start;
                while blocks != 0 {
                    let bx = bx_start + blocks.trailing_zeros() as c_int;
                    blocks &= blocks - 1;
                    if bx != next_bx {
                        // There were skipped blocks in between.
                        last_skip = true;
                        edges.insert(CdefEdgeFlags::HAVE_LEFT);
                    }
                    if bx + 2 >= bw {
                        edges.remove(CdefEdgeFlags::HAVE_RIGHT);
                    }
                    {
                        // `ptrs` is only advanced per row, so the block's pointers
                        // are derived from `bx` here instead of being carried
                        // (in memory) through all of the skipped blocks, too.
                        let x_off = bx * 4;
                        let bptrs = [
                            ptrs[0] + x_off as usize,
                            ptrs[1] + (x_off >> ss_hor) as usize,
                            ptrs[2] + (x_off >> ss_hor) as usize,
                        ];
                        let do_left = if last_skip {
                            flag
                        } else {
                            (prev_flag ^ flag) & flag
                        };
                        prev_flag = flag;
                        if !do_left.is_empty() && edges.contains(CdefEdgeFlags::HAVE_LEFT) {
                            // we didn't backup the prefilter data because it wasn't
                            // there, so do it here instead
                            backup2x8::<BD>(
                                &mut lr_bak[bit as usize],
                                &y_rows,
                                &uv_rows,
                                x_off,
                                do_left,
                            );
                        }
                        if edges.contains(CdefEdgeFlags::HAVE_RIGHT) {
                            // backup pre-filter data for next iteration
                            backup2x8::<BD>(
                                &mut lr_bak[!bit as usize],
                                &y_rows,
                                &uv_rows,
                                x_off + 8,
                                flag,
                            );
                        }

                        let mut variance = 0;
                        let dir = if y_pri_lvl != 0 || uv_pri_lvl != 0 {
                            cdef_dir.call::<BD>(bptrs[0], &mut variance, bd)
                        } else {
                            0
                        };

                        let top_bot = if !have_tt {
                            None
                        } else if sbrow_start && by == by_start {
                            let top = if resize {
                                WithOffset {
                                    data: &f.lf.cdef_line_buf,
                                    offset: f.lf.cdef_lpf_line[0],
                                } + ((sby - 1) * 4) as isize * y_stride
                                    + (bx * 4) as isize
                            } else {
                                WithOffset {
                                    data: &f.lf.lr_line_buf,
                                    offset: f.lf.lr_lpf_line[0],
                                } + (sby * (4 << sb128) - 4) as isize * y_stride
                                    + (bx * 4) as isize
                            };
                            let bottom = bptrs[0] + (8 * y_stride);
                            Some((top, WithOffset::pic(bottom)))
                        } else if !sbrow_start && by + 2 >= by_end {
                            let top = WithOffset {
                                data: &f.lf.cdef_line_buf,
                                offset: f.lf.cdef_line[tf as usize][0],
                            } + (sby * 4) as isize * y_stride
                                + (bx * 4) as isize;
                            let buf = if resize {
                                WithOffset {
                                    data: &f.lf.cdef_line_buf,
                                    offset: f.lf.cdef_lpf_line[0],
                                } + (sby * 4 + 2) as isize * y_stride
                                    + (bx * 4) as isize
                            } else {
                                let line = sby * (4 << sb128) + 4 * sb128 as c_int + 2;
                                WithOffset {
                                    data: &f.lf.lr_line_buf,
                                    offset: f.lf.lr_lpf_line[0],
                                } + line as isize * y_stride
                                    + (bx * 4) as isize
                            };
                            Some((
                                top,
                                WithOffset {
                                    data: PicOrBuf::Buf(WithStride {
                                        buf: buf.data,
                                        stride: y_stride,
                                    }),
                                    offset: buf.offset,
                                },
                            ))
                        } else {
                            None
                        };

                        let (top, bot) = top_bot.unwrap_or_else(|| {
                            let top = WithOffset {
                                data: &f.lf.cdef_line_buf,
                                offset: f.lf.cdef_line[tf as usize][0],
                            } + have_tt as isize * (sby * 4) as isize * y_stride
                                + (bx * 4) as isize;
                            let bottom = bptrs[0] + (8 * y_stride);
                            (top, WithOffset::pic(bottom))
                        });

                        if y_pri_lvl != 0 {
                            let adj_y_pri_lvl = adjust_strength(y_pri_lvl, variance);
                            if adj_y_pri_lvl != 0 || y_sec_lvl != 0 {
                                cdef_fb_y.call::<BD>(
                                    bptrs[0],
                                    &lr_bak[bit as usize][0],
                                    top,
                                    bot,
                                    adj_y_pri_lvl,
                                    y_sec_lvl,
                                    dir,
                                    damping,
                                    edges,
                                    bd,
                                );
                            }
                        } else if y_sec_lvl != 0 {
                            cdef_fb_y.call::<BD>(
                                bptrs[0],
                                &lr_bak[bit as usize][0],
                                top,
                                bot,
                                0,
                                y_sec_lvl,
                                0,
                                damping,
                                edges,
                                bd,
                            );
                        }
                        if uv_lvl != 0 {
                            let uvdir = if uv_pri_lvl != 0 {
                                // `dir` is `0..8`.
                                uv_dir[dir as usize & 7] as c_int
                            } else {
                                0
                            };
                            for pl in 1..=2 {
                                let top_bot = if !have_tt {
                                    None
                                } else if sbrow_start && by == by_start {
                                    let top = if resize {
                                        WithOffset {
                                            data: &f.lf.cdef_line_buf,
                                            offset: f.lf.cdef_lpf_line[pl],
                                        } + ((sby - 1) * 4) as isize * uv_stride
                                            + (bx * 4 >> ss_hor) as isize
                                    } else {
                                        let line = sby * (4 << sb128) - 4;
                                        WithOffset {
                                            data: &f.lf.lr_line_buf,
                                            offset: f.lf.lr_lpf_line[pl],
                                        } + line as isize * uv_stride
                                            + (bx * 4 >> ss_hor) as isize
                                    };
                                    let bottom = bptrs[pl] + ((8 >> ss_ver) * uv_stride);
                                    Some((top, WithOffset::pic(bottom)))
                                } else if !sbrow_start && by + 2 >= by_end {
                                    let top = WithOffset {
                                        data: &f.lf.cdef_line_buf,
                                        offset: f.lf.cdef_line[tf as usize][pl],
                                    } + (sby * 8) as isize * uv_stride
                                        + (bx * 4 >> ss_hor) as isize;
                                    let buf = if resize {
                                        WithOffset {
                                            data: &f.lf.cdef_line_buf,
                                            offset: f.lf.cdef_lpf_line[pl],
                                        } + (sby * 4 + 2) as isize * uv_stride
                                            + (bx * 4 >> ss_hor) as isize
                                    } else {
                                        let line = sby * (4 << sb128) + 4 * sb128 as c_int + 2;
                                        WithOffset {
                                            data: &f.lf.lr_line_buf,
                                            offset: f.lf.lr_lpf_line[pl],
                                        } + line as isize * uv_stride
                                            + (bx * 4 >> ss_hor) as isize
                                    };
                                    Some((
                                        top,
                                        WithOffset {
                                            data: PicOrBuf::Buf(WithStride {
                                                buf: buf.data,
                                                stride: uv_stride,
                                            }),
                                            offset: buf.offset,
                                        },
                                    ))
                                } else {
                                    None
                                };

                                let (top, bot) = top_bot.unwrap_or_else(|| {
                                    let top = WithOffset {
                                        data: &f.lf.cdef_line_buf,
                                        offset: f.lf.cdef_line[tf as usize][pl],
                                    } + have_tt as isize * (sby * 8) as isize * uv_stride
                                        + (bx * 4 >> ss_hor) as isize;
                                    let bottom = bptrs[pl] + ((8 >> ss_ver) * uv_stride);
                                    (top, WithOffset::pic(bottom))
                                });

                                cdef_fb_uv.call::<BD>(
                                    bptrs[pl],
                                    &lr_bak[bit as usize][pl],
                                    top,
                                    bot,
                                    uv_pri_lvl.into(),
                                    uv_sec_lvl,
                                    uvdir,
                                    damping - 1,
                                    edges,
                                    bd,
                                );
                            }
                        }
                        bit = !bit;
                        last_skip = false;
                        next_bx = bx + 2;
                        edges.insert(CdefEdgeFlags::HAVE_LEFT);
                    }
                }
                if next_bx < bx_end {
                    last_skip = true;
                }
            }
            edges.insert(CdefEdgeFlags::HAVE_LEFT);
            sbx += 1;
        }
        ptrs[0] += 8 * ptrs[0].pixel_stride::<BD>();
        ptrs[1] += 8 * (ptrs[1].pixel_stride::<BD>() >> ss_ver);
        ptrs[2] += 8 * (ptrs[2].pixel_stride::<BD>() >> ss_ver);
        tc.top_pre_cdef_toggle ^= 1 as c_int;
        edges.insert(CdefEdgeFlags::HAVE_TOP);
    }
}
