//! Indexed package reader. Only directory framing is validated at open time.
mod directory;
mod layout;
mod payload;
mod reader;

pub use directory::{Entry, Index};
pub use layout::{Layout, LayoutLimits, Region, RegionKind};
pub use reader::{DecodeLimits, Package, PayloadMeter, ReadReceipt};
pub use crate::provenance::{
    Provenance, ProvenanceLimits, RecordOrigin, SourceProvenance, FOOTER_LEN, PROVENANCE_VERSION,
    SECTION_MAGIC, FOOTER_MAGIC,
};
