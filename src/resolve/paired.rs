//! Expansion against a primary package with a same-units fallback package.
//!
//! A composite reference is served from the primary package whenever the ID is in
//! its directory, including when that record is malformed: primary faults are
//! reported instead of falling back. The fallback package is consulted only for
//! IDs that are absent from the primary directory. Both packages draw from one
//! read meter and one expansion budget, so a single request cannot do twice the
//! work of a single-package expansion.

use super::transform_contour;
use crate::authoring::{Component, Contour, Glyph};
use crate::decode::{Package, PayloadMeter};
use crate::wire::{Code, Fault, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};

/// Maximum nesting depth, shared with the single-package resolver.
const MAX_DEPTH: u32 = 128;

/// Which physical package supplied a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum NodeOrigin {
    /// The primary package, the only one consulted for IDs it advertises.
    Primary = 0,
    /// The fallback package, used solely for IDs absent from the primary directory.
    Fallback = 1,
}

impl NodeOrigin {
    pub fn label(self) -> u8 {
        self as u8
    }
}

/// One node of a resolution route with the package it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteNode {
    pub id: u32,
    pub origin: NodeOrigin,
}

/// The paired counterpart of [`super::Expansion`]. Geometry is identical to a
/// single-package expansion whenever the fallback is never consulted.
#[derive(Debug, PartialEq, Eq)]
pub struct PairedExpansion {
    pub id: u32,
    pub units_per_em: u16,
    pub contours: Vec<Contour>,
    /// Every visited glyph, keyed by ID, tagged with the package that supplied it.
    pub origins: BTreeMap<u32, NodeOrigin>,
}

impl PairedExpansion {
    /// Distinct visited IDs in numeric order.
    pub fn dependencies(&self) -> BTreeSet<u32> {
        self.origins.keys().copied().collect()
    }
}

#[derive(Debug)]
pub struct PairedEvaluation {
    pub outcome: Result<PairedExpansion>,
    pub work: super::Work,
}

/// Error returned before any expansion when the two packages disagree on units.
pub fn check_units<P: Read + Seek, F: Read + Seek>(
    primary: &Package<P>,
    fallback: &Package<F>,
) -> Result<()> {
    if primary.index().header.units_per_em != fallback.index().header.units_per_em {
        return Err(Fault::new(
            Code::Input,
            "fallback package must use the same design units as the primary package",
        ));
    }
    Ok(())
}

/// Expand `id` against the primary package, consulting `fallback` only for IDs
/// absent from the primary directory. Call [`check_units`] first.
pub fn evaluate_paired<P: Read + Seek, F: Read + Seek>(
    primary: &mut Package<P>,
    fallback: &mut Package<F>,
    id: u32,
    limits: super::ResolveLimits,
) -> PairedEvaluation {
    let units_per_em = primary.index().header.units_per_em;
    let root_origin = if primary.index().find(id).is_some() {
        NodeOrigin::Primary
    } else {
        NodeOrigin::Fallback
    };
    let mut resolver = PairedResolver {
        primary,
        fallback,
        limits,
        meter: PayloadMeter::new(limits.payload_bytes),
        work: super::Work::default(),
        route: Vec::new(),
        transforms: Vec::new(),
        origins: BTreeMap::new(),
        contours: Vec::new(),
        result_id: id,
        units_per_em,
    };
    let result = resolver.visit(RouteNode { id, origin: root_origin });
    resolver.work.finish_reading(resolver.meter.receipt());
    PairedEvaluation {
        outcome: result.map(|()| PairedExpansion {
            id,
            units_per_em: resolver.units_per_em,
            contours: resolver.contours,
            origins: resolver.origins,
        }),
        work: resolver.work,
    }
}

/// Convenience wrapper returning only the expansion outcome.
pub fn expand_paired<P: Read + Seek, F: Read + Seek>(
    primary: &mut Package<P>,
    fallback: &mut Package<F>,
    id: u32,
    limits: super::ResolveLimits,
) -> Result<PairedExpansion> {
    evaluate_paired(primary, fallback, id, limits).outcome
}

