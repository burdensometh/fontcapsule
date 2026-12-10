//! Synthetic outline model, source recipe, canonical writer and closure export.
mod assembly;
mod encode;
pub mod merge;
mod model;
mod project;
mod recipe;
mod units;

pub use encode::{encode_package, encode_record, publish_file, EncodeLimits, PublishReceipt};
pub use assembly::{assemble, Assembly, AssemblyLimits, DuplicatePolicy, Origin};
pub use merge::{
    assemble_named_sources, bind_sources, merge_namespaces, merge_packages, merge_sources,
    referrers_in_bytes, source_referrers, MergeAssembly, MergeLimits, NamedSource,
    ReferrerLimits, SourceReferrer, SourceSummary,
};
pub use model::{
    Component, Contour, Glyph, GlyphId, PackageSpec, Point, Segment, COORDINATE_LIMIT, MAX_SCALE,
};
pub use project::{extract, ExtractLimits, Extraction};
pub use recipe::{read_recipe, write_recipe, RecipeLimits};
pub use units::{convert_units, UnitConversion, UnitLimits};

// Convenience aliases for the namespace-preserving merge API.
pub use merge::MergeAssembly as MergeResult;
pub use merge::MergeLimits as MergeOptions;
pub use crate::provenance::{Provenance as OriginMap, Provenance as SourceMap};
