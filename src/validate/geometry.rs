use crate::authoring::{Contour, Point, Segment};
use crate::wire::{Code, Fault, Result};

/// Inclusive extrema of the relevant point set, in original design coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Bounds {
    pub fn point(point: Point) -> Self {
        Self { min: point, max: point }
    }

    pub fn include(&mut self, point: Point) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
    }

    pub fn union(&mut self, other: Self) {
        self.include(other.min);
        self.include(other.max);
    }

    pub fn width(self) -> i64 {
        i64::from(self.max.x) - i64::from(self.min.x)
    }

    pub fn height(self) -> i64 {
        i64::from(self.max.y) - i64::from(self.min.y)
    }

    pub fn extent(self) -> i64 {
        [self.min.x, self.min.y, self.max.x, self.max.y].into_iter()
            .map(|coordinate| i64::from(coordinate).abs()).max().unwrap_or(0)
    }
}

#[derive(Copy, Clone, Debug)]
pub struct GeometryPolicy {
    /// Bound the magnitude of every point used to define the path.
    pub max_extent: i64,
    /// Negative winding is allowed. A zero signed contour area is rejected when enabled.
    pub reject_zero_area: bool,
    /// Reject paths whose consecutive commands leave all control points at their start.
    pub reject_stationary: bool,
    pub max_contours: usize,
}

