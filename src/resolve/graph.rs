use crate::authoring::Glyph;
use crate::decode::{Package, PayloadMeter, ReadReceipt};
use crate::wire::{Code, Fault, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy)]
pub struct DependencyLimits {
    pub nodes: usize,
    pub edges: usize,
    pub payload_bytes: u64,
}

impl Default for DependencyLimits {
    fn default() -> Self {
        Self { nodes: 65_536, edges: 200_000, payload_bytes: 16 * 1024 * 1024 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub parent: u32,
    pub position: usize,
    pub child: u32,
}

#[derive(Debug)]
pub struct DependencyGraph {
    pub roots: Vec<u32>,
    pub reachable: BTreeSet<u32>,
    pub edges: Vec<Edge>,
    pub faults: BTreeMap<u32, Fault>,
    pub read: ReadReceipt,
}

/// Inventory each unique node. Cycles are reported separately from malformed records.
pub fn dependencies<R: Read + Seek>(
    package: &mut Package<R>,
    roots: &[u32],
    limits: DependencyLimits,
) -> Result<DependencyGraph> {
    let roots = roots.iter().copied().collect::<BTreeSet<_>>();
    if roots.len() > limits.nodes {
        return Err(Fault::new(Code::Budget, "dependency node limit reached"));
    }
    let mut reachable = roots.clone();
    let mut pending = roots.clone();
    let mut edges = Vec::new();
    let mut faults = BTreeMap::new();
    let mut meter = PayloadMeter::new(limits.payload_bytes);
    while let Some(id) = pending.pop_first() {
        match package.load(id, &mut meter) {
            Ok(Glyph::Compound(parts)) => {
                if parts.len() > limits.edges - edges.len() {
                    return Err(Fault::new(Code::Budget, "dependency edge limit reached").glyph(id));
                }
                for (position, part) in parts.into_iter().enumerate() {
                    if reachable.insert(part.target) {
                        if reachable.len() > limits.nodes {
                            return Err(Fault::new(Code::Budget, "dependency node limit reached").glyph(part.target));
                        }
                        pending.insert(part.target);
                    }
                    edges.push(Edge { parent: id, position, child: part.target });
                }
            }
            Ok(_) => {}
            Err(fault) => {
                faults.insert(id, fault);
            }
        }
    }
    Ok(DependencyGraph {
        roots: roots.into_iter().collect(),
        reachable,
        edges,
        faults,
        read: meter.receipt(),
    })
}

impl DependencyGraph {
    /// Return a child-first order, or a witness closed walk when a cycle is present.
    pub fn order(&self) -> Result<Vec<u32>> {
        let mut children = BTreeMap::<u32, Vec<u32>>::new();
        for edge in &self.edges {
            children.entry(edge.parent).or_default().push(edge.child);
        }
        let mut finished = BTreeSet::new();
        let mut visiting = BTreeSet::new();
        let mut sorted = Vec::with_capacity(self.reachable.len());
        let mut stack = Vec::<(u32, usize)>::new();
        for &id in &self.reachable {
            if finished.contains(&id) {
                continue;
            }
            visiting.insert(id);
            stack.push((id, 0));
            while let Some((parent, next)) = stack.last_mut() {
                let child = children.get(parent).and_then(|list| list.get(*next)).copied();
                if let Some(child) = child {
                    *next += 1;
                    if finished.contains(&child) {
                        continue;
                    }
                    if !visiting.insert(child) {
                        let mut route = stack.iter().map(|(id, _)| *id).collect::<Vec<_>>();
                        route.push(child);
                        return Err(Fault::new(Code::Cycle, "component cycle in dependency graph")
                            .glyph(child).route(&route));
                    }
                    stack.push((child, 0));
                } else {
                    let parent = *parent;
                    visiting.remove(&parent);
                    finished.insert(parent);
                    sorted.push(parent);
                    stack.pop();
                }
            }
        }
        Ok(sorted)
    }
}
