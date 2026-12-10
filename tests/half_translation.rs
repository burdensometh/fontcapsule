//! Half-design-unit component translations: the paired mirror scenario from the
//! E04 requirement, persistence through recipe/binary reopen, nested layers,
//! preview consistency and byte-level compatibility with integer-only packages.

use fontcapsule::authoring::{
    encode_package, format_half_count, parse_half_count, read_recipe, write_recipe, EncodeLimits,
    RecipeLimits,
};
use fontcapsule::decode::{DecodeLimits, Package};
use fontcapsule::preview::{render_glyph, GlyphOptions};
use fontcapsule::resolve::{expand, ResolveLimits};
use fontcapsule::wire::{crc32, ROW_FLAG_HALF_TRANSLATION, HEADER_LEN};
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const PAIR_RECIPE: &str = "\
units 1000
outline 1
M 1 0
L 4 0
L 4 2
L 1 2
Z
end
compound 10
part 1 500 1000 0.5 0
end
compound 11
part 1 -500 1000 -0.5 0
end
compound 20
part 10 1000 1000 0 0
part 11 1000 1000 0 0
end
compound 30
part 20 2000 1000 0 0
end
compound 40
part 20 -1000 1000 0 0
end
";

/// Minimal package whose half stages hit no rounding ties, used by the units test.
const CLEAN_RECIPE: &str = "\
units 1000
outline 1
M 1 0
L 3 0
L 1 2
Z
end
compound 10
part 1 500 1000 0.5 0
end
compound 11
part 1 -500 1000 -0.5 0
end
";

const LEGACY_FCP: &[u8] = include_bytes!("../testdata/legacy-integer.fcp");
const SPECIMEN_FCR: &[u8] = include_bytes!("../testdata/specimen.fcr");

fn recipe_spec(text: &str) -> fontcapsule::authoring::PackageSpec {
    read_recipe(Cursor::new(text), RecipeLimits::default()).unwrap()
}

fn encode(text: &str) -> Vec<u8> {
    encode_package(&recipe_spec(text), EncodeLimits::default()).unwrap()
}

fn open(bytes: Vec<u8>) -> Package<Cursor<Vec<u8>>> {
    Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap()
}

#[test]
fn half_count_parse_and_format_are_canonical() {
    assert_eq!(parse_half_count("0").unwrap(), 0);
    assert_eq!(parse_half_count("-8").unwrap(), -16);
    assert_eq!(parse_half_count("0.5").unwrap(), 1);
    assert_eq!(parse_half_count("-0.5").unwrap(), -1);
    assert_eq!(parse_half_count("1.5").unwrap(), 3);
    assert_eq!(parse_half_count("-1.5").unwrap(), -3);
    assert_eq!(parse_half_count(".5").unwrap(), 1);
    assert_eq!(parse_half_count("+2.5").unwrap(), 5);
    assert_eq!(parse_half_count("1.50").unwrap(), 3);
    for bad in ["0.25", "1.2", "half", "", "1.2.3", "abc"] {
        assert!(parse_half_count(bad).is_err(), "accepted {bad:?}");
    }
    assert_eq!(format_half_count(0), "0");
    assert_eq!(format_half_count(-16), "-8");
    assert_eq!(format_half_count(1), "0.5");
    assert_eq!(format_half_count(-1), "-0.5");
    assert_eq!(format_half_count(3), "1.5");
    assert_eq!(format_half_count(-3), "-1.5");
    // Round trip over every small half count.
    for twice in -40..=40 {
        let text = format_half_count(twice);
        assert_eq!(parse_half_count(&text).unwrap(), twice, "text {text}");
    }
}

