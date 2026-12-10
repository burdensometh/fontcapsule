use super::transform_contour;
use crate::authoring::{Component, Contour, Glyph};
use crate::decode::{Package, PayloadMeter, ReadReceipt};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeSet;
use std::io::{Read, Seek};

const MAX_DEPTH: u32 = 128;

#[derive(Debug, Clone, Copy)]
pub struct ResolveLimits {
    /// Includes the root. The effective depth is capped at 128.
    pub depth: u32,
    /// Counts each occurrence of a glyph, including empty and repeated components.
    pub visits: u64,
    /// Includes Move and Close.
    pub commands: u64,
    /// Counts each coordinate point transformed at each component level.
    pub transform_points: u64,
    pub payload_bytes: u64,
}

impl Default for ResolveLimits {
    fn default() -> Self {
        Self {
            depth: 48,
            visits: 65_536,
            commands: 200_000,
            transform_points: 2_000_000,
            payload_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Work {
    pub nodes: u64,
    pub contours: u64,
    pub commands: u64,
    pub points: u64,
    pub transformed_points: u64,
    pub deepest: u32,
    pub payload_bytes: u64,
    pub payload_reads: u64,
}

impl Work {
    fn finish_reading(&mut self, receipt: ReadReceipt) {
        self.payload_bytes = receipt.payload_bytes;
        self.payload_reads = receipt.payload_reads;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Expansion {
    pub id: u32,
    pub units_per_em: u16,
    pub contours: Vec<Contour>,
    pub dependencies: BTreeSet<u32>,
    /// Provenance of each entry in `contours`, in the same order.
    pub placements: Vec<Placement>,
}

/// Provenance of one expanded contour: the source outline and the ordered
/// component instances that placed it into root coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// Glyph whose local outline contributed the contour.
    pub source: u32,
    /// 1-based contour index within the source glyph.
    pub contour: usize,
    /// Component instances applied, outermost first.
    pub steps: Vec<ComponentStep>,
    /// The contour as stored in the source glyph, before any transform.
    pub original: Contour,
}

/// One component instance within a placement chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentStep {
    /// 1-based position within the parent's component list, which
    /// distinguishes repeated uses of one child glyph.
    pub position: usize,
    pub component: Component,
}

#[derive(Debug)]
pub struct Evaluation {
    pub outcome: Result<Expansion>,
    pub work: Work,
}

pub fn expand<R: Read + Seek>(
    package: &mut Package<R>,
    id: u32,
    limits: ResolveLimits,
) -> Result<Expansion> {
    evaluate(package, id, limits).outcome
}

pub fn evaluate<R: Read + Seek>(
    package: &mut Package<R>,
    id: u32,
    limits: ResolveLimits,
) -> Evaluation {
    let units_per_em = package.index().header.units_per_em;
    let mut resolver = Resolver {
        package,
        limits,
        meter: PayloadMeter::new(limits.payload_bytes),
        work: Work::default(),
        route: Vec::new(),
        transforms: Vec::new(),
        positions: Vec::new(),
        result: Expansion {
            id,
            units_per_em,
            contours: Vec::new(),
            dependencies: BTreeSet::new(),
            placements: Vec::new(),
        },
    };
    let result = resolver.visit(id);
    resolver.work.finish_reading(resolver.meter.receipt());
    Evaluation {
        outcome: result.map(|()| resolver.result),
        work: resolver.work,
    }
}

struct Resolver<'a, R> {
    package: &'a mut Package<R>,
    limits: ResolveLimits,
    meter: PayloadMeter,
    work: Work,
    route: Vec<u32>,
    transforms: Vec<Component>,
    /// 1-based component positions, parallel to `transforms`.
    positions: Vec<usize>,
    result: Expansion,
}

impl<R: Read + Seek> Resolver<'_, R> {
    fn fault(&self, id: u32, code: Code, detail: &str) -> Fault {
        let mut path = self.route.clone();
        path.push(id);
        Fault::new(code, detail).glyph(id).route(&path)
    }

    fn visit(&mut self, id: u32) -> Result<()> {
        if self.route.contains(&id) {
            return Err(self.fault(id, Code::Cycle, "component cycle"));
        }
        let depth = self.route.len() as u32 + 1;
        if depth > self.limits.depth.min(MAX_DEPTH) {
            return Err(self.fault(id, Code::Budget, "expansion depth limit reached"));
        }
        if self.work.nodes == self.limits.visits {
            return Err(self.fault(id, Code::Budget, "expansion visit limit reached"));
        }
        self.work.nodes += 1;
        self.work.deepest = self.work.deepest.max(depth);
        let glyph = self.package.load(id, &mut self.meter).map_err(|mut fault| {
            fault.path = self.route.clone();
            fault.path.push(id);
            fault
        })?;
        self.result.dependencies.insert(id);
        self.route.push(id);
        let result = match glyph {
            Glyph::Empty => Ok(()),
            Glyph::Outline(contours) => self.place(contours),
            Glyph::Compound(parts) => self.compound(parts),
        };
        self.route.pop();
        result
    }

    fn compound(&mut self, parts: Vec<Component>) -> Result<()> {
        for (index, part) in parts.into_iter().enumerate() {
            self.transforms.push(part);
            self.positions.push(index + 1);
            let placed = self.visit(part.target);
            self.transforms.pop();
            self.positions.pop();
            placed?;
        }
        Ok(())
    }

    fn place(&mut self, contours: Vec<Contour>) -> Result<()> {
        let id = self.route.last().copied().unwrap_or(self.result.id);
        for (index, contour) in contours.into_iter().enumerate() {
            self.charge(&contour).map_err(|fault| fault.glyph(id).route(&self.route))?;
            let transformed = transform_contour(contour.clone(), &self.transforms)
                .map_err(|fault| fault.glyph(id).route(&self.route))?;
            let steps = self.positions.iter().copied().zip(self.transforms.iter().copied())
                .map(|(position, component)| ComponentStep { position, component })
                .collect();
            self.result.placements.push(Placement {
                source: id,
                contour: index + 1,
                steps,
                original: contour,
            });
            self.result.contours.push(transformed);
        }
        Ok(())
    }

    fn charge(&mut self, contour: &Contour) -> Result<()> {
        let commands = contour.command_count();
        let points = contour.point_count();
        let transformed = points.checked_mul(self.transforms.len() as u64)
            .ok_or_else(|| Fault::new(Code::Budget, "transform count exceeds addressable budget"))?;
        if commands > self.limits.commands - self.work.commands {
            return Err(Fault::new(Code::Budget, "expansion command limit reached"));
        }
        if transformed > self.limits.transform_points - self.work.transformed_points {
            return Err(Fault::new(Code::Budget, "expansion transform limit reached"));
        }
        self.work.contours += 1;
        self.work.commands += commands;
        self.work.points += points;
        self.work.transformed_points += transformed;
        Ok(())
    }
}
