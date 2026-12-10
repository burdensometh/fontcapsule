//! FCP2 randomly addressable contour payloads and FCP1 backward compatibility.

use fontcapsule::authoring::{
    encode_package, encode_package_revision, parse_outline_v2, Component, Contour, EncodeLimits,
    Glyph, OutlineFrame, PackageSpec, Point, Segment,
};
use fontcapsule::decode::{DecodeLimits, Package, PayloadMeter};
use fontcapsule::preview::{render_glyph, GlyphOptions};
use fontcapsule::resolve::{expand, ResolveLimits};
use fontcapsule::validate::{audit, AuditLimits, Disposition, Selection};
use fontcapsule::wire::{Code, Revision};
use std::io::Cursor;

fn square_contour(seed: i32) -> Contour {
    // A small fixed-size closed contour; every glyph built here uses this shape,
    // so all 512 contour blocks are byte-identical ("equal-length small contours").
    let p = Point::new;
    Contour::new(
        p(seed, seed),
        vec![
            Segment::Line(p(seed + 4, seed)),
            Segment::Line(p(seed + 4, seed + 4)),
            Segment::Line(p(seed, seed + 4)),
        ],
    )
    .unwrap()
}

fn dense_spec(count: usize) -> PackageSpec {
    let contours = (0..count).map(|i| square_contour((i as i32 % 8) + 1)).collect();
    PackageSpec::new(1000, vec![(42, Glyph::Outline(contours))])
}

fn encode_v2(spec: &PackageSpec) -> Vec<u8> {
    encode_package_revision(spec, EncodeLimits::default(), Revision::V2).unwrap()
}

fn open(bytes: Vec<u8>) -> Package<Cursor<Vec<u8>>> {
    Package::open(Cursor::new(bytes), DecodeLimits::default()).unwrap()
}

#[test]
fn fcp2_magic_and_round_trip_preserve_every_contour() {
    let spec = dense_spec(512);
    let bytes = encode_v2(&spec);
    assert_eq!(&bytes[0..4], b"FCP2");

    // The payload frame parses on its own.
    let mut package = open(bytes.clone());
    let entry = package.entry(42).unwrap().clone();
    let payload = package.payload(42, &mut PayloadMeter::new(1 << 20)).unwrap();
    assert_eq!(payload.len(), entry.row.length as usize);
    let frame = OutlineFrame::parse(&payload, entry.row.offset).unwrap();
    assert_eq!(frame.contour_count, 512);
    assert_eq!(frame.locations.len(), 512);

    // Whole-glyph decode yields exactly the authored geometry, in order.
    let glyph = package.load(42, &mut PayloadMeter::new(1 << 20)).unwrap();
    let Glyph::Outline(contours) = glyph else { panic!("expected outline") };
    assert_eq!(contours.len(), 512);
    let Glyph::Outline(expected) = &spec.entries[0].1 else { panic!() };
    assert_eq!(&contours, expected);
}

#[test]
fn reading_the_last_contour_stays_under_a_quarter_of_the_payload() {
    let spec = dense_spec(512);
    let bytes = encode_v2(&spec);
    let payload_len = {
        let package = open(bytes.clone());
        package.entry(42).unwrap().row.length
    };

    let mut package = open(bytes);
    let mut meter = PayloadMeter::new(1 << 20);
    let contour = package.load_contour(42, 511, &mut meter).unwrap();
    let expected = square_contour((511_i32 % 8) + 1);
    assert_eq!(contour, expected);

    let charged = meter.receipt().payload_bytes;
    let limit = u64::from(payload_len / 4);
    assert!(
        charged <= limit,
        "single-contour read charged {charged} bytes; quarter budget is {limit} (payload {payload_len})"
    );
    // The frame directory plus a handful of targeted ranges, never a bulk scan.
    assert!(meter.receipt().payload_reads <= 6);
}

#[test]
fn single_contour_reads_cover_every_index_without_scanning_blocks() {
    let spec = dense_spec(64);
    let bytes = encode_v2(&spec);
    let payload_len = open(bytes.clone()).entry(42).unwrap().row.length;

    for index in [0usize, 1, 7, 31, 63] {
        let mut package = open(bytes.clone());
        let mut meter = PayloadMeter::new(1 << 20);
        let found = package.load_contour(42, index, &mut meter).unwrap();
        let expected = square_contour((index as i32 % 8) + 1);
        assert_eq!(found, expected);
        assert!(
            meter.receipt().payload_bytes <= u64::from(payload_len / 4),
            "contour {index} exceeded the quarter budget"
        );
    }

    let mut package = open(bytes);
    assert_eq!(package.contour_count(42, &mut PayloadMeter::new(1 << 20)).unwrap(), 64);
    let out_of_range = package.load_contour(42, 64, &mut PayloadMeter::new(1 << 20));
    assert_eq!(out_of_range.unwrap_err().code, Code::Range);
}

