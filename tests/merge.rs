//! Acceptance tests for namespace-preserving two-package assembly with provenance.
use fontcapsule::authoring::{
    encode_package, merge_packages, merge_sources, read_recipe, source_referrers, Component,
    Contour, EncodeLimits, Glyph, MergeLimits, NamedSource, PackageSpec, RecipeLimits,
    ReferrerLimits, Segment,
};
use fontcapsule::decode::{DecodeLimits, Package, PayloadMeter};
use fontcapsule::provenance::ProvenanceLimits;
use fontcapsule::resolve::{expand, ResolveLimits};
use fontcapsule::wire::Code;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn square(start: (i32, i32), size: i32) -> Contour {
    let (x, y) = start;
    Contour::new(
        fontcapsule::authoring::Point::new(x, y),
        vec![
            Segment::Line(fontcapsule::authoring::Point::new(x + size, y)),
            Segment::Line(fontcapsule::authoring::Point::new(x + size, y + size)),
            Segment::Line(fontcapsule::authoring::Point::new(x, y + size)),
        ],
    )
    .unwrap()
}

fn alpha_spec() -> PackageSpec {
    PackageSpec::new(
        1000,
        vec![
            (1, Glyph::Outline(vec![square((0, 0), 10)])),
            (
                2,
                Glyph::Outline(vec![Contour::new(
                    fontcapsule::authoring::Point::new(0, 0),
                    vec![
                        Segment::Line(fontcapsule::authoring::Point::new(5, 0)),
                        Segment::Line(fontcapsule::authoring::Point::new(0, 5)),
                    ],
                )
                .unwrap()]),
            ),
            (
                3,
                Glyph::Compound(vec![
                    Component::identity(1),
                    Component {
                        target: 2,
                        scale_x: 500,
                        scale_y: 500,
                        translation: fontcapsule::authoring::Point::new(100, 100),
                    },
                ]),
            ),
            (4, Glyph::Empty),
        ],
    )
}

fn beta_spec() -> PackageSpec {
    PackageSpec::new(
        1000,
        vec![
            // Same numeric ID 1 as alpha but a completely different outline.
            (1, Glyph::Outline(vec![square((20, 20), 10)])),
            // Same numeric ID 2 as alpha but an explicitly empty glyph.
            (2, Glyph::Empty),
            // Local compound: binds to beta's own 1 and 2.
            (5, Glyph::Compound(vec![Component::identity(1), Component::identity(2)])),
            (6, Glyph::Outline(vec![square((0, 0), 7)])),
        ],
    )
}

fn package_of(spec: &PackageSpec) -> Package<Cursor<Vec<u8>>> {
    let bytes = encode_package(spec, EncodeLimits::default()).unwrap();
    Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap()
}

fn merge_two() -> fontcapsule::authoring::MergeAssembly {
    let alpha = package_of(&alpha_spec());
    let beta = package_of(&beta_spec());
    merge_packages(
        &mut [alpha, beta],
        &["alpha".to_owned(), "beta".to_owned()],
        MergeLimits::default(),
    )
    .unwrap()
}

