//! Synthetic outline model, source recipe, canonical writer and closure export.
mod assembly;
mod encode;
mod model;
mod project;
mod recipe;
mod units;

pub use encode::{encode_package, encode_record, publish_file, EncodeLimits, PublishReceipt};
pub use assembly::{assemble, Assembly, AssemblyLimits, DuplicatePolicy, Origin};
pub use model::{
    format_half_count, parse_half_count, Component, Contour, Glyph, GlyphId, PackageSpec, Point,
    Segment, COORDINATE_LIMIT, MAX_SCALE,
};
pub use project::{extract, ExtractLimits, Extraction};
pub use recipe::{read_recipe, write_recipe, RecipeLimits};
pub use units::{convert_units, UnitConversion, UnitLimits};
