use super::DecodeLimits;
use crate::authoring::{Component, Contour, Glyph, Point, Segment};
use crate::wire::{Code, Cursor, Fault, RecordKind, Result};

pub(super) fn parse(
    bytes: &[u8],
    base: u64,
    kind: RecordKind,
    half_translations: bool,
    limits: DecodeLimits,
) -> Result<Glyph> {
    let mut reader = Cursor::new(bytes, base);
    if reader.byte()? != (0xa0 | kind as u8) {
        return Err(Fault::new(Code::Kind, "record marker disagrees with directory kind").at(base));
    }
    let glyph = match kind {
        RecordKind::Empty => Glyph::Empty,
        RecordKind::Outline => outline(&mut reader, limits)?,
        RecordKind::Compound => compound(&mut reader, half_translations, limits)?,
    };
    reader.finish()?;
    Ok(glyph)
}

fn count(
    reader: &mut Cursor<'_>,
    maximum: u64,
    minimum_field_bytes: usize,
    field: &str,
) -> Result<usize> {
    let offset = reader.position();
    let count = u64::from(reader.unsigned()?);
    if count == 0 {
        return Err(Fault::new(Code::Shape, format!("{field} must be positive")).at(offset));
    }
    if count > maximum {
        return Err(Fault::new(Code::Budget, format!("{field} exceeds record limit")).at(offset));
    }
    if count > (reader.remaining() / minimum_field_bytes) as u64 {
        return Err(Fault::new(Code::Truncated, format!("insufficient bytes for {field}"))
            .at(reader.position().saturating_add(reader.remaining() as u64)));
    }
    Ok(count as usize)
}

fn outline(reader: &mut Cursor<'_>, limits: DecodeLimits) -> Result<Glyph> {
    let contours = count(reader, limits.commands_per_record / 3, 8, "contour count")?;
    let mut shape = Vec::with_capacity(contours);
    let mut remaining = limits.commands_per_record;
    for _ in 0..contours {
        let offset = reader.position();
        if remaining < 3 {
            return Err(Fault::new(Code::Budget, "record command limit reached").at(offset));
        }
        let segments = count(reader, remaining - 2, 3, "segment count")?;
        remaining -= segments as u64 + 2;
        expect(reader, b'M')?;
        let mut previous = Point::ORIGIN;
        let start = delta(reader, &mut previous)?;
        let mut commands = Vec::with_capacity(segments);
        for _ in 0..segments {
            let opcode_offset = reader.position();
            let command = match reader.byte()? {
                b'L' => Segment::Line(delta(reader, &mut previous)?),
                b'Q' => Segment::Quadratic {
                    control: delta(reader, &mut previous)?,
                    end: delta(reader, &mut previous)?,
                },
                b'C' => Segment::Cubic {
                    first: delta(reader, &mut previous)?,
                    second: delta(reader, &mut previous)?,
                    end: delta(reader, &mut previous)?,
                },
                _ => return Err(Fault::new(Code::Shape, "expected L, Q or C").at(opcode_offset)),
            };
            commands.push(command);
        }
        expect(reader, b'Z')?;
        shape.push(Contour { start, segments: commands });
    }
    Ok(Glyph::Outline(shape))
}

fn expect(reader: &mut Cursor<'_>, expected: u8) -> Result<()> {
    let position = reader.position();
    if reader.byte()? != expected {
        return Err(Fault::new(Code::Shape, format!("expected {}", expected as char)).at(position));
    }
    Ok(())
}

fn delta(reader: &mut Cursor<'_>, previous: &mut Point) -> Result<Point> {
    let offset = reader.position();
    let x = i64::from(previous.x) + i64::from(reader.signed()?);
    let y = i64::from(previous.y) + i64::from(reader.signed()?);
    let point = Point::checked(x, y).map_err(|fault| fault.at(offset))?;
    *previous = point;
    Ok(point)
}

fn compound(
    reader: &mut Cursor<'_>,
    half_translations: bool,
    limits: DecodeLimits,
) -> Result<Glyph> {
    let parts = count(reader, limits.parts_per_record, 5, "component count")?;
    let mut references = Vec::with_capacity(parts);
    for _ in 0..parts {
        let offset = reader.position();
        let target = reader.unsigned()?;
        let scale_x = reader.signed()?;
        let scale_y = reader.signed()?;
        let translation_x = reader.signed()?;
        let translation_y = reader.signed()?;
        // Baseline records store integer design units. Flagged records store
        // signed counts of half design units (twice the displacement).
        let component = if half_translations {
            Component::with_half_translation(
                target,
                scale_x,
                scale_y,
                translation_x,
                translation_y,
            )
        } else {
            Component {
                target,
                scale_x,
                scale_y,
                translation: Point::new(translation_x, translation_y),
                translation_half: Point::ORIGIN,
            }
        };
        component.validate().map_err(|fault| fault.at(offset))?;
        references.push(component);
    }
    Ok(Glyph::Compound(references))
}