#[test]
fn merge_assigns_dense_per_source_mapping_and_preserves_local_bindings() {
    let merged = merge_two();
    let prov = &merged.provenance;

    // Dense assignment in source order then ascending original ID, starting at 1.
    assert_eq!(prov.lookup("alpha", 1), Some(1));
    assert_eq!(prov.lookup("alpha", 2), Some(2));
    assert_eq!(prov.lookup("alpha", 3), Some(3));
    assert_eq!(prov.lookup("alpha", 4), Some(4));
    assert_eq!(prov.lookup("beta", 1), Some(5));
    assert_eq!(prov.lookup("beta", 2), Some(6));
    assert_eq!(prov.lookup("beta", 5), Some(7));
    assert_eq!(prov.lookup("beta", 6), Some(8));

    // Reverse lookup recovers the exact source binding.
    assert_eq!(prov.locate(5), Some(&("beta".to_owned(), 1u32)));
    assert_eq!(prov.locate(7), Some(&("beta".to_owned(), 5u32)));
    assert_eq!(prov.names().collect::<Vec<_>>(), ["alpha", "beta"]);
    assert_eq!(merged.records, 8);
    assert_eq!(merged.sources.iter().map(|s| s.records).collect::<Vec<_>>(), [4, 4]);

    // The encoded compound records were rebound inside their own namespace.
    let mut package = Package::open(Cursor::new(merged.bytes.clone()), DecodeLimits::default()).unwrap();
    let mut meter = PayloadMeter::new(4096);
    let alpha_compound = package.load(3, &mut meter).unwrap();
    match alpha_compound {
        Glyph::Compound(parts) => {
            assert_eq!(parts.iter().map(|p| p.target).collect::<Vec<_>>(), [1, 2]);
            assert_eq!(parts[1].scale_x, 500);
            assert_eq!(parts[1].translation.x, 100);
        }
        other => panic!("expected compound, got {other:?}"),
    }
    let beta_compound = package.load(7, &mut meter).unwrap();
    match beta_compound {
        Glyph::Compound(parts) => {
            // beta's original targets 1 and 2 map to globals 5 and 6, never alpha's 1/2.
            assert_eq!(parts.iter().map(|p| p.target).collect::<Vec<_>>(), [5, 6]);
        }
        other => panic!("expected compound, got {other:?}"),
    }

    // Expanding beta's compound draws beta's own colliding outline at (20,20).
    let expansion = expand(&mut package, 7, ResolveLimits::default()).unwrap();
    assert_eq!(expansion.contours.len(), 1);
    assert_eq!(expansion.contours[0].start, fontcapsule::authoring::Point::new(20, 20));
    let alpha_expansion = expand(&mut package, 3, ResolveLimits::default()).unwrap();
    // Part 1 is alpha's 10x10 square at origin; part 2 is the scaled triangle at (100,100).
    assert_eq!(alpha_expansion.contours.len(), 2);
}

#[test]
fn reopened_package_exposes_the_same_mapping_and_source_referrers() {
    let merged = merge_two();
    let mut package = Package::open(Cursor::new(merged.bytes.clone()), DecodeLimits::default()).unwrap();
    let reopened = package.provenance().unwrap().expect("merged file carries provenance");
    assert_eq!(reopened, merged.provenance);

    let alpha_one = source_referrers(
        &mut package,
        &reopened,
        "alpha",
        1,
        ReferrerLimits::default(),
    )
    .unwrap();
    assert_eq!(alpha_one.len(), 1);
    assert_eq!(alpha_one[0].source, "alpha");
    assert_eq!(alpha_one[0].original_id, 3);
    assert_eq!(alpha_one[0].global_id, 3);
    assert_eq!(alpha_one[0].position, 0);

    let beta_empty = source_referrers(
        &mut package,
        &reopened,
        "beta",
        2,
        ReferrerLimits::default(),
    )
    .unwrap();
    assert_eq!(beta_empty.len(), 1);
    assert_eq!(beta_empty[0].source, "beta");
    assert_eq!(beta_empty[0].original_id, 5);
    assert_eq!(beta_empty[0].global_id, 7);
    assert_eq!(beta_empty[0].position, 1);

    // A source glyph nobody references is an empty result, not an error.
    let unreferenced = source_referrers(
        &mut package,
        &reopened,
        "alpha",
        4,
        ReferrerLimits::default(),
    )
    .unwrap();
    assert!(unreferenced.is_empty());

    // Unknown source/original pairs are explicit missing bindings.
    let err = source_referrers(&mut package, &reopened, "gamma", 1, ReferrerLimits::default())
        .unwrap_err();
    assert_eq!(err.code, Code::Missing);
}

#[test]
fn identical_inputs_produce_identical_bytes_and_mapping() {
    let first = merge_two();
    let second = merge_two();
    assert_eq!(first.bytes, second.bytes);
    assert_eq!(first.provenance, second.provenance);

    // The persisted section alone is also canonical.
    let encoded = first.provenance.encode_section().unwrap();
    assert_eq!(encoded, second.provenance.encode_section().unwrap());
}

