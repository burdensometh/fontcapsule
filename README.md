# FontCapsule

FontCapsule is a Rust library for offline packaging and validation of synthetic vector glyphs. FCP1 stores integer-coordinate outlines, explicitly empty glyphs and ordered references with signed, axis-specific scale factors. The index can open a package without decoding every glyph. Readers verify records as they are used and identify the dependency path to a bad glyph. The command-line program exercises the library on regular files.

FCP2 keeps the same envelope but frames outline payloads into independently addressed contour blocks. A single closed contour can then be read and CRC-verified directly, even in a glyph with hundreds of contours, without scanning the earlier payload. Damage stays attached to its own contour block: healthy contours remain readable while any whole-glyph expansion, preview or sheet rejects the record. FCP1 packages remain fully supported and are the default output; `pack --fcp2` publishes a revision 2 package.

The project has no third-party dependencies and requires Rust 1.75 or later. See [FCP1 layout](FORMAT.md) for the binary and text contracts.

## Build and exercise

```shell
cargo test --locked --offline
cargo build --locked --offline
sh scripts/smoke.sh target/debug/fontcapsule
```

```shell
fontcapsule pack testdata/specimen.fcr sample.fcp --strict
fontcapsule pack testdata/specimen.fcr sample-v2.fcp --fcp2
fontcapsule index sample.fcp
fontcapsule audit sample.fcp --details --causes
fontcapsule expand sample.fcp 30
fontcapsule contours sample-v2.fcp 30
fontcapsule contour sample-v2.fcp 30 4
fontcapsule preview sample.fcp 30 sample.svg
fontcapsule sheet sample.fcp sheet.svg --range 5:30 --columns 3
fontcapsule sample sample.fcp 5 --at '4,4;10,2;11,5'
fontcapsule slice sample.fcp slice.fcp --ids 30
fontcapsule compare sample.fcp slice.fcp --ids 30
```

- `pack` writes canonical bytes from the recipe format. By default it validates local records, which allows publishing complementary synthetic fragments. `--strict` resolves and certifies every glyph before publication. `--fcp2` writes the revision 2 envelope with framed, randomly addressable outline payloads.
- `contours` reports the contour count from the frame without reading contour blocks. `contour PACKAGE ID N` reads and verifies only contour N (1-based) and prints its geometry together with the payload bytes and physical reads charged. On FCP1 inputs the command reads the whole record and selects the contour from it.
- `index` reads header and directory, `layout` accounts for overlaps or unused ranges, and `record` inspects a single decoded record. `deps` inspects reachable records and child-first ordering. `impact` gives shortest known reverse paths and reports unreadable records.
- `audit` reports each selected outcome independently. The summaries distinguish usable geometry, legitimate empty geometry, faults, explicitly absent IDs and limits. An explicit missing child of an existing root is an invalid root. `--causes` groups terminal sources across the normal first-fault results.
- `preview` takes one successful expansion. `sheet` keeps separate cells for failed, absent and empty glyphs. Both use a conservative control hull and integer path commands. `sample` adaptively approximates curves at an explicit design-unit tolerance and uses a boundary band. A resource limit ends sampling with a budget error instead of an approximation at a different tolerance.
- `slice` copies the reachable closure with numeric IDs preserved. `recipe` reads selected definitions without changing them. `assemble` combines complementary files under one identity namespace and validates the complete result. With `--reuse-identical`, repeated glyphs must have identical local definitions.
- `compare` compares expanded command sequences and order. `--normalized` compares coordinates in ems using cross-multiplication. `units` performs an exact design-unit conversion, rejecting coordinates with fractional results or changes visible after nested rounding. The human-readable digest in audit is an index hint. The comparison uses actual geometry.

The CLI returns 0 when the operation completes without findings, 3 when a generated report or sheet has findings, and 2 for invalid arguments, fatal framing, I/O or unsuccessful single-object operations. Artifacts are fully prepared before a same-directory publish step. A destination that already exists causes an error. Reports identify whether the publication directory was synced. Use immutable input for the duration of a package handle.

Use `fontcapsule help` for command syntax. Numeric limits are literal counts or bytes. Directory limits apply at open. Commands, visits and transformed points apply to a selected expansion, including repeated paths. Batch options such as `--total-visits` cap work across requested roots. A spent batch allowance can limit later roots, while a damaged root does not poison later root state. Empty glyphs consume visits and payload, with zero drawing commands.

For library use, construct a `PackageSpec` or load it with `read_recipe`, call `encode_package`, and open the immutable buffer or file with `decode::Package`. `resolve::evaluate` returns consumed work even if expansion stops. Geometry-only consumers use `validate::measure`, `validate::sample` and `preview::render_glyph` with their independent limits.
