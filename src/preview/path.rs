use crate::authoring::{Contour, Point, Segment};
use crate::wire::{Code, Fault, Result};
use std::fmt::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillRule {
    #[default]
    Nonzero,
    EvenOdd,
}

impl FillRule {
    pub(crate) fn attribute(self) -> &'static str {
        match self {
            Self::Nonzero => "nonzero",
            Self::EvenOdd => "evenodd",
        }
    }
}

pub(crate) struct LimitedText {
    text: String,
    remaining: usize,
}

impl LimitedText {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self { text: String::new(), remaining: max_bytes }
    }

    pub(crate) fn write(&mut self, args: fmt::Arguments<'_>) -> Result<()> {
        self.write_fmt(args).map_err(|_| Fault::new(Code::Budget, "SVG output byte limit reached"))
    }

    pub(crate) fn take(self) -> String {
        self.text
    }
}

impl Write for LimitedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.len() > self.remaining {
            return Err(fmt::Error);
        }
        self.text.push_str(text);
        self.remaining -= text.len();
        Ok(())
    }
}

/// Coordinates retain their original y-up meaning. A consuming viewport handles the
/// y-axis inversion for document coordinates.
pub fn path_data(contours: &[Contour], maximum: usize) -> Result<String> {
    let mut output = LimitedText::new(maximum);
    for contour in contours {
        contour.validate()?;
    }
    write_path(&mut output, contours)?;
    Ok(output.take())
}

pub(crate) fn write_path(output: &mut LimitedText, contours: &[Contour]) -> Result<()> {
    for (index, contour) in contours.iter().enumerate() {
        if index > 0 {
            output.write(format_args!(" "))?;
        }
        point(output, b'M', contour.start)?;
        for &segment in &contour.segments {
            match segment {
                Segment::Line(end) => point(output, b'L', end)?,
                Segment::Quadratic { control, end } => {
                    point(output, b'Q', control)?;
                    continuation(output, end)?;
                }
                Segment::Cubic { first, second, end } => {
                    point(output, b'C', first)?;
                    continuation(output, second)?;
                    continuation(output, end)?;
                }
            }
        }
        output.write(format_args!(" Z"))?;
    }
    Ok(())
}

fn point(output: &mut LimitedText, opcode: u8, point: Point) -> Result<()> {
    let opcode = opcode as char;
    let Point { x, y } = point;
    if opcode == 'M' {
        output.write(format_args!("{opcode}{x} {y}"))
    } else {
        output.write(format_args!(" {opcode}{x} {y}"))
    }
}

fn continuation(output: &mut LimitedText, point: Point) -> Result<()> {
    output.write(format_args!(" {} {}", point.x, point.y))
}

pub(crate) fn path_element(
    output: &mut LimitedText,
    contours: &[Contour],
    fill_rule: FillRule,
) -> Result<()> {
    output.write(format_args!("<path fill-rule=\"{}\" d=\"", fill_rule.attribute()))?;
    write_path(output, contours)?;
    output.write(format_args!("\"/>\n"))
}
