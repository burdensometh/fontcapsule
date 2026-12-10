use super::{
    encode_package, Component, EncodeLimits, Glyph, PackageSpec, Point,
};
use crate::decode::{DecodeLimits, Package, PayloadMeter};
use crate::validate::{compare, Change, CompareLimits, GeometryMode};
use crate::wire::{Code, Fault, Result};
use std::io::{Cursor, Read, Seek};

#[derive(Debug, Clone, Copy)]
pub struct UnitLimits {
    pub input_bytes: u64,
    pub encode: EncodeLimits,
    pub compare: CompareLimits,
}

impl Default for UnitLimits {
    fn default() -> Self {
        Self {
            input_bytes: 32 * 1024 * 1024,
            encode: EncodeLimits::default(),
            compare: CompareLimits::default(),
        }
    }
}

#[derive(Debug)]
pub struct UnitConversion {
    pub previous_units: u16,
    pub target_units: u16,
    pub records: usize,
    pub converted_points: u64,
    pub copied_bytes: u64,
    pub comparison_commands: u64,
    pub bytes: Vec<u8>,
}

/// Change design units only when coordinates, transforms and the full resolved meaning
/// survive exactly. In particular, legal local integers can still create intermediate
/// component rounding drift, which is ruled out by an independent readback comparison.
pub fn convert_units<R: Read + Seek>(
    input: &mut Package<R>,
    target: u16,
    limits: UnitLimits,
) -> Result<UnitConversion> {
    if !(16..=16_384).contains(&target) {
        return Err(Fault::new(Code::Input, "target units must be in 16..=16384"));
    }
    let previous = input.index().header.units_per_em;
    let mut scale = Factor {
        source: i64::from(previous),
        target: i64::from(target),
        points: 0,
    };
    let mut meter = PayloadMeter::new(limits.input_bytes);
    let entries = copy(input, &mut scale, &mut meter, limits.encode)?;
    let records = entries.len();
    let bytes = encode_package(&PackageSpec::new(target, entries), limits.encode)?;
    let comparison_commands = confirm_conversion(input, &bytes, limits)?;
    Ok(UnitConversion {
        previous_units: previous,
        target_units: target,
        records,
        converted_points: scale.points,
        copied_bytes: meter.receipt().payload_bytes,
        comparison_commands,
        bytes,
    })
}

struct Factor {
    source: i64,
    target: i64,
    points: u64,
}

impl Factor {
    fn coordinate(&self, coordinate: i32) -> Result<i64> {
        let value = i64::from(coordinate) * self.target;
        if value % self.source != 0 {
            return Err(Fault::new(
                Code::Coordinate,
                format!("coordinate {coordinate} is fractional in target units"),
            ));
        }
        Ok(value / self.source)
    }

    /// Scale a half-design-unit translation count. The factor is the same unit
    /// ratio as for ordinary coordinates because the half-unit multiplier cancels.
    fn half_count(&self, twice: i32) -> Result<i32> {
        let value = i64::from(twice) * self.target;
        if value % self.source != 0 {
            return Err(Fault::new(
                Code::Coordinate,
                format!("half-unit translation {twice} is fractional in target units"),
            ));
        }
        i32::try_from(value / self.source).map_err(|_| {
            Fault::new(Code::Coordinate, "converted translation exceeds the integer range")
        })
    }

    fn point(&mut self, point: Point) -> Result<Point> {
        let x = self.coordinate(point.x)?;
        let y = self.coordinate(point.y)?;
        let new = Point::checked(x, y)?;
        self.points += 1;
        Ok(new)
    }

    fn glyph(&mut self, mut glyph: Glyph) -> Result<Glyph> {
        match &mut glyph {
            Glyph::Empty => {}
            Glyph::Outline(contours) => {
                for contour in contours {
                    contour.start = self.point(contour.start)?;
                    for segment in &mut contour.segments {
                        *segment = segment.map_points(|point| self.point(point))?;
                    }
                }
            }
            Glyph::Compound(parts) => {
                for part in parts {
                    let twice = part.translation_twice();
                    let twice_x = self.half_count(twice.x)?;
                    let twice_y = self.half_count(twice.y)?;
                    *part = Component::with_half_translation(
                        part.target,
                        part.scale_x,
                        part.scale_y,
                        twice_x,
                        twice_y,
                    );
                }
            }
        };
        Ok(glyph)
    }
}

fn copy<R: Read + Seek>(
    input: &mut Package<R>,
    scale: &mut Factor,
    meter: &mut PayloadMeter,
    limits: EncodeLimits,
) -> Result<Vec<(u32, Glyph)>> {
    if input.index().entries().len() > limits.records {
        return Err(Fault::new(Code::Budget, "converted package record limit reached"));
    }
    let ids = input.index().ids().collect::<Vec<_>>();
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let glyph = input.load(id, meter)?;
        let converted = scale.glyph(glyph).map_err(|fault| fault.glyph(id))?;
        entries.push((id, converted));
    }
    Ok(entries)
}

fn confirm_conversion<R: Read + Seek>(
    input: &mut Package<R>,
    bytes: &[u8],
    limits: UnitLimits,
) -> Result<u64> {
    let mut rendered = Package::open(
        Cursor::new(bytes),
        DecodeLimits {
            package_bytes: limits.encode.package_bytes as u64,
            records: limits.encode.records.min(u32::MAX as usize) as u32,
            record_bytes: limits.encode.record_bytes,
            commands_per_record: limits.encode.commands_per_record as u64,
            parts_per_record: limits.encode.parts_per_record as u64,
        },
    )?;
    let report = compare(
        input,
        &mut rendered,
        None,
        GeometryMode::EmNormalized,
        limits.compare,
    )?;
    let commands = report.commands;
    for (id, change) in report.changes {
        match change {
            Change::Equal => continue,
            Change::Changed(difference) => {
                return Err(Fault::new(
                    Code::Coordinate,
                    format!("unit conversion changes expanded geometry at {difference}"),
                ).glyph(id));
            }
            Change::Unavailable { left, right } => {
                let fault = left.or(right)
                    .unwrap_or_else(|| Fault::new(Code::Missing, "conversion readback unavailable").glyph(id));
                return Err(fault);
            }
            Change::Added | Change::Removed => {
                return Err(Fault::new(Code::Shape, "unit conversion changed the glyph set").glyph(id));
            }
        }
    }
    Ok(commands)
}
