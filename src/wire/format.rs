use super::{crc32, Code, Cursor, Fault, Result};

pub const MAGIC: [u8; 4] = *b"FCP1";
pub const HEADER_LEN: usize = 32;
pub const DIRECTORY_ROW: usize = 32;

/// Header flag bit 0: every compound translation field is a ZigZag signed count
/// of half design units (`stored = 2 * translation_in_design_units`). Clear
/// (the baseline FCP1 encoding) means translations are integer design units.
pub const HEADER_FLAG_HALF_TRANSLATIONS: u16 = 0x0001;

/// Directory row flag bit 0: this compound record's translation fields are signed
/// counts of half design units. The flag is record-local and only valid on
/// compound rows; all other rows must keep flags zero.
pub const ROW_FLAG_HALF_TRANSLATION: u8 = 0x01;

/// Header flag bits understood by this reader.
pub const SUPPORTED_HEADER_FLAGS: u16 = HEADER_FLAG_HALF_TRANSLATIONS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

impl Span {
    pub fn new(start: u64, length: u32) -> Result<Self> {
        let end = start
            .checked_add(u64::from(length))
            .ok_or_else(|| Fault::new(Code::Range, "record offset exceeds addressable bytes"))?;
        Ok(Self { start, end })
    }

    pub fn length(self) -> u64 {
        self.end - self.start
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RecordKind {
    Empty = 0,
    Outline = 1,
    Compound = 2,
}

impl RecordKind {
    pub fn parse(raw: u8) -> Result<Self> {
        match raw {
            0 => Ok(Self::Empty),
            1 => Ok(Self::Outline),
            2 => Ok(Self::Compound),
            _ => Err(Fault::new(Code::Kind, format!("unknown record kind {raw}"))),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Outline => "outline",
            Self::Compound => "compound",
        }
    }
}

/// Header CRC covers bytes 0..28. The directory immediately follows the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub units_per_em: u16,
    pub records: u32,
    pub flags: u16,
    pub total_bytes: u64,
    pub directory_crc: u32,
}

impl Header {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut cursor = Cursor::new(bytes, 0);
        if cursor.take(4)? != MAGIC.as_slice() {
            return Err(Fault::new(Code::Magic, "expected the synthetic FCP1 format").at(0));
        }
        if cursor.u16()? != HEADER_LEN as u16 {
            return Err(Fault::new(Code::Version, "unsupported header length").at(4));
        }
        let units_per_em = cursor.u16()?;
        let records = cursor.u32()?;
        let declared_row_width = cursor.u16()?;
        let flags = cursor.u16()?;
        let total_bytes = cursor.u64()?;
        let directory_crc = cursor.u32()?;
        let stored_crc = cursor.u32()?;
        if crc32(&bytes[..28]) != stored_crc {
            return Err(Fault::new(Code::Checksum, "header CRC mismatch").at(28));
        }
        if declared_row_width != DIRECTORY_ROW as u16 {
            return Err(Fault::new(Code::Version, "unsupported directory layout").at(12));
        }
        if flags & !SUPPORTED_HEADER_FLAGS != 0 {
            return Err(Fault::new(Code::Version, "unsupported header flags").at(14));
        }
        if !(16..=16_384).contains(&units_per_em) {
            return Err(Fault::new(Code::Header, "design units must be in 16..=16384").at(6));
        }
        Ok(Self { units_per_em, records, flags, total_bytes, directory_crc })
    }

    pub fn half_translations(&self) -> bool {
        self.flags & HEADER_FLAG_HALF_TRANSLATIONS != 0
    }

    pub fn directory_end(self) -> u64 {
        HEADER_LEN as u64 + u64::from(self.records) * DIRECTORY_ROW as u64
    }
}

pub fn build_header(header: Header) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_LEN);
    bytes.extend(MAGIC);
    bytes.extend((HEADER_LEN as u16).to_le_bytes());
    bytes.extend(header.units_per_em.to_le_bytes());
    bytes.extend(header.records.to_le_bytes());
    bytes.extend((DIRECTORY_ROW as u16).to_le_bytes());
    bytes.extend(header.flags.to_le_bytes());
    bytes.extend(header.total_bytes.to_le_bytes());
    bytes.extend(header.directory_crc.to_le_bytes());
    bytes.extend(crc32(&bytes).to_le_bytes());
    bytes
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectoryRow {
    pub id: u32,
    pub kind: u8,
    pub flags: u8,
    pub reserved_before: u16,
    pub offset: u64,
    pub length: u32,
    pub payload_crc: u32,
    pub reserved_after: u64,
}

impl DirectoryRow {
    pub fn read(cursor: &mut Cursor<'_>) -> Result<Self> {
        Ok(Self {
            id: cursor.u32()?,
            kind: cursor.byte()?,
            flags: cursor.byte()?,
            reserved_before: cursor.u16()?,
            offset: cursor.u64()?,
            length: cursor.u32()?,
            payload_crc: cursor.u32()?,
            reserved_after: cursor.u64()?,
        })
    }

    pub fn new(id: u32, kind: RecordKind, offset: u64, bytes: &[u8]) -> Result<Self> {
        let length = u32::try_from(bytes.len())
            .map_err(|_| Fault::new(Code::Budget, "payload exceeds FCP1 length field").glyph(id))?;
        Ok(Self {
            id,
            kind: kind as u8,
            flags: 0,
            reserved_before: 0,
            offset,
            length,
            payload_crc: crc32(bytes),
            reserved_after: 0,
        })
    }

    pub fn encode(self, output: &mut Vec<u8>) {
        output.extend(self.id.to_le_bytes());
        output.push(self.kind);
        output.push(self.flags);
        output.extend(self.reserved_before.to_le_bytes());
        output.extend(self.offset.to_le_bytes());
        output.extend(self.length.to_le_bytes());
        output.extend(self.payload_crc.to_le_bytes());
        output.extend(self.reserved_after.to_le_bytes());
    }

    pub fn span(self) -> Result<Span> {
        Span::new(self.offset, self.length)
    }
}
