//! Namespace-preserving assembly of independently numbered source packages.
//!
//! Unlike [`super::assemble`], which merges everything into one shared ID
//! namespace and rejects or deduplicates equal IDs, this merge keeps every source
//! package's numbering as its own binding space. Each source glyph receives a fresh
//! dense global ID in source order / original ID order, and every compound part is
//! rebound to the global ID of the same original target *within its own source*.
//! The source-to-original mapping is persisted as a provenance tail so the result can
//! be reopened and queried by `(source, original ID)`.
//!
//! The mapping and bytes are deterministic: the same named sources in the same
//! order always produce the same bytes and mapping. Any reference whose original
//! target is not bound inside its source, or any record that cannot be read and
//! verified, aborts the assembly before the artifact is published.

use super::{encode_package, EncodeLimits, Glyph, PackageSpec};
use crate::decode::{DecodeLimits, Package, PayloadMeter};
use crate::provenance::{
    append_to_package, Provenance, ProvenanceLimits, RecordOrigin, SourceProvenance,
};
use crate::validate::{audit, AuditLimits, Selection};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeSet;
use std::io::{Cursor, Read, Seek};

/// Bounds for a namespace-preserving merge.
#[derive(Debug, Clone, Copy)]
pub struct MergeLimits {
    /// Maximum number of named source packages.
    pub contributors: usize,
    /// Maximum total number of source records collected.
    pub definitions: usize,
    /// Maximum total source payload bytes read while collecting records.
    pub source_bytes: u64,
    /// Limits for the persisted provenance section.
    pub provenance: ProvenanceLimits,
    /// Encoding limits for the assembled FCP1 package.
    pub encode: EncodeLimits,
    /// Audit limits applied to the exact published artifact.
    pub audit: AuditLimits,
    /// Limits for the source-referrer scan.
    pub referrers: ReferrerLimits,
}

impl Default for MergeLimits {
    fn default() -> Self {
        Self {
            contributors: 32,
            definitions: 100_000,
            source_bytes: 32 * 1024 * 1024,
            provenance: ProvenanceLimits::default(),
            encode: EncodeLimits::default(),
            audit: AuditLimits::default(),
            referrers: ReferrerLimits::default(),
        }
    }
}

/// Bounds for scanning the merged graph for referrers of one source glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferrerLimits {
    /// Maximum directory records scanned.
    pub records: usize,
    /// Maximum compound part edges inspected.
    pub edges: usize,
    /// Maximum payload bytes read.
    pub payload_bytes: u64,
}

impl Default for ReferrerLimits {
    fn default() -> Self {
        Self { records: 65_536, edges: 200_000, payload_bytes: 16 * 1024 * 1024 }
    }
}

/// A source package together with the stable name used as its provenance key.
pub struct NamedSource<'a, R> {
    pub name: String,
    pub package: &'a mut Package<R>,
}

/// Summary of one source in a [`MergeAssembly`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSummary {
    pub ordinal: usize,
    pub name: String,
    pub records: usize,
    pub units_per_em: u16,
}

/// The fully prepared, validated and provenance-tagged merge artifact.
#[derive(Debug)]
pub struct MergeAssembly {
    /// Complete FCP1 bytes including the provenance section and footer.
    pub bytes: Vec<u8>,
    /// Persisted source-to-global binding map (equal to the one stored in `bytes`).
    pub provenance: Provenance,
    pub units_per_em: u16,
    pub sources: Vec<SourceSummary>,
    pub records: usize,
    /// Source payload bytes charged while collecting the input records.
    pub source_bytes: u64,
}

