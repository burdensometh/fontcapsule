use super::print;
use fontcapsule::authoring::{
    Assembly, Component, Contour, Extraction, Glyph, Point, PublishReceipt, Segment,
    UnitConversion,
};
use fontcapsule::decode::{Entry, Layout, RegionKind};
use fontcapsule::preview::Sheet;
use fontcapsule::resolve::{DependencyGraph, Expansion, ImpactReport, Work};
use fontcapsule::validate::{
    Audit, Attribution, Bounds, CauseSummary, Certification, Change, Comparison, DifferenceCause,
    Disposition, GeometryChange, SampleReport, SourceCommand,
};
use fontcapsule::wire::{Fault, Result};
use std::fmt;
use std::io::Write;

pub fn published(
    output: &mut impl Write,
    kind: &str,
    receipt: &PublishReceipt,
    records: usize,
) -> Result<()> {
    print(
        output,
        format_args!(
            "published\t{kind}\tbytes={}\trecords={records}\tdirectory_synced={}\n",
            receipt.bytes, receipt.directory_synced
        ),
    )
}

pub fn entry(output: &mut impl Write, entry: &Entry) -> Result<()> {
    let row = entry.row;
    let kind = entry.kind().map_or("unknown", |kind| kind.label());
    print(
        output,
        format_args!(
            "entry\t{}\t{kind}\trow={}\tstart={}\tlength={}\tcrc={:08x}",
            row.id, entry.directory_offset, row.offset, row.length, row.payload_crc
        ),
    )?;
    match entry.fault() {
        Some(fault) => print(output, format_args!("\t{}\n", fault)),
        None => print(output, format_args!("\tindexed\n")),
    }
}

pub fn layout(output: &mut impl Write, layout: &Layout) -> Result<()> {
    for region in &layout.regions {
        let start = region.span.start;
        let end = region.span.end;
        let label = match &region.kind {
            RegionKind::Unclaimed => "unclaimed",
            RegionKind::Record(_) => "record",
            RegionKind::Contested(_) => "contested",
        };
        print(output, format_args!("region\t{start}\t{end}\t{label}"))?;
        match &region.kind {
            RegionKind::Unclaimed => {}
            RegionKind::Record(id) => print(output, format_args!("\t{id}"))?,
            RegionKind::Contested(ids) => print(output, format_args!("\t{}", List::new(ids, ",")))?,
        }
        print(output, format_args!("\n"))?;
    }
    print(
        output,
        format_args!(
            "layout\tunique={}\tcontested={}\tunclaimed={}\n",
            layout.uniquely_claimed_bytes, layout.contested_bytes, layout.unclaimed_bytes
        ),
    )
}

struct List<'a> {
    entries: &'a [u32],
    delimiter: &'a str,
}

impl<'a> List<'a> {
    fn new(entries: &'a [u32], delimiter: &'a str) -> Self {
        Self { entries, delimiter }
    }
}

impl fmt::Display for List<'_> {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, entry) in self.entries.iter().enumerate() {
            if index != 0 {
                output.write_str(self.delimiter)?;
            }
            write!(output, "{entry}")?;
        }
        Ok(())
    }
}

pub fn glyph(output: &mut impl Write, id: u32, glyph: &Glyph) -> Result<()> {
    print(output, format_args!("record\t{id}\t{}\n", glyph.kind().label()))?;
    match glyph {
        Glyph::Empty => Ok(()),
        Glyph::Outline(contours) => strokes(output, contours),
        Glyph::Compound(parts) => {
            for (index, part) in parts.iter().enumerate() {
                print(
                    output,
                    format_args!(
                        "part\t{}\t{}\t{}\t{}\t{}\t{}\n",
                        index + 1, part.target, part.scale_x, part.scale_y,
                        part.translation.x, part.translation.y
                    ),
                )?;
            }
            Ok(())
        }
    }
}

pub fn expansion(output: &mut impl Write, expansion: &Expansion) -> Result<()> {
    let dependencies = expansion.dependencies.iter().copied().collect::<Vec<_>>();
    print(
        output,
        format_args!(
            "expansion\t{}\tunits={}\tcontours={}\tdependencies={}\n",
            expansion.id, expansion.units_per_em, expansion.contours.len(),
            List::new(&dependencies, ",")
        ),
    )?;
    strokes(output, &expansion.contours)
}

