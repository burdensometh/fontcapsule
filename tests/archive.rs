use fontcapsule::authoring::{
    assemble, convert_units, encode_package, extract, read_recipe, write_recipe, AssemblyLimits,
    Component, Contour, DuplicatePolicy, EncodeLimits, ExtractLimits, Glyph, PackageSpec, Point,
    RecipeLimits, Segment, UnitLimits,
};
use fontcapsule::decode::{DecodeLimits, LayoutLimits, Package, PayloadMeter};
use fontcapsule::preview::{render_glyph, render_sheet, GlyphOptions, SheetOptions};
use fontcapsule::resolve::{dependencies, evaluate, expand, impact, DependencyLimits, ImpactLimits, ResolveLimits};
use fontcapsule::validate::{
    audit, compare, measure, sample, AuditLimits, CauseLimits, Change, CompareLimits, Disposition,
    FillSample, GeometryMode, GeometryPolicy, SamplingOptions, Selection,
};
use fontcapsule::wire::{Code, Span};
use std::io::Cursor;

const SPECIMEN: &[u8] = include_bytes!("../testdata/specimen.fcr");

fn spec() -> PackageSpec {
    read_recipe(SPECIMEN, RecipeLimits::default()).unwrap()
}

fn bytes(spec: &PackageSpec) -> Vec<u8> {
    encode_package(spec, EncodeLimits::default()).unwrap()
}

fn open(bytes: Vec<u8>) -> Package<Cursor<Vec<u8>>> {
    Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap()
}

fn fixture() -> Package<Cursor<Vec<u8>>> {
    open(bytes(&spec()))
}

#[test]
fn canonical_package_and_recipe_preserve_curves_and_references() {
    let first = spec();
    let mut reordered = first.clone();
    reordered.entries.reverse();
    let encoded = bytes(&first);
    assert_eq!(encoded, bytes(&reordered));
    let rendered = write_recipe(&first, 8192).unwrap();
    assert_eq!(encoded, bytes(&read_recipe(rendered.as_bytes(), RecipeLimits::default()).unwrap()));
    let mut package = open(encoded);
    let mut reader = PayloadMeter::new(4096);
    let glyph = package.load(11, &mut reader).unwrap();
    let original = first.entries.iter().find(|(id, _)| *id == 11).unwrap();
    assert_eq!(glyph, original.1);
    assert_eq!(reader.receipt().payload_reads, 1);
    assert_eq!(package.index().ids().collect::<Vec<_>>(), [5, 7, 11, 20, 30]);
}

#[test]
fn crc_error_propagates_to_dependants_but_does_not_change_independent_glyphs() {
    let mut frozen = bytes(&spec());
    let suffix = open(frozen.clone()).entry(11).unwrap().row.offset as usize;
    frozen[suffix + 1] ^= 1;
    let mut package = open(frozen);
    let report = audit(&mut package, &Selection::All, AuditLimits::default()).unwrap();
    assert_eq!(
        report.reports.iter().map(|item| item.disposition).collect::<Vec<_>>(),
        [Disposition::Healthy, Disposition::Empty, Disposition::Invalid,
         Disposition::Invalid, Disposition::Invalid]
    );
    assert_eq!(report.reports[4].fault.as_ref().unwrap().path, [30, 20, 11]);
    let causes = report.causes(CauseLimits::default()).unwrap();
    assert_eq!(causes.groups.len(), 1);
    assert_eq!(causes.groups[0].direct_reports, 1);
    assert_eq!(causes.groups[0].propagated_reports, 2);
    assert_eq!(causes.groups[0].cause.position, Some(suffix as u64));
    let independent = expand(&mut package, 5, ResolveLimits::default()).unwrap();
    let geometry = measure(&independent.contours, GeometryPolicy::default()).unwrap();
    assert_eq!(geometry.area60, 7200);
}

#[test]
fn nested_rounding_and_occurrence_limits_are_independent() {
    let mut package = fixture();
    let resolved = evaluate(&mut package, 30, ResolveLimits::default());
    let work = resolved.work;
    let compound = resolved.outcome.unwrap();
    assert_eq!(work.nodes, 5);
    assert_eq!(work.commands, 18);
    assert_eq!(compound.contours.len(), 4);
    assert_eq!(compound.contours[0].start, Point::new(8, 9));
    assert_eq!(compound.contours[0].segments[0], Segment::Line(Point::new(0, 16)));
    assert_eq!(compound.contours[2].start, Point::new(-6, 0));

    let short = ResolveLimits { commands: 17, ..ResolveLimits::default() };
    let denied = evaluate(&mut package, 30, short);
    assert_eq!(denied.outcome.unwrap_err().code, Code::Budget);
    assert!(denied.work.commands <= 17);
    assert!(expand(&mut package, 30, ResolveLimits::default()).is_ok());
}

