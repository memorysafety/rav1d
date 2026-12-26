use std::cmp::Ordering;

use paste::paste;
use strum::EnumCount;

use crate::align::{Align16, Align32, Align64};
use crate::const_fn::{const_for, const_min};
use crate::levels::{BlockSize, InterIntraPredMode};

#[derive(Clone, Copy, EnumCount)]
enum WedgeDirectionType {
    Horizontal,
    Vertical,
    Oblique27,
    Oblique63,
    Oblique117,
    Oblique153,
}

struct WedgeCodeType {
    pub direction: WedgeDirectionType,
    pub x_offset: u8,
    pub y_offset: u8,
}

impl WedgeCodeType {
    const fn new(x_offset: u8, y_offset: u8, direction: WedgeDirectionType) -> Self {
        Self {
            direction,
            x_offset,
            y_offset,
        }
    }
}

struct WedgeCodeBook {
    hgtw: [WedgeCodeType; 16],
    hltw: [WedgeCodeType; 16],
    heqw: [WedgeCodeType; 16],
}

impl WedgeCodeBook {
    const fn build() -> Self {
        use WedgeDirectionType::*;
        Self {
            hgtw: [
                WedgeCodeType::new(4, 4, Oblique27),
                WedgeCodeType::new(4, 4, Oblique63),
                WedgeCodeType::new(4, 4, Oblique117),
                WedgeCodeType::new(4, 4, Oblique153),
                WedgeCodeType::new(4, 2, Horizontal),
                WedgeCodeType::new(4, 4, Horizontal),
                WedgeCodeType::new(4, 6, Horizontal),
                WedgeCodeType::new(4, 4, Vertical),
                WedgeCodeType::new(4, 2, Oblique27),
                WedgeCodeType::new(4, 6, Oblique27),
                WedgeCodeType::new(4, 2, Oblique153),
                WedgeCodeType::new(4, 6, Oblique153),
                WedgeCodeType::new(2, 4, Oblique63),
                WedgeCodeType::new(6, 4, Oblique63),
                WedgeCodeType::new(2, 4, Oblique117),
                WedgeCodeType::new(6, 4, Oblique117),
            ],
            hltw: [
                WedgeCodeType::new(4, 4, Oblique27),
                WedgeCodeType::new(4, 4, Oblique63),
                WedgeCodeType::new(4, 4, Oblique117),
                WedgeCodeType::new(4, 4, Oblique153),
                WedgeCodeType::new(2, 4, Vertical),
                WedgeCodeType::new(4, 4, Vertical),
                WedgeCodeType::new(6, 4, Vertical),
                WedgeCodeType::new(4, 4, Horizontal),
                WedgeCodeType::new(4, 2, Oblique27),
                WedgeCodeType::new(4, 6, Oblique27),
                WedgeCodeType::new(4, 2, Oblique153),
                WedgeCodeType::new(4, 6, Oblique153),
                WedgeCodeType::new(2, 4, Oblique63),
                WedgeCodeType::new(6, 4, Oblique63),
                WedgeCodeType::new(2, 4, Oblique117),
                WedgeCodeType::new(6, 4, Oblique117),
            ],
            heqw: [
                WedgeCodeType::new(4, 4, Oblique27),
                WedgeCodeType::new(4, 4, Oblique63),
                WedgeCodeType::new(4, 4, Oblique117),
                WedgeCodeType::new(4, 4, Oblique153),
                WedgeCodeType::new(4, 2, Horizontal),
                WedgeCodeType::new(4, 6, Horizontal),
                WedgeCodeType::new(2, 4, Vertical),
                WedgeCodeType::new(6, 4, Vertical),
                WedgeCodeType::new(4, 2, Oblique27),
                WedgeCodeType::new(4, 6, Oblique27),
                WedgeCodeType::new(4, 2, Oblique153),
                WedgeCodeType::new(4, 6, Oblique153),
                WedgeCodeType::new(2, 4, Oblique63),
                WedgeCodeType::new(6, 4, Oblique63),
                WedgeCodeType::new(2, 4, Oblique117),
                WedgeCodeType::new(6, 4, Oblique117),
            ],
        }
    }

