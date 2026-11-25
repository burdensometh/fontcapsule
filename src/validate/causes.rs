use super::{Audit, Disposition};
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy)]
pub struct CauseLimits {
    pub groups: usize,
    pub examples_per_group: usize,
}

impl Default for CauseLimits {
    fn default() -> Self {
        Self {
            groups: 65_536,
            examples_per_group: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cause {
    pub kind: Code,
    pub source_glyph: u32,
    pub position: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CauseExample {
    pub root: u32,
    pub path: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CauseGroup {
    pub cause: Cause,
    pub affected_roots: usize,
    pub direct_reports: usize,
    pub propagated_reports: usize,
    pub examples: Vec<CauseExample>,
}

#[derive(Debug)]
pub struct CauseSummary {
    pub groups: Vec<CauseGroup>,
    pub limited: usize,
    pub absent: usize,
}

impl Audit {
    /// Group terminal corruption evidence by physical location and source glyph.
    /// Quotas and explicitly unknown root requests remain separate counts. A missing
    /// dependency inside an existing root still contributes its own cause group.
    pub fn causes(&self, limits: CauseLimits) -> Result<CauseSummary> {
        let mut groups = BTreeMap::<Cause, CauseGroup>::new();
        let mut limited = 0;
        let mut absent = 0;
        for root in &self.reports {
            match root.disposition {
                Disposition::Healthy | Disposition::Empty => continue,
                Disposition::Limited => {
                    limited += 1;
                    continue;
                }
                Disposition::Absent => {
                    absent += 1;
                    continue;
                }
                Disposition::Invalid => {}
            }
            let fault = root.fault.as_ref().ok_or_else(|| {
                Fault::new(Code::Input, "invalid report lacks a terminal fault").glyph(root.id)
            })?;
            let key = Cause {
                kind: fault.code,
                source_glyph: fault.glyph.unwrap_or(root.id),
                position: fault.position,
            };
            let has_room = groups.len() < limits.groups;
            let group = match groups.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    if !has_room {
                        return Err(Fault::new(Code::Budget, "cause group limit reached").glyph(root.id));
                    }
                    let cause = entry.key().clone();
                    entry.insert(CauseGroup {
                        cause,
                        affected_roots: 0,
                        direct_reports: 0,
                        propagated_reports: 0,
                        examples: Vec::new(),
                    })
                }
            };
            group.affected_roots += 1;
            if fault.path.len() > 1 {
                group.propagated_reports += 1;
            } else {
                group.direct_reports += 1;
            }
            if group.examples.len() < limits.examples_per_group {
                group.examples.push(CauseExample {
                    root: root.id,
                    path: fault.path.clone(),
                });
            }
        }
        Ok(CauseSummary {
            groups: groups.into_values().collect(),
            limited,
            absent,
        })
    }
}
