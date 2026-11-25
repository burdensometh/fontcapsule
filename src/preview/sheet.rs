use super::path::{path_element, FillRule, LimitedText};
use crate::decode::Package;
use crate::resolve::{evaluate, Expansion, ResolveLimits, Work};
use crate::validate::{measure, plan_selection, Bounds, Disposition, GeometryPolicy, Selection};
use crate::wire::{Code, Fault, Result};
use std::fmt;
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug)]
pub struct SheetOptions {
    pub columns: u32,
    pub cell_size: u32,
    pub gutter: u32,
    pub inset: u32,
    pub max_cells: usize,
    pub max_bytes: usize,
    pub total_commands: u64,
    pub total_payload_bytes: u64,
    pub total_visits: u64,
    pub fill: FillRule,
    pub resolve: ResolveLimits,
    pub geometry: GeometryPolicy,
}

impl Default for SheetOptions {
    fn default() -> Self {
        Self {
            columns: 4,
            cell_size: 100,
            gutter: 6,
            inset: 6,
            max_cells: 1024,
            max_bytes: 8 * 1024 * 1024,
            total_commands: 1_000_000,
            total_payload_bytes: 32 * 1024 * 1024,
            total_visits: 250_000,
            fill: FillRule::Nonzero,
            resolve: ResolveLimits::default(),
            geometry: GeometryPolicy::default(),
        }
    }
}

#[derive(Debug)]
pub struct CellReport {
    pub id: u32,
    pub x: u64,
    pub y: u64,
    pub status: Disposition,
    pub hull: Option<Bounds>,
    pub work: Work,
    pub fault: Option<Fault>,
}

#[derive(Debug)]
pub struct Sheet {
    pub width: u64,
    pub height: u64,
    pub svg: String,
    pub cells: Vec<CellReport>,
}

struct Grid {
    width: u64,
    height: u64,
    columns: usize,
    cell: u64,
    stride: u64,
    inset: u64,
}

impl Grid {
    fn new(cells: usize, options: SheetOptions) -> Result<Self> {
        if options.columns == 0 || options.columns > 128 || options.cell_size == 0
            || options.cell_size > 4096 || options.gutter > 4096
            || options.inset.saturating_mul(2) >= options.cell_size
        {
            return Err(Fault::new(Code::Input, "invalid sheet grid dimensions"));
        }
        let columns = (options.columns as usize).min(cells.max(1));
        let rows = cells.div_ceil(columns).max(1);
        let gutter = u64::from(options.gutter);
        let cell = u64::from(options.cell_size);
        let stride = cell + gutter;
        let dimension = |count: usize| {
            (count as u64).checked_mul(stride).and_then(|size| size.checked_sub(gutter))
                .ok_or_else(|| Fault::new(Code::Budget, "sheet grid exceeds addressable dimensions"))
        };
        Ok(Self {
            width: dimension(columns)?,
            height: dimension(rows)?,
            columns,
            cell,
            stride,
            inset: u64::from(options.inset),
        })
    }

    fn position(&self, index: usize) -> (u64, u64) {
        (
            (index % self.columns) as u64 * self.stride,
            (index / self.columns) as u64 * self.stride,
        )
    }

    fn fit(&self, hull: Bounds) -> Placement {
        let available = i128::from(self.cell - self.inset * 2);
        let width = i128::from(hull.width());
        let height = i128::from(hull.height());
        let divisor = width.max(height).max(1);
        // Floor the scale coefficient so the conservative hull always fits. Using
        // ten decimal places also keeps a nonzero factor at the largest coordinates.
        let scale = available * SCALE / divisor;
        let scale = scale.max(1);
        let center = i128::from(self.cell) * SCALE / 2;
        let middle_x = i128::from(i64::from(hull.min.x) + i64::from(hull.max.x));
        let middle_y = i128::from(i64::from(hull.min.y) + i64::from(hull.max.y));
        Placement {
            x: Decimal(center - middle_x * scale / 2),
            y: Decimal(center + middle_y * scale / 2),
            scale: Decimal(scale),
        }
    }
}

const SCALE: i128 = 10_000_000_000;
struct Decimal(i128);

impl fmt::Display for Decimal {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let negative = self.0 < 0;
        let magnitude = self.0.abs();
        if negative {
            write!(output, "-")?;
        }
        let integer = magnitude / SCALE;
        let mut fraction = magnitude % SCALE;
        if fraction == 0 {
            return write!(output, "{integer}");
        }
        let mut width = 10;
        while fraction % 10 == 0 {
            width -= 1;
            fraction /= 10;
        }
        write!(output, "{integer}.{fraction:0width$}")
    }
}