fn strokes(output: &mut impl Write, contours: &[Contour]) -> Result<()> {
    for (index, contour) in contours.iter().enumerate() {
        print(output, format_args!("contour\t{}\n", index + 1))?;
        print(output, format_args!("M\t{}\n", Coordinates(contour.start)))?;
        for &command in &contour.segments {
            match command {
                Segment::Line(end) => print(output, format_args!("L\t{}\n", Coordinates(end)))?,
                Segment::Quadratic { control, end } => print(
                    output,
                    format_args!("Q\t{}\t{}\n", Coordinates(control), Coordinates(end)),
                )?,
                Segment::Cubic { first, second, end } => print(
                    output,
                    format_args!(
                        "C\t{}\t{}\t{}\n", Coordinates(first), Coordinates(second), Coordinates(end)
                    ),
                )?,
            }
        }
        print(output, format_args!("Z\n"))?;
    }
    Ok(())
}

struct Coordinates(Point);

impl fmt::Display for Coordinates {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(output, "{}\t{}", self.0.x, self.0.y)
    }
}

pub fn dependency_graph(
    output: &mut impl Write,
    graph: &DependencyGraph,
    order: &Result<Vec<u32>>,
) -> Result<()> {
    print(
        output,
        format_args!(
            "deps\troots={}\tnodes={}\tedges={}\tbytes={}\n",
            List::new(&graph.roots, ","), graph.reachable.len(), graph.edges.len(),
            graph.read.payload_bytes
        ),
    )?;
    for edge in &graph.edges {
        print(output, format_args!("edge\t{}\t{}\t{}\n", edge.parent, edge.position + 1, edge.child))?;
    }
    for (id, fault) in &graph.faults {
        print(output, format_args!("unreadable\t{id}\t{fault}\n"))?;
    }
    match order {
        Ok(ids) => print(output, format_args!("order\t{}\n", List::new(ids, ","))),
        Err(fault) => print(output, format_args!("order\t{fault}\n")),
    }
}

pub fn impact(output: &mut impl Write, report: &ImpactReport) -> Result<()> {
    print(
        output,
        format_args!(
            "impact\t{}\tpresent={}\tdirect={}\tedges={}\tbytes={}\n",
            report.target, report.target_present, List::new(&report.direct_owners, ","),
            report.inspected_edges, report.inspected_bytes
        ),
    )?;
    for witness in &report.witnesses {
        print(
            output,
            format_args!("owner\t{}\t{}\n", witness.owner, List::new(&witness.path, "/")),
        )?;
    }
    for (id, fault) in &report.unresolved {
        print(output, format_args!("unreadable\t{id}\t{fault}\n"))?;
    }
    Ok(())
}

struct Extent(Option<Bounds>);

impl fmt::Display for Extent {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => output.write_str("none"),
            Some(bounds) => write!(
                output, "{},{},{},{}", bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y
            ),
        }
    }
}

struct WorkSummary(Work);

impl fmt::Display for WorkSummary {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            output,
            "visits={}\tcommands={}\ttransform_points={}\tbytes={}\treads={}\tdepth={}",
            self.0.nodes, self.0.commands, self.0.transformed_points,
            self.0.payload_bytes, self.0.payload_reads, self.0.deepest
        )
    }
}

pub fn audit(output: &mut impl Write, audit: &Audit, details: bool) -> Result<()> {
    for report in &audit.reports {
        certification(output, report, details)?;
    }
    let totals = &audit.totals;
    print(
        output,
        format_args!(
            "summary\tunits={}\thealthy={}\tempty={}\tinvalid={}\tlimited={}\tabsent={}\tcommands={}\tvisits={}\tbytes={}\treads={}\n",
            audit.units_per_em, totals.healthy, totals.empty, totals.invalid, totals.limited,
            totals.absent, totals.commands, totals.visits, totals.payload_bytes, totals.payload_reads
        ),
    )
}

pub fn causes(output: &mut impl Write, summary: &CauseSummary) -> Result<()> {
    for group in &summary.groups {
        let position = group.cause.position
            .map_or_else(|| String::from("none"), |offset| offset.to_string());
        print(
            output,
            format_args!(
                "cause\t{}\t{}\toffset={position}\taffected={}\tdirect={}\tpropagated={}\n",
                group.cause.kind.label(), group.cause.source_glyph, group.affected_roots,
                group.direct_reports, group.propagated_reports
            ),
        )?;
        for example in &group.examples {
            print(
                output,
                format_args!(
                    "witness\t{}\t{}\t{}\n",
                    group.cause.source_glyph, example.root, List::new(&example.path, "/")
                ),
            )?;
        }
    }
    print(
        output,
        format_args!(
            "causes\tgroups={}\tlimited={}\tabsent={}\n",
            summary.groups.len(), summary.limited, summary.absent
        ),
    )
}

