//! Canonical contour semantics re-exported for validation consumers.
//!
//! The normalization core lives in [`crate::authoring::canonical`] so that
//! canonical package writing and canonical comparison share one implementation.
pub use crate::authoring::canonical::{
    canonical_contour, canonicalize, canonicalize_contour, canonicalize_contours,
    canonicalize_glyph, canonicalize_package, canonicalize_reversed_contour, canonicalize_spec,
    normalize_contour,
};
