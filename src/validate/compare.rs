use crate::authoring::{Point, Segment};
use crate::decode::Package;
use crate::resolve::{evaluate, Expansion, ResolveLimits};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeSet;
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryMode {
    DesignCoordinates,
    EmNormalized,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutlineDifference {
    Units,
    ContourCount,
    Start { contour: usize },
    CommandCount { contour: usize },
    Command { contour: usize, command: usize },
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
        }
    }
}

pub fn check_geometry(
    left: &Expansion,
    right: &Expansion,
    mode: GeometryMode,
) -> Option<OutlineDifference> {
    let scale = match mode {
        GeometryMode::DesignCoordinates if left.units_per_em != right.units_per_em => {
            return Some(OutlineDifference::Units);
        }
        GeometryMode::DesignCoordinates => UnitScale { left: 1, right: 1 },
        GeometryMode::EmNormalized => UnitScale {
            left: i64::from(right.units_per_em),
            right: i64::from(left.units_per_em),
        },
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
