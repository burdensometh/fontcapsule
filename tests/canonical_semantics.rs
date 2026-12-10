//! End-to-end checks for reproducible canonical packages and canonical compare.
use fontcapsule::authoring::{
    canonicalize_spec, encode_package, Contour, Glyph, PackageSpec, Point, Segment,
};
use fontcapsule::decode::{DecodeLimits, Package};
use fontcapsule::validate::{
    check_geometry_canonical, compare, compare_semantic, Change, CompareLimits, GeometryMode,
    OutlineDifference,
};
use std::io::Cursor;

fn line_contour(start: (i32, i32), ends: &[(i32, i32)]) -> Contour {
    Contour {
        start: Point::new(start.0, start.1),
        segments: ends
            .iter()
            .map(|&(x, y)| Segment::Line(Point::new(x, y)))
            .collect(),
    }
}

fn spec_with(id: u32, glyph: Glyph) -> PackageSpec {
    PackageSpec::new(1000, vec![(id, glyph)])
}

fn encode(spec: &PackageSpec) -> Vec<u8> {
    encode_package(spec, Default::default()).unwrap()
}

fn open(bytes: Vec<u8>) -> Package<Cursor<Vec<u8>>> {
    Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap()
}

fn rectangle_a() -> Contour {
    line_contour((0, 0), &[(10, 0), (10, 10), (0, 10)])
}

/// Same oriented rectangle, new pen start at (10, 0); the closing bottom run is
/// split at (5, 0) and written explicitly back to the move point before Z.
fn rectangle_b() -> Contour {
    line_contour((10, 0), &[(10, 10), (0, 10), (0, 0), (5, 0), (10, 0)])
}

fn rectangle_reversed() -> Contour {
    line_contour((0, 0), &[(0, 10), (10, 10), (10, 0)])
}

fn spike() -> Contour {
    line_contour(
        (0, 0),
        &[(10, 0), (5, 0), (10, 0), (10, 10), (0, 10)],
    )
}

fn spike_variant() -> Contour {
    line_contour(
        (10, 10),
        &[(0, 10), (0, 0), (3, 0), (10, 0), (5, 0), (10, 0)],
    )
}

#[test]
fn exact_compare_still_flags_start_and_split_as_changes() {
    let mut left = open(encode(&spec_with(5, Glyph::Outline(vec![rectangle_a()]))));
    let mut right = open(encode(&spec_with(5, Glyph::Outline(vec![rectangle_b()]))));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::DesignCoordinates,
        CompareLimits::default(),
    )
    .unwrap();
    assert_eq!(
        report.changes,
        vec![(
            5,
            Change::Changed(OutlineDifference::Start { contour: 1 })
        )]
    );
}

