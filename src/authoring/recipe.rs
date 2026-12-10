use super::{
    format_half_count, parse_half_count, Component, Contour, Glyph, PackageSpec, Point, Segment,
};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Read;

#[derive(Clone, Copy, Debug)]
pub struct RecipeLimits {
    pub bytes: usize,
    pub line_bytes: usize,
    pub glyphs: usize,
    pub commands: usize,
    pub components: usize,
}

impl Default for RecipeLimits {
    fn default() -> Self {
        Self {
            bytes: 8 * 1024 * 1024,
            line_bytes: 512,
            glyphs: 65_536,
            commands: 500_000,
            components: 200_000,
        }
    }
}

enum Body {
    Outline {
        closed: Vec<Contour>,
        ongoing: Option<Contour>,
    },
    Compound(Vec<Component>),
}

struct RecipeReader {
    limits: RecipeLimits,
    units: Option<u16>,
    ids: BTreeSet<u32>,
    entries: Vec<(u32, Glyph)>,
    active: Option<(u32, Body)>,
    commands: usize,
    components: usize,
}

impl RecipeReader {
    fn new(limits: RecipeLimits) -> Self {
        Self {
            limits,
            units: None,
            ids: BTreeSet::new(),
            entries: Vec::new(),
            active: None,
            commands: 0,
            components: 0,
        }
    }

    fn starting(&mut self, args: &mut Words<'_>, kind: &str) -> Result<()> {
        if self.units.is_none() || self.active.is_some() {
            return Err(Fault::new(Code::Input, "glyph requires units and a closed previous glyph"));
        }
        let id = args.number::<u32>("glyph ID")?;
        args.end()?;
        if id == 0 || self.ids.contains(&id) {
            return Err(Fault::new(Code::Input, "glyph IDs must be unique and nonzero").glyph(id));
        }
        if self.ids.len() == self.limits.glyphs {
            return Err(Fault::new(Code::Budget, "recipe glyph limit reached").glyph(id));
        }
        self.ids.insert(id);
        match kind {
            "empty" => self.entries.push((id, Glyph::Empty)),
            "outline" => self.active = Some((id, Body::Outline {
                closed: Vec::new(),
                ongoing: None,
            })),
            "compound" => self.active = Some((id, Body::Compound(Vec::new()))),
            _ => return Err(Fault::new(Code::Input, "unknown glyph kind")),
        }
        Ok(())
    }

    fn end_glyph(&mut self, args: &mut Words<'_>) -> Result<()> {
        args.end()?;
        let (id, body) = self.active.take()
            .ok_or_else(|| Fault::new(Code::Input, "end outside a glyph"))?;
        let glyph = match body {
            Body::Outline { closed, ongoing: None } => Glyph::Outline(closed),
            Body::Outline { ongoing: Some(_), .. } => {
                return Err(Fault::new(Code::Shape, "contour needs Z before end").glyph(id));
            }
            Body::Compound(parts) => Glyph::Compound(parts),
        };
        glyph.validate_local().map_err(|fault| fault.glyph(id))?;
        self.entries.push((id, glyph));
        Ok(())
    }

    fn contour_word(&mut self, op: &str, args: &mut Words<'_>) -> Result<()> {
        let Some((id, Body::Outline { closed, ongoing })) = self.active.as_mut() else {
            return Err(Fault::new(Code::Input, "drawing command outside outline"));
        };
        if self.commands == self.limits.commands {
            return Err(Fault::new(Code::Budget, "recipe command limit reached").glyph(*id));
        }
        self.commands += 1;
        match op {
            "M" => {
                if ongoing.is_some() {
                    return Err(Fault::new(Code::Shape, "close the previous contour before M"));
                }
                let start = args.point()?;
                args.end()?;
                *ongoing = Some(Contour { start, segments: Vec::new() });
            }
            "Z" => {
                args.end()?;
                let contour = ongoing.take()
                    .ok_or_else(|| Fault::new(Code::Shape, "Z needs a contour"))?;
                contour.validate()?;
                closed.push(contour);
            }
            _ => {
                let contour = ongoing.as_mut()
                    .ok_or_else(|| Fault::new(Code::Shape, "M needs to precede drawing commands"))?;
                let segment = match op {
                    "L" => Segment::Line(args.point()?),
                    "Q" => Segment::Quadratic { control: args.point()?, end: args.point()? },
                    "C" => Segment::Cubic {
                        first: args.point()?,
                        second: args.point()?,
                        end: args.point()?,
                    },
                    _ => return Err(Fault::new(Code::Input, "unknown drawing command")),
                };
                args.end()?;
                contour.segments.push(segment);
            }
        }
        Ok(())
    }

