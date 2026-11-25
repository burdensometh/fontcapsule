use super::Index;
use crate::wire::{Code, Fault, Result, Span};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy)]
pub struct LayoutLimits {
    pub intervals: usize,
    pub owner_links: usize,
}

impl Default for LayoutLimits {
    fn default() -> Self {
        Self {
            intervals: 200_000,
            owner_links: 400_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionKind {
    Unclaimed,
    Record(u32),
    Contested(Vec<u32>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub span: Span,
    pub kind: RegionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub payload: Span,
    pub regions: Vec<Region>,
    pub unclaimed_bytes: u64,
    pub contested_bytes: u64,
    pub uniquely_claimed_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BoundaryKind {
    End,
    Begin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Boundary {
    offset: u64,
    kind: BoundaryKind,
    owner: u32,
}

impl Index {
    /// Account for the entire payload address range without reading payload bytes.
    /// A record with a trusted in-range span still occupies space when its payload
    /// marker, flags or CRC fail. Rows without such a span never contribute.
    pub fn layout(&self, limits: LayoutLimits) -> Result<Layout> {
        let mut events = Vec::new();
        for entry in self.entries() {
            if let Some(span) = entry.span() {
                events.push(Boundary {
                    offset: span.start,
                    kind: BoundaryKind::Begin,
                    owner: entry.id(),
                });
                events.push(Boundary {
                    offset: span.end,
                    kind: BoundaryKind::End,
                    owner: entry.id(),
                });
            }
        }
        events.sort_unstable();

        let start = self.header.directory_end();
        let end = self.header.total_bytes;
        let mut ledger = Ledger {
            remaining_links: limits.owner_links,
            remaining_regions: limits.intervals,
            layout: Layout {
                payload: Span { start, end },
                regions: Vec::new(),
                unclaimed_bytes: 0,
                contested_bytes: 0,
                uniquely_claimed_bytes: 0,
            },
        };
        let mut active = BTreeSet::new();
        let mut cursor = start;
        for boundary in events {
            ledger.record(cursor, boundary.offset, &active)?;
            match boundary.kind {
                BoundaryKind::End => {
                    active.remove(&boundary.owner);
                }
                BoundaryKind::Begin => {
                    active.insert(boundary.owner);
                }
            }
            cursor = boundary.offset;
        }
        ledger.record(cursor, end, &active)?;
        Ok(ledger.layout)
    }
}

struct Ledger {
    remaining_links: usize,
    remaining_regions: usize,
    layout: Layout,
}

impl Ledger {
    fn record(&mut self, from: u64, to: u64, owners: &BTreeSet<u32>) -> Result<()> {
        if from == to {
            return Ok(());
        }
        if self.remaining_regions == 0 {
            return Err(Fault::new(Code::Budget, "layout interval budget reached").at(from));
        }
        if owners.len() > self.remaining_links {
            return Err(Fault::new(Code::Budget, "layout ownership budget reached").at(from));
        }
        let span = Span { start: from, end: to };
        let length = span.length();
        let kind = match owners.len() {
            0 => {
                self.layout.unclaimed_bytes += length;
                RegionKind::Unclaimed
            }
            1 => {
                self.layout.uniquely_claimed_bytes += length;
                RegionKind::Record(*owners.first().expect("one owner"))
            }
            _ => {
                self.layout.contested_bytes += length;
                RegionKind::Contested(owners.iter().copied().collect())
            }
        };
        self.remaining_regions -= 1;
        self.remaining_links -= owners.len();
        self.layout.regions.push(Region { span, kind });
        Ok(())
    }
}
