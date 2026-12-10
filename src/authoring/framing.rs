//! FCP2 outline framing.
//!
//! An FCP2 outline payload is still one directory row with one payload CRC, but
//! its bytes are split into independently addressed contour blocks:
//!
//! ```text
//! marker 0xa1
//! contour count        (ULEB128, positive)
//! directory length     (ULEB128): byte length of the offset directory
//! offset directory     (one ULEB128 per contour: absolute payload offset of
//!                      the contour block; strictly increasing)
//! contour blocks       (each byte-identical to an FCP1 contour encoding)
//! per-block CRC table  (one little-endian u32 per contour, in contour order)
//! ```
//!
//! The row's total length and the contour count locate the trailing CRC table
//! (`length - 4 * count`), so the frame never needs a separate block-area length.
//! A reader seeks directly to one contour, verifies only that block against its
//! own CRC, and leaves every other contour's bytes untouched. The directory row
//! payload CRC still covers the complete payload, so whole-glyph consumers
//! reject any damaged contour.

use super::encode::EncodeLimits;
use super::{Contour, Glyph, Point, Segment};
use crate::decode::DecodeLimits;
use crate::wire::{crc32, encode_signed, encode_unsigned, Code, Cursor, Fault, RecordKind, Result};

pub const OUTLINE_MARKER_V2: u8 = 0xa0 | RecordKind::Outline as u8;

/// Largest possible byte size of marker + contour count + directory length.
pub const FRAME_HEADER_MAX: usize = 1 + 5 + 5;

/// Encode one contour exactly as FCP1 does. Each contour block on its own is a
/// self-contained byte sequence, starting with its segment count.
pub fn encode_contour_block(contour: &Contour, output: &mut Vec<u8>) -> Result<()> {
    contour.validate()?;
    encode_unsigned(
        u32::try_from(contour.segments.len())
            .map_err(|_| Fault::new(Code::Budget, "segment count exceeds FCP integer"))?,
        output,
    );
    output.push(b'M');
    let mut previous = Point::ORIGIN;
    encode_point(&mut previous, contour.start, output)?;
    for &segment in &contour.segments {
        match segment {
            Segment::Line(end) => {
                output.push(b'L');
                encode_point(&mut previous, end, output)?;
            }
            Segment::Quadratic { control, end } => {
                output.push(b'Q');
                encode_point(&mut previous, control, output)?;
                encode_point(&mut previous, end, output)?;
            }
            Segment::Cubic { first, second, end } => {
                output.push(b'C');
                encode_point(&mut previous, first, output)?;
                encode_point(&mut previous, second, output)?;
                encode_point(&mut previous, end, output)?;
            }
        }
    }
    output.push(b'Z');
    Ok(())
}

fn encode_point(previous: &mut Point, next: Point, output: &mut Vec<u8>) -> Result<()> {
    next.validate()?;
    encode_signed(next.x - previous.x, output);
    encode_signed(next.y - previous.y, output);
    *previous = next;
    Ok(())
}

/// Build a complete FCP2 outline payload from its contours.
pub fn encode_outline_v2(contours: &[Contour], limits: EncodeLimits) -> Result<Vec<u8>> {
    if contours.is_empty() {
        return Err(Fault::new(Code::Shape, "outline requires at least one contour"));
    }
    if contours.len() > limits.commands_per_record / 3 {
        return Err(Fault::new(Code::Budget, "record contour limit exceeded"));
    }

    // Independently addressable contour blocks and their CRCs.
    let mut blocks = Vec::with_capacity(contours.len());
    let mut checksums = Vec::with_capacity(contours.len());
    let mut commands = 0_usize;
    for contour in contours {
        commands = commands
            .checked_add(contour.segments.len() + 2)
            .filter(|count| *count <= limits.commands_per_record)
            .ok_or_else(|| Fault::new(Code::Budget, "record command limit exceeded"))?;
        let mut block = Vec::new();
        encode_contour_block(contour, &mut block)?;
        checksums.push(crc32(&block));
        blocks.push(block);
    }

    // The directory is encoded first into a scratch buffer so its length is exact.
    // Header width depends on that length, which in turn shifts every offset; a
    // fixed-point iteration settles the length field width.
    let count = contours.len() as u32;
    let directory = build_directory(&blocks, count)?;
    let mut length_field = Vec::new();
    encode_unsigned(
        u32::try_from(directory.bytes.len())
            .map_err(|_| Fault::new(Code::Budget, "directory exceeds FCP2 length field"))?,
        &mut length_field,
    );
    let header_len = 1 + uleb_len(count) + length_field.len();
    debug_assert_eq!(directory.first_block_start, header_len + directory.bytes.len());

    let mut payload = Vec::new();
    payload.push(OUTLINE_MARKER_V2);
    encode_unsigned(count, &mut payload);
    payload.extend(&length_field);
    debug_assert_eq!(payload.len(), header_len);
    payload.extend(directory.bytes);
    for block in &blocks {
        payload.extend(block);
    }
    for checksum in &checksums {
        payload.extend(checksum.to_le_bytes());
    }

    if payload.len() > limits.record_bytes {
        return Err(Fault::new(Code::Budget, "record byte limit exceeded"));
    }
    Ok(payload)
}

