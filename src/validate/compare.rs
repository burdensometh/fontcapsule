use crate::authoring::{
    canonicalize_contour, canonicalize_reversed_contour, Contour, Point, Segment,
};
use crate::decode::Package;
use crate::resolve::{evaluate, Expansion, ResolveLimits};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeSet;
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryMode {
    /// Exact ordered coordinates in each package's design units.
    DesignCoordinates,
    /// Exact coordinates compared in em units via cross multiplication.
    EmNormalized,
    /// Canonical oriented semantics in design units: cyclic pen-start rotation
    /// and merging of collinear same-direction straight runs are equivalent.
    Canonical,
    /// Canonical oriented semantics with em cross-multiplied coordinates.
    CanonicalEm,
    /// Compatibility name for [`GeometryMode::Canonical`].
    Semantic,
    /// Compatibility name for [`GeometryMode::CanonicalEm`].
    SemanticEm,
}

impl GeometryMode {
    /// Whether this mode applies contour canonicalization before comparison.
    pub fn is_canonical(self) -> bool {
        matches!(
            self,
            Self::Canonical | Self::CanonicalEm | Self::Semantic | Self::SemanticEm
        )
    }

    /// Whether coordinates are scaled through units-per-em cross multiplication.
    pub fn is_em_normalized(self) -> bool {
        matches!(self, Self::EmNormalized | Self::CanonicalEm | Self::SemanticEm)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompareSemantics {
    /// Historical exact comparison of starts, segment counts and commands.
    #[default]
    Exact,
    /// Canonical oriented comparison (see [`crate::authoring::canonical`]).
    Canonical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutlineDifference {
    Units,
    ContourCount,
    Start { contour: usize },
    CommandCount { contour: usize },
    Command { contour: usize, command: usize },
    /// The paired contours are canonical-equivalent only after reversing the
    /// traversal direction. Direction is intentionally significant.
    Orientation { contour: usize },
    /// Canonical forms differ for a reason other than a pure orientation
    /// reversal (structural split/turn-back or a real curve/coordinate change).
    Canonical { contour: usize },
}

impl std::fmt::Display for OutlineDifference {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Units => write!(output, "units"),
            Self::ContourCount => write!(output, "contour_count"),
            Self::Start { contour } => write!(output, "contour_{contour}_move"),
            Self::CommandCount { contour } => write!(output, "contour_{contour}_command_count"),
            Self::Command { contour, command } => {
                write!(output, "contour_{contour}_command_{command}")
            }
            Self::Orientation { contour } => write!(output, "contour_{contour}_orientation"),
            Self::Canonical { contour } => write!(output, "contour_{contour}_canonical"),
        }
    }
}

pub fn check_geometry(
    left: &Expansion,
    right: &Expansion,
    mode: GeometryMode,
) -> Option<OutlineDifference> {
    if mode.is_canonical() {
        return check_geometry_canonical(left, right, mode);
    }
    check_geometry_exact(left, right, mode)
}

/// The original exact ordered comparison, unchanged in behaviour.
pub fn check_geometry_exact(
    left: &Expansion,
    right: &Expansion,
    mode: GeometryMode,
) -> Option<OutlineDifference> {
    if mode.is_canonical() {
        return check_geometry_canonical(left, right, mode);
    }
    let scale = match mode {
        GeometryMode::DesignCoordinates if left.units_per_em != right.units_per_em => {
            return Some(OutlineDifference::Units);
        }
        GeometryMode::DesignCoordinates => UnitScale { left: 1, right: 1 },
        GeometryMode::EmNormalized => UnitScale {
            left: i64::from(right.units_per_em),
            right: i64::from(left.units_per_em),
        },
        // Canonical variants are routed above.
        GeometryMode::Canonical
        | GeometryMode::CanonicalEm
        | GeometryMode::Semantic
        | GeometryMode::SemanticEm => unreachable!("canonical modes are routed to the semantic checker"),
    };
    if left.contours.len() != right.contours.len() {
        return Some(OutlineDifference::ContourCount);
    }
    for (index, (a, b)) in left.contours.iter().zip(&right.contours).enumerate() {
        let contour = index + 1;
        if !scale.point(a.start, b.start) {
            return Some(OutlineDifference::Start { contour });
        }
        if a.segments.len() != b.segments.len() {
            return Some(OutlineDifference::CommandCount { contour });
        }
        for (command, (a, b)) in a.segments.iter().zip(&b.segments).enumerate() {
            if !scale.segment(*a, *b) {
                return Some(OutlineDifference::Command { contour, command: command + 1 });
            }
        }
    }
    None
}

/// Canonical semantic comparison of two expansions.
///
/// Each paired contour is normalized with the same canonicalization used to
/// publish reproducible canonical packages. A canonical mismatch that disappears
/// when the right contour is traversed backwards is reported as
/// [`OutlineDifference::Orientation`]; any other surviving difference (including
/// line turn-backs and curve edits) is reported as
/// [`OutlineDifference::Canonical`].
pub fn check_geometry_canonical(
    left: &Expansion,
    right: &Expansion,
    mode: GeometryMode,
) -> Option<OutlineDifference> {
    let normalized = mode.is_em_normalized();
    if !normalized && left.units_per_em != right.units_per_em {
        return Some(OutlineDifference::Units);
    }
    let scale = if normalized {
        UnitScale {
            left: i64::from(right.units_per_em),
            right: i64::from(left.units_per_em),
        }
    } else {
        UnitScale { left: 1, right: 1 }
    };
    if left.contours.len() != right.contours.len() {
        return Some(OutlineDifference::ContourCount);
    }
    for (index, (a, b)) in left.contours.iter().zip(&right.contours).enumerate() {
        let contour = index + 1;
        let canonical_a = canonicalize_contour(a);
        let canonical_b = canonicalize_contour(b);
        if scale.contour_equal(&canonical_a, &canonical_b) {
            continue;
        }
        let reversed_b = canonicalize_reversed_contour(b);
        if scale.contour_equal(&canonical_a, &reversed_b) {
            return Some(OutlineDifference::Orientation { contour });
        }
        return Some(OutlineDifference::Canonical { contour });
    }
    None
}

struct UnitScale {
    left: i64,
    right: i64,
}

impl UnitScale {
    fn point(&self, a: Point, b: Point) -> bool {
        i64::from(a.x) * self.left == i64::from(b.x) * self.right
            && i64::from(a.y) * self.left == i64::from(b.y) * self.right
    }