#[test]
fn pinned_pair_lands_at_plus_and_minus_one_and_survives_reopen() {
    let first = encode(PAIR_RECIPE);
    let mut package = open(first.clone());

    // The half values are retained in the decoded component model.
    let right = package.load(10, &mut fontcapsule::decode::PayloadMeter::new(4096)).unwrap();
    let left = package.load(11, &mut fontcapsule::decode::PayloadMeter::new(4096)).unwrap();
    match (right, left) {
        (fontcapsule::authoring::Glyph::Compound(parts), fontcapsule::authoring::Glyph::Compound(left_parts)) => {
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0].translation, fontcapsule::authoring::Point::new(0, 0));
            assert_eq!(parts[0].translation_half, fontcapsule::authoring::Point::new(1, 0));
            assert_eq!(parts[0].translation_twice(), fontcapsule::authoring::Point::new(1, 0));
            assert_eq!(left_parts[0].translation_half, fontcapsule::authoring::Point::new(-1, 0));
            assert_eq!(left_parts[0].translation_twice(), fontcapsule::authoring::Point::new(-1, 0));
        }
        _ => panic!("expected compounds 10 and 11"),
    }

    let pair = expand(&mut package, 20, ResolveLimits::default()).unwrap();
    assert_eq!(pair.contours.len(), 2);
    // The exact example: scaled +0.5 then +0.5 -> 1; mirror -> -1.
    assert_eq!(pair.contours[0].start, fontcapsule::authoring::Point::new(1, 0));
    assert_eq!(pair.contours[1].start, fontcapsule::authoring::Point::new(-1, 0));
    // Full ordered commands stay mirror-symmetric around the origin.
    assert_eq!(
        pair.contours[0].segments,
        vec![
            fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(3, 0)),
            fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(3, 2)),
            fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(1, 2)),
        ]
    );
    assert_eq!(
        pair.contours[1].segments,
        vec![
            fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(-3, 0)),
            fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(-3, 2)),
            fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(-1, 2)),
        ]
    );

    // Another enlargement layer composes on top of the resolved half stage.
    let enlarged = expand(&mut package, 30, ResolveLimits::default()).unwrap();
    assert_eq!(enlarged.contours[0].start, fontcapsule::authoring::Point::new(2, 0));
    assert_eq!(enlarged.contours[1].start, fontcapsule::authoring::Point::new(-2, 0));

    // Another mirror layer reverses the pair.
    let mirrored = expand(&mut package, 40, ResolveLimits::default()).unwrap();
    assert_eq!(mirrored.contours[0].start, fontcapsule::authoring::Point::new(-1, 0));
    assert_eq!(mirrored.contours[1].start, fontcapsule::authoring::Point::new(1, 0));

    // Reopening the encoded buffer through a fresh handle yields identical geometry.
    let reopened = open(first);
    let mut reopened = reopened;
    let reopen_pair = expand(&mut reopened, 20, ResolveLimits::default()).unwrap();
    assert_eq!(reopen_pair.contours, pair.contours);
    let reopen_big = expand(&mut reopened, 30, ResolveLimits::default()).unwrap();
    assert_eq!(reopen_big.contours, enlarged.contours);
    let reopen_mirror = expand(&mut reopened, 40, ResolveLimits::default()).unwrap();
    assert_eq!(reopen_mirror.contours, mirrored.contours);
}

#[test]
fn half_records_carry_row_flag_and_recipe_round_trips_canonically() {
    let spec = recipe_spec(PAIR_RECIPE);
    let bytes = encode_package(&spec, EncodeLimits::default()).unwrap();
    let mut package = open(bytes.clone());

    // The writer keeps the baseline header flags zero and marks exactly the
    // records that contain half remainders with the record-local row flag.
    assert_eq!(package.index().header.flags, 0);
    let flags: Vec<(u32, u8)> = package
        .index()
        .entries()
        .iter()
        .map(|entry| (entry.id(), entry.row.flags))
        .collect();
    assert_eq!(
        flags,
        vec![
            (1, 0),
            (10, ROW_FLAG_HALF_TRANSLATION),
            (11, ROW_FLAG_HALF_TRANSLATION),
            (20, 0),
            (30, 0),
            (40, 0),
        ]
    );

    // The canonical recipe exporter renders the retained halves and re-parsing
    // plus re-encoding reproduces the exact package bytes.
    let recipe = write_recipe(&spec, 16_384).unwrap();
    assert!(recipe.contains("part 1 500 1000 0.5 0\n"));
    assert!(recipe.contains("part 1 -500 1000 -0.5 0\n"));
    let reparsed = read_recipe(Cursor::new(recipe.as_bytes()), RecipeLimits::default()).unwrap();
    let reencoded = encode_package(&reparsed, EncodeLimits::default()).unwrap();
    assert_eq!(reencoded, bytes);

    // Exporting through the package handle (the `recipe` CLI path) agrees.
    let mut meter = fontcapsule::decode::PayloadMeter::new(1 << 20);
    let mut entries = Vec::new();
    for id in [1, 10, 11, 20, 30, 40] {
        entries.push((id, package.load(id, &mut meter).unwrap()));
    }
    let from_package = fontcapsule::authoring::PackageSpec::new(1000, entries);
    let exported = write_recipe(&from_package, 16_384).unwrap();
    assert_eq!(exported, recipe);
}

