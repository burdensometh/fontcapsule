//! Synthetic outline model, source recipe, canonical writer and closure export.
mod assembly;
pub mod canonical;
mod encode;
mod model;
mod project;
mod recipe;
mod units;

pub use assembly::{assemble, Assembly, AssemblyLimits, DuplicatePolicy, Origin};
pub use canonical::{
    canonical_contour, canonicalize, canonicalize_contour, canonicalize_contours,
    canonicalize_glyph, canonicalize_package, canonicalize_reversed_contour, canonicalize_spec,
    normalize_contour,
};
pub use encode::{encode_package, encode_record, publish_file, EncodeLimits, PublishReceipt};
pub use model::{
    Component, Contour, Glyph, GlyphId, PackageSpec, Point, Segment, COORDINATE_LIMIT, MAX_SCALE,
};
pub use project::{extract, ExtractLimits, Extraction};
pub use recipe::{read_recipe, write_recipe, RecipeLimits};
pub use units::{convert_units, UnitConversion, UnitLimits};
