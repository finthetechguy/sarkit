//! Float functions that `core` lacks, taken from the platform with `std` and from `libm` without it.

#[cfg(feature = "std")]
use libm as _;

#[cfg(feature = "std")]
mod imp {
    pub(crate) fn powf(x: f32, y: f32) -> f32 {
        x.powf(y)
    }
    pub(crate) fn pow(x: f64, y: f64) -> f64 {
        x.powf(y)
    }
    pub(crate) fn sinf(x: f32) -> f32 {
        x.sin()
    }
    pub(crate) fn cosf(x: f32) -> f32 {
        x.cos()
    }
    pub(crate) fn floorf(x: f32) -> f32 {
        x.floor()
    }
    pub(crate) fn roundf(x: f32) -> f32 {
        x.round()
    }
    pub(crate) fn tanhf(x: f32) -> f32 {
        x.tanh()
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
    pub(crate) use libm::{ceil, cos, cosf, floorf, pow, powf, roundf, sin, sinf, tanhf};
}

pub(crate) use imp::*;
