use super::{Code, Fault, Result};

#[derive(Clone, Copy)]
pub struct Cursor<'a> {
    bytes: &'a [u8],
    base: u64,
    index: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8], base: u64) -> Self {
        Self {
            bytes,
            base,
            index: 0,
        }
    }

    pub fn position(&self) -> u64 {
        self.base.saturating_add(self.index as u64)
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.index
    }

    pub fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let end = self.index.checked_add(size).filter(|end| *end <= self.bytes.len());
        let end = end.ok_or_else(|| {
            Fault::new(Code::Truncated, "field extends past the available bytes")
                .at(self.base.saturating_add(self.bytes.len() as u64))
        })?;
        let field = &self.bytes[self.index..end];
        self.index = end;
        Ok(field)
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn u64(&mut self) -> Result<u64> {
        let mut buffer = [0; 8];
        buffer.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(buffer))
    }

    pub fn unsigned(&mut self) -> Result<u32> {
        let start = self.position();
        let mut value = 0_u32;
        for index in 0..5 {
            let part = self.byte()?;
            if index == 4 && (part & 0xf0) != 0 {
                return Err(Fault::new(Code::Integer, "integer exceeds u32").at(start));
            }
            value |= u32::from(part & 0x7f) << (index * 7);
            if part & 0x80 == 0 {
                if index != 0 && part == 0 {
                    return Err(Fault::new(Code::Integer, "non-canonical integer").at(start));
                }
                return Ok(value);
            }
        }
        Err(Fault::new(Code::Integer, "unterminated integer").at(start))
    }

    pub fn signed(&mut self) -> Result<i32> {
        let raw = self.unsigned()?;
        Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
    }

    pub fn finish(self) -> Result<()> {
        if self.remaining() != 0 {
            return Err(Fault::new(Code::Trailing, "unused bytes in record").at(self.position()));
        }
        Ok(())
    }
}

pub fn encode_unsigned(mut value: u32, output: &mut Vec<u8>) {
    while value >= 128 {
        output.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

pub fn encode_signed(value: i32, output: &mut Vec<u8>) {
    let bits = ((value as u32) << 1) ^ ((value >> 31) as u32);
    encode_unsigned(bits, output);
}

const POLYNOMIAL: u32 = 0xedb8_8320;

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut index = 0;
    while index < table.len() {
        let mut entry = index as u32;
        let mut bit = 0;
        while bit < 8 {
            if entry & 1 != 0 {
                entry = (entry >> 1) ^ POLYNOMIAL;
            } else {
                entry >>= 1;
            }
            bit += 1;
        }
        table[index] = entry;
        index += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

/// IEEE CRC-32 of a complete frame. Framing integrity is separate from record validity.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in bytes {
        crc = (crc >> 8) ^ CRC_TABLE[((crc as u8) ^ byte) as usize];
    }
    !crc
}
