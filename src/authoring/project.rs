use super::{encode_package, EncodeLimits, PackageSpec};
use crate::decode::{Package, PayloadMeter, ReadReceipt};
use crate::resolve::{dependencies, DependencyLimits};
use crate::wire::{Fault, Result};
use std::collections::BTreeSet;
use std::io::{Read, Seek};

#[derive(Default, Debug, Clone, Copy)]
pub struct ExtractLimits {
    pub graph: DependencyLimits,
    pub encode: EncodeLimits,
}

#[derive(Debug)]
pub struct Extraction {
    pub roots: Vec<u32>,
    pub members: BTreeSet<u32>,
    pub spec: PackageSpec,
    pub bytes: Vec<u8>,
    pub discovery_reads: ReadReceipt,
    pub export_reads: ReadReceipt,
}

/// Copy closed dependencies as encoded records and preserve numeric IDs.
pub fn extract<R: Read + Seek>(
    package: &mut Package<R>,
    roots: &[u32],
    limits: ExtractLimits,
) -> Result<Extraction> {
    let graph = dependencies(package, roots, limits.graph)?;
    if let Some(fault) = graph.faults.values().next() {
        return Err(fault.clone());
    }
    graph.order()?;
    let mut meter = PayloadMeter::new(limits.graph.payload_bytes - graph.read.payload_bytes);
    let mut entries = Vec::with_capacity(graph.reachable.len());
    for &id in &graph.reachable {
        entries.push((id, package.load(id, &mut meter).map_err(|fault| {
            with_context(fault, "while copying verified member")
        })?));
    }
    let spec = PackageSpec::new(package.index().header.units_per_em, entries);
    let bytes = encode_package(&spec, limits.encode)?;
    Ok(Extraction {
        roots: graph.roots,
        members: graph.reachable,
        spec,
        bytes,
        discovery_reads: graph.read,
        export_reads: meter.receipt(),
    })
}

fn with_context(mut fault: Fault, context: &str) -> Fault {
    fault.detail = format!("{context}: {}", fault.detail);
    fault
}
