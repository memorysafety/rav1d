#![deny(unsafe_op_in_unsafe_fn)]

use std::ffi::c_void;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::ops::Deref;
use std::pin::Pin;
use std::ptr::{drop_in_place, NonNull};
use std::sync::Arc;

use static_assertions::assert_impl_all;

use crate::send_sync_non_null::SendSyncNonNull;

pub type FnFree = unsafe extern "C" fn(ptr: *const u8, cookie: Option<SendSyncNonNull<c_void>>);

/// A `free` "closure", i.e. a [`FnFree`] and an enclosed context [`Self::cookie`].
#[derive(Debug)]
struct Free {
    pub free: FnFree,

    /// # Safety
    ///
    /// All accesses to [`Self::cookie`] must be thread-safe
    /// (i.e. [`Self::cookie`] must be [`Send`]` + `[`Sync`]).
    ///
    /// If used from Rust, [`Self::cookie`] is a [`SendSyncNonNull`],
    /// whose constructors ensure this [`Send`]` + `[`Sync`] safety.
    pub cookie: Option<SendSyncNonNull<c_void>>,
}

impl Free {
    /// # Safety
    ///
    /// `ptr` is a [`NonNull`]`<T>` and `free` deallocates it.
    /// It must not be used after this call as it is deallocated.
    pub unsafe fn free(&self, ptr: *mut c_void) {
        // SAFETY: `self` came from `CRef::from_c`,
        // which requires `self.free` to deallocate the `NonNull<T>` passed to it,
        // and `self.cookie` to be passed to it, which it is.
        unsafe { (self.free)(ptr as *const u8, self.cookie) }
    }
}

/// Same as [`core::ptr::Unique`].
///
/// A wrapper around a [`NonNull`]`<T>` that indicates that the possessor
/// of this wrapper owns the referent.
///
/// [`Unique`]`<T>` behaves "as if" it were an instance of `T`.
/// It implements [`Send`]/[`Sync`] if `T: `[`Send`]/[`Sync`].
/// It also implies the kind of strong aliasing guarantees an instance of `T` can expect:
/// the referent of the pointer should not be modified
/// without a unique path to its owning [`Unique`].
///
/// Unlike [`NonNull`]`<T>`, `Unique<T>` is covariant over `T`.
/// This should always be correct for any type which upholds [`Unique`]'s aliasing requirements.
#[derive(Debug)]
pub struct Unique<T: ?Sized> {
    pointer: NonNull<T>,
    // NOTE: this marker has no consequences for variance, but is necessary
    // for dropck to understand that we logically own a `T`.
    //
    // For details, see:
    // https://github.com/rust-lang/rfcs/blob/master/text/0769-sound-generic-drop.md#phantom-data
    _marker: PhantomData<T>,
}

/// SAFETY: [`Unique`] is [`Send`] if `T: `[`Send`]
/// because the data it references is unaliased.
unsafe impl<T: Send + ?Sized> Send for Unique<T> {}

/// SAFETY: [`Unique`] is [`Sync`] if `T: `[`Sync`]
unsafe impl<T: Sync + ?Sized> Sync for Unique<T> {}

/// A C/custom [`Box`].
///
/// That is, it is analogous to a [`Box`],
/// but it lets you set a C-style `free` `fn` for deallocation
/// instead of the normal [`Box`] (de)allocator.
#[derive(Debug)]
pub struct CBox<T: ?Sized> {
    /// # SAFETY:
    ///
    /// * Never moved.
    /// * Valid to dereference.
    /// * `free`d by the `free` `fn` ptr below.
    data: Unique<T>,
    free: Free,
}

impl<T: ?Sized> AsRef<T> for CBox<T> {
    fn as_ref(&self) -> &T {
        // SAFETY: `data` is a `Unique<T>`, which behaves as if it were a `T`,
        // so we can take `&` references of it.
        // Furthermore, `data` is never moved and is valid to dereference,
        // so this reference can live as long as `CBox` and still be valid the whole time.
        unsafe { self.data.pointer.as_ref() }
    }
}

