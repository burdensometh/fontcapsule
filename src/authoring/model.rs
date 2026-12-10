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
///
/// A translation is stored as a whole-design-unit [`Point`] plus a signed half-unit
/// remainder in [`Component::translation_half`]. For each axis the remainder is
/// exactly `-1`, `0` or `1` and the full displacement in half design units is
/// `2 * translation.x + translation_half.x`. This lets paired mirror components
/// keep a 0.5 design-unit offset through encoding, reopening and nested transforms
/// while every legacy integer translation keeps `translation_half` at zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component {
    pub target: GlyphId,
    pub scale_x: i32,
    pub scale_y: i32,
    pub translation: Point,
    /// Signed half-unit remainder per axis, each coordinate in `-1..=1`.
    pub translation_half: Point,
}

impl Component {
    pub fn identity(target: GlyphId) -> Self {
        Self {
            target,
            scale_x: 1000,
            scale_y: 1000,
            translation: Point::ORIGIN,
            translation_half: Point::ORIGIN,
        }
    }

    /// Build a component whose translation is given as signed counts of half design
    /// units (`twice = 2 * design_units`), using the canonical whole/remainder
    /// decomposition. Integer translations therefore have a zero remainder.
    pub fn with_half_translation(
        target: GlyphId,
        scale_x: i32,
        scale_y: i32,
        translation_twice_x: i32,
        translation_twice_y: i32,
    ) -> Self {
        let (translation, translation_half) = decompose_half_point(
            translation_twice_x,
            translation_twice_y,
        );
        Self { target, scale_x, scale_y, translation, translation_half }
    }

    /// The full translation as signed counts of half design units per axis.
    pub fn translation_twice(self) -> Point {
        Point::new(
            self.translation.x * 2 + self.translation_half.x,
            self.translation.y * 2 + self.translation_half.y,
        )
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
        self.translation.validate()?;
        for value in [self.translation_half.x, self.translation_half.y] {
            if !(-1..=1).contains(&value) {
                return Err(Fault::new(
                    Code::Shape,
                    "half translation remainder must be -1, 0 or 1",
                ));
            }
        }
        Ok(())
    }
}

/// Split a signed half-design-unit count into the truncating whole design unit and
/// the signed half remainder (`remainder` has the dividend's sign).
fn decompose_half_point(twice_x: i32, twice_y: i32) -> (Point, Point) {
    (
        Point::new(twice_x / 2, twice_y / 2),
        Point::new(twice_x % 2, twice_y % 2),
    )
}

/// Parse a recipe translation word at half-design-unit resolution.
///
/// Accepts canonical integers (`-8`, `0`, `10`) and exact half values (`0.5`,
/// `-0.5`, `1.5`, `-1.5`, `.5`, `+2.5`). Returns the signed count of half units,
/// i.e. twice the design-unit displacement.
pub fn parse_half_count(word: &str) -> Result<i32> {
    let bytes = word.as_bytes();
    if bytes.is_empty() {
        return Err(Fault::new(Code::Input, "expected a half-unit translation"));
    }
    let (sign, rest) = match bytes[0] {
        b'-' => (-1_i64, &word[1..]),
        b'+' => (1_i64, &word[1..]),
        _ => (1_i64, word),
    };
    if rest.is_empty() {
        return Err(Fault::new(Code::Input, format!("invalid half-unit translation {word:?}")));
    }
    let (integer_part, fractional_part) = match rest.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (rest, None),
    };
    let whole = if integer_part.is_empty() {
        0_i64
    } else {
        if !integer_part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Fault::new(Code::Input, format!("invalid half-unit translation {word:?}")));
        }
        integer_part
            .parse::<i64>()
            .map_err(|_| Fault::new(Code::Input, format!("half-unit translation {word:?} out of range")))?
    };
    let mut twice = whole
        .checked_mul(2)
        .ok_or_else(|| Fault::new(Code::Input, format!("half-unit translation {word:?} out of range")))?;
    if let Some(fraction) = fractional_part {
        if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Fault::new(Code::Input, format!("invalid half-unit translation {word:?}")));
        }
        // Only exact halves are representable: a single `5`, or trailing-zero
        // forms such as `1.50`. Anything finer is rejected rather than rounded.
        let digits = fraction.trim_end_matches('0');
        match digits {
            "" => {}
            "5" => {
                twice = twice
                    .checked_add(1)
                    .ok_or_else(|| Fault::new(Code::Input, format!("half-unit translation {word:?} out of range")))?;
            }
            _ => {
                return Err(Fault::new(
                    Code::Input,
                    format!("translation {word:?} is not an exact whole or half design unit"),
                ));
            }
        }
    }
    let value = sign
        .checked_mul(twice)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| Fault::new(Code::Input, format!("half-unit translation {word:?} out of i32 range")))?;
    Ok(value)
}

/// Canonical text form of a signed half-design-unit count: integers stay integer
/// (`2 -> "1"`) and odd counts render with one `.5` digit (`1 -> "0.5"`,
/// `-3 -> "-1.5"`).
pub fn format_half_count(twice: i32) -> String {
    let magnitude = i64::from(twice).unsigned_abs();
    let whole = magnitude / 2;
    let half = magnitude % 2;
    let sign = if twice < 0 { "-" } else { "" };
    if half == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.5")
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
