use super::path::{path_element, FillRule, LimitedText};
use crate::resolve::Expansion;
use crate::validate::{measure, Bounds, GeometryMetrics, GeometryPolicy};
use crate::wire::{Code, Fault, Result};

#[derive(Debug, Clone, Copy)]
pub struct GlyphOptions {
    pub padding: u32,
    pub max_bytes: usize,
    pub fill: FillRule,
    pub geometry: GeometryPolicy,
}

impl Default for GlyphOptions {
    fn default() -> Self {
        Self {
            padding: 8,
            max_bytes: 8 * 1024 * 1024,
            fill: FillRule::Nonzero,
            geometry: GeometryPolicy::default(),
        }
    }
}

/// Coordinates of the conservative control hull in SVG's y-down frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl Viewport {
    pub fn from_hull(hull: Option<Bounds>, units_per_em: u16, padding: u32) -> Result<Self> {
        let pad = i64::from(padding);
        if pad > 1_000_000_000 || !(16..=16_384).contains(&units_per_em) {
            return Err(Fault::new(Code::Input, "preview padding or design units exceed allowed range"));
        }
        Ok(match hull {
            Some(bounds) => Self {
                x: i64::from(bounds.min.x) - pad,
                y: -i64::from(bounds.max.y) - pad,
                width: (bounds.width() + 2 * pad).max(1),
                height: (bounds.height() + 2 * pad).max(1),
            },
            None => Self {
                x: -pad,
                y: -i64::from(units_per_em) - pad,
                width: i64::from(units_per_em) + 2 * pad,
                height: i64::from(units_per_em) + 2 * pad,
            },
        })
    }
}

#[derive(Clone, Debug)]
pub struct GlyphPreview {
    pub svg: String,
    pub viewport: Viewport,
    pub geometry: GeometryMetrics,
}

pub fn render_glyph(expansion: &Expansion, options: GlyphOptions) -> Result<GlyphPreview> {
    let geometry = measure(&expansion.contours, options.geometry)?;
    let viewport = Viewport::from_hull(geometry.hull, expansion.units_per_em, options.padding)?;
    let mut output = LimitedText::new(options.max_bytes);
    let Viewport { x, y, width, height } = viewport;
    let id = expansion.id;
    let units = expansion.units_per_em;
    output.write(format_args!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{x} {y} {width} {height}\" data-glyph=\"{id}\" data-units=\"{units}\">\n"
    ))?;
    if expansion.contours.is_empty() {
        output.write(format_args!("<g data-status=\"empty\"/>\n"))?;
    } else {
        output.write(format_args!("<g transform=\"scale(1 -1)\">\n"))?;
        path_element(&mut output, &expansion.contours, options.fill)?;
        output.write(format_args!("</g>\n"))?;
    }
    output.write(format_args!("</svg>\n"))?;
    Ok(GlyphPreview { svg: output.take(), viewport, geometry })
}
