//! Deterministic SVG artifacts for individual and multiple synthetic glyphs.
mod path;
mod sheet;
mod svg;

pub use path::{path_data, FillRule};
pub use sheet::{render_sheet, CellReport, Sheet, SheetOptions};
pub use svg::{render_glyph, GlyphOptions, GlyphPreview, Viewport};
