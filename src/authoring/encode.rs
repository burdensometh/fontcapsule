use super::{Component, Contour, Glyph, PackageSpec, Point, Segment};
use crate::wire::{
    build_header, crc32, encode_signed, encode_unsigned, Code, DirectoryRow, Fault, Header,
    RecordKind, Result, ROW_FLAG_HALF_TRANSLATION, DIRECTORY_ROW, HEADER_LEN,
};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug)]
pub struct EncodeLimits {
    pub package_bytes: usize,
    pub records: usize,
    pub record_bytes: usize,
    pub commands_per_record: usize,
    pub parts_per_record: usize,
}

impl Default for EncodeLimits {
    fn default() -> Self {
        Self {
            package_bytes: 32 * 1024 * 1024,
            records: 65_536,
            record_bytes: 1024 * 1024,
            commands_per_record: 65_536,
            parts_per_record: 4_096,
        }
    }
}

pub fn encode_package(spec: &PackageSpec, limits: EncodeLimits) -> Result<Vec<u8>> {
    if !(16..=16_384).contains(&spec.units_per_em) {
        return Err(Fault::new(Code::Input, "design units must be in 16..=16384"));
    }
    let length = spec.entries.len();
    let records = u32::try_from(length)
        .ok()
        .filter(|_| length <= limits.records)
        .ok_or_else(|| Fault::new(Code::Budget, "package record limit exceeded"))?;
    let directory_end = length
        .checked_mul(DIRECTORY_ROW)
        .and_then(|bytes| HEADER_LEN.checked_add(bytes))
        .filter(|end| *end <= limits.package_bytes)
        .ok_or_else(|| Fault::new(Code::Budget, "directory exceeds package byte limit"))?;

    let mut sorted = spec.entries.iter().collect::<Vec<_>>();
    sorted.sort_unstable_by_key(|entry| entry.0);
    let mut directory = Vec::with_capacity(directory_end - HEADER_LEN);
    let mut payloads = Vec::new();
    let mut offset = directory_end;
    let mut prior = 0;
    for &(id, ref glyph) in sorted {
        if id <= prior {
            return Err(Fault::new(Code::Input, "glyph IDs must be unique and nonzero").glyph(id));
        }
        prior = id;
        let mut local_limits = limits;
        local_limits.record_bytes = limits.record_bytes.min(limits.package_bytes - offset);
        let encoded = encode_record(glyph, local_limits).map_err(|fault| fault.glyph(id))?;
        let mut row = DirectoryRow::new(id, glyph.kind(), offset as u64, &encoded)?;
        row.flags = record_row_flags(glyph);
        row.encode(&mut directory);
        offset += encoded.len();
        payloads.extend(encoded);
    }

    let mut bytes = build_header(Header {
        units_per_em: spec.units_per_em,
        records,
        flags: 0,
        total_bytes: offset as u64,
        directory_crc: crc32(&directory),
    });
    bytes.reserve(offset - HEADER_LEN);
    bytes.extend(directory);
    bytes.extend(payloads);
    Ok(bytes)
}

pub fn encode_record(glyph: &Glyph, limits: EncodeLimits) -> Result<Vec<u8>> {
    if limits.record_bytes == 0 {
        return Err(Fault::new(Code::Budget, "record byte limit exceeded"));
    }
    let mut encoder = RecordEncoder {
        bytes: Vec::new(),
        maximum: limits.record_bytes,
    };
    match glyph {
        Glyph::Empty => encoder.byte(marker(RecordKind::Empty))?,
        Glyph::Outline(contours) => {
            if contours.is_empty() {
                glyph.validate_local()?;
            }
            encoder.byte(marker(RecordKind::Outline))?;
            encoder.count(contours.len())?;
            let mut commands = 0_usize;
            for contour in contours {
                commands = commands
                    .checked_add(contour.segments.len())
                    .and_then(|count| count.checked_add(2))
                    .filter(|count| *count <= limits.commands_per_record)
                    .ok_or_else(|| Fault::new(Code::Budget, "record command limit exceeded"))?;
                contour.validate()?;
                encoder.contour(contour)?;
            }
        }
        Glyph::Compound(components) => {
            if components.is_empty() {
                glyph.validate_local()?;
            }
            if components.len() > limits.parts_per_record {
                return Err(Fault::new(Code::Budget, "record component limit exceeded"));
            }
            // A record carrying any half-unit remainder encodes every translation
            // pair as signed half-design-unit counts and advertises the row flag.
            let half_translations = compound_uses_half(components);
            encoder.byte(marker(RecordKind::Compound))?;
            encoder.count(components.len())?;
            for component in components {
                component.validate()?;
                encoder.unsigned(component.target)?;
                encoder.signed(component.scale_x)?;
                encoder.signed(component.scale_y)?;
                if half_translations {
                    let translation = component.translation_twice();
                    encoder.signed(translation.x)?;
                    encoder.signed(translation.y)?;
                } else {
                    encoder.signed(component.translation.x)?;
                    encoder.signed(component.translation.y)?;
                }
            }
        }
    }
    Ok(encoder.bytes)
}

