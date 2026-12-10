//! Persistent source provenance for namespace-preserving assembly.
//!
//! A merged package keeps the ordinary FCP1 header, directory and payloads under a
//! fresh dense global ID space. A provenance section followed by a fixed footer is
//! appended after the payloads; the header total size covers the whole file. The
//! section records, for every source package in assembly order, the deterministic
//! mapping from that source's original glyph IDs to the global IDs used by the
//! merged package. Compound targets are rebound inside their own source namespace
//! before encoding, so the mapping is the only way to recover the original binding.
//!
//! The section and footer each carry an IEEE CRC-32. The footer lets a reader locate
//! the section without scanning; an ordinary FCP1 package without a provenance tail
//! is reported as [`Provenance`] absent rather than rejected.

use crate::wire::{crc32, Code, Cursor, Fault, Header, RecordKind, Result, HEADER_LEN};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

/// Magic prefix of the provenance section.
pub const SECTION_MAGIC: [u8; 4] = *b"FCPV";
/// Magic prefix of the fixed trailer footer.
pub const FOOTER_MAGIC: [u8; 4] = *b"FCPT";
/// Provenance section format version.
pub const PROVENANCE_VERSION: u8 = 1;
/// Footer size: magic(4) + section offset(8) + section length(4) + footer CRC(4).
pub const FOOTER_LEN: usize = 20;
/// Section CRC field size.
pub const SECTION_CRC_LEN: usize = 4;

/// Bounds for decoding a provenance section found in a package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProvenanceLimits {
    /// Maximum number of source entries.
    pub sources: usize,
    /// Maximum UTF-8 byte length of one source name.
    pub name_bytes: usize,
    /// Maximum number of record mappings across all sources.
    pub records: usize,
    /// Maximum encoded provenance section length in bytes.
    pub section_bytes: u64,
}

impl Default for ProvenanceLimits {
    fn default() -> Self {
        Self {
            sources: 32,
            name_bytes: 256,
            records: 100_000,
            section_bytes: 64 * 1024 * 1024,
        }
    }
}

/// One glyph mapping inside one source package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordOrigin {
    /// Glyph ID used inside the source package.
    pub original_id: u32,
    /// Glyph ID assigned in the assembled package.
    pub global_id: u32,
    /// Record kind carried over from the source record.
    pub kind: RecordKind,
}

/// Provenance for a single named source package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceProvenance {
    /// Stable source key supplied at assembly time.
    pub name: String,
    /// One-based position of the source in the assembly input order.
    pub ordinal: usize,
    /// Design units per em declared by the source header.
    pub units_per_em: u16,
    /// Mappings sorted by ascending original ID.
    pub records: Vec<RecordOrigin>,
}

impl SourceProvenance {
    pub fn new(
        name: impl Into<String>,
        ordinal: usize,
        units_per_em: u16,
        records: Vec<RecordOrigin>,
    ) -> Result<Self> {
        let name = name.into();
        validate_name(&name)?;
        if ordinal == 0 {
            return Err(Fault::new(Code::Input, "source ordinal must be one-based"));
        }
        let mut prior = 0;
        for record in &records {
            if record.original_id == 0 || record.global_id == 0 {
                return Err(Fault::new(Code::Input, "provenance IDs must be nonzero"));
            }
            if record.original_id <= prior {
                return Err(Fault::new(
                    Code::Directory,
                    format!("source {name} original IDs must be strictly sorted"),
                ));
            }
            prior = record.original_id;
        }
        Ok(Self { name, ordinal, units_per_em, records })
    }

    /// Number of glyphs contributed by this source.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Look up the merged global ID for an original source glyph ID.
    pub fn global_id(&self, original_id: u32) -> Option<u32> {
        self.records
            .binary_search_by_key(&original_id, |record| record.original_id)
            .ok()
            .map(|index| self.records[index].global_id)
    }
}

/// The complete source-to-global binding map of an assembled package.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Provenance {
    pub sources: Vec<SourceProvenance>,
    by_key: BTreeMap<(String, u32), u32>,
    by_global: BTreeMap<u32, (String, u32)>,
}

impl Provenance {
    /// Build and index provenance. All source names and all global IDs must be unique.
    pub fn new(sources: Vec<SourceProvenance>) -> Result<Self> {
        let mut by_key = BTreeMap::new();
        let mut by_global = BTreeMap::new();
        let mut names = std::collections::BTreeSet::new();
        for source in &sources {
            if !names.insert(source.name.clone()) {
                return Err(Fault::new(
                    Code::Input,
                    format!("duplicate source name {}", source.name),
                ));
            }
            for record in &source.records {
                let key = (source.name.clone(), record.original_id);
                if by_key.insert(key, record.global_id).is_some() {
                    return Err(Fault::new(Code::Directory, "duplicate source original mapping"));
                }
                if by_global
                    .insert(record.global_id, (source.name.clone(), record.original_id))
                    .is_some()
                {
                    return Err(Fault::new(
                        Code::Directory,
                        format!("duplicate assembled glyph ID {}", record.global_id),
                    )
                    .glyph(record.global_id));
                }
            }
        }
        Ok(Self { sources, by_key, by_global })
    }

