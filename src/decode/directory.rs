use super::DecodeLimits;
use crate::wire::{
    crc32, Code, Cursor, DirectoryRow, Fault, Header, RecordKind, Result, Span, DIRECTORY_ROW,
    HEADER_LEN,
};

#[derive(Clone, Debug)]
pub struct Entry {
    pub row: DirectoryRow,
    pub directory_offset: u64,
    span: Option<Span>,
    local_fault: Option<Fault>,
}

impl Entry {
    pub fn id(&self) -> u32 {
        self.row.id
    }

    pub fn kind(&self) -> Result<RecordKind> {
        RecordKind::parse(self.row.kind)
            .map_err(|fault| fault.at(self.directory_offset + 4).glyph(self.id()))
    }

    pub fn span(&self) -> Option<Span> {
        self.span
    }

    pub fn fault(&self) -> Option<&Fault> {
        self.local_fault.as_ref()
    }

    fn error(&self, code: Code, field: u64, detail: &str) -> Fault {
        Fault::new(code, detail).at(self.directory_offset + field).glyph(self.id())
    }

    fn decode_row(&mut self, header: Header, limits: DecodeLimits) {
        let span = self.row.span();
        match span {
            Ok(span) if self.row.length != 0 && span.start >= header.directory_end()
                && span.end <= header.total_bytes =>
            {
                self.span = Some(span);
            }
            _ => {
                self.local_fault = Some(self.error(Code::Range, 8, "invalid record span"));
                return;
            }
        }
        let supported_flags = self.row.flags == 0
            || (self.row.flags == crate::wire::ROW_FLAG_HALF_TRANSLATION
                && self.row.kind == RecordKind::Compound as u8);
        self.local_fault = if !supported_flags || self.row.reserved_before != 0 {
            Some(self.error(Code::Version, 5, "unsupported record flags"))
        } else if self.row.reserved_after != 0 {
            Some(self.error(Code::Version, 24, "reserved record field is nonzero"))
        } else if u64::from(self.row.length) > limits.record_bytes as u64 {
            Some(self.error(Code::Budget, 16, "record exceeds byte limit"))
        } else {
            self.kind().err()
        };
    }
}

#[derive(Debug)]
pub struct Index {
    pub header: Header,
    entries: Vec<Entry>,
}

impl Index {
    pub(super) fn parse(header: Header, bytes: &[u8], limits: DecodeLimits) -> Result<Self> {
        if bytes.len() as u64 != header.directory_end() - HEADER_LEN as u64 {
            return Err(Fault::new(Code::Truncated, "directory length does not match header").at(32));
        }
        if crc32(bytes) != header.directory_crc {
            return Err(Fault::new(Code::Checksum, "directory CRC mismatch").at(24));
        }
        let mut cursor = Cursor::new(bytes, HEADER_LEN as u64);
        let mut entries = Vec::with_capacity(bytes.len() / DIRECTORY_ROW);
        let mut prior = 0;
        while cursor.remaining() != 0 {
            let directory_offset = cursor.position();
            let row = DirectoryRow::read(&mut cursor)?;
            if row.id <= prior {
                return Err(Fault::new(Code::Directory, "IDs must be nonzero and strictly sorted")
                    .at(directory_offset).glyph(row.id));
            }
            prior = row.id;
            let mut entry = Entry { row, directory_offset, span: None, local_fault: None };
            entry.decode_row(header, limits);
            entries.push(entry);
        }
        quarantine_overlaps(&mut entries);
        Ok(Self { header, entries })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find(&self, id: u32) -> Option<&Entry> {
        self.entries.binary_search_by_key(&id, Entry::id).ok().map(|index| &self.entries[index])
    }

    pub fn ids(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.entries.iter().map(Entry::id)
    }
}

fn quarantine_overlaps(entries: &mut [Entry]) {
    let mut occupied: Vec<_> = entries.iter().enumerate()
        .filter_map(|(index, entry)| entry.span.map(|span| (span, index))).collect();
    occupied.sort_unstable();
    let mut first = 0;
    while first < occupied.len() {
        let mut frontier = occupied[first].0.end;
        let mut last = first + 1;
        while last < occupied.len() && occupied[last].0.start < frontier {
            frontier = frontier.max(occupied[last].0.end);
            last += 1;
        }
        if last - first > 1 {
            for &(_, index) in &occupied[first..last] {
                let entry = &mut entries[index];
                entry.local_fault = Some(entry.error(Code::Overlap, 8, "record intersects another span"));
            }
        }
        first = last;
    }
}
