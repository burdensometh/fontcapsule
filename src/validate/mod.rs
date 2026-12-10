//! Reproducible geometry measurements and budgeted package audit.
mod audit;
mod causes;
mod compare;
mod geometry;
mod sample;
mod selection;

pub use audit::{audit, certify, Audit, AuditLimits, Certification, Disposition, Totals};
pub use causes::{Cause, CauseExample, CauseGroup, CauseLimits, CauseSummary};
pub use compare::{
    compare, check_geometry, Attribution, Change, CompareLimits, Comparison, DifferenceCause,
    GeometryChange, GeometryMode, OutlineDifference, SourceCommand,
};
pub use geometry::{measure, Bounds, ContourMetrics, GeometryMetrics, GeometryPolicy};
pub use sample::{sample, FillSample, Reading, SampleLimits, SampleReport, SamplingOptions};
pub use selection::{plan_selection, Selection, SelectionPlan};