/// Assemble named sources into one namespace-preserving package.
///
/// Sources are processed in slice order; global IDs are assigned densely from 1 in
/// `(source ordinal, original ID ascending)` order.
pub fn merge_sources<R: Read + Seek>(
    sources: &mut [NamedSource<'_, R>],
    limits: MergeLimits,
) -> Result<MergeAssembly> {
    if sources.is_empty() {
        return Err(Fault::new(Code::Input, "namespace merge needs at least two source packages"));
    }
    if sources.len() < 2 {
        return Err(Fault::new(
            Code::Input,
            "namespace merge combines at least two complete source packages",
        ));
    }
    if sources.len() > limits.contributors {
        return Err(Fault::new(Code::Budget, "merge contributor limit reached"));
    }
    let mut names = BTreeSet::new();
    for source in sources.iter() {
        if source.name.is_empty() {
            return Err(Fault::new(Code::Input, "every merge source needs a nonempty name"));
        }
        if source.name.len() > limits.provenance.name_bytes {
            return Err(Fault::new(Code::Budget, "source name exceeds provenance name limit"));
        }
        if source.name.chars().any(|ch| ch.is_control()) {
            return Err(Fault::new(Code::Input, "source names must not contain control characters"));
        }
        if !names.insert(source.name.clone()) {
            return Err(Fault::new(
                Code::Input,
                format!("duplicate source name {}; source names must be unique", source.name),
            ));
        }
    }

    let units_per_em = sources[0].package.index().header.units_per_em;
    let mut meter = PayloadMeter::new(limits.source_bytes);
    let mut entries: Vec<(u32, Glyph)> = Vec::new();
    let mut provenance_sources = Vec::with_capacity(sources.len());
    let mut summaries = Vec::with_capacity(sources.len());
    let mut collected = 0usize;
    let mut next_global = 0u32;

    for (index, source) in sources.iter_mut().enumerate() {
        let ordinal = index + 1;
        let name = source.name.clone();
        let package = &mut *source.package;
        let header = package.index().header;
        if header.units_per_em != units_per_em {
            return Err(Fault::new(
                Code::Input,
                format!("source {ordinal} ({name}) uses different design units"),
            ));
        }
        let ids: Vec<u32> = package.index().ids().collect();
        if ids.len() > limits.definitions - collected {
            return Err(Fault::new(Code::Budget, "merge definition limit reached"));
        }
        collected += ids.len();

        let mut local_to_global = std::collections::BTreeMap::<u32, u32>::new();
        let mut global_to_original = std::collections::BTreeMap::<u32, u32>::new();
        let mut origins = Vec::with_capacity(ids.len());
        let mut source_entries = Vec::with_capacity(ids.len());
        for original_id in &ids {
            next_global = next_global
                .checked_add(1)
                .ok_or_else(|| Fault::new(Code::Budget, "merged glyph IDs exceed the u32 range"))?;
            let global_id = next_global;
            local_to_global.insert(*original_id, global_id);
            global_to_original.insert(global_id, *original_id);

            let glyph = package.load(*original_id, &mut meter).map_err(|mut fault| {
                fault.detail = format!(
                    "source {ordinal} ({name}) original glyph {original_id}: {}",
                    fault.detail
                );
                fault
            })?;
            let kind = glyph.kind();
            origins.push(RecordOrigin { original_id: *original_id, global_id, kind });
            source_entries.push((global_id, glyph));
        }

        // Rebind every compound part to the global ID of the same original target
        // inside this source. A missing local binding is a hard publication refusal.
        for (global_id, glyph) in &mut source_entries {
            if let Glyph::Compound(parts) = glyph {
                let owner_original = global_to_original[global_id];
                for part in parts.iter_mut() {
                    let original_target = part.target;
                    let Some(rebound) = local_to_global.get(&original_target).copied() else {
                        return Err(Fault::new(
                            Code::Missing,
                            format!(
                                "source {ordinal} ({name}) original glyph {owner_original} \
                                 references original glyph {original_target}, which has no \
                                 binding in that source package; original binding cannot be \
                                 confirmed"
                            ),
                        )
                        .glyph(owner_original)
                        .route(&[owner_original]));
                    };
                    part.target = rebound;
                }
            }
        }

        entries.extend(source_entries);
        let provenance_source =
            SourceProvenance::new(name.clone(), ordinal, units_per_em, origins)?;
        provenance_sources.push(provenance_source);
        summaries.push(SourceSummary {
            ordinal,
            name,
            records: ids.len(),
            units_per_em,
        });
    }

    let provenance = Provenance::new(provenance_sources)?;
    let spec = PackageSpec::new(units_per_em, entries);
    let core = encode_package(&spec, limits.encode)?;
    let bytes = append_to_package(&core, &provenance)?;
    validate_merged_artifact(&bytes, &limits, &provenance)?;

    Ok(MergeAssembly {
        bytes,
        provenance,
        units_per_em,
        sources: summaries,
        records: collected,
        source_bytes: meter.receipt().payload_bytes,
    })
}

/// Convenience wrapper for callers that hold packages and parallel source names.
pub fn merge_packages<R: Read + Seek>(
    packages: &mut [Package<R>],
    names: &[String],
    limits: MergeLimits,
) -> Result<MergeAssembly> {
    if packages.len() != names.len() {
        return Err(Fault::new(
            Code::Input,
            "merge source names and packages must have the same length",
        ));
    }
    let mut named = packages
        .iter_mut()
        .zip(names.iter())
        .map(|(package, name)| NamedSource { name: name.clone(), package })
        .collect::<Vec<_>>();
    merge_sources(&mut named, limits)
}

/// Alias of [`merge_packages`] emphasizing the preserved namespace binding.
pub fn assemble_named_sources<R: Read + Seek>(
    packages: &mut [Package<R>],
    names: &[String],
    limits: MergeLimits,
) -> Result<MergeAssembly> {
    merge_packages(packages, names, limits)
}

/// Alias of [`merge_packages`].
pub fn merge_namespaces<R: Read + Seek>(
    packages: &mut [Package<R>],
    names: &[String],
    limits: MergeLimits,
) -> Result<MergeAssembly> {
    merge_packages(packages, names, limits)
}

/// Alias of [`merge_packages`].
pub fn bind_sources<R: Read + Seek>(
    packages: &mut [Package<R>],
    names: &[String],
    limits: MergeLimits,
) -> Result<MergeAssembly> {
    merge_packages(packages, names, limits)
}

/// Validate the exact published bytes: open them with the real reader, run the full
/// audit, and confirm the persisted provenance round-trips to the in-memory map.
fn validate_merged_artifact(
    bytes: &[u8],
    limits: &MergeLimits,
    expected: &Provenance,
) -> Result<()> {
    let decode_limits = DecodeLimits {
        package_bytes: bytes.len() as u64,
        records: limits.encode.records.min(u32::MAX as usize) as u32,
        record_bytes: limits.encode.record_bytes,
        commands_per_record: limits.encode.commands_per_record as u64,
        parts_per_record: limits.encode.parts_per_record as u64,
    };
    let mut archive = Package::open(Cursor::new(bytes), decode_limits)?;
    let report = audit(&mut archive, &Selection::All, limits.audit)?;
    if let Some(failed) = report.reports.into_iter().find(|report| !report.usable()) {
        let mut fault = failed.fault.unwrap_or_else(|| Fault::new(Code::Shape, "merged glyph rejected"));
        fault.detail = format!("merged root {}: {}", failed.id, fault.detail);
        return Err(fault);
    }
    let reopened = archive
        .provenance_with_limits(&limits.provenance)?
        .ok_or_else(|| Fault::new(Code::Directory, "merged artifact is missing its provenance section"))?;
    if &reopened != expected {
        return Err(Fault::new(
            Code::Checksum,
            "persisted provenance mapping does not match the assembled mapping",
        ));
    }
    Ok(())
}

/// One occurrence of a reference to a source glyph, annotated through provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceReferrer {
    /// Source name of the referencing glyph.
    pub source: String,
    /// One-based ordinal of the referrer's source.
    pub source_ordinal: usize,
    /// Referrer's original ID in its source package.
    pub original_id: u32,
    /// Referrer's global ID in the merged package.
    pub global_id: u32,
    /// Zero-based part occurrence inside the referrer compound.
    pub position: usize,
    /// Queried target source name.
    pub target_source: String,
    /// Queried target original ID.
    pub target_original_id: u32,
    /// Queried target global ID.
    pub target_global_id: u32,
}

