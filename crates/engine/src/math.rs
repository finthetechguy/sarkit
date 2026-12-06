//! Float functions that `core` lacks, always taken from the pure-Rust `libm`.
//!
//! The platform maths library differs between systems in the last bit, so it is never used, and renders match on every
//! platform. Rust does not fuse a multiply and an add on its own, and `mul_add` is a disallowed method, so no result
//! depends on whether the target has FMA.

pub(crate) use libm::{acos, ceil, cos, floorf, pow, round, roundf, sin, sqrt, sqrtf, truncf};

// The `f32` functions work in `f64` and round once, which gives the correctly rounded result in all but very rare cases.

pub(crate) fn powf(x: f32, y: f32) -> f32 {
    libm::pow(f64::from(x), f64::from(y)) as f32
}

#[cfg(test)]
pub(crate) fn sinf(x: f32) -> f32 {
    libm::sin(f64::from(x)) as f32
}

pub(crate) fn cosf(x: f32) -> f32 {
    libm::cos(f64::from(x)) as f32
}

pub(crate) fn tanhf(x: f32) -> f32 {
    libm::tanh(f64::from(x)) as f32
}
