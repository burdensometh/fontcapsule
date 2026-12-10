use super::{payload, Entry, Index};
use crate::authoring::framing::{
    parse_contour_block, ContourLocation, FrameHeader, OutlineFrame,
};
use crate::authoring::{Contour, Glyph};
use crate::wire::{
    crc32, Code, Fault, Header, RecordKind, Result, Revision, HEADER_LEN,
};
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
        Ok(Self { source, index, limits })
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
        payload::parse(
            &bytes,
            entry.row.offset,
            entry.kind()?,
            self.index.header.revision,
            self.limits,
        )
        .map_err(|fault| fault.glyph(id))
    }

    pub fn payload(&mut self, id: u32, meter: &mut PayloadMeter) -> Result<Vec<u8>> {
        let entry = self.entry(id)?.clone();
        self.read_payload(&entry, meter)
    }

    /// Number of closed contours carried by an outline record. FCP2 answers from
    /// the frame header without touching contour blocks; FCP1 decodes the record.
    pub fn contour_count(&mut self, id: u32, meter: &mut PayloadMeter) -> Result<usize> {
        let entry = self.entry(id)?.clone();
        if entry.kind()? != RecordKind::Outline {
            return Err(Fault::new(Code::Kind, "record is not an outline").glyph(id));
        }
        if self.index.header.revision == Revision::V2 {
            let frame = self.read_frame(&entry, meter)?;
            Ok(frame.contour_count)
        } else {
            match self.load(id, meter)? {
                Glyph::Outline(contours) => Ok(contours.len()),
                _ => unreachable!("directory kind promised an outline"),
            }
        }
    }

    /// Read and verify exactly one closed contour of an FCP2 outline record.
    ///
    /// The offset directory, the requested contour block and that block's CRC are
    /// the only payload bytes charged to the meter; every other contour block is
    /// neither seeked through nor copied. A damaged sibling contour therefore
    /// cannot make this read fail. FCP1 packages have no per-contour framing, so
    /// the whole record is read and the requested contour is decoded from it.
    pub fn load_contour(
        &mut self,
        id: u32,
        contour: usize,
        meter: &mut PayloadMeter,
    ) -> Result<Contour> {
        let entry = self.entry(id)?.clone();
        if entry.kind()? != RecordKind::Outline {
            return Err(Fault::new(Code::Kind, "record is not an outline").glyph(id));
        }
        if self.index.header.revision != Revision::V2 {
            return match self.load(id, meter)? {
                Glyph::Outline(contours) => {
                    let available = contours.len();
                    contours
                        .into_iter()
                        .nth(contour)
                        .ok_or_else(|| contour_out_of_range(id, contour, available))
                }
                _ => unreachable!("directory kind promised an outline"),
            };
        }
        let frame = self.read_frame(&entry, meter)?;
        if contour >= frame.contour_count {
            return Err(contour_out_of_range(id, contour, frame.contour_count));
        }
        let location = frame.locations[contour];
        let block = self.read_contour_block(&entry, location, meter)?;
        parse_contour_block(
            &block,
            entry.row.offset + u64::from(location.offset),
            self.limits,
        )
        .map_err(|fault| fault.glyph(id))
    }

    /// Read the frame header plus the offset directory. The CRC table placement
    /// is derived from the row length and contour count, so no contour block and
    /// no CRC byte is needed here.
    fn read_frame(&mut self, entry: &Entry, meter: &mut PayloadMeter) -> Result<OutlineFrame> {
        let span = entry.span().ok_or_else(|| {
            Fault::new(Code::Range, "record has no readable span").glyph(entry.id())
        })?;
        let prefix_len = (span.length() as usize).min(FrameHeader::max_prefix_len());
        let prefix = self.read_range(entry, 0, prefix_len, meter)?;
        let header = FrameHeader::parse(&prefix, entry.row.offset)?;
        let directory_len = header.directory_len as usize;
        let directory_end = header.header_end as usize + directory_len;
        let table_bytes = header.contour_count as usize * 4;
        if directory_end
            .checked_add(table_bytes)
            .map(|needed| needed > span.length() as usize)
            .unwrap_or(true)
        {
            return Err(Fault::new(
                Code::Truncated,
                "frame directory and CRC table do not fit inside the record",
            )
            .at(span.start)
            .glyph(entry.id()));
        }
        let directory = self.read_range(entry, header.header_end as usize, directory_len, meter)?;
        OutlineFrame::from_directory(
            &directory,
            entry.row.offset + u64::from(header.header_end),
            header,
            span.length() as usize,
        )
        .map_err(|fault| fault.glyph(entry.id()))
    }

    fn read_contour_block(
        &mut self,
        entry: &Entry,
        location: ContourLocation,
        meter: &mut PayloadMeter,
    ) -> Result<Vec<u8>> {
        let block = self.read_range(entry, location.offset as usize, location.length as usize, meter)?;
        let crc_bytes = self.read_range(entry, location.crc_offset as usize, 4, meter)?;
        let stored = u32::from_le_bytes(crc_bytes.try_into().expect("four CRC bytes"));
        if crc32(&block) != stored {
            return Err(Fault::new(Code::Checksum, "contour block CRC mismatch")
                .at(entry.row.offset + u64::from(location.offset))
                .glyph(entry.id()));
        }
        Ok(block)
    }

    /// Charge and fetch `length` payload bytes starting at a payload-relative
    /// offset. Every physical read is bounded and reported through the meter.
    fn read_range(
        &mut self,
        entry: &Entry,
        relative: usize,
        length: usize,
        meter: &mut PayloadMeter,
    ) -> Result<Vec<u8>> {
        if let Some(fault) = entry.fault() {
            return Err(fault.clone());
        }
        let span = entry.span().ok_or_else(|| {
            Fault::new(Code::Range, "record has no readable span").glyph(entry.id())
        })?;
        let absolute = span.start
            .checked_add(relative as u64)
            .ok_or_else(|| Fault::new(Code::Range, "range offset exceeds addressable bytes")
                .glyph(entry.id()))?;
        absolute
            .checked_add(length as u64)
            .filter(|end| *end <= span.end)
            .ok_or_else(|| Fault::new(Code::Range, "range extends past the record span")
                .at(span.end).glyph(entry.id()))?;
        meter.charge(length as u64).map_err(|fault| {
            fault.at(absolute).glyph(entry.id())
        })?;
        let mut bytes = buffer(length).map_err(|fault| fault.at(absolute).glyph(entry.id()))?;
        read_seek(&mut self.source, absolute).map_err(|fault| fault.glyph(entry.id()))?;
        read_buffer(&mut self.source, absolute, &mut bytes)
            .map_err(|fault| fault.glyph(entry.id()))?;
        Ok(bytes)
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

fn contour_out_of_range(id: u32, requested: usize, available: usize) -> Fault {
    Fault::new(
        Code::Range,
        format!("contour {requested} does not exist; record has {available} contour(s)"),
    )
    .glyph(id)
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
