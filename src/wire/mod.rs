//! Physical layout and bounded byte primitives.
mod cursor;
mod format;

pub use cursor::{crc32, encode_signed, encode_unsigned, Cursor};
pub use format::{
    build_header, DirectoryRow, Header, RecordKind, Span, DIRECTORY_ROW,
    HEADER_FLAG_HALF_TRANSLATIONS, HEADER_LEN, MAGIC, ROW_FLAG_HALF_TRANSLATION,
    SUPPORTED_HEADER_FLAGS,
};

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Code {
    Magic,
    Version,
    Header,
    Directory,
    Checksum,
    Range,
    Overlap,
    Kind,
    Truncated,
    Integer,
    Trailing,
    Shape,
    Coordinate,
    Missing,
    Cycle,
    Budget,
    Io,
    Input,
}

impl Code {
    pub fn label(self) -> &'static str {
        match self {
            Self::Magic => "magic",
            Self::Version => "version",
            Self::Header => "header",
            Self::Directory => "directory",
            Self::Checksum => "checksum",
            Self::Range => "range",
            Self::Overlap => "overlap",
            Self::Kind => "kind",
            Self::Truncated => "truncated",
            Self::Integer => "integer",
            Self::Trailing => "trailing",
            Self::Shape => "shape",
            Self::Coordinate => "coordinate",
            Self::Missing => "missing",
            Self::Cycle => "cycle",
            Self::Budget => "budget",
            Self::Io => "io",
            Self::Input => "input",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub code: Code,
    pub position: Option<u64>,
    pub glyph: Option<u32>,
    pub path: Vec<u32>,
    pub detail: String,
}

impl Fault {
    pub fn new(code: Code, detail: impl Into<String>) -> Self {
        Self {
            code,
            position: None,
            glyph: None,
            path: Vec::new(),
            detail: detail.into(),
        }
    }

    pub fn at(mut self, position: u64) -> Self {
        self.position = Some(position);
        self
    }

    pub fn glyph(mut self, id: u32) -> Self {
        self.glyph = Some(id);
        self
    }

    pub fn route(mut self, path: &[u32]) -> Self {
        self.path = path.to_vec();
        self
    }

    pub fn io(operation: &str, error: std::io::Error) -> Self {
        Self::new(Code::Io, format!("{operation}: {error}"))
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.code.label())?;
        if let Some(id) = self.glyph {
            write!(formatter, " glyph={id}")?;
        }
        if let Some(offset) = self.position {
            write!(formatter, " offset={offset}")?;
        }
        if !self.path.is_empty() {
            write!(formatter, " path=")?;
            for (index, id) in self.path.iter().enumerate() {
                if index > 0 {
                    write!(formatter, "/")?;
                }
                write!(formatter, "{id}")?;
            }
        }
        write!(formatter, " {}", self.detail)
    }
}

impl std::error::Error for Fault {}

pub type Result<T> = std::result::Result<T, Fault>;