struct Placement {
    x: Decimal,
    y: Decimal,
    scale: Decimal,
}

#[derive(Default)]
struct Allowance {
    commands: u64,
    bytes: u64,
    visits: u64,
}

impl Allowance {
    fn apply(&self, options: SheetOptions) -> ResolveLimits {
        ResolveLimits {
            commands: options.resolve.commands.min(options.total_commands - self.commands),
            payload_bytes: options.resolve.payload_bytes.min(options.total_payload_bytes - self.bytes),
            visits: options.resolve.visits.min(options.total_visits - self.visits),
            ..options.resolve
        }
    }

    fn bill(&mut self, work: Work) {
        self.commands += work.commands;
        self.bytes += work.payload_bytes;
        self.visits += work.nodes;
    }
}

pub fn render_sheet<R: Read + Seek>(
    package: &mut Package<R>,
    selection: &Selection,
    options: SheetOptions,
) -> Result<Sheet> {
    let plan = plan_selection(package.index(), selection, options.max_cells)?;
    let grid = Grid::new(plan.ids.len(), options)?;
    let mut output = LimitedText::new(options.max_bytes);
    let mut cells = Vec::with_capacity(plan.ids.len());
    let mut allowance = Allowance::default();
    let width = grid.width;
    let height = grid.height;
    output.write(format_args!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n"
    ))?;
    for (number, id) in plan.ids.into_iter().enumerate() {
        let (x, y) = grid.position(number);
        let (work, result) = if package.index().find(id).is_some() {
            let evaluation = evaluate(package, id, allowance.apply(options));
            (evaluation.work, evaluation.outcome)
        } else {
            (
                Work::default(),
                Err(Fault::new(Code::Missing, "glyph is not in the directory").glyph(id)),
            )
        };
        allowance.bill(work);
        let position = CellPosition { id, x, y, work };
        let content = cell_content(result, options.geometry);
        cells.push(write_cell(&mut output, &grid, position, content, options.fill)?);
    }
    output.write(format_args!("</svg>\n"))?;
    Ok(Sheet { width, height, svg: output.take(), cells })
}

struct CellPosition {
    id: u32,
    x: u64,
    y: u64,
    work: Work,
}

struct CellContent {
    status: Disposition,
    hull: Option<Bounds>,
    expansion: Option<Expansion>,
    fault: Option<Fault>,
}

fn cell_content(result: Result<Expansion>, policy: GeometryPolicy) -> CellContent {
    let geometry = result.and_then(|expansion| {
        let geometry = measure(&expansion.contours, policy).map_err(|fault| fault.glyph(expansion.id))?;
        Ok((expansion, geometry.hull))
    });
    match geometry {
        Ok((expansion, hull)) => CellContent {
            status: if hull.is_some() { Disposition::Healthy } else { Disposition::Empty },
            hull,
            expansion: Some(expansion),
            fault: None,
        },
        Err(fault) => CellContent {
            status: match fault.code {
                Code::Missing if fault.path.len() < 2 => Disposition::Absent,
                Code::Budget => Disposition::Limited,
                _ => Disposition::Invalid,
            },
            hull: None,
            expansion: None,
            fault: Some(fault),
        },
    }
}

fn write_cell(
    output: &mut LimitedText,
    grid: &Grid,
    position: CellPosition,
    content: CellContent,
    fill: FillRule,
) -> Result<CellReport> {
    let CellPosition { id, x, y, work } = position;
    let status = content.status.label();
    let cell = grid.cell;
    output.write(format_args!(
        "<g id=\"g{id}\" data-status=\"{status}\" transform=\"translate({x} {y})\">\n"
    ))?;
    let boundary = match content.status {
        Disposition::Healthy | Disposition::Empty => "#a2aab3",
        Disposition::Limited => "#a96910",
        Disposition::Absent | Disposition::Invalid => "#a93832",
    };
    output.write(format_args!(
        "<rect x=\"0.5\" y=\"0.5\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"{boundary}\"/>\n",
        cell - 1, cell - 1
    ))?;
    if let (Some(expansion), Some(hull)) = (content.expansion, content.hull) {
        let transform = grid.fit(hull);
        output.write(format_args!(
            "<g transform=\"translate({} {}) scale({} -{})\">\n",
            transform.x, transform.y, transform.scale, transform.scale
        ))?;
        path_element(output, &expansion.contours, fill)?;
        output.write(format_args!("</g>\n"))?;
    }
    if let Some(fault) = &content.fault {
        output.write(format_args!("<desc>{}</desc>\n", fault.code.label()))?;
    }
    output.write(format_args!("</g>\n"))?;
    Ok(CellReport { id, x, y, status: content.status, hull: content.hull, work, fault: content.fault })
}