#[test]
fn ordinary_package_has_no_provenance_tail() {
    let spec = read_recipe(
        include_bytes!("../testdata/specimen.fcr").as_slice(),
        RecipeLimits::default(),
    )
    .unwrap();
    let bytes = encode_package(&spec, EncodeLimits::default()).unwrap();
    let mut package = Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap();
    assert!(package.provenance().unwrap().is_none());
}

#[test]
fn corrupted_provenance_section_is_rejected_on_reopen() {
    let merged = merge_two();
    let mut bytes = merged.bytes.clone();
    let footer_start = bytes.len() - 20;
    let section_offset = u64::from_le_bytes(bytes[footer_start + 4..footer_start + 12].try_into().unwrap())
        as usize;
    // Flip a mapping byte inside the section (past magic/version/flags/count/name).
    bytes[section_offset + 14] ^= 0xff;
    let mut package = Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap();
    let err = package
        .provenance_with_limits(&ProvenanceLimits::default())
        .unwrap_err();
    assert_eq!(err.code, Code::Checksum);

    // Corrupting the footer CRC is also a checksum failure, not a silent "no map".
    let mut bytes = merged.bytes;
    let footer_crc_at = bytes.len() - 4;
    bytes[footer_crc_at] ^= 0xff;
    let mut package = Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap();
    let err = package.provenance().unwrap_err();
    assert_eq!(err.code, Code::Checksum);
}

#[test]
fn unconfirmed_local_binding_refuses_the_merge() {
    let good = alpha_spec();
    let broken = PackageSpec::new(
        1000,
        vec![
            (1, Glyph::Outline(vec![square((0, 0), 4)])),
            (2, Glyph::Compound(vec![Component::identity(99)])),
        ],
    );
    let good_pkg = package_of(&good);
    let broken_pkg = package_of(&broken);
    let err = merge_packages(
        &mut [good_pkg, broken_pkg],
        &["alpha".to_owned(), "gamma".to_owned()],
        MergeLimits::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, Code::Missing);
    assert_eq!(err.glyph, Some(2));
    assert!(err.detail.contains("99"), "detail should name the missing original target: {err}");
}

#[test]
fn duplicate_names_and_unit_mismatch_are_rejected() {
    let a = package_of(&alpha_spec());
    let b = package_of(&beta_spec());
    let err = merge_packages(
        &mut [a, b],
        &["same".to_owned(), "same".to_owned()],
        MergeLimits::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, Code::Input);

    let other_units = PackageSpec::new(2000, beta_spec().entries);
    let a = package_of(&alpha_spec());
    let b = package_of(&other_units);
    let err = merge_packages(
        &mut [a, b],
        &["alpha".to_owned(), "beta".to_owned()],
        MergeLimits::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, Code::Input);
    assert!(err.detail.contains("different design units"));
}

#[test]
fn merge_requires_two_sources() {
    let mut a = package_of(&alpha_spec());
    let mut sources = vec![NamedSource { name: "only".to_owned(), package: &mut a }];
    let err = merge_sources(&mut sources, MergeLimits::default()).unwrap_err();
    assert_eq!(err.code, Code::Input);
}

