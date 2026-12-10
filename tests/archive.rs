use fontcapsule::authoring::{
    assemble, convert_units, encode_package, extract, read_recipe, write_recipe, AssemblyLimits,
    Component, Contour, DuplicatePolicy, EncodeLimits, ExtractLimits, Glyph, PackageSpec, Point,
    RecipeLimits, Segment, UnitLimits,
};
use fontcapsule::decode::{DecodeLimits, LayoutLimits, Package, PayloadMeter};
use fontcapsule::preview::{render_glyph, render_sheet, GlyphOptions, SheetOptions};
use fontcapsule::resolve::{
    dependencies, evaluate, evaluate_paired, expand, expand_paired, impact, check_units,
    DependencyLimits, ImpactLimits, NodeOrigin, ResolveLimits,
};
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

// --- Paired primary/fallback expansion -------------------------------------

fn spec_with(entries: Vec<(u32, Glyph)>, units: u16) -> PackageSpec {
    PackageSpec::new(units, entries)
}

fn rectangle(id: u32) -> (u32, Glyph) {
    let leaf = Contour::new(
        Point::new(0, 0),
        vec![
            Segment::Line(Point::new(10, 0)),
            Segment::Line(Point::new(10, 12)),
            Segment::Line(Point::new(0, 12)),
        ],
    )
    .unwrap();
    (id, Glyph::Outline(vec![leaf]))
}

#[test]
fn fallback_supplies_ids_absent_from_primary_and_origins_are_tagged() {
    // Primary holds compound 30 referencing 20 (present) and 11 (absent).
    let primary = spec_with(
        vec![
            rectangle(5),
            (
                30,
                Glyph::Compound(vec![
                    Component::identity(20),
                    Component { translation: Point::new(2, 3), ..Component::identity(11) },
                ]),
            ),
            (20, Glyph::Compound(vec![Component::identity(11)])),
        ],
        1000,
    );
    let fallback = spec_with(vec![rectangle(11), (7, Glyph::Empty)], 1000);
    let mut primary = open(bytes(&primary));
    let mut fallback = open(bytes(&fallback));
    check_units(&primary, &fallback).unwrap();

    let evaluation = evaluate_paired(&mut primary, &mut fallback, 30, ResolveLimits::default());
    let expansion = evaluation.outcome.unwrap();

    // Node 11 came from the fallback; every other node came from the primary.
    assert_eq!(expansion.origins[&30], NodeOrigin::Primary);
    assert_eq!(expansion.origins[&20], NodeOrigin::Primary);
    assert_eq!(expansion.origins[&11], NodeOrigin::Fallback);
    assert!(!expansion.origins.contains_key(&7));
    assert_eq!(expansion.dependencies(), [11u32, 20, 30].into_iter().collect());

    // Two contour contributions, one per occurrence of glyph 11.
    assert_eq!(expansion.contours.len(), 2);
    // Second occurrence carries the (2,3) translation from the primary compound.
    assert_eq!(expansion.contours[1].start, Point::new(2, 3));
}

#[test]
fn paired_expansion_matches_primary_geometry_for_independent_glyphs() {
    let primary = spec();
    let fallback = spec_with(vec![rectangle(99)], 1000);
    let mut primary_package = open(bytes(&primary));
    let mut fallback_package = open(bytes(&fallback));

    let alone = expand(&mut primary_package, 30, ResolveLimits::default()).unwrap();
    let paired = expand_paired(&mut primary_package, &mut fallback_package, 30, ResolveLimits::default()).unwrap();

    // Geometry and visited IDs are unchanged when the fallback is never consulted.
    assert_eq!(paired.contours, alone.contours);
    assert_eq!(paired.dependencies(), alone.dependencies);
    assert!(paired.origins.values().all(|origin| *origin == NodeOrigin::Primary));
}

#[test]
fn faulty_primary_record_is_reported_instead_of_falling_back() {
    let mut damaged = bytes(&spec_with(
        vec![
            rectangle(11),
            (30, Glyph::Compound(vec![Component::identity(11)])),
        ],
        1000,
    ));
    let suffix = open(damaged.clone()).entry(11).unwrap().row.offset as usize;
    damaged[suffix + 1] ^= 1;
    // The fallback offers a healthy record under the same ID 11.
    let fallback = spec_with(vec![rectangle(11)], 1000);

    let mut primary = open(damaged);
    let mut backup = open(bytes(&fallback));
    let fault = expand_paired(&mut primary, &mut backup, 30, ResolveLimits::default()).unwrap_err();

    // The primary fault wins; the healthy fallback copy is never used.
    assert_eq!(fault.code, Code::Checksum);
    assert_eq!(fault.glyph, Some(11));
    assert_eq!(fault.path, vec![30, 11]);
    assert_eq!(fault.path_origins, vec![NodeOrigin::Primary.label(), NodeOrigin::Primary.label()]);
}