    /// Total number of recorded glyph mappings.
    pub fn len(&self) -> usize {
        self.sources.iter().map(SourceProvenance::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Number of named sources.
    pub fn source_count(&self) -> usize {
        self.sources.len()
    }

    /// Source names in assembly order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(|source| source.name.as_str())
    }

    pub fn source(&self, name: &str) -> Option<&SourceProvenance> {
        self.sources.iter().find(|source| source.name == name)
    }

    /// Resolve a source key given as either its stable name or its one-based ordinal
    /// (e.g. `"2"` selects the second source when no source is literally named `"2"`).
    pub fn source_by_key(&self, key: &str) -> Option<&SourceProvenance> {
        if let Some(source) = self.source(key) {
            return Some(source);
        }
        if let Ok(ordinal) = key.parse::<usize>() {
            self.sources.iter().find(|source| source.ordinal == ordinal)
        } else {
            None
        }
    }

    /// Resolve `(source key or one-based ordinal, original ID)` to a global ID.
    pub fn lookup_key(&self, source_key: &str, original_id: u32) -> Option<u32> {
        self.source_by_key(source_key).and_then(|source| source.global_id(original_id))
    }

    pub fn ordinal(&self, name: &str) -> Option<usize> {
        self.source(name).map(|source| source.ordinal)
    }

    /// Resolve `(source name, original ID)` to the merged global glyph ID.
    pub fn lookup(&self, source: &str, original_id: u32) -> Option<u32> {
        self.by_key.get(&(source.to_owned(), original_id)).copied()
    }

    /// Alias of [`Provenance::lookup`].
    pub fn find(&self, source: &str, original_id: u32) -> Option<u32> {
        self.lookup(source, original_id)
    }

    /// Alias of [`Provenance::lookup`] used by origin queries.
    pub fn resolve(&self, source: &str, original_id: u32) -> Option<u32> {
        self.lookup(source, original_id)
    }

    /// Recover the `(source name, original ID)` binding of a merged global ID.
    pub fn locate(&self, global_id: u32) -> Option<&(String, u32)> {
        self.by_global.get(&global_id)
    }

    /// Alias of [`Provenance::locate`].
    pub fn origin_of(&self, global_id: u32) -> Option<&(String, u32)> {
        self.locate(global_id)
    }

    /// Alias of [`Provenance::locate`].
    pub fn reverse_lookup(&self, global_id: u32) -> Option<&(String, u32)> {
        self.locate(global_id)
    }

    /// All `(source, original_id, global_id)` triples in assembly/original order.
    pub fn records(&self) -> impl Iterator<Item = ((&str, u32), u32, RecordKind)> {
        self.sources.iter().flat_map(|source| {
            source.records.iter().map(move |record| {
                ((source.name.as_str(), record.original_id), record.global_id, record.kind)
            })
        })
    }

    /// The indexed key-to-global map.
    pub fn mapping(&self) -> &BTreeMap<(String, u32), u32> {
        &self.by_key
    }

    /// All assigned global IDs in ascending order.
    pub fn global_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.by_global.keys().copied()
    }

    /// Encode the provenance section (without the footer).
    pub fn encode_section(&self) -> Result<Vec<u8>> {
        encode_section(self)
    }
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Fault::new(Code::Input, "source name must not be empty"));
    }
    if name.len() > u16::MAX as usize {
        return Err(Fault::new(Code::Budget, "source name is too long"));
    }
    if name.chars().any(|ch| ch.is_control()) {
        return Err(Fault::new(Code::Input, "source name must not contain control characters"));
    }
    Ok(())
}