    fn component(&mut self, args: &mut Words<'_>) -> Result<()> {
        let Some((_, Body::Compound(parts))) = self.active.as_mut() else {
            return Err(Fault::new(Code::Input, "part outside a compound"));
        };
        if self.components == self.limits.components {
            return Err(Fault::new(Code::Budget, "recipe component limit reached"));
        }
        let target = args.number("target ID")?;
        let scale_x = args.number("x scale")?;
        let scale_y = args.number("y scale")?;
        let translation_x = args.half("x translation")?;
        let translation_y = args.half("y translation")?;
        let part = Component::with_half_translation(
            target,
            scale_x,
            scale_y,
            translation_x,
            translation_y,
        );
        args.end()?;
        part.validate()?;
        self.components += 1;
        parts.push(part);
        Ok(())
    }

    fn line(&mut self, text: &str) -> Result<()> {
        let text = text.split_once('#').map_or(text, |(before, _)| before);
        let mut args = Words(text.split_ascii_whitespace());
        match args.0.next() {
            None => Ok(()),
            Some("units") => {
                if self.units.is_some() {
                    return Err(Fault::new(Code::Input, "units may only be declared once"));
                }
                let units = args.number("units per em")?;
                args.end()?;
                if !(16..=16_384).contains(&units) {
                    return Err(Fault::new(Code::Input, "units must be in 16..=16384"));
                }
                self.units = Some(units);
                Ok(())
            }
            Some(op @ ("empty" | "outline" | "compound")) => self.starting(&mut args, op),
            Some(op @ ("M" | "L" | "Q" | "C" | "Z")) => self.contour_word(op, &mut args),
            Some("part") => self.component(&mut args),
            Some("end") => self.end_glyph(&mut args),
            Some(_) => Err(Fault::new(Code::Input, "unknown recipe command")),
        }
    }

    fn complete(self) -> Result<PackageSpec> {
        if let Some((id, _)) = self.active {
            return Err(Fault::new(Code::Truncated, "recipe ended before end").glyph(id));
        }
        let units = self.units.ok_or_else(|| Fault::new(Code::Input, "recipe needs units"))?;
        Ok(PackageSpec::new(units, self.entries))
    }
}

struct Words<'a>(std::str::SplitAsciiWhitespace<'a>);

impl Words<'_> {
    fn number<T: std::str::FromStr>(&mut self, field: &str) -> Result<T> {
        self.0.next().and_then(|word| word.parse().ok())
            .ok_or_else(|| Fault::new(Code::Input, format!("expected numeric {field}")))
    }

    fn point(&mut self) -> Result<Point> {
        Point::checked(self.number("x")?, self.number("y")?)
    }

    /// Parse a component translation word at half-design-unit resolution and
    /// return the signed count of half units.
    fn half(&mut self, field: &str) -> Result<i32> {
        let word = self.0.next().ok_or_else(|| Fault::new(Code::Input, format!("expected numeric {field}")))?;
        parse_half_count(word).map_err(|mut fault| {
            fault.detail = format!("{field}: {}", fault.detail);
            fault
        })
    }

    fn end(&mut self) -> Result<()> {
        if self.0.next().is_some() {
            return Err(Fault::new(Code::Input, "unexpected recipe argument"));
        }
        Ok(())
    }
}