    fn segment(&self, a: Segment, b: Segment) -> bool {
        match (a, b) {
            (Segment::Line(a), Segment::Line(b)) => self.point(a, b),
            (Segment::Quadratic { control: a, end: c }, Segment::Quadratic { control: b, end: d }) => {
                self.point(a, b) && self.point(c, d)
            }
            (
                Segment::Cubic { first: a, second: c, end: e },
                Segment::Cubic { first: b, second: d, end: f },
            ) => self.point(a, b) && self.point(c, d) && self.point(e, f),
            _ => false,
        }
    }

    fn contour_equal(&self, a: &Contour, b: &Contour) -> bool {
        self.point(a.start, b.start)
            && a.segments.len() == b.segments.len()
            && a.segments.iter().zip(&b.segments).all(|(a, b)| self.segment(*a, *b))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Equal,
    Added,
    Removed,
    Changed(OutlineDifference),
    Unavailable { left: Option<Fault>, right: Option<Fault> },
}

#[derive(Clone, Copy, Debug)]
pub struct CompareLimits {
    pub roots: usize,
    pub total_commands: u64,
    pub total_bytes: u64,
    pub total_visits: u64,
    pub per_side: ResolveLimits,
}

impl Default for CompareLimits {
    fn default() -> Self {
        Self {
            roots: 65_536,
            total_commands: 2_000_000,
            total_bytes: 64 * 1024 * 1024,
            total_visits: 400_000,
            per_side: ResolveLimits::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub changes: Vec<(u32, Change)>,
    pub commands: u64,
    pub bytes: u64,
    pub visits: u64,
}

impl Comparison {
    pub fn equal(&self) -> bool {
        self.changes.iter().all(|(_, change)| *change == Change::Equal)
    }

    fn next_limits(&self, limits: CompareLimits) -> ResolveLimits {
        ResolveLimits {
            commands: limits.per_side.commands.min(limits.total_commands - self.commands),
            payload_bytes: limits.per_side.payload_bytes.min(limits.total_bytes - self.bytes),
            visits: limits.per_side.visits.min(limits.total_visits - self.visits),
            ..limits.per_side
        }
    }

    fn read<R: Read + Seek>(
        &mut self,
        package: &mut Package<R>,
        id: u32,
        limits: CompareLimits,
    ) -> Option<Result<Expansion>> {
        package.index().find(id)?;
        let evaluation = evaluate(package, id, self.next_limits(limits));
        self.commands += evaluation.work.commands;
        self.bytes += evaluation.work.payload_bytes;
        self.visits += evaluation.work.nodes;
        Some(evaluation.outcome)
    }
}

pub fn compare<L: Read + Seek, R: Read + Seek>(
    left: &mut Package<L>,
    right: &mut Package<R>,
    requested: Option<&[u32]>,
    mode: GeometryMode,
    limits: CompareLimits,
) -> Result<Comparison> {
    compare_inner(left, right, requested, mode, limits)
}

/// Compare with an explicit structural semantics.
///
/// [`CompareSemantics::Exact`] preserves the historical byte-order geometry
/// comparison. [`CompareSemantics::Canonical`] normalizes expanded contours with
/// the shared canonical semantics; the coordinate [`GeometryMode`] selects
/// design-unit versus em-cross-multiplied coordinates.
pub fn compare_with_semantics<L: Read + Seek, R: Read + Seek>(
    left: &mut Package<L>,
    right: &mut Package<R>,
    requested: Option<&[u32]>,
    coordinates: GeometryMode,
    semantics: CompareSemantics,
    limits: CompareLimits,
) -> Result<Comparison> {
    let mode = match semantics {
        CompareSemantics::Exact => coordinates,
        CompareSemantics::Canonical => match coordinates {
            GeometryMode::DesignCoordinates => GeometryMode::Canonical,
            GeometryMode::EmNormalized => GeometryMode::CanonicalEm,
            GeometryMode::Canonical | GeometryMode::Semantic => GeometryMode::Canonical,
            GeometryMode::CanonicalEm | GeometryMode::SemanticEm => GeometryMode::CanonicalEm,
        },
    };
    compare_inner(left, right, requested, mode, limits)
}

/// Semantic canonical comparison in the given coordinate mode.
///
/// Convenience wrapper around [`compare_with_semantics`] with
/// [`CompareSemantics::Canonical`].
pub fn compare_semantic<L: Read + Seek, R: Read + Seek>(
    left: &mut Package<L>,
    right: &mut Package<R>,
    requested: Option<&[u32]>,
    coordinates: GeometryMode,
    limits: CompareLimits,
) -> Result<Comparison> {
    compare_with_semantics(
        left,
        right,
        requested,
        coordinates,
        CompareSemantics::Canonical,
        limits,
    )
}

/// Alias for [`compare_semantic`] using the canonical-package vocabulary.
pub fn compare_canonical<L: Read + Seek, R: Read + Seek>(
    left: &mut Package<L>,
    right: &mut Package<R>,
    requested: Option<&[u32]>,
    coordinates: GeometryMode,
    limits: CompareLimits,
) -> Result<Comparison> {
    compare_semantic(left, right, requested, coordinates, limits)
}

/// Alternative naming for [`compare_canonical`].
pub fn canonical_compare<L: Read + Seek, R: Read + Seek>(
    left: &mut Package<L>,
    right: &mut Package<R>,
    requested: Option<&[u32]>,
    coordinates: GeometryMode,
    limits: CompareLimits,
) -> Result<Comparison> {
    compare_canonical(left, right, requested, coordinates, limits)
}

fn compare_inner<L: Read + Seek, R: Read + Seek>(
    left: &mut Package<L>,
    right: &mut Package<R>,
    requested: Option<&[u32]>,
    mode: GeometryMode,
    limits: CompareLimits,
) -> Result<Comparison> {
    let mut ids = BTreeSet::new();
    let mut add = |id| {
        if id == 0 {
            return Err(Fault::new(Code::Input, "requested ID must be nonzero"));
        }
        if ids.insert(id) && ids.len() > limits.roots {
            return Err(Fault::new(Code::Budget, "comparison root limit exceeded").glyph(id));
        }
        Ok(())
    };
    match requested {
        Some(ids) => {
            for &id in ids {
                add(id)?;
            }
        }
        None => {
            for id in left.index().ids().chain(right.index().ids()) {
                add(id)?;
            }
        }
    };
    let mut comparison = Comparison {
        changes: Vec::with_capacity(ids.len()),
        commands: 0,
        bytes: 0,
        visits: 0,
    };
    for id in ids {
        let before = comparison.read(left, id, limits);
        let after = comparison.read(right, id, limits);
        let change = match (before, after) {
            (Some(Ok(a)), Some(Ok(b))) => {
                check_geometry(&a, &b, mode).map_or(Change::Equal, Change::Changed)
            }
            (None, Some(Ok(_))) => Change::Added,
            (Some(Ok(_)), None) => Change::Removed,
            (None, None) => Change::Unavailable {
                left: Some(Fault::new(Code::Missing, "glyph absent from both packages").glyph(id)),
                right: None,
            },
            (left, right) => Change::Unavailable {
                left: left.and_then(Result::err),
                right: right.and_then(Result::err),
            },
        };
        comparison.changes.push((id, change));
    }
    Ok(comparison)
}