/// Deterministic section encoding. Field order is fixed so equal mappings always
/// produce equal bytes.
pub fn encode_section(provenance: &Provenance) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(&SECTION_MAGIC);
    out.push(PROVENANCE_VERSION);
    out.push(0); // flags, reserved
    let source_count = u32::try_from(provenance.sources.len())
        .map_err(|_| Fault::new(Code::Budget, "too many provenance sources"))?;
    out.extend_from_slice(&source_count.to_le_bytes());
    for source in &provenance.sources {
        let name = source.name.as_bytes();
        validate_name(&source.name)?;
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&source.units_per_em.to_le_bytes());
        let record_count = u32::try_from(source.records.len())
            .map_err(|_| Fault::new(Code::Budget, "too many provenance records"))?;
        out.extend_from_slice(&record_count.to_le_bytes());
        for record in &source.records {
            out.extend_from_slice(&record.original_id.to_le_bytes());
            out.extend_from_slice(&record.global_id.to_le_bytes());
            out.push(record.kind as u8);
        }
    }
    let crc = crc32(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// Decode and validate a provenance section body (including its trailing CRC).
pub fn decode_section(bytes: &[u8], base: u64, limits: &ProvenanceLimits) -> Result<Provenance> {
    if bytes.len() < SECTION_CRC_LEN {
        return Err(Fault::new(Code::Truncated, "provenance section is truncated").at(base));
    }
    let crc_at = bytes.len() - SECTION_CRC_LEN;
    let stored_crc = u32::from_le_bytes(
        bytes[crc_at..]
            .try_into()
            .map_err(|_| Fault::new(Code::Truncated, "bad provenance CRC field"))?,
    );
    if crc32(&bytes[..crc_at]) != stored_crc {
        return Err(Fault::new(Code::Checksum, "provenance section CRC mismatch")
            .at(base + crc_at as u64));
    }
    if bytes.len() as u64 > limits.section_bytes {
        return Err(Fault::new(Code::Budget, "provenance section exceeds byte limit").at(base));
    }
    let mut cursor = Cursor::new(&bytes[..crc_at], base);
    if cursor.take(4)? != SECTION_MAGIC.as_slice() {
        return Err(Fault::new(Code::Magic, "bad provenance section magic").at(base));
    }
    let version = cursor.byte()?;
    if version != PROVENANCE_VERSION {
        return Err(Fault::new(Code::Version, format!("unsupported provenance version {version}"))
            .at(base + 4));
    }
    let flags = cursor.byte()?;
    if flags != 0 {
        return Err(Fault::new(Code::Version, "unsupported provenance flags").at(base + 5));
    }
    let source_count = cursor.u32()? as usize;
    if source_count == 0 {
        return Err(Fault::new(Code::Directory, "provenance needs at least one source")
            .at(base + 6));
    }
    if source_count > limits.sources {
        return Err(Fault::new(Code::Budget, "provenance source limit reached").at(base + 6));
    }
    let mut sources = Vec::with_capacity(source_count.min(limits.sources));
    let mut total_records = 0usize;
    for ordinal in 1..=source_count {
        let name_len = cursor.u16()? as usize;
        if name_len == 0 || name_len > limits.name_bytes {
            return Err(Fault::new(Code::Budget, "provenance source name length out of range")
                .at(cursor.position() - 2));
        }
        let name_bytes = cursor.take(name_len)?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| Fault::new(Code::Integer, "provenance source name is not UTF-8")
                .at(cursor.position().saturating_sub(name_len as u64)))?;
        let name = name.to_owned();
        validate_name(&name).map_err(|fault| fault.at(cursor.position()))?;
        let units_per_em = cursor.u16()?;
        if !(16..=16_384).contains(&units_per_em) {
            return Err(Fault::new(Code::Header, "provenance units per em out of range")
                .at(cursor.position() - 2));
        }
        let record_count = cursor.u32()? as usize;
        total_records = total_records
            .checked_add(record_count)
            .ok_or_else(|| Fault::new(Code::Budget, "provenance record count overflow"))?;
        if total_records > limits.records {
            return Err(Fault::new(Code::Budget, "provenance record limit reached")
                .at(cursor.position() - 4));
        }
        // Each mapping is 9 bytes (two u32 + kind) plus the fields already consumed.
        if record_count > cursor.remaining() / 9 {
            return Err(Fault::new(Code::Truncated, "provenance mappings exceed section bytes")
                .at(cursor.position()));
        }
        let mut records = Vec::with_capacity(record_count);
        let mut prior_original = 0u32;
        for _ in 0..record_count {
            let original_id = cursor.u32()?;
            let global_id = cursor.u32()?;
            let kind = RecordKind::parse(cursor.byte()?)?;
            if original_id == 0 || global_id == 0 {
                return Err(Fault::new(Code::Directory, "provenance IDs must be nonzero")
                    .glyph(global_id));
            }
            if original_id <= prior_original {
                return Err(Fault::new(
                    Code::Directory,
                    format!("source {name} original IDs are not strictly sorted"),
                )
                .glyph(original_id));
            }
            prior_original = original_id;
            records.push(RecordOrigin { original_id, global_id, kind });
        }
        sources.push(SourceProvenance { name, ordinal, units_per_em, records });
    }
    cursor.finish()?;
    Provenance::new(sources)
}