#[test]
fn viewport_and_sheet_include_empty_cells_and_fail_without_partial_svg() {
    let mut package = fixture();
    let outline = expand(&mut package, 5, ResolveLimits::default()).unwrap();
    let preview = render_glyph(&outline, GlyphOptions::default()).unwrap();
    assert!(preview.svg.contains("viewBox=\"-8 -20 26 28\""));
    assert!(preview.svg.contains("M0 0 L10 0 L10 12 L0 12 Z"));
    let empty = expand(&mut package, 7, ResolveLimits::default()).unwrap();
    assert!(render_glyph(&empty, GlyphOptions::default()).unwrap().svg.contains("data-status=\"empty\""));

    let requested = Selection::Ids(vec![9, 7, 5]);
    let sheet = render_sheet(&mut package, &requested, SheetOptions::default()).unwrap();
    assert_eq!(sheet.cells.iter().map(|item| item.id).collect::<Vec<_>>(), [5, 7, 9]);
    assert_eq!(sheet.cells[2].status, Disposition::Absent);
    assert!(sheet.svg.contains("id=\"g9\" data-status=\"absent\""));
    let tiny = SheetOptions { max_bytes: 20, ..SheetOptions::default() };
    assert_eq!(render_sheet(&mut package, &requested, tiny).unwrap_err().code, Code::Budget);
}

#[test]
fn dependencies_impact_slice_and_reopen_keep_the_same_active_geometry() {
    let mut source = fixture();
    let graph = dependencies(&mut source, &[30], DependencyLimits::default()).unwrap();
    let order = graph.order().unwrap();
    assert_eq!(order, [7, 11, 20, 30]);
    let impact = impact(&mut source, 7, ImpactLimits::default()).unwrap();
    assert_eq!(impact.direct_owners, [20]);
    assert_eq!(impact.witnesses[1].path, [30, 20, 7]);
    let subset = extract(&mut source, &[30], ExtractLimits::default()).unwrap();
    assert_eq!(subset.members.iter().copied().collect::<Vec<_>>(), [7, 11, 20, 30]);
    let mut subset = open(subset.bytes);
    let changes = compare(&mut source, &mut subset, Some(&[30, 5]), GeometryMode::DesignCoordinates, CompareLimits::default()).unwrap();
    assert_eq!(changes.changes, [(5, Change::Removed), (30, Change::Equal)]);
}

#[test]
fn package_layout_accounts_for_every_payload_byte() {
    let package = fixture();
    let layout = package.index().layout(LayoutLimits::default()).unwrap();
    assert_eq!(layout.payload, Span {
        start: package.index().header.directory_end(),
        end: package.index().header.total_bytes,
    });
    assert_eq!(layout.regions.len(), 5);
    assert_eq!(layout.payload.length(), layout.uniquely_claimed_bytes);
    assert_eq!(layout.unclaimed_bytes, 0);
    let limits = LayoutLimits { intervals: 1, ..LayoutLimits::default() };
    assert_eq!(package.index().layout(limits).unwrap_err().code, Code::Budget);
}

#[test]
fn exact_fill_observations_for_a_synthetic_rectangle() {
    let mut package = fixture();
    let outline = expand(&mut package, 5, ResolveLimits::default()).unwrap();
    let points = [Point::new(4, 4), Point::new(10, 2), Point::new(11, 5)];
    let report = sample(&outline, &points, SamplingOptions::default()).unwrap();
    assert_eq!(
        report.samples.iter().map(|sample| sample.fill).collect::<Vec<_>>(),
        [FillSample::Interior, FillSample::Boundary, FillSample::Exterior]
    );
    assert_eq!(report.samples[0].winding, Some(1));
    assert_eq!(report.samples[1].winding, None);
}

#[test]
fn assembly_resolves_complementary_packages_and_detects_namespace_conflict() {
    let base = spec();
    let a = PackageSpec::new(1000, base.entries.iter().filter(|(id, _)| *id <= 11).cloned().collect());
    let b = PackageSpec::new(1000, base.entries.iter().filter(|(id, _)| *id > 11).cloned().collect());
    let result = assemble(&mut [open(bytes(&a)), open(bytes(&b))], DuplicatePolicy::Reject, AssemblyLimits::default()).unwrap();
    assert_eq!(result.bytes, bytes(&base));
    let conflict_id = 5;
    let conflict = PackageSpec::new(1000, vec![(conflict_id, Glyph::Empty)]);
    let denied = assemble(&mut [open(bytes(&base)), open(bytes(&conflict))], DuplicatePolicy::ReuseIdentical, AssemblyLimits::default()).unwrap_err();
    assert_eq!(denied.glyph, Some(conflict_id));
}

#[test]
fn unit_change_checks_transformed_geometry_after_copying_integer_coordinates() {
    let leaf = Contour::new(Point::new(1, 0), vec![Segment::Line(Point::new(4, 0))]).unwrap();
    let half = Component { scale_x: 500, ..Component::identity(1) };
    let with_rounding = PackageSpec::new(1000, vec![
        (1, Glyph::Outline(vec![leaf])),
        (2, Glyph::Compound(vec![half])),
    ]);
    let mut source = open(bytes(&with_rounding));
    assert_eq!(convert_units(&mut source, 2000, UnitLimits::default()).unwrap_err().glyph, Some(2));

    let simple = PackageSpec::new(1000, vec![spec().entries.into_iter().find(|entry| entry.0 == 5).unwrap()]);
    let mut source = open(bytes(&simple));
    let converted = convert_units(&mut source, 2000, UnitLimits::default()).unwrap();
    let mut target = open(converted.bytes);
    assert!(compare(&mut source, &mut target, None, GeometryMode::EmNormalized, CompareLimits::default()).unwrap().equal());
}
