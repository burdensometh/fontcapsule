//! Reproducible geometry measurements and budgeted package audit.
mod audit;
pub mod canonical;
mod causes;
mod compare;
mod geometry;
mod sample;
mod selection;

pub use crate::authoring::canonical::{
    canonical_contour, canonicalize, canonicalize_contour, canonicalize_contours,
    canonicalize_glyph, canonicalize_package, canonicalize_reversed_contour, canonicalize_spec,
    normalize_contour,
};
pub use audit::{audit, certify, Audit, AuditLimits, Certification, Disposition, Totals};
pub use causes::{Cause, CauseExample, CauseGroup, CauseLimits, CauseSummary};
pub use compare::{
    canonical_compare, check_geometry, check_geometry_canonical, check_geometry_exact, compare,
    compare_canonical, compare_semantic, compare_with_semantics, Change, CompareLimits,
    CompareSemantics, Comparison, GeometryMode, OutlineDifference,
};
pub use geometry::{measure, Bounds, ContourMetrics, GeometryMetrics, GeometryPolicy};
pub use sample::{sample, FillSample, Reading, SampleLimits, SampleReport, SamplingOptions};
pub use selection::{plan_selection, Selection, SelectionPlan};