#[test]
fn canonical_compare_accepts_rotation_and_collinear_split() {
    let spec_a = spec_with(5, Glyph::Outline(vec![rectangle_a()]));
    let spec_b = spec_with(5, Glyph::Outline(vec![rectangle_b()]));
    let mut left = open(encode(&spec_a));
    let mut right = open(encode(&spec_b));

    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::Canonical,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(report.equal(), "canonical compare must agree: {report:?}");

    // The dedicated semantic entry with design coordinate mode behaves alike.
    let mut left = open(encode(&spec_a));
    let mut right = open(encode(&spec_b));
    let report = compare_semantic(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::DesignCoordinates,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(report.equal());
}

#[test]
fn canonical_packages_are_byte_reproducible_across_spellings() {
    let spec_a = spec_with(5, Glyph::Outline(vec![rectangle_a()]));
    let spec_b = spec_with(5, Glyph::Outline(vec![rectangle_b()]));
    let default_b = encode(&spec_b);
    let canonical_a = canonicalize_spec(spec_a);
    let canonical_b = canonicalize_spec(spec_b);
    assert_eq!(encode(&canonical_a), encode(&canonical_b));

    // The opt-in canonical write of the non-canonical spelling is normalized,
    // while the default write of that spelling keeps its original bytes.
    let canonical_b_bytes = encode(&canonical_b);
    assert_ne!(default_b, canonical_b_bytes);

    // Re-canonicalizing the canonical package specification is a fixed point.
    let again = canonicalize_spec(canonical_b.clone());
    assert_eq!(encode(&canonical_b), encode(&canonicalize_spec(again)));
}

#[test]
fn reversed_traversal_is_still_reported_as_orientation_change() {
    let spec_a = spec_with(5, Glyph::Outline(vec![rectangle_a()]));
    let spec_c = spec_with(5, Glyph::Outline(vec![rectangle_reversed()]));

    let expansion_a = fontcapsule::resolve::expand(
        &mut open(encode(&spec_a)),
        5,
        Default::default(),
    )
    .unwrap();
    let expansion_c = fontcapsule::resolve::expand(
        &mut open(encode(&spec_c)),
        5,
        Default::default(),
    )
    .unwrap();
    assert_eq!(
        check_geometry_canonical(&expansion_a, &expansion_c, GeometryMode::Canonical),
        Some(OutlineDifference::Orientation { contour: 1 })
    );

    let mut left = open(encode(&spec_a));
    let mut right = open(encode(&spec_c));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::Canonical,
        CompareLimits::default(),
    )
    .unwrap();
    assert_eq!(
        report.changes,
        vec![(
            5,
            Change::Changed(OutlineDifference::Orientation { contour: 1 })
        )]
    );

    // Default exact comparison still sees the first command mismatch.
    let mut left = open(encode(&spec_a));
    let mut right = open(encode(&spec_c));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::DesignCoordinates,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(matches!(
        &report.changes[0].1,
        Change::Changed(OutlineDifference::Command { contour: 1, command: 1 })
    ));
}

#[test]
fn same_line_turnback_is_distinguished_from_plain_outline() {
    let spike_spec = spec_with(5, Glyph::Outline(vec![spike()]));
    let spike_variant_spec = spec_with(5, Glyph::Outline(vec![spike_variant()]));
    let plain_spec = spec_with(5, Glyph::Outline(vec![rectangle_a()]));

    // Two spellings of the same turn-back contour are canonically equal.
    let mut left = open(encode(&spike_spec));
    let mut right = open(encode(&spike_variant_spec));
    assert!(compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::Canonical,
        CompareLimits::default()
    )
    .unwrap()
    .equal());

    // The turn-back contour differs from the plain rectangle and is not merely
    // an orientation reversal of it.
    let mut left = open(encode(&spike_spec));
    let mut right = open(encode(&plain_spec));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::Canonical,
        CompareLimits::default(),
    )
    .unwrap();
    assert_eq!(
        report.changes,
        vec![(
            5,
            Change::Changed(OutlineDifference::Canonical { contour: 1 })
        )]
    );
}

#[test]
fn genuine_curve_edits_remain_visible_to_canonical_compare() {
    let curve = Contour::new(
        Point::new(-5, 1),
        vec![
            Segment::Line(Point::new(7, -3)),
            Segment::Quadratic {
                control: Point::new(12, 9),
                end: Point::new(0, 11),
            },
            Segment::Cubic {
                first: Point::new(-4, 19),
                second: Point::new(-12, 10),
                end: Point::new(-9, 1),
            },
        ],
    )
    .unwrap();
    let mut moved_control = curve.clone();
    if let Segment::Quadratic { control, .. } = &mut moved_control.segments[1] {
        *control = Point::new(12, 8);
    } else {
        panic!("expected quadratic");
    }
    // A cyclic restart of the same curve contour is semantically equal.
    let rotated_curve = Contour::new(
        Point::new(7, -3),
        vec![
            Segment::Quadratic {
                control: Point::new(12, 9),
                end: Point::new(0, 11),
            },
            Segment::Cubic {
                first: Point::new(-4, 19),
                second: Point::new(-12, 10),
                end: Point::new(-9, 1),
            },
            Segment::Line(Point::new(-5, 1)),
        ],
    )
    .unwrap();

    let mut left = open(encode(&spec_with(11, Glyph::Outline(vec![curve.clone()]))));
    let mut right = open(encode(&spec_with(11, Glyph::Outline(vec![rotated_curve]))));
    assert!(compare(
        &mut left,
        &mut right,
        Some(&[11]),
        GeometryMode::Canonical,
        CompareLimits::default()
    )
    .unwrap()
    .equal());

    let mut left = open(encode(&spec_with(11, Glyph::Outline(vec![curve]))));
    let mut right = open(encode(&spec_with(11, Glyph::Outline(vec![moved_control]))));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[11]),
        GeometryMode::Canonical,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(matches!(
        &report.changes[0].1,
        Change::Changed(OutlineDifference::Canonical { contour: 1 })
    ));
}