#[test]
fn one_damaged_contour_isolates_from_healthy_siblings_but_rejects_whole_glyph() {
    let spec = dense_spec(16);
    let mut bytes = encode_v2(&spec);

    // Locate contour block 7 (0-based) and flip a drawing byte inside it.
    let (block_offset, block_len) = {
        let package = open(bytes.clone());
        let entry = package.entry(42).unwrap().clone();
        let payload_offset = entry.row.offset as usize;
        let payload = bytes[payload_offset..payload_offset + entry.row.length as usize].to_vec();
        let frame = OutlineFrame::parse(&payload, entry.row.offset).unwrap();
        let location = frame.locations[7];
        (payload_offset + location.offset as usize, location.length as usize)
    };
    assert!(block_len >= 4);
    bytes[block_offset + 3] ^= 0x5a;

    // The row-level payload CRC now fails, and any block-7 check fails, but the
    // package itself still opens: framing is directory-level only.
    let mut package = open(bytes.clone());

    // A healthy sibling contour is still independently verifiable.
    let healthy = package.load_contour(42, 6, &mut PayloadMeter::new(1 << 20)).unwrap();
    assert_eq!(healthy, square_contour(7));
    let last = package.load_contour(42, 15, &mut PayloadMeter::new(1 << 20)).unwrap();
    assert_eq!(last, square_contour(8));

    // The damaged contour itself reports a checksum fault at its own position.
    let damaged = package.load_contour(42, 7, &mut PayloadMeter::new(1 << 20));
    let fault = damaged.unwrap_err();
    assert_eq!(fault.code, Code::Checksum);
    assert_eq!(fault.glyph, Some(42));
    assert_eq!(fault.position, Some(block_offset as u64));

    // Whole-glyph consumers refuse the record.
    let whole = package.load(42, &mut PayloadMeter::new(1 << 20));
    assert!(whole.is_err());
    assert_eq!(
        expand(&mut package, 42, ResolveLimits::default()).unwrap_err().code,
        Code::Checksum
    );
    assert!(render_glyph_for_damaged(&bytes).is_err());

    // Audit marks the record invalid rather than silently certifying it.
    let report = audit(&mut package, &Selection::All, AuditLimits::default()).unwrap();
    assert_eq!(report.reports[0].disposition, Disposition::Invalid);
}

fn render_glyph_for_damaged(bytes: &[u8]) -> fontcapsule::wire::Result<()> {
    let mut package = Package::open(
        Cursor::new(bytes.to_vec()),
        DecodeLimits::default(),
    )
    .unwrap();
    let outline = expand(&mut package, 42, ResolveLimits::default())?;
    render_glyph(&outline, GlyphOptions::default())?;
    Ok(())
}

#[test]
fn frame_corruption_fails_closed_for_every_contour_read() {
    let spec = dense_spec(8);
    let mut bytes = encode_v2(&spec);
    let payload_offset = open(bytes.clone()).entry(42).unwrap().row.offset as usize;
    // Corrupt the contour count inside the frame header.
    bytes[payload_offset + 1] ^= 0x01;
    let mut package = open(bytes);
    let fault = package
        .load_contour(42, 0, &mut PayloadMeter::new(1 << 20))
        .unwrap_err();
    assert!(matches!(fault.code, Code::Checksum | Code::Shape | Code::Integer | Code::Truncated));
}

#[test]
fn fcp1_packages_remain_readable_including_their_contours() {
    let spec = dense_spec(12);
    let bytes = encode_package(&spec, EncodeLimits::default()).unwrap();
    assert_eq!(&bytes[0..4], b"FCP1");

    // Whole-glyph behavior is byte-identical to the original format.
    let mut package = open(bytes.clone());
    let glyph = package.load(42, &mut PayloadMeter::new(1 << 20)).unwrap();
    let Glyph::Outline(expected) = &spec.entries[0].1 else { panic!() };
    match &glyph {
        Glyph::Outline(contours) => assert_eq!(contours, expected),
        _ => panic!(),
    }

    // Contour access still works on FCP1; it falls back to reading the record.
    let contour = package
        .load_contour(42, 11, &mut PayloadMeter::new(1 << 20))
        .unwrap();
    assert_eq!(contour, square_contour(4));
    assert_eq!(
        package.contour_count(42, &mut PayloadMeter::new(1 << 20)).unwrap(),
        12
    );

    // The specimen fixture, an untouched FCP1 file, opens and expands exactly as before.
    let specimen = include_bytes!("../testdata/specimen.fcr");
    let spec = fontcapsule::authoring::read_recipe(
        &specimen[..],
        fontcapsule::authoring::RecipeLimits::default(),
    )
    .unwrap();
    let packaged = encode_package(&spec, EncodeLimits::default()).unwrap();
    let mut legacy = open(packaged);
    assert!(expand(&mut legacy, 30, ResolveLimits::default()).is_ok());
}