/// Whether a compound record needs the half-translation wire encoding.
fn compound_uses_half(components: &[Component]) -> bool {
    components.iter().any(|component| component.translation_half != Point::ORIGIN)
}

/// Directory row flags matching the payload encoding produced for `glyph`.
fn record_row_flags(glyph: &Glyph) -> u8 {
    match glyph {
        Glyph::Compound(components) if compound_uses_half(components) => {
            ROW_FLAG_HALF_TRANSLATION
        }
        _ => 0,
    }
}

fn marker(kind: RecordKind) -> u8 {
    0xa0 | kind as u8
}

struct RecordEncoder {
    bytes: Vec<u8>,
    maximum: usize,
}

impl RecordEncoder {
    fn check(&self) -> Result<()> {
        if self.bytes.len() > self.maximum {
            return Err(Fault::new(Code::Budget, "record byte limit exceeded"));
        }
        Ok(())
    }

    fn byte(&mut self, value: u8) -> Result<()> {
        self.bytes.push(value);
        self.check()
    }

    fn unsigned(&mut self, value: u32) -> Result<()> {
        encode_unsigned(value, &mut self.bytes);
        self.check()
    }

    fn signed(&mut self, value: i32) -> Result<()> {
        encode_signed(value, &mut self.bytes);
        self.check()
    }

    fn count(&mut self, value: usize) -> Result<()> {
        let value = u32::try_from(value)
            .map_err(|_| Fault::new(Code::Budget, "record count exceeds FCP1 integer"))?;
        self.unsigned(value)
    }

    fn point(&mut self, previous: &mut Point, next: Point) -> Result<()> {
        self.signed(next.x - previous.x)?;
        self.signed(next.y - previous.y)?;
        *previous = next;
        Ok(())
    }

    fn contour(&mut self, contour: &Contour) -> Result<()> {
        self.count(contour.segments.len())?;
        self.byte(b'M')?;
        let mut previous = Point::ORIGIN;
        self.point(&mut previous, contour.start)?;
        for &segment in &contour.segments {
            match segment {
                Segment::Line(end) => {
                    self.byte(b'L')?;
                    self.point(&mut previous, end)?;
                }
                Segment::Quadratic { control, end } => {
                    self.byte(b'Q')?;
                    self.point(&mut previous, control)?;
                    self.point(&mut previous, end)?;
                }
                Segment::Cubic { first, second, end } => {
                    self.byte(b'C')?;
                    self.point(&mut previous, first)?;
                    self.point(&mut previous, second)?;
                    self.point(&mut previous, end)?;
                }
            }
        }
        self.byte(b'Z')
    }
}

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishReceipt {
    pub bytes: usize,
    pub directory_synced: bool,
}

/// Publish a fully written file by creating a link inside the destination directory.
/// This preserves an existing destination and reports whether its directory entry was synced.
pub fn publish_file(path: &Path, bytes: &[u8]) -> Result<PublishReceipt> {
    let parent = path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if path.file_name().is_none() {
        return Err(Fault::new(Code::Input, "output must name a file"));
    }
    let (mut file, staging) = open_staging(parent)?;
    file.write_all(bytes).map_err(|error| Fault::io("write staging file", error))?;
    file.sync_all().map_err(|error| Fault::io("sync staging file", error))?;
    drop(file);

    fs::hard_link(&staging.0, path).map_err(|error| Fault::io("publish output", error))?;
    drop(staging);
    let directory_synced = File::open(parent).and_then(|directory| directory.sync_all()).is_ok();
    Ok(PublishReceipt {
        bytes: bytes.len(),
        directory_synced,
    })
}

fn open_staging(parent: &Path) -> Result<(File, Staging)> {
    for _ in 0..32 {
        let sequence = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".fontcapsule-{}-{sequence}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, Staging(path))),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Fault::io("open staging file", error)),
        }
    }
    Err(Fault::new(Code::Io, "all staging names are occupied"))
}
