//! Query-local evaluation of ordered outline dependency trees.
mod expand;
mod graph;
mod impact;
mod transform;

pub use expand::{expand, evaluate, Evaluation, Expansion, ResolveLimits, Work};
pub use graph::{dependencies, DependencyGraph, DependencyLimits, Edge};
pub use impact::{impact, ImpactLimits, ImpactPath, ImpactReport};
pub use transform::{transform_point, transform_contour};
