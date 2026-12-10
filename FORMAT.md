# FCP1 binary and recipe contracts

All IDs are nonzero unsigned 32-bit integers. The package encodes glyph identity and geometry. It carries no kerning, executable instructions or hints. The optional source-provenance tail (below) is the only mapping metadata: it records source names and original IDs for namespace-preserving merges, not text-to-glyph mapping. Coordinates in the persistent model are signed design units with magnitude at most 1,000,000,000. Design units per em are in 16…16,384.

## Header and records

Fixed integers are little endian. Byte ranges and offsets below are zero based. CRC fields use the IEEE reflected CRC-32 polynomial and cover stored bytes.

| Header offset | Bytes | Contents |
| --- | --- | --- |
| 0 | 4 | ASCII FCP1 |
| 4 | 2 | Header size 32 |
| 6 | 2 | Units per em |
| 8 | 4 | Directory entry count |
| 12 | 2 | Entry size 32 |
| 14 | 2 | Flags, zero |
| 16 | 8 | Total file size |
| 24 | 4 | CRC of complete directory |
| 28 | 4 | CRC of first 28 header bytes |

The directory starts at byte 32. Its rows are strictly increasing by ID.

| Offset in row | Bytes | Contents |
| --- | --- | --- |
| 0 | 4 | ID |
| 4 | 1 | Kind, 0 empty, 1 outline, 2 compound |
| 5 | 1 | Flags, zero |
| 6 | 2 | Reserved, zero |
| 8 | 8 | Absolute payload start |
| 16 | 4 | Payload length greater than zero |
| 20 | 4 | Payload CRC |
| 24 | 8 | Reserved, zero |

The writer places payloads consecutively in ID order. The reader accepts gaps and payloads in a different physical order. Payloads must lie in the declared bytes after the directory. Overlapping in-range rows form an invalid connected group. Touching intervals are legal. Global header, directory checksum, declared length and identity-order errors stop opening. Row-specific faults stay attached to their owner.

## Source provenance tail

A namespace-preserving merge of independently numbered source packages assigns every source glyph a fresh dense global ID (from 1, in source input order and ascending original ID within a source), rebinds each compound target inside its own source namespace, and appends a provenance tail so the `(source name, original ID) -> global ID` map survives reopening. Ordinary FCP1 packages have no tail.

The tail follows the last payload and consists of a provenance section followed by a fixed 20-byte footer. The header `Total file size` covers the whole file including the tail, and the header CRC at offset 28 is computed over the patched first 28 bytes; the directory and payload bytes (and the directory CRC) are unchanged.

The provenance section is, in order:

| Field | Bytes | Contents |
| --- | --- | --- |
| Magic | 4 | ASCII `FCPV` |
| Version | 1 | `1` |
| Flags | 1 | zero |
| Source count | 4 | little-endian u32 |
| Per source | — | name length (u16 LE), UTF-8 source name, units per em (u16 LE), record count (u32 LE) |
| Per record | 9 | original ID (u32 LE), global ID (u32 LE), record kind (u8, same encoding as directory rows) |
| Section CRC | 4 | IEEE CRC-32 of all preceding section bytes |

Source names are unique, nonempty UTF-8 without control characters. Within a source the original IDs are strictly increasing; global IDs are unique across sources and nonzero.

The footer is exactly 20 bytes:

| Offset in footer | Bytes | Contents |
| --- | --- | --- |
| 0 | 4 | ASCII `FCPT` |
| 4 | 8 | Absolute offset of the provenance section start |
| 12 | 4 | Provenance section length including its CRC |
| 16 | 4 | IEEE CRC-32 of the first 16 footer bytes |

The section must end exactly where the footer begins and the footer must end at EOF. A missing `FCPT` magic means the package is an ordinary FCP1 artifact. A present footer with a bad CRC or inconsistent framing, or a provenance section with a bad CRC, is a framing/checksum error rather than an absent map. Readers query the map by `(source, original ID)` and map every global compound owner back to its source binding to answer source-glyph referrer queries.

Each payload begins with `0xa0 | kind`. Empty has no following field. Variable unsigned integers use canonical ULEB128 with a maximum of five bytes for u32. Signed integers use ZigZag of i32 followed by ULEB128. A payload only accepts its defined fields through its exact end.

An outline payload contains its positive contour count. A contour contains its positive drawing segment count followed by a literal ASCII `M`, its two deltas, the declared drawing segments and a literal `Z`. Drawing segments are `L` with one point, `Q` with a control point and an endpoint, and `C` with two control points and an endpoint. Each contour starts differential prediction at (0, 0). Each subsequent encoded point, including a control point, becomes the predictor. Closing does not move the predictor into the next contour.

A compound payload contains its positive part count. Each part stores target ID, x/y scale and x/y translation, in that order. Scales are signed nonzero thousandths with magnitude at most 64,000. Each point undergoes each component transform from inner to outer. At each stage it is scaled, rounded to the nearest integer with half away from zero, and translated in the parent coordinate system. The result of each stage must be within the coordinate limit. Sibling parts contribute contours in part order. A reference to an empty glyph adds no contour and still consumes a visit. Storage of the same target ID does not make two part occurrences interchangeable.

## Text recipe

Declare `units N` before any glyph. State one command per line in UTF-8. A hash starts a comment. Whitespace separates words. `empty ID` has no body. `outline ID` contains one or more closed contours followed by `end`. Commands resemble the binary outline with absolute decimal coordinates. `compound ID` contains `part TARGET SCALE_X SCALE_Y TRANSLATION_X TRANSLATION_Y` lines followed by `end`. The canonical recipe exporter sorts IDs and uses LF.

## Geometry and visibility

Path coordinates are y-up. SVG inverts the y axis in the transform. Viewports use the inclusive hull of command points, including control points, with padding. Empty glyphs get a nonzero viewport. Geometry measurements include that hull and a distinct endpoint box. Signed area is reported in integer multiples of 1/60 square design units. It follows the ordered closed paths and can be negative. Direction and overlap can make the signed total differ from the filled area.

Expanded geometry equality uses contour and segment order. An equal control hull or equal area alone is insufficient. Approximate fill sampling treats points within the stated tolerance of the polygonized path as boundary. The result reports actual subdivisions and edge tests. The byte format can represent degenerate commands, which consumers may reject with explicit geometry policies.