fn certification(output: &mut impl Write, report: &Certification, details: bool) -> Result<()> {
    let source = report.source.map_or("unknown", |kind| kind.label());
    print(
        output,
        format_args!(
            "audit\t{}\t{}\t{source}\t{}", report.id, report.disposition.label(), WorkSummary(report.work)
        ),
    )?;
    if let Some(fault) = &report.fault {
        print(output, format_args!("\t{fault}"))?;
    }
    if let Some(geometry) = &report.geometry {
        print(
            output,
            format_args!(
                "\thull={}\tendpoints={}\tarea60={}\tsignature={:016x}\tdependencies={}",
                Extent(geometry.hull), Extent(geometry.endpoints), geometry.area60,
                geometry.signature, report.dependencies
            ),
        )?;
        if details {
            print(output, format_args!("\n"))?;
            for (index, contour) in geometry.contours.iter().enumerate() {
                print(
                    output,
                    format_args!(
                        "shape\t{}\t{}\thull={}\tendpoints={}\tarea60={}\tpoints={}\tcontrol_l1={}\tstationary={}\n",
                        report.id, index + 1, Extent(Some(contour.hull)),
                        Extent(Some(contour.endpoints)), contour.area60, contour.points,
                        contour.control_length_l1, contour.stationary_commands
                    ),
                )?;
            }
            return Ok(());
        }
    }
    print(output, format_args!("\n"))
}

pub fn sheet(output: &mut impl Write, sheet: &Sheet) -> Result<()> {
    print(output, format_args!("sheet\twidth={}\theight={}\n", sheet.width, sheet.height))?;
    for cell in &sheet.cells {
        print(
            output,
            format_args!(
                "cell\t{}\t{}\tx={}\ty={}\t{}", cell.id, cell.status.label(), cell.x, cell.y,
                WorkSummary(cell.work)
            ),
        )?;
        match &cell.fault {
            Some(fault) => print(output, format_args!("\t{fault}\n"))?,
            None if cell.status == Disposition::Healthy => {
                print(output, format_args!("\thull={}\n", Extent(cell.hull)))?
            }
            None => print(output, format_args!("\n"))?,
        }
    }
    Ok(())
}

pub fn extraction(output: &mut impl Write, extracted: &Extraction) -> Result<()> {
    let members = extracted.members.iter().copied().collect::<Vec<_>>();
    print(
        output,
        format_args!(
            "closure\troots={}\tmembers={}\tdiscovery_bytes={}\tcopy_bytes={}\n",
            List::new(&extracted.roots, ","), List::new(&members, ","),
            extracted.discovery_reads.payload_bytes, extracted.export_reads.payload_bytes
        ),
    )
}

pub fn comparison(output: &mut impl Write, comparison: &Comparison) -> Result<()> {
    for (id, change) in &comparison.changes {
        match change {
            Change::Equal => print(output, format_args!("compare\t{id}\tequal\n"))?,
            Change::Added => print(output, format_args!("compare\t{id}\tadded\n"))?,
            Change::Removed => print(output, format_args!("compare\t{id}\tremoved\n"))?,
            Change::Changed(change) => {
                print(output, format_args!("compare\t{id}\tchanged\t{}\n", change.difference))?;
                side(output, *id, "left", &change.left)?;
                side(output, *id, "right", &change.right)?;
                cause(output, *id, change)?;
            }
            Change::Unavailable { left, right } => {
                print(output, format_args!("compare\t{id}\tunavailable"))?;
                fault_side(output, "left", left)?;
                fault_side(output, "right", right)?;
                print(output, format_args!("\n"))?;
            }
        }
    }
    print(
        output,
        format_args!(
            "compare_work\tcommands={}\tvisits={}\tbytes={}\n",
            comparison.commands, comparison.visits, comparison.bytes
        ),
    )
}

