use super::{payload, Entry, Index};
use crate::authoring::Glyph;
use crate::wire::{crc32, Code, Fault, Header, Result, HEADER_LEN};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct DecodeLimits {
    pub package_bytes: u64,
    pub records: u32,
    pub record_bytes: usize,
    pub commands_per_record: u64,
    pub parts_per_record: u64,
}

impl Default for DecodeLimits {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadReceipt {
    pub payload_bytes: u64,
    pub payload_reads: u64,
}

#[derive(Debug)]
pub struct PayloadMeter {
    max_bytes: u64,
    stats: ReadReceipt,
}

impl PayloadMeter {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            stats: ReadReceipt { payload_bytes: 0, payload_reads: 0 },
        }
    }

    pub fn receipt(&self) -> ReadReceipt {
        self.stats
    }

    pub fn remaining(&self) -> u64 {
        self.max_bytes - self.stats.payload_bytes
    }

    fn charge(&mut self, bytes: u64) -> Result<()> {
        if bytes > self.remaining() {
            return Err(Fault::new(Code::Budget, "request payload read limit reached"));
        }
        self.stats.payload_bytes += bytes;
        self.stats.payload_reads += 1;
        Ok(())
    }
}

/// The seekable source must remain stable while the package is used. Payload CRCs
/// are verified at every access, so a changed record cannot silently reach consumers.
pub struct Package<R> {
    source: R,
    index: Index,
    limits: DecodeLimits,
    /// Exact total source length measured at open; used to locate a provenance tail.
    len: u64,
}

impl Package<File> {
    pub fn open_file(path: &Path, limits: DecodeLimits) -> Result<Self> {
        let metadata = fs::metadata(path).map_err(|error| Fault::io("stat package path", error))?;
        if !metadata.is_file() {
            return Err(Fault::new(Code::Input, "package input must be a regular file"));
        }
        let source = File::open(path).map_err(|error| Fault::io("open package", error))?;
        let metadata = source.metadata().map_err(|error| Fault::io("stat package", error))?;
        if !metadata.is_file() {
            return Err(Fault::new(Code::Input, "package input must be a regular file"));
        }
        Self::open(source, limits)
    }
}

impl<R: Read + Seek> Package<R> {
    pub fn open(mut source: R, limits: DecodeLimits) -> Result<Self> {
        let size = source.seek(SeekFrom::End(0)).map_err(|error| Fault::io("measure package", error))?;
        if size > limits.package_bytes {
            return Err(Fault::new(Code::Budget, "package byte limit exceeded"));
        }
        read_seek(&mut source, 0)?;
        let mut bytes = [0; HEADER_LEN];
        read_buffer(&mut source, 0, &mut bytes)?;
        let header = Header::parse(&bytes)?;
        if header.total_bytes != size {
            let code = if header.total_bytes > size { Code::Truncated } else { Code::Trailing };
            return Err(Fault::new(code, "file length disagrees with header").at(size.min(header.total_bytes)));
        }
        if header.records > limits.records {
            return Err(Fault::new(Code::Budget, "directory record limit exceeded").at(8));
        }
        let end = header.directory_end();
        if end > size {
            return Err(Fault::new(Code::Truncated, "directory is not present in full").at(size));
        }
        let length = usize::try_from(end - HEADER_LEN as u64)
            .map_err(|_| Fault::new(Code::Budget, "directory exceeds addressable memory"))?;
        let mut directory = buffer(length)?;
        read_buffer(&mut source, HEADER_LEN as u64, &mut directory)?;
        let index = Index::parse(header, &directory, limits)?;
        Ok(Self { source, index, limits, len: size })
    }

    /// Total source length in bytes measured at open.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the package source is empty (never for a valid FCP1 header).
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Read the persistent source provenance appended by a namespace-preserving
    /// merge. Returns `Ok(None)` for ordinary FCP1 packages without a provenance tail.
    pub fn provenance(&mut self) -> Result<Option<crate::provenance::Provenance>> {
        self.provenance_with_limits(&crate::provenance::ProvenanceLimits::default())
    }

    /// Read provenance with explicit decoding bounds.
    pub fn provenance_with_limits(
        &mut self,
        limits: &crate::provenance::ProvenanceLimits,
    ) -> Result<Option<crate::provenance::Provenance>> {
        crate::provenance::read_tail(
            &mut self.source,
            self.len,
            self.index.header.directory_end(),
            limits,
        )
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    pub fn entry(&self, id: u32) -> Result<&Entry> {
        self.index.find(id).ok_or_else(|| Fault::new(Code::Missing, "glyph is not in the directory").glyph(id))
    }

    pub fn load(&mut self, id: u32, meter: &mut PayloadMeter) -> Result<Glyph> {
        let entry = self.entry(id)?.clone();
        let bytes = self.read_payload(&entry, meter)?;
        payload::parse(&bytes, entry.row.offset, entry.kind()?, self.limits)
            .map_err(|fault| fault.glyph(id))
    }

    pub fn payload(&mut self, id: u32, meter: &mut PayloadMeter) -> Result<Vec<u8>> {
        let entry = self.entry(id)?.clone();
        self.read_payload(&entry, meter)
    }

    fn read_payload(&mut self, entry: &Entry, meter: &mut PayloadMeter) -> Result<Vec<u8>> {
        if let Some(fault) = entry.fault() {
            return Err(fault.clone());
        }
        let span = entry.span().ok_or_else(|| {
            Fault::new(Code::Range, "record has no readable span").glyph(entry.id())
        })?;
        meter.charge(span.length()).map_err(|fault| fault.at(span.start).glyph(entry.id()))?;
        let mut bytes = buffer(span.length() as usize).map_err(|fault| fault.at(span.start).glyph(entry.id()))?;
        read_seek(&mut self.source, span.start).map_err(|fault| fault.glyph(entry.id()))?;
        read_buffer(&mut self.source, span.start, &mut bytes)
            .map_err(|fault| fault.glyph(entry.id()))?;
        if crc32(&bytes) != entry.row.payload_crc {
            return Err(Fault::new(Code::Checksum, "payload CRC mismatch").at(span.start).glyph(entry.id()));
        }
        Ok(bytes)
    }

    pub fn into_inner(self) -> R {
        self.source
    }
}

fn buffer(length: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length)
        .map_err(|_| Fault::new(Code::Budget, "byte buffer cannot be allocated"))?;
    bytes.resize(length, 0);
    Ok(bytes)
}

fn read_seek(source: &mut impl Seek, at: u64) -> Result<()> {
    source.seek(SeekFrom::Start(at)).map_err(|error| Fault::io("seek package", error).at(at))?;
    Ok(())
}

fn read_buffer(source: &mut impl Read, at: u64, mut output: &mut [u8]) -> Result<()> {
    let mut consumed = 0;
    while !output.is_empty() {
        match source.read(output) {
            Ok(0) => {
                return Err(Fault::new(Code::Truncated, "short read from package").at(at + consumed));
            }
            Ok(count) => {
                consumed += count as u64;
                output = &mut output[count..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Fault::io("read package", error).at(at + consumed)),
        }
    }
    Ok(())
}