#[test]
fn missing_from_both_packages_reports_the_full_origin_tagged_route() {
    let primary = spec_with(
        vec![(30, Glyph::Compound(vec![Component::identity(21)]))],
        1000,
    );
    let fallback = spec_with(
        vec![(21, Glyph::Compound(vec![Component::identity(40)]))],
        1000,
    );
    let mut primary = open(bytes(&primary));
    let mut backup = open(bytes(&fallback));

    let fault = expand_paired(&mut primary, &mut backup, 30, ResolveLimits::default()).unwrap_err();
    assert_eq!(fault.code, Code::Missing);
    assert_eq!(fault.glyph, Some(40));
    assert_eq!(fault.path, vec![30, 21, 40]);
    assert_eq!(
        fault.path_origins,
        vec![NodeOrigin::Primary.label(), NodeOrigin::Fallback.label(), NodeOrigin::Fallback.label()]
    );
    let rendered = fault.to_string();
    assert!(rendered.contains("path=30@p0/21@p1/40@p1"));
}

#[test]
fn cycles_closing_across_the_two_packages_are_rejected() {
    // Primary 30 -> fallback 21 -> primary 30.
    let primary = spec_with(
        vec![(30, Glyph::Compound(vec![Component::identity(21)]))],
        1000,
    );
    let fallback = spec_with(
        vec![(21, Glyph::Compound(vec![Component::identity(30)]))],
        1000,
    );
    let mut primary = open(bytes(&primary));
    let mut backup = open(bytes(&fallback));

    let fault = expand_paired(&mut primary, &mut backup, 30, ResolveLimits::default()).unwrap_err();
    assert_eq!(fault.code, Code::Cycle);
    assert_eq!(fault.path, vec![30, 21, 30]);
    assert_eq!(
        fault.path_origins,
        vec![NodeOrigin::Primary.label(), NodeOrigin::Fallback.label(), NodeOrigin::Primary.label()]
    );
}

#[test]
fn same_id_in_both_packages_is_a_distinct_physical_node_per_origin() {
    // Both packages define 21; primary 21 references fallback-served 31, and the
    // fallback's own 21 references itself. Only primary 21 is reachable here, and
    // the fallback's internal cycle must not contaminate the primary traversal.
    let primary = spec_with(
        vec![
            (30, Glyph::Compound(vec![Component::identity(21)])),
            (21, Glyph::Compound(vec![Component::identity(31)])),
        ],
        1000,
    );
    let fallback = spec_with(
        vec![
            (21, Glyph::Compound(vec![Component::identity(21)])),
            rectangle(31),
        ],
        1000,
    );
    let mut primary = open(bytes(&primary));
    let mut backup = open(bytes(&fallback));

    let expansion = expand_paired(&mut primary, &mut backup, 30, ResolveLimits::default()).unwrap();
    assert_eq!(expansion.origins[&21], NodeOrigin::Primary);
    assert_eq!(expansion.origins[&31], NodeOrigin::Fallback);
}

#[test]
fn paired_request_shares_one_read_meter_and_one_expansion_budget() {
    fn pair() -> (Package<Cursor<Vec<u8>>>, Package<Cursor<Vec<u8>>>) {
        let primary = spec_with(
            vec![(30, Glyph::Compound(vec![Component::identity(11)]))],
            1000,
        );
        let fallback = spec_with(vec![rectangle(11)], 1000);
        (open(bytes(&primary)), open(bytes(&fallback)))
    }

    // Baseline: the single meter bills reads from both packages together.
    let (mut primary, mut backup) = pair();
    let baseline = evaluate_paired(&mut primary, &mut backup, 30, ResolveLimits::default());
    assert!(baseline.outcome.is_ok());
    let total_bytes = baseline.work.payload_bytes;
    assert!(total_bytes > 0);
    assert_eq!(baseline.work.payload_reads, 2);

    // One shared byte less than the combined need must fail, proving the fallback
    // read is charged to the same request budget rather than a separate allowance.
    let (mut primary, mut backup) = pair();
    let tight = ResolveLimits {
        payload_bytes: total_bytes - 1,
        ..ResolveLimits::default()
    };
    let evaluation = evaluate_paired(&mut primary, &mut backup, 30, tight);
    assert_eq!(evaluation.outcome.unwrap_err().code, Code::Budget);

    // Visits are likewise shared: two nodes (30 primary, 11 fallback) need two visits.
    let (mut primary, mut backup) = pair();
    let one_visit = ResolveLimits { visits: 1, ..ResolveLimits::default() };
    let evaluation = evaluate_paired(&mut primary, &mut backup, 30, one_visit);
    assert_eq!(evaluation.outcome.unwrap_err().code, Code::Budget);
    assert_eq!(evaluation.work.nodes, 1);
}

#[test]
fn fallback_with_different_units_is_rejected_before_expansion() {
    let primary = spec_with(vec![rectangle(5)], 1000);
    let fallback = spec_with(vec![rectangle(11)], 2000);
    let primary = open(bytes(&primary));
    let fallback = open(bytes(&fallback));
    assert_eq!(check_units(&primary, &fallback).unwrap_err().code, Code::Input);
}
