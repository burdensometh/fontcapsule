use super::{measure, plan_selection, GeometryMetrics, GeometryPolicy, Selection};
use crate::decode::Package;
use crate::resolve::{evaluate, Expansion, ResolveLimits, Work};
use crate::wire::{Code, Fault, RecordKind, Result};
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug)]
pub struct AuditLimits {
    pub roots: usize,
    pub total_commands: u64,
    pub total_read_bytes: u64,
    pub total_visits: u64,
    pub resolve: ResolveLimits,
    pub geometry: GeometryPolicy,
}

impl Default for AuditLimits {
    fn default() -> Self {
        Self {
            roots: 65_536,
            total_commands: 2_000_000,
            total_read_bytes: 64 * 1024 * 1024,
            total_visits: 400_000,
            resolve: ResolveLimits::default(),
            geometry: GeometryPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Healthy,
    Empty,
    Invalid,
    Limited,
    Absent,
}

impl Disposition {
    pub fn label(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Empty => "empty",
            Self::Invalid => "invalid",
            Self::Limited => "limited",
            Self::Absent => "absent",
        }
    }
}

#[derive(Debug)]
pub struct Certification {
    pub id: u32,
    pub source: Option<RecordKind>,
    pub disposition: Disposition,
    pub geometry: Option<GeometryMetrics>,
    pub dependencies: usize,
    pub work: Work,
    pub fault: Option<Fault>,
}

impl Certification {
    pub fn usable(&self) -> bool {
        matches!(self.disposition, Disposition::Healthy | Disposition::Empty)
    }

    fn rejection(id: u32, source: Option<RecordKind>, work: Work, fault: Fault) -> Self {
        let disposition = match fault.code {
            Code::Budget => Disposition::Limited,
            Code::Missing if fault.path.len() <= 1 => Disposition::Absent,
            _ => Disposition::Invalid,
        };
        Self {
            id,
            source,
            disposition,
            geometry: None,
            dependencies: 0,
            work,
            fault: Some(fault),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub healthy: usize,
    pub empty: usize,
    pub invalid: usize,
    pub limited: usize,
    pub absent: usize,
    pub commands: u64,
    pub payload_bytes: u64,
    pub payload_reads: u64,
    pub visits: u64,
    pub transformed_points: u64,
}

impl Totals {
    fn record(&mut self, report: &Certification) {
        match report.disposition {
            Disposition::Healthy => self.healthy += 1,
            Disposition::Empty => self.empty += 1,
            Disposition::Invalid => self.invalid += 1,
            Disposition::Limited => self.limited += 1,
            Disposition::Absent => self.absent += 1,
        }
        self.commands = self.commands.saturating_add(report.work.commands);
        self.payload_bytes = self.payload_bytes.saturating_add(report.work.payload_bytes);
        self.payload_reads = self.payload_reads.saturating_add(report.work.payload_reads);
        self.visits = self.visits.saturating_add(report.work.nodes);
        self.transformed_points = self.transformed_points.saturating_add(report.work.transformed_points);
    }
}

#[derive(Debug)]
pub struct Audit {
    pub units_per_em: u16,
    pub reports: Vec<Certification>,
    pub totals: Totals,
}

impl Audit {
    pub fn all_usable(&self) -> bool {
        self.reports.iter().all(Certification::usable)
    }
}

/// Audit roots in numeric order, with independent root state and bounded cumulative work.
pub fn audit<R: Read + Seek>(
    package: &mut Package<R>,
    selection: &Selection,
    limits: AuditLimits,
) -> Result<Audit> {
    let plan = plan_selection(package.index(), selection, limits.roots)?;
    let mut reports = Vec::with_capacity(plan.ids.len());
    let mut totals = Totals::default();
    for id in plan.ids {
        let mut remaining = limits.resolve;
        remaining.commands = remaining.commands.min(limits.total_commands - totals.commands);
        remaining.payload_bytes = remaining.payload_bytes.min(limits.total_read_bytes - totals.payload_bytes);
        remaining.visits = remaining.visits.min(limits.total_visits - totals.visits);
        let certification = certify(package, id, remaining, limits.geometry);
        totals.record(&certification);
        reports.push(certification);
    }
    Ok(Audit {
        units_per_em: package.index().header.units_per_em,
        reports,
        totals,
    })
}

pub fn certify<R: Read + Seek>(
    package: &mut Package<R>,
    id: u32,
    limits: ResolveLimits,
    policy: GeometryPolicy,
) -> Certification {
    let source = match package.entry(id) {
        Ok(entry) => entry.kind().ok(),
        Err(fault) => return Certification::rejection(id, None, Work::default(), fault),
    };
    let evaluation = evaluate(package, id, limits);
    match evaluation.outcome {
        Ok(expansion) => accepted(expansion, source, evaluation.work, policy),
        Err(fault) => Certification::rejection(id, source, evaluation.work, fault),
    }
}

fn accepted(
    expansion: Expansion,
    source: Option<RecordKind>,
    work: Work,
    policy: GeometryPolicy,
) -> Certification {
    let id = expansion.id;
    match measure(&expansion.contours, policy) {
        Ok(metrics) => Certification {
            id,
            source,
            disposition: if expansion.contours.is_empty() {
                Disposition::Empty
            } else {
                Disposition::Healthy
            },
            geometry: Some(metrics),
            dependencies: expansion.dependencies.len(),
            work,
            fault: None,
        },
        Err(fault) => Certification::rejection(id, source, work, fault.glyph(id).route(&[id])),
    }
}
