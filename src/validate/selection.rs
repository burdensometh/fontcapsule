use crate::decode::Index;
use crate::wire::{Code, Fault, Result};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    Ids(Vec<u32>),
    Interval { first: u32, last: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionPlan {
    /// Includes explicit missing IDs so that they can be reported at the requested position.
    pub ids: Vec<u32>,
    pub missing: Vec<u32>,
}

pub fn plan_selection(index: &Index, selection: &Selection, maximum: usize) -> Result<SelectionPlan> {
    let mut ids = BTreeSet::new();
    match selection {
        Selection::All => {
            for id in index.ids() {
                add(&mut ids, id, maximum)?;
            }
        }
        Selection::Ids(requested) => {
            for &id in requested {
                if id == 0 {
                    return Err(Fault::new(Code::Input, "requested ID must be nonzero"));
                }
                add(&mut ids, id, maximum)?;
            }
        }
        Selection::Interval { first, last } => {
            if *first == 0 || first > last {
                return Err(Fault::new(Code::Input, "invalid inclusive selection interval"));
            }
            let start = index.entries().partition_point(|entry| entry.id() < *first);
            for entry in &index.entries()[start..] {
                if entry.id() > *last {
                    break;
                }
                add(&mut ids, entry.id(), maximum)?;
            }
        }
    }
    let missing = ids.iter().copied().filter(|&id| index.find(id).is_none()).collect();
    Ok(SelectionPlan { ids: ids.into_iter().collect(), missing })
}

fn add(ids: &mut BTreeSet<u32>, id: u32, maximum: usize) -> Result<()> {
    if ids.insert(id) && ids.len() > maximum {
        return Err(Fault::new(Code::Budget, "selected ID limit exceeded").glyph(id));
    }
    Ok(())
}