    const fn get(&self, w: usize, h: usize) -> &[WedgeCodeType; 16] {
        let Self { hgtw, hltw, heqw } = self;

        use Ordering::*;

        // `Ord::cmp` is not `const`
        let order = if h < w {
            Less
        } else if h > w {
            Greater
        } else {
            Equal
        };

        match order {
            Less => hltw,
            Equal => heqw,
            Greater => hgtw,
        }
    }
}

const fn insert_border(
    mut dst: [[u8; 64]; 64],
    y: usize,
    src: &[u8; 8],
    ctr: usize,
) -> [[u8; 64]; 64] {
    {
        if ctr > 4 {
            const_for!(i in 0..ctr - 4 => {
                dst[y][i] = 0;
            });
        }
    }
    {
        let dst_off = ctr.saturating_sub(4);
        let src_off = 4usize.saturating_sub(ctr);
        let len = const_min!(64 - ctr, 8);
        const_for!(i in 0..len => {
            dst[y][dst_off + i] = src[src_off + i];
        });
    }
    {
        let ctr = ctr + 4;
        if ctr < 64 {
            const_for!(i in 0..64 - ctr => {
                dst[y][ctr + i] = 64;
            });
        }
    }

    dst
}

const fn transposed<const N: usize, const M: usize>(src: &[[u8; N]; M]) -> [[u8; M]; N] {
    let mut dst = [[0; M]; N];

    const_for!(y in 0..M => {
        const_for!(x in 0..N => {
            dst[x][y] = src[y][x];
        });
    });

    dst
}

const fn hflip(src: &[[u8; 64]; 64]) -> [[u8; 64]; 64] {
    let mut dst = [[0; 64]; 64];
    const_for!(y in 0..dst.len() => {
        const_for!(x in 0..dst[y].len() => {
            dst[y][dst[y].len() - 1 - x] = src[y][x];
        });
    });
    dst
}

const fn copy2d(
    dst: &mut [u8],
    src: &[[u8; 64]; 64],
    sign: bool,
    w: usize,
    h: usize,
    x_off: usize,
    y_off: usize,
) {
    const_for!(y in 0..h => {
        const_for!(x in 0..w => {
            let mask = src[y_off + y][x_off + x];
            dst[y * w + x] = if sign { 64 - mask } else { mask };
        });
    });
}

const fn init_chroma(chroma: &mut [u8], luma: &[u8], sign: bool, w: usize, h: usize, ss_ver: bool) {
    let sign = sign as u16;
    let ss_ver = ss_ver as usize;

    let mut luma_off = 0;
    let mut chroma_off = 0;
    const_for!(_y in 0..h, step_by 1 + ss_ver => {
        const_for!(x in 0..w, step_by 2 => {
            let mut sum = luma[luma_off + x] as u16 + luma[luma_off + x + 1] as u16 + 1;
            if ss_ver != 0 {
                sum += luma[luma_off + w + x] as u16 + luma[luma_off + w + x + 1] as u16 + 1;
            }
            chroma[chroma_off + (x >> 1)] = (sum - sign >> 1 + ss_ver) as u8;
        });
        luma_off += w << ss_ver;
        chroma_off += w >> 1;
    });
}

/// Each table holds the masks of all 16 wedge indices one after another,
/// so that [`wedge_mask`] can find them without a pointer per index.
struct WedgeMasks<const LEN_444: usize, const LEN_422: usize, const LEN_420: usize> {
    masks_444: Align64<[u8; LEN_444]>,
    masks_422: Align64<[[u8; LEN_422]; 2]>,
    masks_420: Align64<[[u8; LEN_420]; 2]>,
}