#[test]
fn merge_generalizes_to_three_sources_unicode_names_and_forward_refs() {
    let a_spec = PackageSpec::new(1000, vec![(1, Glyph::Outline(vec![square((0, 0), 3)]))]);
    let b_spec = PackageSpec::new(1000, vec![(1, Glyph::Empty)]);
    // Compound ID 1 references target 9, which sorts later in the directory.
    let c_spec = PackageSpec::new(
        1000,
        vec![
            (1, Glyph::Compound(vec![Component::identity(9)])),
            (9, Glyph::Outline(vec![square((4, 4), 2)])),
        ],
    );
    let mut a = package_of(&a_spec);
    let mut b = package_of(&b_spec);
    let mut c = package_of(&c_spec);
    let mut sources = vec![
        NamedSource { name: "アルファ".to_owned(), package: &mut a },
        NamedSource { name: "beta".to_owned(), package: &mut b },
        NamedSource { name: "c-source".to_owned(), package: &mut c },
    ];
    let merged = merge_sources(&mut sources, MergeLimits::default()).unwrap();
    // Dense blocks: A has 1 (global 1), B has 1 (global 2), C has 1 and 9 (globals 3,4).
    assert_eq!(merged.provenance.lookup("アルファ", 1), Some(1));
    assert_eq!(merged.provenance.lookup("beta", 1), Some(2));
    assert_eq!(merged.provenance.lookup("c-source", 1), Some(3));
    assert_eq!(merged.provenance.lookup("c-source", 9), Some(4));
    assert_eq!(merged.provenance.source_count(), 3);

    let mut package = Package::open(Cursor::new(merged.bytes.clone()), DecodeLimits::default()).unwrap();
    let prov = package.provenance().unwrap().unwrap();
    assert_eq!(prov, merged.provenance);
    let mut meter = PayloadMeter::new(4096);
    let compound = package.load(3, &mut meter).unwrap();
    match compound {
        Glyph::Compound(parts) => assert_eq!(parts[0].target, 4, "forward local ref rebounds to C's global 9"),
        other => panic!("{other:?}"),
    }
    let refs = source_referrers(&mut package, &prov, "c-source", 9, ReferrerLimits::default()).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].original_id, 1);
    assert_eq!(refs[0].global_id, 3);
}

static CLI_COUNTER: AtomicU64 = AtomicU64::new(0);

fn cli_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = CLI_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "fontcapsule-merge-{tag}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_cli(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fontcapsule"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("running fontcapsule binary")
}