#[test]
fn canonical_compare_judges_compound_expansions() {
    use fontcapsule::authoring::Component;
    let compound = Glyph::Compound(vec![Component::identity(5)]);

    let left_spec = PackageSpec::new(1000, vec![
        (5, Glyph::Outline(vec![rectangle_a()])),
        (30, compound.clone()),
    ]);
    let right_spec = PackageSpec::new(1000, vec![
        (5, Glyph::Outline(vec![rectangle_b()])),
        (30, compound),
    ]);

    // Exact comparison of the expanded compound sees the leaf spelling change.
    let mut left = open(encode(&left_spec));
    let mut right = open(encode(&right_spec));
    let exact = compare(
        &mut left,
        &mut right,
        Some(&[30]),
        GeometryMode::DesignCoordinates,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(!exact.equal());

    // Canonical comparison of the same compound expansion agrees.
    let mut left = open(encode(&left_spec));
    let mut right = open(encode(&right_spec));
    let canonical = compare(
        &mut left,
        &mut right,
        Some(&[30]),
        GeometryMode::Canonical,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(canonical.equal(), "compound canonical compare: {canonical:?}");
}

#[test]
fn canonical_compare_with_em_normalization_accepts_unit_scaled_spelling() {
    // Same shape in units 1000 vs 2000 with all coordinates doubled.
    let scaled = line_contour((0, 0), &[(20, 0), (20, 20), (0, 20)]);
    let left_spec = spec_with(5, Glyph::Outline(vec![rectangle_a()]));
    let right_spec = PackageSpec::new(2000, vec![(5, Glyph::Outline(vec![scaled]))]);

    let mut left = open(encode(&left_spec));
    let mut right = open(encode(&right_spec));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::CanonicalEm,
        CompareLimits::default(),
    )
    .unwrap();
    assert!(report.equal(), "canonical em compare: {report:?}");

    // Different units without normalization remain a units difference even in
    // canonical mode.
    let mut left = open(encode(&left_spec));
    let mut right = open(encode(&right_spec));
    let report = compare(
        &mut left,
        &mut right,
        Some(&[5]),
        GeometryMode::Canonical,
        CompareLimits::default(),
    )
    .unwrap();
    assert_eq!(
        report.changes[0].1,
        Change::Changed(OutlineDifference::Units)
    );
}

#[cfg(test)]
mod cli {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn bin() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_fontcapsule"))
    }

    fn workdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fontcapsule-canonical-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const RECIPE_A: &str = "\
units 1000
outline 5
M 0 0
L 10 0
L 10 10
L 0 10
Z
end
";

    const RECIPE_B: &str = "\
units 1000
outline 5
M 10 0
L 10 10
L 0 10
L 0 0
L 5 0
L 10 0
Z
end
";

    #[test]
    fn cli_canonical_pack_and_compare_workflow() {
        let dir = workdir("cli");
        let a_recipe = dir.join("a.fcr");
        let b_recipe = dir.join("b.fcr");
        fs::write(&a_recipe, RECIPE_A).unwrap();
        fs::write(&b_recipe, RECIPE_B).unwrap();

        let run = |args: &[&str]| {
            Command::new(bin())
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap()
        };

        // Default packs keep distinct bytes for the two spellings.
        let default_a = dir.join("a-default.fcp");
        let default_b = dir.join("b-default.fcp");
        let out = run(&["pack", a_recipe.to_str().unwrap(), default_a.to_str().unwrap()]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = run(&["pack", b_recipe.to_str().unwrap(), default_b.to_str().unwrap()]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_ne!(
            fs::read(&default_a).unwrap(),
            fs::read(&default_b).unwrap(),
            "default packing must stay exact"
        );

        // Canonical packs are byte-identical and reproducible.
        let canon_a = dir.join("a-canon.fcp");
        let canon_b = dir.join("b-canon.fcp");
        let out = run(&[
            "pack",
            "--canonical",
            a_recipe.to_str().unwrap(),
            canon_a.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = run(&[
            "pack",
            "--canonical",
            b_recipe.to_str().unwrap(),
            canon_b.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(fs::read(&canon_a).unwrap(), fs::read(&canon_b).unwrap());

        // The canonical subcommand normalizes an existing package.
        let via_command = dir.join("b-canon-command.fcp");
        let out = run(&[
            "canonical",
            default_b.to_str().unwrap(),
            via_command.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(fs::read(&via_command).unwrap(), fs::read(&canon_b).unwrap());

        // Default compare reports the start difference with exit 3.
        let out = run(&[
            "compare",
            default_a.to_str().unwrap(),
            default_b.to_str().unwrap(),
            "--ids",
            "5",
        ]);
        assert_eq!(out.status.code(), Some(3));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("compare\t5\tchanged\tcontour_1_move"), "{stdout}");

        // Canonical compare accepts the equivalence with exit 0.
        let out = run(&[
            "compare",
            default_a.to_str().unwrap(),
            default_b.to_str().unwrap(),
            "--ids",
            "5",
            "--canonical",
        ]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("compare\t5\tequal"), "{stdout}");

        // The --semantic alias and canonical-compare subcommand behave alike.
        let out = run(&[
            "compare",
            default_a.to_str().unwrap(),
            default_b.to_str().unwrap(),
            "--ids",
            "5",
            "--semantic",
        ]);
        assert!(out.status.success());
        let out = run(&[
            "semantic-compare",
            default_a.to_str().unwrap(),
            default_b.to_str().unwrap(),
            "--ids",
            "5",
        ]);
        assert!(out.status.success());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_canonical_compare_still_distinguishes_reversal_and_curves() {
        let dir = workdir("cli-negative");
        let reversed = dir.join("rev.fcr");
        fs::write(
            &reversed,
            "units 1000\noutline 5\nM 0 0\nL 0 10\nL 10 10\nL 10 0\nZ\nend\n",
        )
        .unwrap();
        let base = dir.join("base.fcr");
        fs::write(
            &base,
            "units 1000\noutline 5\nM 0 0\nL 10 0\nL 10 10\nL 0 10\nZ\nend\n",
        )
        .unwrap();
        let base_pkg = dir.join("base.fcp");
        let rev_pkg = dir.join("rev.fcp");
        let run = |args: &[&str]| {
            Command::new(bin())
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap()
        };
        assert!(run(&["pack", base.to_str().unwrap(), base_pkg.to_str().unwrap()]).status.success());
        assert!(run(&["pack", reversed.to_str().unwrap(), rev_pkg.to_str().unwrap()]).status.success());

        let out = run(&[
            "compare",
            base_pkg.to_str().unwrap(),
            rev_pkg.to_str().unwrap(),
            "--ids",
            "5",
            "--canonical",
        ]);
        assert_eq!(out.status.code(), Some(3));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("compare\t5\tchanged\tcontour_1_orientation"),
            "{stdout}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
