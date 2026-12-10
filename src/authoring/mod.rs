//! Synthetic outline model, source recipe, canonical writer and closure export.
mod assembly;
mod encode;
pub(crate) mod framing;
mod model;
mod project;
mod recipe;
mod units;

pub use encode::{
    encode_package, encode_package_revision, encode_record, publish_file, EncodeLimits,
    PublishReceipt,
};
pub use framing::{
    encode_contour_block, encode_outline_v2, parse_contour_block, parse_outline_v2,
    ContourLocation, OutlineFrame,
};
pub use assembly::{assemble, Assembly, AssemblyLimits, DuplicatePolicy, Origin};
pub use model::{
    Component, Contour, Glyph, GlyphId, PackageSpec, Point, Segment, COORDINATE_LIMIT, MAX_SCALE,
};
pub use project::{extract, ExtractLimits, Extraction};
pub use recipe::{read_recipe, write_recipe, RecipeLimits};
pub use units::{convert_units, UnitConversion, UnitLimits};