fn side(output: &mut impl Write, id: u32, label: &str, attribution: &Option<Attribution>) -> Result<()> {
    let Some(attribution) = attribution else { return Ok(()) };
    let placement = &attribution.placement;
    print(
        output,
        format_args!(
            "{label}\t{id}\tsource={}\tcontour={}\tvia=",
            placement.source, placement.contour
        ),
    )?;
    if placement.steps.is_empty() {
        print(output, format_args!("-"))?;
    } else {
        let mut parent = id;
        for (index, step) in placement.steps.iter().enumerate() {
            if index != 0 {
                print(output, format_args!("/"))?;
            }
            let component = step.component;
            print(
                output,
                format_args!(
                    "{parent}#{}:{},{},{},{}",
                    step.position, component.scale_x, component.scale_y,
                    component.translation.x, component.translation.y
                ),
            )?;
            parent = component.target;
        }
    }
    match attribution.command {
        Some(SourceCommand::Start(point)) => {
            print(output, format_args!("\tM\t{}\t{}\n", point.x, point.y))
        }
        Some(SourceCommand::Segment(segment)) => {
            print(output, format_args!("\t"))?;
            match segment {
                Segment::Line(end) => print(output, format_args!("L\t{}\n", Coordinates(end)))?,
                Segment::Quadratic { control, end } => print(
                    output,
                    format_args!("Q\t{}\t{}\n", Coordinates(control), Coordinates(end)),
                )?,
                Segment::Cubic { first, second, end } => print(
                    output,
                    format_args!(
                        "C\t{}\t{}\t{}\n",
                        Coordinates(first), Coordinates(second), Coordinates(end)
                    ),
                )?,
            }
            Ok(())
        }
        None => print(output, format_args!("\tabsent\n")),
    }
}

fn cause(output: &mut impl Write, id: u32, change: &GeometryChange) -> Result<()> {
    match change.cause {
        Some(DifferenceCause::Source) => print(output, format_args!("cause\t{id}\tsource\n")),
        Some(DifferenceCause::Rounding) => print(output, format_args!("cause\t{id}\trounding\n")),
        Some(DifferenceCause::Transform { step }) => {
            let left = step_component(change.left.as_ref(), step);
            let right = step_component(change.right.as_ref(), step);
            print(
                output,
                format_args!(
                    "cause\t{id}\ttransform\tstep={step}\tleft={}\tright={}\n",
                    ComponentFields(left), ComponentFields(right)
                ),
            )
        }
        None => Ok(()),
    }
}

fn step_component(attribution: Option<&Attribution>, step: usize) -> Option<Component> {
    attribution?.placement.steps.get(step - 1).map(|step| step.component)
}

struct ComponentFields(Option<Component>);

impl fmt::Display for ComponentFields {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(component) => write!(
                output,
                "{},{},{},{}",
                component.scale_x, component.scale_y,
                component.translation.x, component.translation.y
            ),
            None => output.write_str("absent"),
        }
    }
}

fn fault_side(output: &mut impl Write, side: &str, fault: &Option<Fault>) -> Result<()> {
    if let Some(fault) = fault {
        print(output, format_args!("\t{side}={fault}"))?;
    }
    Ok(())
}

pub fn sample(output: &mut impl Write, id: u32, report: &SampleReport) -> Result<()> {
    for reading in &report.samples {
        print(output, format_args!(
            "sample\t{id}\t{}\t{}",
            Coordinates(reading.at),
            reading.fill.label()
        ))?;
        match reading.winding {
            Some(winding) => print(output, format_args!("\twinding={winding}\n"))?,
            None => print(output, format_args!("\twinding=uncertain\n"))?,
        }
    }
    print(output, format_args!(
        "sample_work\tsubdivisions={}\tvertices={}\tedge_tests={}\n",
        report.subdivisions, report.vertices, report.edge_tests
    ))
}

pub fn assembly(output: &mut impl Write, assembly: &Assembly) -> Result<()> {
    print(output, format_args!(
        "assembly\tunits={}\tsource_bytes={}\n",
        assembly.units_per_em, assembly.source_bytes
    ))?;
    for origin in &assembly.origins {
        print(output, format_args!("origin\t{}\tprimary={}", origin.id, origin.primary))?;
        for source in &origin.equivalent {
            print(output, format_args!("\t{source}"))?;
        }
        print(output, format_args!("\n"))?;
    }
    Ok(())
}

pub fn conversion(output: &mut impl Write, conversion: &UnitConversion) -> Result<()> {
    print(output, format_args!(
        "units\tfrom={}\tto={}\trecords={}\tpoints={}\tread_bytes={}\tcheck_commands={}\n",
        conversion.previous_units,
        conversion.target_units,
        conversion.records,
        conversion.converted_points,
        conversion.copied_bytes,
        conversion.comparison_commands
    ))
}
