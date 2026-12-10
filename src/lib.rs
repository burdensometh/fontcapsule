#![forbid(unsafe_code)]

//! A deterministic container for synthetic quadratic and cubic outlines.
pub mod authoring;
pub mod decode;
pub mod preview;
pub mod resolve;
pub mod validate;
pub mod wire;

pub use authoring::{canonicalize, canonicalize_contour, canonicalize_glyph, canonicalize_spec};
