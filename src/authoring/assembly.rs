use super::{encode_package, EncodeLimits, Glyph, PackageSpec};
use crate::decode::{DecodeLimits, Package, PayloadMeter};
use crate::validate::{audit, AuditLimits, Selection};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuplicatePolicy {
    #[default]
    Reject,
    ReuseIdentical,
}

#[derive(Debug, Clone, Copy)]
pub struct AssemblyLimits {
    pub contributors: usize,
    pub definitions: usize,
    pub source_bytes: u64,
    pub encode: EncodeLimits,
    pub audit: AuditLimits,
}

impl Default for AssemblyLimits {
    fn default() -> Self {
        Self {
            contributors: 32,
            definitions: 100_000,
            source_bytes: 32 * 1024 * 1024,
            encode: EncodeLimits::default(),
            audit: AuditLimits::default(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Origin {
    pub id: u32,
    /// One-based ordinal of the first source that supplied this glyph.
    pub primary: usize,
    /// Other package ordinals with the same local record definition.
    pub equivalent: Vec<usize>,
}

#[derive(Debug)]
pub struct Assembly {
    pub origins: Vec<Origin>,
    pub units_per_em: u16,
    pub bytes: Vec<u8>,
    pub source_bytes: u64,
}

struct Definition {
    primary: usize,
    equivalent: Vec<usize>,
    glyph: Glyph,
}

/// Assemble sources under a common synthetic ID namespace. Validate the complete result
/// after collection so that complementary packages may refer to each other's records.
pub fn assemble<R: Read + Seek>(
    input: &mut [Package<R>],
    policy: DuplicatePolicy,
    limits: AssemblyLimits,
) -> Result<Assembly> {
    let first = input.first()
        .ok_or_else(|| Fault::new(Code::Input, "assembly needs at least one source package"))?;
    if input.len() > limits.contributors {
        return Err(Fault::new(Code::Budget, "assembly contributor limit reached"));
    }
    let units_per_em = first.index().header.units_per_em;
    let mut recipes = BTreeMap::<u32, Definition>::new();
    let mut meter = PayloadMeter::new(limits.source_bytes);
    let mut count = 0;
    for (index, package) in input.iter_mut().enumerate() {
        let ordinal = index + 1;
        if package.index().header.units_per_em != units_per_em {
            return Err(Fault::new(
                Code::Input,
                format!("source {ordinal} uses different design units"),
            ));
        }
        let incoming = package.index().entries().len();
        if incoming > limits.definitions - count {
            return Err(Fault::new(Code::Budget, "assembly definition limit reached"));
        }
        count += incoming;
        let ids = package.index().ids().collect::<Vec<_>>();
        for id in ids {
            let glyph = package.load(id, &mut meter).map_err(|mut fault| {
                fault.detail = format!("source {ordinal}: {}", fault.detail);
                fault
            })?;
            register(&mut recipes, id, glyph, ordinal, policy)?;
        }
    }
    let mut origins = Vec::with_capacity(recipes.len());
    let mut entries = Vec::with_capacity(recipes.len());
    for (id, definition) in recipes {
        entries.push((id, definition.glyph));
        origins.push(Origin {
            id,
            primary: definition.primary,
            equivalent: definition.equivalent,
        });
    }
    let bytes = encode_package(&PackageSpec::new(units_per_em, entries), limits.encode)?;
    validate_assembly(&bytes, limits)?;
    Ok(Assembly { origins, units_per_em, bytes, source_bytes: meter.receipt().payload_bytes })
}

fn register(
    registry: &mut BTreeMap<u32, Definition>,
    id: u32,
    glyph: Glyph,
    ordinal: usize,
    policy: DuplicatePolicy,
) -> Result<()> {
    match registry.entry(id) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(Definition { primary: ordinal, equivalent: Vec::new(), glyph });
        }
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            let earlier = entry.get_mut();
            if policy == DuplicatePolicy::ReuseIdentical && earlier.glyph == glyph {
                earlier.equivalent.push(ordinal);
            } else {
                return Err(Fault::new(
                    Code::Input,
                    format!("duplicate glyph from sources {} and {ordinal}", earlier.primary),
                ).glyph(id));
            }
        }
    }
    Ok(())
}

fn validate_assembly(bytes: &[u8], limits: AssemblyLimits) -> Result<()> {
    let mut archive = Package::open(
        Cursor::new(bytes),
        DecodeLimits {
            package_bytes: limits.encode.package_bytes as u64,
            records: limits.encode.records.min(u32::MAX as usize) as u32,
            record_bytes: limits.encode.record_bytes,
            commands_per_record: limits.encode.commands_per_record as u64,
            parts_per_record: limits.encode.parts_per_record as u64,
        },
    )?;
    let report = audit(&mut archive, &Selection::All, limits.audit)?;
    if let Some(failed) = report.reports.into_iter().find(|report| !report.usable()) {
        let mut fault = failed.fault.unwrap_or_else(|| Fault::new(Code::Shape, "assembled glyph rejected"));
        fault.detail = format!("assembled root {}: {}", failed.id, fault.detail);
        return Err(fault);
    }
    Ok(())
}
