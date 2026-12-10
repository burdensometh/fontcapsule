use crate::authoring::{Point, Segment};
use crate::decode::Package;
use crate::resolve::{evaluate, ComponentStep, Expansion, Placement, ResolveLimits};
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

/// The first difference between two expansions, with the provenance of the
/// differing contour on each side so the source outline can be found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometryChange {
    /// Compact classification of the difference.
    pub difference: OutlineDifference,
    /// Provenance of the differing contour on each side. A side is absent
    /// when the difference is not located at a contour present on that side
    /// (a units mismatch, or a contour that exists only on the other side).
    pub left: Option<Attribution>,
    pub right: Option<Attribution>,
    /// What to edit to remove the difference, when it is located.
    pub cause: Option<DifferenceCause>,
}

impl std::fmt::Display for GeometryChange {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.difference.fmt(output)
    }
}

/// Provenance of one side of a located difference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribution {
    /// Where the expanded contour came from: the source outline and the
    /// component instances that placed it, in order.
    pub placement: Placement,
    /// The untransformed source command at the difference. Absent when the
    /// side has no such command (a command count mismatch).
    pub command: Option<SourceCommand>,
}

/// An untransformed command from a source outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceCommand {
    /// Contour start point.
    Start(Point),
    /// A drawing segment.
    Segment(Segment),
}

/// What the first located difference comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DifferenceCause {
    /// The untransformed source commands or counts differ.
    Source,
    /// The source commands match; the component transforms differ. The step
    /// is the 1-based position in the placement chain, outermost first.
    Transform { step: usize },
    /// Source commands and transforms match; the difference appears only
    /// through nested rounding while expanding in different units.
    Rounding,
}

pub fn check_geometry(
    left: &Expansion,
    right: &Expansion,
    mode: GeometryMode,
) -> Option<GeometryChange> {
    let scale = match mode {
        GeometryMode::DesignCoordinates if left.units_per_em != right.units_per_em => {
            return Some(GeometryChange {
                difference: OutlineDifference::Units,
                left: None,
                right: None,
                cause: None,
            });
        }
        GeometryMode::DesignCoordinates => UnitScale { left: 1, right: 1 },
        GeometryMode::EmNormalized => UnitScale {
            left: i64::from(right.units_per_em),
            right: i64::from(left.units_per_em),
        },
    };
    if left.contours.len() != right.contours.len() {
        return Some(contour_count_change(left, right));
    }
    for (index, (a, b)) in left.contours.iter().zip(&right.contours).enumerate() {
        let contour = index + 1;
        if !scale.point(a.start, b.start) {
            return Some(located_change(
                &scale, left, right, index,
                OutlineDifference::Start { contour },
                Command::Start, Command::Start,
            ));
        }
        if a.segments.len() != b.segments.len() {
            let (before, after) = if a.segments.len() > b.segments.len() {
                (Command::Segment(b.segments.len()), Command::Absent)
            } else {
                (Command::Absent, Command::Segment(a.segments.len()))
            };
            return Some(located_change(
                &scale, left, right, index,
                OutlineDifference::CommandCount { contour },
                before, after,
            ));
        }
        for (command, (a, b)) in a.segments.iter().zip(&b.segments).enumerate() {
            if !scale.segment(*a, *b) {
                return Some(located_change(
                    &scale, left, right, index,
                    OutlineDifference::Command { contour, command: command + 1 },
                    Command::Segment(command), Command::Segment(command),
                ));
            }
        }
    }
    None
}

/// Which untransformed command of a source contour a difference refers to.
#[derive(Clone, Copy)]
enum Command {
    Start,
    /// 0-based segment index.
    Segment(usize),
    /// The side has no such command.
    Absent,
}

impl Command {
    fn resolve(self, placement: &Placement) -> Option<SourceCommand> {
        match self {
            Self::Start => Some(SourceCommand::Start(placement.original.start)),
            Self::Segment(index) => {
                placement.original.segments.get(index).copied().map(SourceCommand::Segment)
            }
            Self::Absent => None,
        }
    }
}

fn attribute(expansion: &Expansion, contour: usize, command: Command) -> Option<Attribution> {
    let placement = expansion.placements.get(contour)?.clone();
    let command = command.resolve(&placement);
    Some(Attribution { placement, command })
}

fn located_change(
    scale: &UnitScale,
    left: &Expansion,
    right: &Expansion,
    contour: usize,
    difference: OutlineDifference,
    left_command: Command,
    right_command: Command,
) -> GeometryChange {
    let left = attribute(left, contour, left_command);
    let right = attribute(right, contour, right_command);
    let cause = Some(cause_of(scale, &left, &right));
    GeometryChange { difference, left, right, cause }
}

fn contour_count_change(left: &Expansion, right: &Expansion) -> GeometryChange {
    let index = left.contours.len().min(right.contours.len());
    let (left, right) = if left.contours.len() > right.contours.len() {
        (attribute(left, index, Command::Start), None)
    } else {
        (None, attribute(right, index, Command::Start))
    };
    GeometryChange {
        difference: OutlineDifference::ContourCount,
        left,
        right,
        cause: Some(DifferenceCause::Source),
    }
}

fn cause_of(
    scale: &UnitScale,
    left: &Option<Attribution>,
    right: &Option<Attribution>,
) -> DifferenceCause {
    let (Some(left), Some(right)) = (left, right) else {
        return DifferenceCause::Source;
    };
    let (Some(a), Some(b)) = (left.command, right.command) else {
        return DifferenceCause::Source;
    };
    if !scale.command(a, b) {
        return DifferenceCause::Source;
    }
    match transform_difference(scale, &left.placement.steps, &right.placement.steps) {
        Some(step) => DifferenceCause::Transform { step },
        None => DifferenceCause::Rounding,
    }
}

/// First placement step whose transform values differ, 1-based, outermost
/// first. Chain lengths count: an extra instance is a difference.
fn transform_difference(
    scale: &UnitScale,
    left: &[ComponentStep],
    right: &[ComponentStep],
) -> Option<usize> {
    for (index, (a, b)) in left.iter().zip(right).enumerate() {
        let (a, b) = (a.component, b.component);
        if a.scale_x != b.scale_x
            || a.scale_y != b.scale_y
            || !scale.point(a.translation, b.translation)
        {
            return Some(index + 1);
        }
    }
    if left.len() != right.len() {
        return Some(left.len().min(right.len()) + 1);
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

    fn command(&self, a: SourceCommand, b: SourceCommand) -> bool {
        match (a, b) {
            (SourceCommand::Start(a), SourceCommand::Start(b)) => self.point(a, b),
            (SourceCommand::Segment(a), SourceCommand::Segment(b)) => self.segment(a, b),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Equal,
    Added,
    Removed,
    Changed(GeometryChange),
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