#[test]
fn cli_merge_provenance_origin_and_referrers_round_trip() {
    let dir = cli_temp_dir("cli");
    std::fs::write(
        dir.join("a.fcr"),
        "units 1000\n\
         outline 1\nM 0 0\nL 10 0\nL 10 10\nL 0 10\nZ\nend\n\
         compound 3\npart 1 1000 1000 0 0\nend\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("b.fcr"),
        "units 1000\n\
         outline 1\nM 20 20\nL 30 20\nL 30 30\nL 20 30\nZ\nend\n\
         empty 2\n\
         compound 5\npart 1 1000 1000 0 0\npart 2 1000 1000 0 0\nend\n",
    )
    .unwrap();

    let pack_a = run_cli(&dir, &["pack", "a.fcr", "a.fcp", "--strict"]);
    assert!(pack_a.status.success(), "{}", String::from_utf8_lossy(&pack_a.stderr));
    let pack_b = run_cli(&dir, &["pack", "b.fcr", "b.fcp", "--strict"]);
    assert!(pack_b.status.success(), "{}", String::from_utf8_lossy(&pack_b.stderr));

    let merge = run_cli(&dir, &["merge", "m.fcp", "alpha=a.fcp", "beta=b.fcp"]);
    assert!(merge.status.success(), "{}", String::from_utf8_lossy(&merge.stderr));
    let stdout = String::from_utf8_lossy(&merge.stdout);
    assert!(stdout.contains("map\talpha\t1\t1\toutline"));
    assert!(stdout.contains("map\tbeta\t1\t3\toutline"));
    assert!(stdout.contains("map\tbeta\t5\t5\tcompound"));

    // A second merge is byte-identical.
    let merge2 = run_cli(&dir, &["merge", "m2.fcp", "alpha=a.fcp", "beta=b.fcp"]);
    assert!(merge2.status.success());
    assert_eq!(
        std::fs::read(dir.join("m.fcp")).unwrap(),
        std::fs::read(dir.join("m2.fcp")).unwrap()
    );

    let provenance = run_cli(&dir, &["provenance", "m.fcp"]);
    assert!(provenance.status.success());
    let text = String::from_utf8_lossy(&provenance.stdout);
    assert!(text.contains("provenance\tversion=1\tsources=2\trecords=5"));
    assert!(text.contains("source\t2\tbeta\trecords=3\tunits=1000"));

    let origin = run_cli(&dir, &["origin", "m.fcp", "beta", "1"]);
    assert!(origin.status.success());
    assert_eq!(String::from_utf8_lossy(&origin.stdout), "origin\tbeta\t1\t3\n");

    // The source argument also accepts a one-based ordinal; output uses the canonical name.
    let origin_ordinal = run_cli(&dir, &["origin", "m.fcp", "1", "1"]);
    assert!(origin_ordinal.status.success(), "{}", String::from_utf8_lossy(&origin_ordinal.stderr));
    assert_eq!(String::from_utf8_lossy(&origin_ordinal.stdout), "origin\talpha\t1\t1\n");
    let origin_ordinal_beta = run_cli(&dir, &["origin", "m.fcp", "2", "1"]);
    assert!(origin_ordinal_beta.status.success());
    assert_eq!(String::from_utf8_lossy(&origin_ordinal_beta.stdout), "origin\tbeta\t1\t3\n");
    let refs_ordinal = run_cli(&dir, &["referrers", "m.fcp", "2", "2"]);
    assert!(refs_ordinal.status.success());
    assert!(String::from_utf8_lossy(&refs_ordinal.stdout)
        .contains("referrer\tbeta\t5\t5\tpart=2"));

    // Comma-separated --sources produces the same artifact as positional specs.
    let comma = run_cli(&dir, &["merge", "comma.fcp", "--sources", "alpha=a.fcp,beta=b.fcp"]);
    assert!(comma.status.success(), "{}", String::from_utf8_lossy(&comma.stderr));
    assert_eq!(
        std::fs::read(dir.join("comma.fcp")).unwrap(),
        std::fs::read(dir.join("m.fcp")).unwrap()
    );

    let refs = run_cli(&dir, &["referrers", "m.fcp", "beta", "2"]);
    assert!(refs.status.success());
    let refs_text = String::from_utf8_lossy(&refs.stdout);
    assert!(refs_text.contains("referrers\tbeta\t2\ttarget=4\tcount=1"));
    assert!(refs_text.contains("referrer\tbeta\t5\t5\tpart=2"));

    // Alias command and plain-path source naming.
    let alias = run_cli(&dir, &["fuse", "plain.fcp", "a.fcp", "b.fcp"]);
    assert!(alias.status.success(), "{}", String::from_utf8_lossy(&alias.stderr));
    let origins = run_cli(&dir, &["origins", "plain.fcp"]);
    assert!(origins.status.success());
    assert!(String::from_utf8_lossy(&origins.stdout).contains("source\t1\ta\trecords=2"));

    // Clean up the temp directory.
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_merge_refuses_dangling_binding_and_does_not_publish() {
    let dir = cli_temp_dir("deny");
    std::fs::write(
        dir.join("a.fcr"),
        "units 1000\noutline 1\nM 0 0\nL 2 0\nL 2 2\nL 0 2\nZ\nend\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("g.fcr"),
        "units 1000\n\
         outline 1\nM 0 0\nL 1 0\nL 1 1\nL 0 1\nZ\nend\n\
         compound 2\npart 99 1000 1000 0 0\nend\n",
    )
    .unwrap();
    let pack_a = run_cli(&dir, &["pack", "a.fcr", "a.fcp"]);
    assert!(pack_a.status.success());
    let pack_g = run_cli(&dir, &["pack", "g.fcr", "g.fcp"]);
    assert!(pack_g.status.success());

    let merge = run_cli(&dir, &["merge", "bad.fcp", "alpha=a.fcp", "gamma=g.fcp"]);
    assert!(!merge.status.success());
    let stderr = String::from_utf8_lossy(&merge.stderr);
    assert!(stderr.contains("cannot be confirmed"), "{stderr}");
    assert!(!dir.join("bad.fcp").exists(), "failed merge must not publish an output");
    let _ = std::fs::remove_dir_all(&dir);
}