struct Directory {
    bytes: Vec<u8>,
    first_block_start: usize,
}

/// Encode the offset directory. Entries are strictly increasing absolute payload
/// offsets, so their ULEB128 widths are nondecreasing and the last entry fixes
/// the directory length through a short fixed-point iteration.
fn build_directory(blocks: &[Vec<u8>], count: u32) -> Result<Directory> {
    let block_total: usize = blocks.iter().map(Vec::len).sum();
    let mut assumed_directory_len: usize = blocks.len(); // lower bound: one byte each
    loop {
        let length_field_len = uleb_len(
            u32::try_from(assumed_directory_len)
                .map_err(|_| Fault::new(Code::Budget, "directory exceeds FCP2 length field"))?,
        );
        let header_len = 1 + uleb_len(count) + length_field_len;
        let first_block_start = header_len
            .checked_add(assumed_directory_len)
            .ok_or_else(|| Fault::new(Code::Budget, "payload exceeds FCP2 offset field"))?;
        let mut bytes = Vec::with_capacity(assumed_directory_len);
        let mut at = first_block_start;
        for block in blocks {
            let offset = u32::try_from(at)
                .map_err(|_| Fault::new(Code::Budget, "payload exceeds FCP2 offset field"))?;
            encode_unsigned(offset, &mut bytes);
            at += block.len();
        }
        let last_end = first_block_start
            .checked_add(block_total)
            .ok_or_else(|| Fault::new(Code::Budget, "payload exceeds FCP2 offset field"))?;
        let _ = u32::try_from(last_end)
            .map_err(|_| Fault::new(Code::Budget, "payload exceeds FCP2 offset field"))?;
        if bytes.len() == assumed_directory_len {
            return Ok(Directory { bytes, first_block_start });
        }
        assumed_directory_len = bytes.len();
    }
}

fn uleb_len(mut value: u32) -> usize {
    let mut len = 1;
    while value >= 128 {
        value >>= 7;
        len += 1;
    }
    len
}

/// Location of one contour block inside an outline payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContourLocation {
    /// Absolute offset of the block within the package payload.
    pub offset: u32,
    /// Block length in bytes.
    pub length: u32,
    /// Absolute offset of the block's CRC-32 inside the trailing table.
    pub crc_offset: u32,
}

/// The decoded, but not yet block-parsed, address frame of an FCP2 outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineFrame {
    pub contour_count: usize,
    pub locations: Vec<ContourLocation>,
}

/// Frame header values needed before the offset directory can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub contour_count: u32,
    pub directory_len: u32,
    /// Payload offset immediately after the directory length field.
    pub header_end: u32,
}

impl FrameHeader {
    /// Bytes that always suffice to contain marker + contour count + directory
    /// length, capped at the available payload.
    pub fn max_prefix_len() -> usize {
        FRAME_HEADER_MAX
    }

    /// Parse the leading marker, contour count and directory length from a
    /// payload prefix. The prefix must contain at least the complete header;
    /// [`FRAME_HEADER_MAX`] bytes always suffice.
    pub fn parse(prefix: &[u8], base: u64) -> Result<Self> {
        let mut reader = Cursor::new(prefix, base);
        let marker_at = reader.position();
        if reader.byte()? != OUTLINE_MARKER_V2 {
            return Err(Fault::new(Code::Kind, "record marker disagrees with FCP2 outline")
                .at(marker_at));
        }
        let count_at = reader.position();
        let contour_count = reader.unsigned()?;
        if contour_count == 0 {
            return Err(Fault::new(Code::Shape, "contour count must be positive").at(count_at));
        }
        let len_at = reader.position();
        let directory_len = reader.unsigned()?;
        if directory_len == 0 {
            return Err(Fault::new(Code::Shape, "offset directory must not be empty").at(len_at));
        }
        Ok(Self {
            contour_count,
            directory_len,
            header_end: (reader.position() - base) as u32,
        })
    }
}

impl OutlineFrame {
    /// Parse the framing of a complete FCP2 outline payload.
    pub fn parse(bytes: &[u8], base: u64) -> Result<Self> {
        let header = FrameHeader::parse(bytes, base)?;
        let directory_end = header.header_end as usize + header.directory_len as usize;
        if directory_end > bytes.len() {
            return Err(Fault::new(Code::Truncated, "offset directory extends past the payload")
                .at(base + directory_end as u64));
        }
        let directory = &bytes[header.header_end as usize..directory_end];
        Self::from_directory(directory, base + header.header_end as u64, header, bytes.len())
    }