/// Find every compound part in the merged package that references the merged global
/// ID of `(source, original_id)`, mapping each owner back to its source binding.
/// Results are ordered by source ordinal, referrer original ID and part position.
pub fn source_referrers<R: Read + Seek>(
    package: &mut Package<R>,
    provenance: &Provenance,
    source: &str,
    original_id: u32,
    limits: ReferrerLimits,
) -> Result<Vec<SourceReferrer>> {
    if original_id == 0 {
        return Err(Fault::new(Code::Input, "referrer query original ID must be nonzero"));
    }
    let Some(target_global) = provenance.lookup(source, original_id) else {
        return Err(Fault::new(
            Code::Missing,
            format!("no provenance binding for source {source} original glyph {original_id}"),
        )
        .glyph(original_id));
    };
    if package.index().entries().len() > limits.records {
        return Err(Fault::new(Code::Budget, "referrer scan record limit reached"));
    }
    let ids: Vec<u32> = package.index().ids().collect();
    let mut meter = PayloadMeter::new(limits.payload_bytes);
    let mut referrers = Vec::new();
    let mut edge_count = 0usize;
    for owner_global in ids {
        let glyph = package.load(owner_global, &mut meter)?;
        let Glyph::Compound(parts) = glyph else { continue };
        for (position, part) in parts.iter().enumerate() {
            edge_count += 1;
            if edge_count > limits.edges {
                return Err(Fault::new(Code::Budget, "referrer scan edge limit reached"));
            }
            if part.target != target_global {
                continue;
            }
            let (owner_source, owner_original) = provenance.locate(owner_global).ok_or_else(|| {
                Fault::new(
                    Code::Directory,
                    format!("merged glyph {owner_global} has no provenance binding"),
                )
                .glyph(owner_global)
            })?;
            let source_ordinal = provenance.ordinal(owner_source).unwrap_or_default();
            referrers.push(SourceReferrer {
                source: owner_source.clone(),
                source_ordinal,
                original_id: *owner_original,
                global_id: owner_global,
                position,
                target_source: source.to_owned(),
                target_original_id: original_id,
                target_global_id: target_global,
            });
        }
    }
    referrers.sort_by(|a, b| {
        (a.source_ordinal, a.original_id, a.position).cmp(&(
            b.source_ordinal,
            b.original_id,
            b.position,
        ))
    });
    Ok(referrers)
}

/// Open a complete merged artifact from bytes and query the referrers of one
/// source glyph in one step.
pub fn referrers_in_bytes(
    bytes: &[u8],
    source: &str,
    original_id: u32,
    limits: ReferrerLimits,
) -> Result<Vec<SourceReferrer>> {
    let mut package = Package::open(Cursor::new(bytes), DecodeLimits::default())?;
    let provenance = package
        .provenance()?
        .ok_or_else(|| Fault::new(Code::Directory, "package carries no source provenance"))?;
    source_referrers(&mut package, &provenance, source, original_id, limits)
}