impl Default for GeometryPolicy {
    fn default() -> Self {
        Self {
            max_extent: i64::from(crate::authoring::COORDINATE_LIMIT),
            reject_zero_area: false,
            reject_stationary: false,
            max_contours: 65_536,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContourMetrics {
    pub hull: Bounds,
    pub endpoints: Bounds,
    /// Exact Green's theorem integral reported as 60 times signed area.
    pub area60: i128,
    pub commands: u64,
    pub points: u64,
    pub control_length_l1: u64,
    pub stationary_commands: u64,
    pub signature: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GeometryMetrics {
    pub hull: Option<Bounds>,
    pub endpoints: Option<Bounds>,
    pub area60: i128,
    pub commands: u64,
    pub points: u64,
    pub control_length_l1: u64,
    pub contours: Vec<ContourMetrics>,
    /// Stable digest for display and indexing. Equality compares actual path data.
    pub signature: u64,
}

pub fn measure(contours: &[Contour], policy: GeometryPolicy) -> Result<GeometryMetrics> {
    if contours.len() > policy.max_contours {
        return Err(Fault::new(Code::Budget, "geometry contour limit reached"));
    }
    if policy.max_extent < 0 {
        return Err(Fault::new(Code::Input, "geometry extent must be nonnegative"));
    }
    let mut metrics = GeometryMetrics {
        contours: Vec::with_capacity(contours.len()),
        ..GeometryMetrics::default()
    };
    let mut signature = Signature::new();
    for (index, contour) in contours.iter().enumerate() {
        let local = inspect_contour(contour)
            .and_then(|local| {
                policy.check(&local)?;
                Ok(local)
            })
            .map_err(|mut fault| {
                fault.detail = format!("contour {}: {}", index + 1, fault.detail);
                fault
            })?;
        fold_bounds(&mut metrics.hull, local.hull);
        fold_bounds(&mut metrics.endpoints, local.endpoints);
        metrics.area60 += local.area60;
        metrics.commands += local.commands;
        metrics.points += local.points;
        metrics.control_length_l1 = metrics.control_length_l1.checked_add(local.control_length_l1)
            .ok_or_else(|| Fault::new(Code::Budget, "geometry length exceeds counter"))?;
        signature.write(&local.signature.to_le_bytes());
        metrics.contours.push(local);
    }
    metrics.signature = signature.0;
    Ok(metrics)
}

fn fold_bounds(existing: &mut Option<Bounds>, next: Bounds) {
    if let Some(existing) = existing {
        existing.union(next);
    } else {
        *existing = Some(next);
    }
}

impl GeometryPolicy {
    fn check(self, contour: &ContourMetrics) -> Result<()> {
        if contour.hull.extent() > self.max_extent {
            return Err(Fault::new(Code::Coordinate, "control hull exceeds geometry extent"));
        }
        if self.reject_zero_area && contour.area60 == 0 {
            return Err(Fault::new(Code::Shape, "zero signed contour area"));
        }
        if self.reject_stationary && contour.stationary_commands > 0 {
            return Err(Fault::new(Code::Shape, "stationary drawing command"));
        }
        Ok(())
    }
}

fn inspect_contour(contour: &Contour) -> Result<ContourMetrics> {
    contour.validate()?;
    let mut metrics = ContourMetrics {
        hull: Bounds::point(contour.start),
        endpoints: Bounds::point(contour.start),
        area60: 0,
        commands: contour.command_count(),
        points: contour.point_count(),
        control_length_l1: 0,
        stationary_commands: 0,
        signature: 0,
    };
    let mut signature = Signature::new();
    signature.op(b'M', &[contour.start]);
    let mut current = contour.start;
    for &command in &contour.segments {
        match command {
            Segment::Line(end) => {
                accumulate(&mut metrics, &[current, end])?;
                signature.op(b'L', &[end]);
            }
            Segment::Quadratic { control, end } => {
                accumulate(&mut metrics, &[current, control, end])?;
                signature.op(b'Q', &[control, end]);
            }
            Segment::Cubic { first, second, end } => {
                accumulate(&mut metrics, &[current, first, second, end])?;
                signature.op(b'C', &[first, second, end]);
            }
        }
        current = command.end();
        metrics.endpoints.include(current);
    }
    close(&mut metrics, current, contour.start)?;
    signature.op(b'Z', &[]);
    metrics.signature = signature.0;
    Ok(metrics)
}

fn length_l1(a: Point, b: Point) -> u64 {
    (i64::from(a.x) - i64::from(b.x)).unsigned_abs()
        + (i64::from(a.y) - i64::from(b.y)).unsigned_abs()
}

fn accumulate(metrics: &mut ContourMetrics, path: &[Point]) -> Result<()> {
    for &point in &path[1..] {
        metrics.hull.include(point);
    }
    if path.iter().all(|point| *point == path[0]) {
        metrics.stationary_commands += 1;
    }
    let length = path.windows(2).map(|pair| length_l1(pair[0], pair[1])).sum::<u64>();
    add_length(metrics, length)?;
    metrics.area60 += bezier_area60(path);
    Ok(())
}

fn add_length(metrics: &mut ContourMetrics, amount: u64) -> Result<()> {
    metrics.control_length_l1 = metrics.control_length_l1.checked_add(amount)
        .ok_or_else(|| Fault::new(Code::Budget, "control length exceeds counter"))?;
    Ok(())
}

fn close(metrics: &mut ContourMetrics, from: Point, to: Point) -> Result<()> {
    add_length(metrics, length_l1(from, to))?;
    metrics.area60 += bezier_area60(&[from, to]);
    Ok(())
}

fn bezier_area60(points: &[Point]) -> i128 {
    let x = coefficients(points.iter().map(|point| i128::from(point.x)));
    let y = coefficients(points.iter().map(|point| i128::from(point.y)));
    let degree = points.len() - 1;
    let mut area = 0;
    // Integrate (x dy - y dx)/2 in the power basis. The multiplier clears
    // every denominator for paths up to cubic without floating point.
    for i in 0..=degree {
        for j in 1..=degree {
            area += (x[i] * y[j] - y[i] * x[j]) * j as i128 * (30 * 2 / (i + j)) as i128;
        }
    }
    area / 2
}

fn coefficients<I: Iterator<Item = i128>>(mut values: I) -> [i128; 4] {
    let a = values.next().unwrap_or(0);
    let b = values.next().unwrap_or(0);
    match (values.next(), values.next()) {
        (None, _) => [a, b - a, 0, 0],
        (Some(c), None) => [a, 2 * (b - a), a - 2 * b + c, 0],
        (Some(c), Some(d)) => [a, 3 * (b - a), 3 * (a - 2 * b + c), -a + 3 * b - 3 * c + d],
    }
}

struct Signature(u64);

impl Signature {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn op(&mut self, op: u8, points: &[Point]) {
        self.write(&[op]);
        for point in points {
            self.write(&point.x.to_le_bytes());
            self.write(&point.y.to_le_bytes());
        }
    }
}
