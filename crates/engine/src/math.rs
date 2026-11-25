//! Float functions that `core` lacks, taken from the platform with `std` and from `libm` without it.

#[cfg(feature = "std")]
use libm as _;

#[cfg(feature = "std")]
mod imp {
    pub(crate) fn powf(x: f32, y: f32) -> f32 {
        x.powf(y)
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    pub(crate) use libm::powf;
}

pub(crate) use imp::*;