#[test]
fn v2_payload_crc_still_guards_the_complete_record() {
    // Tampering inside the CRC table itself must be caught by the row payload CRC
    // on a full load even though the block bytes are untouched.
    let spec = dense_spec(4);
    let mut bytes = encode_v2(&spec);
    let entry = open(bytes.clone()).entry(42).unwrap().clone();
    let table_byte = entry.row.offset as usize + entry.row.length as usize - 1;
    bytes[table_byte] ^= 0xff;

    let mut package = open(bytes);
    let full = package.load(42, &mut PayloadMeter::new(1 << 20));
    assert_eq!(full.unwrap_err().code, Code::Checksum);
}

#[test]
fn parser_rejects_malformed_frames() {
    let spec = dense_spec(4);
    let good = encode_v2(&spec);
    let entry = open(good.clone()).entry(42).unwrap().clone();
    let start = entry.row.offset as usize;
    let payload = good[start..start + entry.row.length as usize].to_vec();

    // A frame claiming more directory bytes than the payload holds is truncated.
    let mut bad = payload.clone();
    bad[2] = 0xff;
    bad[3] = 0xff;
    assert!(parse_outline_v2(&bad, entry.row.offset, DecodeLimits::default()).is_err());

    // A valid frame still parses and every location is internally consistent.
    let frame = OutlineFrame::parse(&payload, entry.row.offset).unwrap();
    let mut cursor = frame.locations[0].offset;
    for location in &frame.locations {
        assert_eq!(location.offset, cursor);
        cursor += location.length;
    }
    assert_eq!(
        cursor as usize + frame.contour_count * 4,
        payload.len()
    );
}

#[test]
fn single_and_double_contour_outlines_round_trip() {
    for count in [1usize, 2, 3] {
        let spec = dense_spec(count);
        let bytes = encode_v2(&spec);
        let mut package = open(bytes);
        for index in 0..count {
            let mut meter = PayloadMeter::new(1 << 20);
            let found = package.load_contour(42, index, &mut meter).unwrap();
            assert_eq!(found, square_contour((index as i32 % 8) + 1));
        }
        let whole = package.load(42, &mut PayloadMeter::new(1 << 20)).unwrap();
        let Glyph::Outline(contours) = whole else { panic!() };
        assert_eq!(contours.len(), count);
    }
}

#[test]
fn compound_components_resolve_through_fcp2_outlines_and_propagate_damage() {
    let leaf = square_contour(2);
    let spec = PackageSpec::new(1000, vec![
        (1, Glyph::Outline(vec![leaf.clone()])),
        (2, Glyph::Compound(vec![Component::identity(1)])),
    ]);
    let bytes = encode_v2(&spec);
    let mut package = open(bytes.clone());

    // The compound reaches the framed leaf and expands normally.
    let expansion = expand(&mut package, 2, ResolveLimits::default()).unwrap();
    assert_eq!(expansion.contours, vec![leaf.clone()]);
    assert_eq!(
        package.load_contour(1, 0, &mut PayloadMeter::new(1 << 20)).unwrap(),
        leaf
    );

    // Damage the leaf's only contour block; the compound expansion must refuse.
    let mut damaged = bytes;
    let entry = open(damaged.clone()).entry(1).unwrap().clone();
    let start = entry.row.offset as usize;
    let payload = damaged[start..start + entry.row.length as usize].to_vec();
    let frame = OutlineFrame::parse(&payload, entry.row.offset).unwrap();
    let block_at = start + frame.locations[0].offset as usize;
    damaged[block_at + 2] ^= 0x01;
    let mut broken = open(damaged);
    let fault = expand(&mut broken, 2, ResolveLimits::default()).unwrap_err();
    assert_eq!(fault.code, Code::Checksum);
    assert_eq!(fault.path, [2, 1]);
}

#[test]
fn empty_and_compound_payloads_keep_their_fcp1_encoding_inside_fcp2() {
    let spec = PackageSpec::new(1000, vec![
        (1, Glyph::Empty),
        (2, Glyph::Compound(vec![Component::identity(1)])),
    ]);
    let v1 = encode_package(&spec, EncodeLimits::default()).unwrap();
    let v2 = encode_v2(&spec);
    assert_eq!(&v2[0..4], b"FCP2");

    // Empty and compound payloads are revision independent: every directory row
    // and payload byte is identical. Only the magic and the header CRC (which
    // covers the magic at bytes 0..28) differ between the two files.
    assert_eq!(&v1[4..28], &v2[4..28]);
    assert_eq!(&v1[32..], &v2[32..]);

    let mut package = open(v2);
    assert!(matches!(
        package.load(1, &mut PayloadMeter::new(1 << 20)).unwrap(),
        Glyph::Empty
    ));
    assert_eq!(
        package.contour_count(1, &mut PayloadMeter::new(1 << 20)).unwrap_err().code,
        Code::Kind
    );
}
