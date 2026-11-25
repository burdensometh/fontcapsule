use crate::wire::{Code, Fault, RecordKind, Result};

pub type GlyphId = u32;
pub const COORDINATE_LIMIT: i32 = 1_000_000_000;
pub const MAX_SCALE: i32 = 64_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const ORIGIN: Self = Self { x: 0, y: 0 };

    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub fn checked(x: i64, y: i64) -> Result<Self> {
        let limit = i64::from(COORDINATE_LIMIT);
        if !(-limit..=limit).contains(&x) || !(-limit..=limit).contains(&y) {
            return Err(Fault::new(
                Code::Coordinate,
                format!("point ({x},{y}) exceeds design coordinate range"),
            ));
        }
        Ok(Self::new(x as i32, y as i32))
    }

    pub fn validate(self) -> Result<()> {
        Self::checked(i64::from(self.x), i64::from(self.y)).map(|_| ())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    Line(Point),
    Quadratic { control: Point, end: Point },
    Cubic { first: Point, second: Point, end: Point },
}

impl Segment {
    pub fn end(self) -> Point {
        match self {
            Self::Line(end) | Self::Quadratic { end, .. } | Self::Cubic { end, .. } => end,
        }
    }

    pub fn visit_points(self, mut visit: impl FnMut(Point)) {
        match self {
            Self::Line(end) => visit(end),
            Self::Quadratic { control, end } => {
                visit(control);
                visit(end);
            }
            Self::Cubic { first, second, end } => {
                visit(first);
                visit(second);
                visit(end);
            }
        }
    }

    pub fn map_points(self, mut map: impl FnMut(Point) -> Result<Point>) -> Result<Self> {
        match self {
            Self::Line(end) => Ok(Self::Line(map(end)?)),
            Self::Quadratic { control, end } => Ok(Self::Quadratic {
                control: map(control)?,
                end: map(end)?,
            }),
            Self::Cubic { first, second, end } => Ok(Self::Cubic {
                first: map(first)?,
                second: map(second)?,
                end: map(end)?,
            }),
        }
    }

    pub fn points(self) -> u32 {
        match self {
            Self::Line(_) => 1,
            Self::Quadratic { .. } => 2,
            Self::Cubic { .. } => 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contour {
    pub start: Point,
    pub segments: Vec<Segment>,
}

impl Contour {
    pub fn new(start: Point, segments: Vec<Segment>) -> Result<Self> {
        let contour = Self { start, segments };
        contour.validate()?;
        Ok(contour)
    }

    pub fn validate(&self) -> Result<()> {
        if self.segments.is_empty() {
            return Err(Fault::new(Code::Shape, "contour requires a drawing command"));
        }
        self.start.validate()?;
        for segment in &self.segments {
            segment.map_points(|point| {
                point.validate()?;
                Ok(point)
            })?;
        }
        Ok(())
    }

    pub fn visit_points(&self, mut visit: impl FnMut(Point)) {
        visit(self.start);
        for segment in &self.segments {
            segment.visit_points(&mut visit);
        }
    }

    pub fn point_count(&self) -> u64 {
        1 + self.segments.iter().map(|command| u64::from(command.points())).sum::<u64>()
    }

    pub fn command_count(&self) -> u64 {
        self.segments.len() as u64 + 2
    }
}

/// Multipliers are signed thousandths. The root interval is centered on the origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component {
    pub target: GlyphId,
    pub scale_x: i32,
    pub scale_y: i32,
    pub translation: Point,
}

impl Component {
    pub fn identity(target: GlyphId) -> Self {
        Self {
            target,
            scale_x: 1000,
            scale_y: 1000,
            translation: Point::ORIGIN,
        }
    }

    pub fn validate(self) -> Result<()> {
        if self.target == 0 {
            return Err(Fault::new(Code::Shape, "component target must be nonzero"));
        }
        let scale = -MAX_SCALE..=MAX_SCALE;
        if self.scale_x == 0
            || self.scale_y == 0
            || !scale.contains(&self.scale_x)
            || !scale.contains(&self.scale_y)
        {
            return Err(Fault::new(Code::Coordinate, "component scale must be nonzero and bounded"));
        }
        self.translation.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Glyph {
    Empty,
    Outline(Vec<Contour>),
    Compound(Vec<Component>),
}

impl Glyph {
    pub fn kind(&self) -> RecordKind {
        match self {
            Self::Empty => RecordKind::Empty,
            Self::Outline(_) => RecordKind::Outline,
            Self::Compound(_) => RecordKind::Compound,
        }
    }

    pub fn validate_local(&self) -> Result<()> {
        match self {
            Self::Empty => Ok(()),
            Self::Outline(contours) => {
                if contours.is_empty() {
                    return Err(Fault::new(Code::Shape, "outline requires at least one contour"));
                }
                for contour in contours {
                    contour.validate()?;
                }
                Ok(())
            }
            Self::Compound(parts) => {
                if parts.is_empty() {
                    return Err(Fault::new(Code::Shape, "compound requires at least one component"));
                }
                for part in parts {
                    part.validate()?;
                }
                Ok(())
            }
        }
    }

    pub fn references(&self) -> impl Iterator<Item = GlyphId> + '_ {
        let parts: &[Component] = match self {
            Self::Compound(parts) => parts,
            _ => &[],
        };
        parts.iter().map(|component| component.target)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageSpec {
    pub units_per_em: u16,
    pub entries: Vec<(GlyphId, Glyph)>,
}

impl PackageSpec {
    pub fn new(units_per_em: u16, entries: Vec<(GlyphId, Glyph)>) -> Self {
        Self { units_per_em, entries }
    }
}