    /// Parse the offset directory once the frame header has been read separately.
    pub fn from_directory(
        directory: &[u8],
        base: u64,
        header: FrameHeader,
        payload_len: usize,
    ) -> Result<Self> {
        let count = header.contour_count as usize;
        let table_bytes = count
            .checked_mul(4)
            .ok_or_else(|| Fault::new(Code::Budget, "CRC table exceeds addressable bytes"))?;
        let table_start = payload_len
            .checked_sub(table_bytes)
            .filter(|start| *start >= header.header_end as usize + directory.len())
            .ok_or_else(|| Fault::new(Code::Truncated, "payload is too short for its CRC table"))?;
        let mut reader = Cursor::new(directory, base);
        let mut offsets = Vec::with_capacity(count);
        let first_block_offset = u64::from(header.header_end) + directory.len() as u64;
        for index in 0..count {
            let at = reader.position();
            let offset = u64::from(reader.unsigned()?);
            if offset >= table_start as u64 {
                return Err(Fault::new(Code::Range, "contour offset outside the block area").at(at));
            }
            if index == 0 {
                if offset != first_block_offset {
                    return Err(Fault::new(
                        Code::Shape,
                        "contour blocks must directly follow the directory",
                    )
                    .at(at));
                }
            } else if offset <= offsets[index - 1] {
                return Err(Fault::new(Code::Shape, "contour offsets must be strictly increasing")
                    .at(at));
            }
            offsets.push(offset);
        }
        reader.finish()?;

        let mut locations = Vec::with_capacity(count);
        for index in 0..count {
            let start = offsets[index];
            let end = if index + 1 < count {
                offsets[index + 1]
            } else {
                table_start as u64
            };
            let length = u32::try_from(end - start)
                .map_err(|_| Fault::new(Code::Budget, "contour block exceeds length field"))?;
            locations.push(ContourLocation {
                offset: start as u32,
                length,
                crc_offset: (table_start as u32) + (index as u32) * 4,
            });
        }
        Ok(Self { contour_count: count, locations })
    }
}

/// Parse one contour block. The block bytes must already be isolated and CRC-verified.
pub fn parse_contour_block(bytes: &[u8], base: u64, limits: DecodeLimits) -> Result<Contour> {
    let mut reader = Cursor::new(bytes, base);
    let count_offset = reader.position();
    let segments = reader.unsigned()? as usize;
    if segments == 0 {
        return Err(Fault::new(Code::Shape, "segment count must be positive").at(count_offset));
    }
    if segments as u64 > limits.commands_per_record {
        return Err(Fault::new(Code::Budget, "segment count exceeds record limit").at(count_offset));
    }
    expect(&mut reader, b'M')?;
    let mut previous = Point::ORIGIN;
    let start = read_delta(&mut reader, &mut previous)?;
    let mut commands = Vec::with_capacity(segments);
    for _ in 0..segments {
        let opcode_offset = reader.position();
        let command = match reader.byte()? {
            b'L' => Segment::Line(read_delta(&mut reader, &mut previous)?),
            b'Q' => Segment::Quadratic {
                control: read_delta(&mut reader, &mut previous)?,
                end: read_delta(&mut reader, &mut previous)?,
            },
            b'C' => Segment::Cubic {
                first: read_delta(&mut reader, &mut previous)?,
                second: read_delta(&mut reader, &mut previous)?,
                end: read_delta(&mut reader, &mut previous)?,
            },
            _ => return Err(Fault::new(Code::Shape, "expected L, Q or C").at(opcode_offset)),
        };
        commands.push(command);
    }
    expect(&mut reader, b'Z')?;
    reader.finish()?;
    Ok(Contour { start, segments: commands })
}

fn expect(reader: &mut Cursor<'_>, expected: u8) -> Result<()> {
    let position = reader.position();
    if reader.byte()? != expected {
        return Err(Fault::new(Code::Shape, format!("expected {}", expected as char)).at(position));
    }
    Ok(())
}

fn read_delta(reader: &mut Cursor<'_>, previous: &mut Point) -> Result<Point> {
    let offset = reader.position();
    let x = i64::from(previous.x) + i64::from(reader.signed()?);
    let y = i64::from(previous.y) + i64::from(reader.signed()?);
    let point = Point::checked(x, y).map_err(|fault| fault.at(offset))?;
    *previous = point;
    Ok(point)
}

/// Parse every block of an FCP2 outline payload. Each block is checked against
/// its own CRC first, so a damaged block is reported at its own position while
/// the frame and the remaining contours stay independently readable.
pub fn parse_outline_v2(bytes: &[u8], base: u64, limits: DecodeLimits) -> Result<Glyph> {
    let frame = OutlineFrame::parse(bytes, base)?;
    let mut contours = Vec::with_capacity(frame.contour_count);
    for location in &frame.locations {
        let start = location.offset as usize;
        let end = start + location.length as usize;
        let block = &bytes[start..end];
        let stored = u32::from_le_bytes(
            bytes[location.crc_offset as usize..location.crc_offset as usize + 4]
                .try_into()
                .expect("four CRC bytes"),
        );
        if crc32(block) != stored {
            return Err(Fault::new(Code::Checksum, "contour block CRC mismatch")
                .at(base + location.offset as u64));
        }
        contours.push(parse_contour_block(block, base + location.offset as u64, limits)?);
    }
    Ok(Glyph::Outline(contours))
}