impl<const LEN_444: usize, const LEN_422: usize, const LEN_420: usize>
    WedgeMasks<LEN_444, LEN_422, LEN_420>
{
    const fn fill2d_16x2(
        w: usize,
        h: usize,
        master: &[[[u8; 64]; 64]; WedgeDirectionType::COUNT],
        cb: &[WedgeCodeType; 16],
        signs: u16,
    ) -> Self {
        let n_stride_444 = w * h;
        let n_stride_422 = n_stride_444 >> 1;
        let n_stride_420 = n_stride_444 >> 2;
        assert!(LEN_444 == 16 * n_stride_444);
        assert!(LEN_422 == 16 * n_stride_422);
        assert!(LEN_420 == 16 * n_stride_420);

        let mut masks_444 = [0; LEN_444];
        let mut masks_422 = [[0; LEN_422]; 2];
        let mut masks_420 = [[0; LEN_420]; 2];

        const_for!(n in 0..16 => {
            let luma = masks_444.split_at_mut(n * n_stride_444).1;
            copy2d(
                luma,
                &master[cb[n].direction as usize],
                (signs >> n & 1) != 0,
                w,
                h,
                32 - (w * cb[n].x_offset as usize >> 3),
                32 - (h * cb[n].y_offset as usize >> 3),
            );

            const_for!(sign in 0..2 => {
                let chroma_422 = masks_422[sign].split_at_mut(n * n_stride_422).1;
                init_chroma(chroma_422, luma, sign != 0, w, h, false);
                let chroma_420 = masks_420[sign].split_at_mut(n * n_stride_420).1;
                init_chroma(chroma_420, luma, sign != 0, w, h, true);
            });
        });

        Self {
            masks_444: Align64(masks_444),
            masks_422: Align64(masks_422),
            masks_420: Align64(masks_420),
        }
    }

    const fn slice(&self) -> [[&[u8]; 2]; 3] {
        let Self {
            masks_444: Align64(masks_444),
            masks_422: Align64([masks_422_0, masks_422_1]),
            masks_420: Align64([masks_420_0, masks_420_1]),
        } = self;

        [
            // Both signs use the same table here, since 444 does not require
            // any rounding since no chroma subsampling is applied.
            [masks_444, masks_444],
            [masks_422_0, masks_422_1],
            [masks_420_0, masks_420_1],
        ]
    }
}

const fn build_master() -> [[[u8; 64]; 64]; WedgeDirectionType::COUNT] {
    #[derive(EnumCount)]
    enum WedgeMasterLineType {
        Odd,
        Even,
        Vert,
    }

    const WEDGE_MASTER_BORDER: [[u8; 8]; WedgeMasterLineType::COUNT] = [
        [1, 2, 6, 18, 37, 53, 60, 63],
        [1, 4, 11, 27, 46, 58, 62, 63],
        [0, 2, 7, 21, 43, 57, 62, 64],
    ];
    let mut master = [[[0; 64]; 64]; WedgeDirectionType::COUNT];

    // create master templates
    const_for!(y in 0..64 => {
        master[WedgeDirectionType::Vertical as usize] = insert_border(
            master[WedgeDirectionType::Vertical as usize],
            y,
            &WEDGE_MASTER_BORDER[WedgeMasterLineType::Vert as usize],
            32,
        );
    });
    const_for!(y in 0..64, step_by 2 => {
        let ctr = 48 - (y / 2);
        master[WedgeDirectionType::Oblique63 as usize] = insert_border(
            master[WedgeDirectionType::Oblique63 as usize],
            y,
            &WEDGE_MASTER_BORDER[WedgeMasterLineType::Even as usize],
            ctr,
        );
        master[WedgeDirectionType::Oblique63 as usize] = insert_border(
            master[WedgeDirectionType::Oblique63 as usize],
            y + 1,
            &WEDGE_MASTER_BORDER[WedgeMasterLineType::Odd as usize],
            ctr - 1,
        );
    });

    master[WedgeDirectionType::Oblique27 as usize] =
        transposed(&master[WedgeDirectionType::Oblique63 as usize]);
    master[WedgeDirectionType::Horizontal as usize] =
        transposed(&master[WedgeDirectionType::Vertical as usize]);
    master[WedgeDirectionType::Oblique117 as usize] =
        hflip(&master[WedgeDirectionType::Oblique63 as usize]);
    master[WedgeDirectionType::Oblique153 as usize] =
        hflip(&master[WedgeDirectionType::Oblique27 as usize]);

    master
}

/// Only block sizes from 32x32 to 8x8 have masks, so only those are in the tables.
const N_MASK_SIZES: usize = mask_size_index(BlockSize::Bs8x8) + 1;

const fn mask_size_index(bs: BlockSize) -> usize {
    bs as usize - BlockSize::Bs32x32 as usize
}

/// `layout` is 0 for luma and 4:4:4, 1 for 4:2:2 and 2 for 4:2:0.
///
/// `bs` must be in [`WEDGE_ALLOWED_MASK`].
/// For any other size, this panics or returns an empty slice.
///
/// [`WEDGE_ALLOWED_MASK`]: crate::tables::WEDGE_ALLOWED_MASK
#[inline]
pub fn wedge_mask(bs: BlockSize, layout: usize, sign: bool, wedge_idx: u8) -> &'static [u8] {
    let masks = WEDGE_MASKS[mask_size_index(bs)][layout][sign as usize];
    let len = masks.len() / 16;
    &masks[wedge_idx as usize * len..][..len]
}