pub fn read_recipe(input: impl Read, limits: RecipeLimits) -> Result<PackageSpec> {
    let mut bytes = Vec::new();
    input.take((limits.bytes as u64).saturating_add(1)).read_to_end(&mut bytes)
        .map_err(|error| Fault::io("read recipe", error))?;
    if bytes.len() > limits.bytes {
        return Err(Fault::new(Code::Budget, "recipe byte limit exceeded"));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| Fault::new(Code::Input, "recipe requires UTF-8").at(error.valid_up_to() as u64))?;
    let mut reader = RecipeReader::new(limits);
    let mut offset = 0;
    for (line_index, line) in text.split_inclusive('\n').enumerate() {
        let content = line.trim_end_matches(['\r', '\n']);
        if content.len() > limits.line_bytes {
            return Err(Fault::new(Code::Budget, "recipe line length exceeded").at(offset));
        }
        reader.line(content).map_err(|mut fault| {
            fault.position = Some(offset);
            fault.detail = format!("line {}: {}", line_index + 1, fault.detail);
            fault
        })?;
        offset += line.len() as u64;
    }
    reader.complete()
}

/// Canonical plain-text representation, ordered by numeric ID.
pub fn write_recipe(spec: &PackageSpec, max_bytes: usize) -> Result<String> {
    if !(16..=16_384).contains(&spec.units_per_em) {
        return Err(Fault::new(Code::Input, "units must be in 16..=16384"));
    }
    let mut entries = spec.entries.iter().collect::<Vec<_>>();
    entries.sort_unstable_by_key(|entry| entry.0);
    let mut output = RecipeWriter { text: String::new(), max_bytes };
    output.line(format_args!("units {}\n", spec.units_per_em))?;
    let mut last = 0;
    for &(id, ref glyph) in entries {
        if id <= last {
            return Err(Fault::new(Code::Input, "glyph IDs must be unique and nonzero").glyph(id));
        }
        last = id;
        glyph.validate_local().map_err(|fault| fault.glyph(id))?;
        output.line(format_args!("{} {id}\n", glyph.kind().label()))?;
        match glyph {
            Glyph::Empty => continue,
            Glyph::Outline(contours) => {
                for contour in contours {
                    output.contour(contour)?;
                }
            }
            Glyph::Compound(parts) => {
                for part in parts {
                    let translation = part.translation_twice();
                    output.line(format_args!(
                        "part {} {} {} {} {}\n",
                        part.target,
                        part.scale_x,
                        part.scale_y,
                        format_half_count(translation.x),
                        format_half_count(translation.y)
                    ))?;
                }
            }
        }
        output.line(format_args!("end\n"))?;
    }
    Ok(output.text)
}

struct RecipeWriter {
    text: String,
    max_bytes: usize,
}

impl RecipeWriter {
    fn line(&mut self, line: std::fmt::Arguments<'_>) -> Result<()> {
        self.write_fmt(line).map_err(|_| Fault::new(Code::Budget, "recipe output exceeds byte limit"))
    }

    fn contour(&mut self, contour: &Contour) -> Result<()> {
        self.line(format_args!("M {} {}\n", contour.start.x, contour.start.y))?;
        for &segment in &contour.segments {
            match segment {
                Segment::Line(end) => self.line(format_args!("L {} {}\n", end.x, end.y))?,
                Segment::Quadratic { control, end } => {
                    self.line(format_args!("Q {} {} {} {}\n", control.x, control.y, end.x, end.y))?;
                }
                Segment::Cubic { first, second, end } => self.line(format_args!(
                    "C {} {} {} {} {} {}\n", first.x, first.y, second.x, second.y, end.x, end.y
                ))?,
            }
        }
        self.line(format_args!("Z\n"))
    }
}

impl std::fmt::Write for RecipeWriter {
    fn write_str(&mut self, piece: &str) -> std::fmt::Result {
        if piece.len() > self.max_bytes - self.text.len() {
            return Err(std::fmt::Error);
        }
        self.text.push_str(piece);
        Ok(())
    }
}
