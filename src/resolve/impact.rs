use super::{dependencies, DependencyLimits};
use crate::decode::Package;
use crate::wire::{Code, Fault, Result};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy)]
pub struct ImpactLimits {
    pub graph: DependencyLimits,
    pub witnesses: usize,
    pub witness_nodes: usize,
}

impl Default for ImpactLimits {
    fn default() -> Self {
        Self {
            graph: DependencyLimits::default(),
            witnesses: 65_536,
            witness_nodes: 500_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactPath {
    pub owner: u32,
    /// A shortest path from this owner to the target in the published reference graph.
    pub path: Vec<u32>,
}

#[derive(Debug)]
pub struct ImpactReport {
    pub target: u32,
    pub target_present: bool,
    pub direct_owners: Vec<u32>,
    pub witnesses: Vec<ImpactPath>,
    /// An unreadable record may hide dependencies. It must not be classified as unrelated.
    pub unresolved: BTreeMap<u32, Fault>,
    pub inspected_edges: usize,
    pub inspected_bytes: u64,
}

impl ImpactReport {
    pub fn complete(&self) -> bool {
        self.unresolved.is_empty()
    }
}

/// Find known users of a glyph before replacing an outline. Traversal is independent
/// of shape expansion and visits cycles safely. Unknown or unreadable nodes are
/// returned as explicit limitations alongside paths proven from healthy records.
pub fn impact<R: Read + Seek>(
    package: &mut Package<R>,
    target: u32,
    limits: ImpactLimits,
) -> Result<ImpactReport> {
    if target == 0 {
        return Err(Fault::new(Code::Input, "impact target must be nonzero"));
    }
    if package.index().entries().len() > limits.graph.nodes {
        return Err(Fault::new(Code::Budget, "impact directory exceeds node limit"));
    }
    let target_present = package.index().find(target).is_some();
    let advertised = package.index().ids().collect::<Vec<_>>();
    let graph = dependencies(package, &advertised, limits.graph)?;
    let mut reverse = BTreeMap::<u32, BTreeSet<u32>>::new();
    for edge in &graph.edges {
        reverse.entry(edge.child).or_default().insert(edge.parent);
    }
    let direct_owners = reverse.get(&target).into_iter().flatten().copied().collect();
    let next = discover(&reverse, target, limits.witnesses)?;
    let witnesses = collect_witnesses(&next, target, limits.witness_nodes)?;
    Ok(ImpactReport {
        target,
        target_present,
        direct_owners,
        witnesses,
        unresolved: graph.faults,
        inspected_edges: graph.edges.len(),
        inspected_bytes: graph.read.payload_bytes,
    })
}

fn discover(
    reverse: &BTreeMap<u32, BTreeSet<u32>>,
    target: u32,
    maximum: usize,
) -> Result<BTreeMap<u32, u32>> {
    let mut successors = BTreeMap::new();
    let mut queue = VecDeque::from([target]);
    while let Some(child) = queue.pop_front() {
        for &parent in reverse.get(&child).into_iter().flatten() {
            if parent == target || successors.contains_key(&parent) {
                continue;
            }
            if successors.len() >= maximum {
                return Err(Fault::new(Code::Budget, "impact witness limit reached").glyph(parent));
            }
            successors.insert(parent, child);
            queue.push_back(parent);
        }
    }
    Ok(successors)
}

fn collect_witnesses(
    successors: &BTreeMap<u32, u32>,
    target: u32,
    maximum: usize,
) -> Result<Vec<ImpactPath>> {
    let mut witnesses = Vec::with_capacity(successors.len());
    let mut remaining = maximum;
    for &owner in successors.keys() {
        let mut path = Vec::new();
        let mut cursor = owner;
        loop {
            if remaining == 0 {
                return Err(Fault::new(Code::Budget, "impact witness node limit reached").glyph(owner));
            }
            path.push(cursor);
            remaining -= 1;
            if cursor == target {
                break;
            }
            // The BFS tree points strictly towards the target.
            cursor = successors[&cursor];
        }
        witnesses.push(ImpactPath { owner, path });
    }
    Ok(witnesses)
}