/// `layout` is 0 for luma and 4:4:4, 1 for 4:2:2 and 2 for 4:2:0.
///
/// `bs` must be in [`INTERINTRA_ALLOWED_MASK`].
/// For any other size, this panics or returns an empty slice.
///
/// [`INTERINTRA_ALLOWED_MASK`]: crate::tables::INTERINTRA_ALLOWED_MASK
#[inline]
pub fn ii_mask(bs: BlockSize, layout: usize, mode: InterIntraPredMode) -> &'static [u8] {
    II_MASKS[mask_size_index(bs)][layout][mode as usize]
}

static WEDGE_MASKS: [[[&[u8]; 2]; 3]; N_MASK_SIZES] = {
    use BlockSize::*;

    const MASTER: [[[u8; 64]; 64]; WedgeDirectionType::COUNT] = build_master();
    const WEDGE_CODEBOOK_16: WedgeCodeBook = WedgeCodeBook::build();

    let mut masks = [[[&[] as &'static [u8]; 2]; 3]; N_MASK_SIZES];

    macro_rules! fill {
        ($w:literal x $h:literal, $signs:expr) => {{
            static WEDGE_MASKS: WedgeMasks<
                { 16 * $w * $h },
                { 16 * ($w / 2) * $h },
                { 16 * ($w / 2) * ($h / 2) },
            > = WedgeMasks::fill2d_16x2($w, $h, &MASTER, WEDGE_CODEBOOK_16.get($w, $h), $signs);
            paste! {
                masks[mask_size_index([<Bs $w x $h>])] = WEDGE_MASKS.slice();
            }
        }};
    }

    fill!(32 x 32, 0x7bfb);
    fill!(32 x 16, 0x7beb);
    fill!(32 x  8, 0x6beb);
    fill!(16 x 32, 0x7beb);
    fill!(16 x 16, 0x7bfb);
    fill!(16 x  8, 0x7beb);
    fill!( 8 x 32, 0x7aeb);
    fill!( 8 x 16, 0x7beb);
    fill!( 8 x  8, 0x7bfb);

    masks
};

static II_DC_MASK: Align64<[u8; 32 * 32]> = Align64([32; 32 * 32]);

const N_II_PRED_MODES: usize = InterIntraPredMode::COUNT - 1;

const fn build_nondc_ii_masks<const N: usize>(
    w: usize,
    h: usize,
    step: usize,
) -> [[u8; N]; N_II_PRED_MODES] {
    use InterIntraPredMode::*;

    const II_WEIGHTS_1D: [u8; 32] = [
        60, 52, 45, 39, 34, 30, 26, 22, 19, 17, 15, 13, 11, 10, 8, 7, 6, 6, 5, 4, 4, 3, 3, 2, 2, 2,
        2, 1, 1, 1, 1, 1,
    ];

    let mut masks = [[0; N]; N_II_PRED_MODES];

    const_for!(y in 0..h => {
        let off = y * w;
        const_for!(i in 0..w => {
            masks[Vert as usize - 1][off + i] = II_WEIGHTS_1D[y * step];
        });
        const_for!(x in 0..w => {
            masks[Smooth as usize - 1][off + x] = II_WEIGHTS_1D[const_min!(x, y) * step];
            masks[Hor as usize - 1][off + x] = II_WEIGHTS_1D[x * step];
        });
    });

    masks
}

static II_NONDC_MASK_32X32: Align64<[[u8; 32 * 32]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(32, 32, 1));
static II_NONDC_MASK_16X32: Align64<[[u8; 16 * 32]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(16, 32, 1));
static II_NONDC_MASK_16X16: Align64<[[u8; 16 * 16]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(16, 16, 2));
static II_NONDC_MASK_8X32: Align64<[[u8; 8 * 32]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(8, 32, 1));
static II_NONDC_MASK_8X16: Align64<[[u8; 8 * 16]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(8, 16, 2));
static II_NONDC_MASK_8X8: Align64<[[u8; 8 * 8]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(8, 8, 4));
static II_NONDC_MASK_4X16: Align64<[[u8; 4 * 16]; N_II_PRED_MODES]> =
    Align64(build_nondc_ii_masks(4, 16, 2));
static II_NONDC_MASK_4X8: Align32<[[u8; 4 * 8]; N_II_PRED_MODES]> =
    Align32(build_nondc_ii_masks(4, 8, 4));
static II_NONDC_MASK_4X4: Align16<[[u8; 4 * 4]; N_II_PRED_MODES]> =
    Align16(build_nondc_ii_masks(4, 4, 8));

static II_MASKS: [[[&[u8]; InterIntraPredMode::COUNT]; 3]; N_MASK_SIZES] = {
    use BlockSize::*;
    use InterIntraPredMode::*;

    let mut masks = [[[&[] as &'static [u8]; InterIntraPredMode::COUNT]; 3]; N_MASK_SIZES];

    macro_rules! set {
        ($h:literal x $w:literal) => {{
            let mut a = [&[] as &'static [u8]; InterIntraPredMode::COUNT];
            paste! {
                a[Dc as usize] = &II_DC_MASK.0;
                a[Vert as usize] = &[<II_NONDC_MASK _ $h X $w>].0[Vert as usize - 1];
                a[Hor as usize] = &[<II_NONDC_MASK _ $h X $w>].0[Hor as usize - 1];
                a[Smooth as usize] = &[<II_NONDC_MASK _ $h X $w>].0[Smooth as usize - 1];
            }
            a
        }};
        ([$($h:literal x $w:literal),*]) => {
            [$(set!($h x $w),)*]
        }
    }

    masks[mask_size_index(Bs8x8)] = set!([8 x 8, 4 x 8, 4 x 4]);
    masks[mask_size_index(Bs8x16)] = set!([8 x 16, 4 x 16, 4 x 8]);
    masks[mask_size_index(Bs16x8)] = set!([16 x 16, 8 x 8, 8 x 8]);
    masks[mask_size_index(Bs16x16)] = set!([16 x 16, 8 x 16, 8 x 8]);
    masks[mask_size_index(Bs16x32)] = set!([16 x 32, 8 x 32, 8 x 16]);
    masks[mask_size_index(Bs32x16)] = set!([32 x 32, 16 x 16, 16 x 16]);
    masks[mask_size_index(Bs32x32)] = set!([32 x 32, 16 x 32, 16 x 16]);

    masks
};

#[test]
fn allowed_block_sizes_have_masks() {
    use crate::tables::{INTERINTRA_ALLOWED_MASK, WEDGE_ALLOWED_MASK};

    for bs in (0..BlockSize::COUNT as u8).map(|bs| BlockSize::from_repr(bs).unwrap()) {
        let [w, h] = [0, 1].map(|i| bs.dimensions()[i] as usize * 4);

        for (layout, [ss_hor, ss_ver]) in [[0, 0], [1, 0], [1, 1]].into_iter().enumerate() {
            let [cw, ch] = [w >> ss_hor, h >> ss_ver];

            if WEDGE_ALLOWED_MASK & (1 << bs as u8) != 0 {
                for (wedge_idx, sign) in (0..16).flat_map(|i| [(i, false), (i, true)]) {
                    let luma = wedge_mask(bs, 0, false, wedge_idx);
                    assert_eq!(luma.len(), w * h);

                    // Chroma averages the luma mask of the same wedge.
                    // Halves round up without the sign and down with it.
                    let n = 1 << (ss_hor + ss_ver);
                    let round = if n == 1 { 0 } else { n / 2 - sign as u16 };
                    let mut chroma = vec![round; cw * ch];
                    for (i, &luma) in luma.iter().enumerate() {
                        chroma[(i / w >> ss_ver) * cw + (i % w >> ss_hor)] += luma as u16;
                    }
                    let chroma = chroma.iter().map(|sum| (sum / n) as u8).collect::<Vec<_>>();
                    assert_eq!(wedge_mask(bs, layout, sign, wedge_idx), chroma);
                }
            }

            if INTERINTRA_ALLOWED_MASK & (1 << bs as u8) != 0 {
                for mode in (0..InterIntraPredMode::COUNT).map(InterIntraPredMode::from_repr) {
                    assert!(ii_mask(bs, layout, mode.unwrap()).len() >= cw * ch);
                }
            }
        }
    }
}