struct PairedResolver<'a, P, F> {
    primary: &'a mut Package<P>,
    fallback: &'a mut Package<F>,
    limits: super::ResolveLimits,
    meter: PayloadMeter,
    work: super::Work,
    route: Vec<RouteNode>,
    transforms: Vec<Component>,
    origins: BTreeMap<u32, NodeOrigin>,
    contours: Vec<Contour>,
    result_id: u32,
    units_per_em: u16,
}

impl<P: Read + Seek, F: Read + Seek> PairedResolver<'_, P, F> {
    fn route_ids(&self) -> Vec<u32> {
        self.route.iter().map(|node| node.id).collect()
    }

    fn route_labels(&self) -> Vec<u8> {
        self.route.iter().map(|node| node.origin.label()).collect()
    }

    fn fault(&self, node: RouteNode, code: Code, detail: &str) -> Fault {
        let mut ids = self.route_ids();
        let mut labels = self.route_labels();
        ids.push(node.id);
        labels.push(node.origin.label());
        Fault::new(code, detail).glyph(node.id).route_sources(&ids, &labels)
    }

    /// Choose the serving package for `id`. An advertised primary record always
    /// wins, even when it later fails validation.
    fn origin_for(&self, id: u32) -> NodeOrigin {
        if self.primary.index().find(id).is_some() {
            NodeOrigin::Primary
        } else {
            NodeOrigin::Fallback
        }
    }

    fn load(&mut self, node: RouteNode) -> Result<Glyph> {
        let RouteNode { id, origin } = node;
        let loaded = match origin {
            NodeOrigin::Primary => self.primary.load(id, &mut self.meter),
            NodeOrigin::Fallback => self.fallback.load(id, &mut self.meter),
        };
        loaded.map_err(|mut fault| {
            let mut ids = self.route_ids();
            let mut labels = self.route_labels();
            ids.push(id);
            labels.push(origin.label());
            fault.path = ids;
            fault.path_origins = labels;
            fault
        })
    }

    fn visit(&mut self, node: RouteNode) -> Result<()> {
        // Cycles are tracked over (package, id): the same numeric ID served by the
        // other package is a different physical node, while a loop that closes across
        // either package is rejected.
        if self.route.contains(&node) {
            return Err(self.fault(node, Code::Cycle, "component cycle across package set"));
        }
        let depth = self.route.len() as u32 + 1;
        if depth > self.limits.depth.min(MAX_DEPTH) {
            return Err(self.fault(node, Code::Budget, "expansion depth limit reached"));
        }
        if self.work.nodes == self.limits.visits {
            return Err(self.fault(node, Code::Budget, "expansion visit limit reached"));
        }
        self.work.nodes += 1;
        self.work.deepest = self.work.deepest.max(depth);
        let glyph = self.load(node)?;
        self.origins.insert(node.id, node.origin);
        self.route.push(node);
        let result = match glyph {
            Glyph::Empty => Ok(()),
            Glyph::Outline(contours) => self.place(contours),
            Glyph::Compound(parts) => self.compound(parts),
        };
        self.route.pop();
        result
    }

    fn compound(&mut self, parts: Vec<Component>) -> Result<()> {
        for part in parts {
            self.transforms.push(part);
            let target = RouteNode {
                id: part.target,
                // The parent's package does not matter: lookup always prefers primary.
                origin: self.origin_for(part.target),
            };
            let placed = self.visit(target);
            self.transforms.pop();
            placed?;
        }
        Ok(())
    }

    fn place(&mut self, contours: Vec<Contour>) -> Result<()> {
        let node = self.route.last().copied().unwrap_or(RouteNode {
            id: self.result_id,
            origin: NodeOrigin::Primary,
        });
        for contour in contours {
            self.charge(&contour).map_err(|fault| self.attach(fault, node))?;
            let transformed = transform_contour(contour, &self.transforms)
                .map_err(|fault| self.attach(fault, node))?;
            self.contours.push(transformed);
        }
        Ok(())
    }

    fn attach(&self, mut fault: Fault, node: RouteNode) -> Fault {
        let mut ids = self.route_ids();
        let mut labels = self.route_labels();
        if ids.last() != Some(&node.id) {
            ids.push(node.id);
            labels.push(node.origin.label());
        }
        fault.path = ids;
        fault.path_origins = labels;
        fault.glyph = Some(node.id);
        fault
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