impl<T: ?Sized> Drop for CBox<T> {
    fn drop(&mut self) {
        let Self { data, free } = self;
        let ptr = data.pointer.as_ptr();
        // SAFETY: See below.
        // The [`FnFree`] won't run Rust's `fn drop`,
        // so we have to do this ourselves first.
        unsafe { drop_in_place(ptr) };
        let ptr = ptr.cast();
        // SAFETY: See safety docs on [`Self::data`] and [`Self::from_c`].
        unsafe { free.free(ptr) }
    }
}

impl<T: ?Sized> Deref for CBox<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.as_ref()
    }
}

impl<T: ?Sized> CBox<T> {
    /// # Safety
    ///
    /// `data` must be valid to dereference
    /// until `free` is called on it, which must deallocate it.
    /// `free` is always called with `cookie`,
    /// which must be accessed thread-safely.
    pub unsafe fn new(
        data: NonNull<T>,
        free: FnFree,
        cookie: Option<SendSyncNonNull<c_void>>,
    ) -> Self {
        Self {
            data: Unique {
                pointer: data,
                _marker: PhantomData,
            },
            free: Free { free, cookie },
        }
    }
}

/// An owned reference, which may be a [`CBox`].
#[derive(Debug)]
pub enum CRef<T: ?Sized + 'static> {
    Ref(&'static T),
    Box(Box<T>),
    Arc(Arc<T>),
    // TODO `Vec` if we have a `StableRef`/frozen version of it that can't resize.
    C(CBox<T>),
}

// Not generic because this is implemented through a `const`,
// and `#![feature(generic_const_exprs)]`s isn't stable yet.
assert_impl_all!(CRef<()>: Send, Sync);

impl<T: ?Sized> AsRef<T> for CRef<T> {
    fn as_ref(&self) -> &T {
        match self {
            Self::Ref(data) => data,
            Self::Box(data) => data.as_ref(),
            Self::Arc(data) => data.as_ref(),
            Self::C(data) => data.as_ref(),
        }
    }
}

impl<T: ?Sized> Deref for CRef<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.as_ref()
    }
}

impl<T: ?Sized> CRef<T> {
    /// Returns a pointer to the data with the strongest provenance available,
    /// to be stored as a [`CArc`]'s stable ref.
    ///
    /// This must be called while `self` is still uniquely owned,
    /// i.e. before wrapping it in an [`Arc`],
    /// so that for [`Self::Box`] the pointer derives from the `Box`
    /// and thus has mutable provenance.
    /// That mutable provenance is required by the `dav1d_data_create`
    /// contract, where the C caller writes the data through the returned
    /// pointer after we've wrapped the buffer, and writing through a pointer
    /// derived from a shared reference would be UB (#1514).
    ///
    /// For [`Self::Ref`] and [`Self::Arc`], the data is never uniquely owned,
    /// so the pointer only has shared provenance and must not be written to.
    pub(crate) fn stable_ptr(&mut self) -> NonNull<T> {
        match self {
            Self::Ref(data) => NonNull::from(&**data),
            Self::Box(data) => NonNull::from(&mut **data),
            Self::Arc(data) => NonNull::from(&**data),
            Self::C(data) => data.data.pointer,
        }
    }

    pub fn into_pin(self) -> Pin<Self> {
        // SAFETY:
        // `&'static`, `Box`, `Rc`, `Arc` are all pinnable as they have stable references.
        // If `self` is `Self::C`, `data` is never moved until [`Self::drop`].
        unsafe { Pin::new_unchecked(self) }
    }
}

impl<T: ?Sized> From<CRef<T>> for Pin<CRef<T>> {
    fn from(value: CRef<T>) -> Self {
        value.into_pin()
    }
}