#[test]
fn preview_path_contains_the_resolved_integer_pair_after_reopen() {
    let bytes = encode(PAIR_RECIPE);
    let preview = {
        let mut package = open(bytes.clone());
        let expansion = expand(&mut package, 20, ResolveLimits::default()).unwrap();
        render_glyph(&expansion, GlyphOptions::default()).unwrap()
    };
    assert!(preview.svg.contains("d=\"M1 0 L3 0 L3 2 L1 2 Z M-1 0 L-3 0 L-3 2 L-1 2 Z\""));
    assert!(preview.svg.contains("viewBox=\"-11 -10 22 18\""));

    let reopened = {
        let mut package = open(bytes);
        let expansion = expand(&mut package, 20, ResolveLimits::default()).unwrap();
        render_glyph(&expansion, GlyphOptions::default()).unwrap()
    };
    assert_eq!(reopened.svg, preview.svg);
}

#[test]
fn header_level_half_flag_encoding_is_read_compatibly() {
    // Simulate a package that advertises half translations in the header flag
    // (package-wide doubled translation fields) with plain directory row flags.
    let bytes = encode(CLEAN_RECIPE);
    let package = open(bytes.clone());
    let directory_end = package.index().header.directory_end() as usize;
    let mut mutated = bytes.clone();

    // Clear the record-local flags on the two half compound rows.
    let half_rows: Vec<u64> = package
        .index()
        .entries()
        .iter()
        .filter(|entry| entry.row.flags == ROW_FLAG_HALF_TRANSLATION)
        .map(|entry| entry.directory_offset + 5)
        .collect();
    assert_eq!(half_rows.len(), 2);
    for offset in half_rows {
        mutated[offset as usize] = 0;
    }
    // Set header flag bit 0 at offset 14 and repair the directory + header CRCs.
    mutated[14..16].copy_from_slice(&1_u16.to_le_bytes());
    let directory_crc = crc32(&mutated[HEADER_LEN..directory_end]);
    mutated[24..28].copy_from_slice(&directory_crc.to_le_bytes());
    let header_crc = crc32(&mutated[..28]);
    mutated[28..32].copy_from_slice(&header_crc.to_le_bytes());

    let mut rebuilt = open(mutated);
    assert!(rebuilt.index().header.half_translations());
    let right = expand(&mut rebuilt, 10, ResolveLimits::default()).unwrap();
    let left = expand(&mut rebuilt, 11, ResolveLimits::default()).unwrap();
    assert_eq!(right.contours[0].start, fontcapsule::authoring::Point::new(1, 0));
    assert_eq!(left.contours[0].start, fontcapsule::authoring::Point::new(-1, 0));

    // The same geometry is available from the record-flag encoding.
    let mut original = open(bytes);
    let orig_right = expand(&mut original, 10, ResolveLimits::default()).unwrap();
    assert_eq!(orig_right.contours, right.contours);
}

#[test]
fn legacy_integer_package_keeps_geometry_and_reencodes_byte_identically() {
    // The frozen fixture was produced by the pre-feature baseline binary.
    let mut package = Package::open(Cursor::new(LEGACY_FCP.to_vec()), DecodeLimits::default()).unwrap();
    let root = expand(&mut package, 30, ResolveLimits::default()).unwrap();
    assert_eq!(root.contours[0].start, fontcapsule::authoring::Point::new(8, 9));
    assert_eq!(
        root.contours[0].segments[0],
        fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(0, 16))
    );
    assert_eq!(root.contours[2].start, fontcapsule::authoring::Point::new(-6, 0));

    // All legacy components decode with zero half remainder and integer translations.
    let glyph20 = package.load(20, &mut fontcapsule::decode::PayloadMeter::new(4096)).unwrap();
    match glyph20 {
        fontcapsule::authoring::Glyph::Compound(parts) => {
            assert_eq!(parts[0].translation, fontcapsule::authoring::Point::new(10, -2));
            assert_eq!(parts[0].translation_half, fontcapsule::authoring::Point::ORIGIN);
            assert_eq!(parts[1].translation, fontcapsule::authoring::Point::new(0, 0));
        }
        _ => panic!("glyph 20 must be a compound"),
    }

    // Encoding the canonical integer recipe with the new writer reproduces the
    // baseline fixture byte for byte (header flags, row flags and payloads).
    let spec = read_recipe(Cursor::new(SPECIMEN_FCR), RecipeLimits::default()).unwrap();
    let encoded = encode_package(&spec, EncodeLimits::default()).unwrap();
    assert_eq!(encoded, LEGACY_FCP);
}

