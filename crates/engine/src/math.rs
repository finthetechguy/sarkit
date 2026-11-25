//! Float functions that `core` lacks, taken from the platform with `std` and from `libm` without it.

#[cfg(feature = "std")]
use libm as _;

#[cfg(feature = "std")]
mod imp {
    pub(crate) fn powf(x: f32, y: f32) -> f32 {
        x.powf(y)
    }
    pub(crate) fn sin(x: f64) -> f64 {
        x.sin()
    }
    pub(crate) fn cos(x: f64) -> f64 {
        x.cos()
    }
    pub(crate) fn ceil(x: f64) -> f64 {
        x.ceil()
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    pub(crate) use libm::{ceil, cos, powf, sin};
}

pub(crate) use imp::*;
