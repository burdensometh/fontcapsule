use super::Bounds;
use crate::authoring::{Contour, Point, Segment};
use crate::resolve::Expansion;
use crate::wire::{Code, Fault, Result};

#[derive(Debug, Clone, Copy)]
pub struct SampleLimits {
    pub max_samples: usize,
    pub max_vertices: usize,
    pub max_subdivisions: usize,
    pub max_depth: u32,
    pub max_edge_tests: u64,
}

impl Default for SampleLimits {
    fn default() -> Self {
        Self {
            max_samples: 256,
            max_vertices: 100_000,
            max_subdivisions: 250_000,
            max_depth: 24,
            max_edge_tests: 5_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillSample {
    Exterior,
    Interior,
    Boundary,
}

impl FillSample {
    pub fn label(self) -> &'static str {
        match self {
            Self::Exterior => "exterior",
            Self::Interior => "interior",
            Self::Boundary => "boundary",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SamplingOptions {
    /// Maximum Bezier-to-chord error, in thousandths of one design unit.
    pub tolerance_milli: u32,
    /// Use parity instead of summed winding for interior classification.
    pub even_odd: bool,
    pub limits: SampleLimits,
}

impl Default for SamplingOptions {
    fn default() -> Self {
        Self {
            tolerance_milli: 250,
            even_odd: false,
            limits: SampleLimits::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub at: Point,
    pub fill: FillSample,
    /// Defined for points outside the boundary band.
    pub winding: Option<i64>,
}

#[derive(Debug)]
pub struct SampleReport {
    pub samples: Vec<Reading>,
    pub subdivisions: usize,
    pub vertices: usize,
    pub edge_tests: u64,
}

/// Measure fill at design-unit points. The declared tolerance bounds adaptive
/// polygonization and defines a conservative boundary band. Coordinate tests never
/// turn an exhausted subdivision into a guessed reading.
pub fn sample(
    expansion: &Expansion,
    locations: &[Point],
    options: SamplingOptions,
) -> Result<SampleReport> {
    if options.tolerance_milli == 0 || options.tolerance_milli > 1_000_000 {
        return Err(Fault::new(Code::Input, "sampling tolerance must be in 1..=1000000"));
    }
    if locations.len() > options.limits.max_samples {
        return Err(Fault::new(Code::Budget, "sampling point count reached"));
    }
    for point in locations {
        point.validate()?;
    }
    let tolerance = f64::from(options.tolerance_milli) / 1000.0;
    let mut builder = Approximation {
        tolerance_squared: tolerance * tolerance,
        subdivisions: 0,
        vertices: 0,
        limits: options.limits,
    };
    let mut polylines = Vec::new();
    if !locations.is_empty() {
        for contour in &expansion.contours {
            contour.validate()?;
            polylines.push(builder.flatten(contour)?);
        }
    }
    let mut report = SampleReport {
        samples: Vec::with_capacity(locations.len()),
        subdivisions: builder.subdivisions,
        vertices: builder.vertices,
        edge_tests: 0,
    };
    for &at in locations {
        let point = FPoint::from(at);
        let reading = classify(
            &polylines, point, tolerance, options.even_odd, options.limits.max_edge_tests,
            &mut report.edge_tests,
        )?;
        report.samples.push(Reading { at, fill: reading.0, winding: reading.1 });
    }
    Ok(report)
}

#[derive(Copy, Clone)]
struct FPoint {
    x: f64,
    y: f64,
}

impl From<Point> for FPoint {
    fn from(point: Point) -> Self {
        Self { x: f64::from(point.x), y: f64::from(point.y) }
    }
}

impl FPoint {
    fn lerp(self, other: Self, at: f64) -> Self {
        Self {
            x: self.x + (other.x - self.x) * at,
            y: self.y + (other.y - self.y) * at,
        }
    }

    fn squared_distance(self, other: Self) -> f64 {
        let x = self.x - other.x;
        let y = self.y - other.y;
        x * x + y * y
    }
}

enum Curve {
    Quadratic([FPoint; 3]),
    Cubic([FPoint; 4]),
}

impl Curve {
    fn endpoint(&self) -> FPoint {
        match self {
            Self::Quadratic(points) => points[2],
            Self::Cubic(points) => points[3],
        }
    }

    fn within(&self, squared: f64) -> bool {
        match self {
            Self::Quadratic([start, control, end]) => {
                control.squared_distance(start.lerp(*end, 0.5)) <= squared
            }
            Self::Cubic([start, first, second, end]) => {
                first.squared_distance(start.lerp(*end, 1.0 / 3.0)) <= squared
                    && second.squared_distance(start.lerp(*end, 2.0 / 3.0)) <= squared
            }
        }
    }

    fn split(self) -> (Self, Self) {
        match self {
            Self::Quadratic([a, b, c]) => {
                let ab = a.lerp(b, 0.5);
                let bc = b.lerp(c, 0.5);
                let center = ab.lerp(bc, 0.5);
                (Self::Quadratic([a, ab, center]), Self::Quadratic([center, bc, c]))
            }
            Self::Cubic([a, b, c, d]) => {
                let ab = a.lerp(b, 0.5);
                let bc = b.lerp(c, 0.5);
                let cd = c.lerp(d, 0.5);
                let left = ab.lerp(bc, 0.5);
                let right = bc.lerp(cd, 0.5);
                let center = left.lerp(right, 0.5);
                (Self::Cubic([a, ab, left, center]), Self::Cubic([center, right, cd, d]))
            }
        }
    }
}

struct Polyline {
    vertices: Vec<FPoint>,
    hull: Bounds,
}

struct Approximation {
    tolerance_squared: f64,
    vertices: usize,
    subdivisions: usize,
    limits: SampleLimits,
}

impl Approximation {
    fn flatten(&mut self, contour: &Contour) -> Result<Polyline> {
        let mut hull = Bounds::point(contour.start);
        contour.visit_points(|point| hull.include(point));
        let mut vertices = Vec::new();
        let mut current = contour.start.into();
        self.push(&mut vertices, current)?;
        for &segment in &contour.segments {
            match segment {
                Segment::Line(end) => self.push(&mut vertices, end.into())?,
                Segment::Quadratic { control, end } => {
                    self.curve(
                        &mut vertices,
                        Curve::Quadratic([current, control.into(), end.into()]),
                    )?;
                }
                Segment::Cubic { first, second, end } => {
                    self.curve(
                        &mut vertices,
                        Curve::Cubic([current, first.into(), second.into(), end.into()]),
                    )?;
                }
            }
            current = segment.end().into();
        }
        if contour.segments.last().map(|segment| segment.end()) != Some(contour.start) {
            self.push(&mut vertices, contour.start.into())?;
        }
        Ok(Polyline { vertices, hull })
    }

    fn push(&mut self, vertices: &mut Vec<FPoint>, vertex: FPoint) -> Result<()> {
        if self.vertices == self.limits.max_vertices {
            return Err(Fault::new(Code::Budget, "sampling vertex limit reached"));
        }
        vertices.push(vertex);
        self.vertices += 1;
        Ok(())
    }

    fn curve(&mut self, vertices: &mut Vec<FPoint>, curve: Curve) -> Result<()> {
        let mut pending = vec![(curve, 0)];
        while let Some((curve, depth)) = pending.pop() {
            if curve.within(self.tolerance_squared) {
                self.push(vertices, curve.endpoint())?;
            } else {
                if depth >= self.limits.max_depth.min(48) {
                    return Err(Fault::new(Code::Budget, "sampling subdivision depth reached"));
                }
                if self.subdivisions == self.limits.max_subdivisions {
                    return Err(Fault::new(Code::Budget, "sampling subdivision count reached"));
                }
                self.subdivisions += 1;
                let (left, right) = curve.split();
                pending.push((right, depth + 1));
                pending.push((left, depth + 1));
            }
        }
        Ok(())
    }
}

fn classify(
    contours: &[Polyline],
    point: FPoint,
    tolerance: f64,
    even_odd: bool,
    maximum: u64,
    tested: &mut u64,
) -> Result<(FillSample, Option<i64>)> {
    let mut winding = 0_i64;
    let tolerance_squared = tolerance * tolerance;
    for contour in contours {
        if outside(contour.hull, point, tolerance) {
            continue;
        }
        for edge in contour.vertices.windows(2) {
            if *tested == maximum {
                return Err(Fault::new(Code::Budget, "sampling edge test limit reached"));
            }
            *tested += 1;
            let start = edge[0];
            let end = edge[1];
            if edge_distance_squared(start, end, point) <= tolerance_squared {
                return Ok((FillSample::Boundary, None));
            }
            winding += crossing(start, end, point);
        }
    }
    let inside = if even_odd { winding.rem_euclid(2) != 0 } else { winding != 0 };
    Ok((if inside { FillSample::Interior } else { FillSample::Exterior }, Some(winding)))
}

fn outside(bounds: Bounds, point: FPoint, tolerance: f64) -> bool {
    point.x < f64::from(bounds.min.x) - tolerance
        || point.x > f64::from(bounds.max.x) + tolerance
        || point.y < f64::from(bounds.min.y) - tolerance
        || point.y > f64::from(bounds.max.y) + tolerance
}

fn edge_distance_squared(a: FPoint, b: FPoint, point: FPoint) -> f64 {
    let length = a.squared_distance(b);
    if length == 0.0 {
        return point.squared_distance(a);
    }
    let dot = (point.x - a.x) * (b.x - a.x) + (point.y - a.y) * (b.y - a.y);
    let closest = a.lerp(b, (dot / length).clamp(0.0, 1.0));
    point.squared_distance(closest)
}

fn crossing(a: FPoint, b: FPoint, point: FPoint) -> i64 {
    let side = (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x);
    if a.y <= point.y && point.y < b.y && side > 0.0 {
        1
    } else if b.y <= point.y && point.y < a.y && side < 0.0 {
        -1
    } else {
        0
    }
}
