use super::{crc32, Code, Cursor, Fault, Result};

pub const MAGIC: [u8; 4] = *b"FCP1";
pub const MAGIC_V2: [u8; 4] = *b"FCP2";
pub const HEADER_LEN: usize = 32;
pub const DIRECTORY_ROW: usize = 32;

/// Container revision. V1 is the original sequential format. V2 keeps the same
/// envelope but gives outline payloads a framed, randomly addressable contour layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Revision {
    V1 = 1,
    V2 = 2,
}

impl Revision {
    pub fn magic(self) -> [u8; 4] {
        match self {
            Self::V1 => MAGIC,
            Self::V2 => MAGIC_V2,
        }
    }

    pub fn from_magic(bytes: &[u8]) -> Result<Self> {
        match bytes {
            bytes if bytes == MAGIC => Ok(Self::V1),
            bytes if bytes == MAGIC_V2 => Ok(Self::V2),
            _ => Err(Fault::new(Code::Magic, "expected the synthetic FCP1 or FCP2 format").at(0)),
        }
    }
}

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
    pub revision: Revision,
    pub units_per_em: u16,
    pub records: u32,
    pub total_bytes: u64,
    pub directory_crc: u32,
}

impl Header {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut cursor = Cursor::new(bytes, 0);
        let revision = Revision::from_magic(cursor.take(4)?)?;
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
        if declared_row_width != DIRECTORY_ROW as u16 || flags != 0 {
            return Err(Fault::new(Code::Version, "unsupported directory layout").at(12));
        }
        if !(16..=16_384).contains(&units_per_em) {
            return Err(Fault::new(Code::Header, "design units must be in 16..=16384").at(6));
        }
        Ok(Self {
            revision,
            units_per_em,
            records,
            total_bytes,
            directory_crc,
        })
    }

    pub fn directory_end(self) -> u64 {
        HEADER_LEN as u64 + u64::from(self.records) * DIRECTORY_ROW as u64
    }
}

pub fn build_header(header: Header) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_LEN);
    bytes.extend(header.revision.magic());
    bytes.extend((HEADER_LEN as u16).to_le_bytes());
    bytes.extend(header.units_per_em.to_le_bytes());
    bytes.extend(header.records.to_le_bytes());
    bytes.extend((DIRECTORY_ROW as u16).to_le_bytes());
    bytes.extend(0_u16.to_le_bytes());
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