/// Append the provenance section and footer to a canonical FCP1 package. The
/// header total-size field and its CRC are patched to cover the appended bytes;
/// the directory and payload bytes (and the directory CRC) are untouched.
pub fn append_to_package(core: &[u8], provenance: &Provenance) -> Result<Vec<u8>> {
    if core.len() < HEADER_LEN {
        return Err(Fault::new(Code::Truncated, "core package is shorter than the header"));
    }
    let section = encode_section(provenance)?;
    let section_len = u32::try_from(section.len())
        .map_err(|_| Fault::new(Code::Budget, "provenance section exceeds u32 length"))?;
    let total = core
        .len()
        .checked_add(section.len())
        .and_then(|len| len.checked_add(FOOTER_LEN))
        .ok_or_else(|| Fault::new(Code::Range, "package size overflows addressable bytes"))?;
    let mut output = core.to_vec();
    output[16..24].copy_from_slice(&(total as u64).to_le_bytes());
    let header_crc = crc32(&output[..28]);
    output[28..32].copy_from_slice(&header_crc.to_le_bytes());

    let section_offset = core.len() as u64;
    output.extend_from_slice(&section);

    let mut footer = Vec::with_capacity(FOOTER_LEN);
    footer.extend_from_slice(&FOOTER_MAGIC);
    footer.extend_from_slice(&section_offset.to_le_bytes());
    footer.extend_from_slice(&section_len.to_le_bytes());
    let footer_crc = crc32(&footer);
    footer.extend_from_slice(&footer_crc.to_le_bytes());
    output.extend_from_slice(&footer);
    Ok(output)
}

/// Locate and decode the provenance tail of an open package source.
///
/// Returns `Ok(None)` when the file ends with ordinary payload bytes and no valid
/// footer magic. A file that carries the footer magic but fails framing or CRC is
/// an error: a provenance-bearing artifact must be intact.
pub fn read_tail<R: Read + Seek>(
    source: &mut R,
    file_len: u64,
    directory_end: u64,
    limits: &ProvenanceLimits,
) -> Result<Option<Provenance>> {
    if file_len < FOOTER_LEN as u64 {
        return Ok(None);
    }
    let footer_start = file_len - FOOTER_LEN as u64;
    source
        .seek(SeekFrom::Start(footer_start))
        .map_err(|error| Fault::io("seek provenance footer", error).at(footer_start))?;
    let mut footer = [0_u8; FOOTER_LEN];
    read_full(source, &mut footer, footer_start)?;
    if footer[0..4] != FOOTER_MAGIC {
        return Ok(None);
    }
    let stored_footer_crc = u32::from_le_bytes(footer[16..20].try_into().expect("four bytes"));
    if crc32(&footer[..16]) != stored_footer_crc {
        return Err(Fault::new(Code::Checksum, "provenance footer CRC mismatch")
            .at(footer_start + 16));
    }
    let section_offset = u64::from_le_bytes(footer[4..12].try_into().expect("eight bytes"));
    let section_length = u32::from_le_bytes(footer[12..16].try_into().expect("four bytes")) as u64;
    if section_length > limits.section_bytes {
        return Err(Fault::new(Code::Budget, "provenance section exceeds byte limit")
            .at(footer_start + 12));
    }
    let section_end = section_offset
        .checked_add(section_length)
        .ok_or_else(|| Fault::new(Code::Range, "provenance section offset overflows").at(footer_start))?;
    let framed_end = section_end.checked_add(FOOTER_LEN as u64).ok_or_else(|| {
        Fault::new(Code::Range, "provenance footer framing overflows").at(footer_start)
    })?;
    if section_offset < directory_end || framed_end != file_len {
        return Err(Fault::new(
            Code::Range,
            "provenance footer does not frame a section immediately before the EOF",
        )
        .at(footer_start));
    }
    let mut section = Vec::new();
    section
        .try_reserve_exact(section_length as usize)
        .map_err(|_| {
            Fault::new(Code::Budget, "provenance section buffer cannot be allocated")
                .at(section_offset)
        })?;
    section.resize(section_length as usize, 0);
    source
        .seek(SeekFrom::Start(section_offset))
        .map_err(|error| Fault::io("seek provenance section", error).at(section_offset))?;
    read_full(source, &mut section, section_offset)?;
    decode_section(&section, section_offset, limits).map(Some)
}

fn read_full<R: Read>(source: &mut R, output: &mut [u8], at: u64) -> Result<()> {
    let mut filled = 0;
    while filled < output.len() {
        match source.read(&mut output[filled..]) {
            Ok(0) => {
                return Err(Fault::new(Code::Truncated, "short read from provenance tail")
                    .at(at + filled as u64));
            }
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Fault::io("read provenance tail", error).at(at + filled as u64)),
        }
    }
    Ok(())
}

/// Convenience: read provenance from a byte buffer (used by tests and callers that
/// already hold the complete artifact).
pub fn read_from_bytes(bytes: &[u8], limits: &ProvenanceLimits) -> Result<Option<Provenance>> {
    let header = Header::parse(bytes)?;
    let mut cursor = std::io::Cursor::new(bytes);
    read_tail(&mut cursor, bytes.len() as u64, header.directory_end(), limits)
}
