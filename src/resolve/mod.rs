//! Query-local evaluation of ordered outline dependency trees.
mod expand;
mod graph;
mod impact;
mod transform;

pub use expand::{expand, evaluate, ComponentStep, Evaluation, Expansion, Placement, ResolveLimits, Work};
pub use graph::{dependencies, DependencyGraph, DependencyLimits, Edge};
pub use impact::{impact, ImpactLimits, ImpactPath, ImpactReport};
pub use transform::{transform_point, transform_contour};