#[test]
fn fractional_values_are_rejected_for_outlines_and_bad_halves() {
    let bad_outline = "\
units 1000
outline 1
M 0.5 0
L 1 0
Z
end
";
    assert!(read_recipe(Cursor::new(bad_outline), RecipeLimits::default()).is_err());

    let bad_quarter = PAIR_RECIPE.replace("0.5 0", "0.25 0");
    let error = read_recipe(Cursor::new(bad_quarter.as_bytes()), RecipeLimits::default()).unwrap_err();
    assert_eq!(error.code, fontcapsule::wire::Code::Input);

    let bad_word = PAIR_RECIPE.replace("-0.5 0", "-1.2 0");
    assert!(read_recipe(Cursor::new(bad_word.as_bytes()), RecipeLimits::default()).is_err());
}

#[test]
fn units_conversion_scales_exact_half_offsets_when_geometry_survives() {
    use fontcapsule::authoring::convert_units;
    use fontcapsule::authoring::UnitLimits;

    let bytes = encode(CLEAN_RECIPE);
    let mut source = open(bytes);
    let converted = convert_units(&mut source, 2000, UnitLimits::default()).unwrap();
    let mut target = open(converted.bytes);
    let right = expand(&mut target, 10, ResolveLimits::default()).unwrap();
    // Outline coordinates doubled (1->2, 3->6, y 2->4) and the 0.5 offset becomes
    // a whole 1-unit translation; the pinned exact sums survive the conversion.
    assert_eq!(right.contours[0].start, fontcapsule::authoring::Point::new(2, 0));
    assert_eq!(
        right.contours[0].segments[0],
        fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(4, 0))
    );
    assert_eq!(
        right.contours[0].segments[1],
        fontcapsule::authoring::Segment::Line(fontcapsule::authoring::Point::new(2, 4))
    );
    let left = expand(&mut target, 11, ResolveLimits::default()).unwrap();
    assert_eq!(left.contours[0].start, fontcapsule::authoring::Point::new(-2, 0));
}

static CLI_COUNTER: AtomicU64 = AtomicU64::new(0);

fn cli_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fontcapsule"))
}

#[test]
fn cli_pack_reopen_expand_preview_recipe_are_consistent() {
    let dir = std::env::temp_dir().join(format!(
        "fontcapsule-half-cli-{}-{}",
        std::process::id(),
        CLI_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let recipe_path = dir.join("pair.fcr");
    let package_path = dir.join("pair.fcp");
    let preview_a = dir.join("a.svg");
    let preview_b = dir.join("b.svg");
    let exported = dir.join("round.fcr");
    let repacked = dir.join("round.fcp");
    std::fs::write(&recipe_path, PAIR_RECIPE).unwrap();

    let run = |args: &[&str]| {
        let output = Command::new(cli_bin()).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "command {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };

    run(&["pack", recipe_path.to_str().unwrap(), package_path.to_str().unwrap(), "--strict"]);
    let expansion = run(&["expand", package_path.to_str().unwrap(), "20"]);
    let expansion_text = String::from_utf8_lossy(&expansion);
    assert!(expansion_text.contains("M\t1\t0"), "{expansion_text}");
    assert!(expansion_text.contains("M\t-1\t0"), "{expansion_text}");

    run(&["preview", package_path.to_str().unwrap(), "20", preview_a.to_str().unwrap()]);
    run(&["recipe", package_path.to_str().unwrap(), exported.to_str().unwrap()]);
    run(&["pack", exported.to_str().unwrap(), repacked.to_str().unwrap()]);
    run(&["preview", repacked.to_str().unwrap(), "20", preview_b.to_str().unwrap()]);

    let original = std::fs::read(&package_path).unwrap();
    let roundtrip = std::fs::read(&repacked).unwrap();
    assert_eq!(original, roundtrip, "recipe repack must be byte-identical");
    assert_eq!(std::fs::read(&preview_a).unwrap(), std::fs::read(&preview_b).unwrap());

    // The legacy fixture still drives the CLI smoke geometry.
    let legacy_fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join("legacy-integer.fcp");
    let legacy_expand = run(&["expand", legacy_fixture.to_str().unwrap(), "30"]);
    let text = String::from_utf8_lossy(&legacy_expand);
    assert!(text.contains("M\t8\t9"));
    assert!(text.contains("L\t0\t16"));

    let _ = std::fs::remove_dir_all(&dir);
}
