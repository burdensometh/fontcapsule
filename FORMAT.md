# FCP1 binary and recipe contracts

All IDs are nonzero unsigned 32-bit integers. The package encodes glyph identity and geometry. It carries no text mapping, kerning, executable instructions or hints. Coordinates in the persistent model are signed design units with magnitude at most 1,000,000,000. Design units per em are in 16…16,384.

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

Each payload begins with `0xa0 | kind`. Empty has no following field. Variable unsigned integers use canonical ULEB128 with a maximum of five bytes for u32. Signed integers use ZigZag of i32 followed by ULEB128. A payload only accepts its defined fields through its exact end.

An outline payload contains its positive contour count. A contour contains its positive drawing segment count followed by a literal ASCII `M`, its two deltas, the declared drawing segments and a literal `Z`. Drawing segments are `L` with one point, `Q` with a control point and an endpoint, and `C` with two control points and an endpoint. Each contour starts differential prediction at (0, 0). Each subsequent encoded point, including a control point, becomes the predictor. Closing does not move the predictor into the next contour.

A compound payload contains its positive part count. Each part stores target ID, x/y scale and x/y translation, in that order. Scales are signed nonzero thousandths with magnitude at most 64,000. Each point undergoes each component transform from inner to outer. At each stage it is scaled, rounded to the nearest integer with half away from zero, and translated in the parent coordinate system. The result of each stage must be within the coordinate limit. Sibling parts contribute contours in part order. A reference to an empty glyph adds no contour and still consumes a visit. Storage of the same target ID does not make two part occurrences interchangeable.

## Paired fallback expansion

A resolver may be given a primary package and one fallback package that share the same units per em; a mismatch is rejected before any read. For every reference, the primary package is authoritative: an ID present in its directory is always served there, and a record fault (CRC, shape, range, overlap and so on) is reported on the primary record instead of consulting the fallback. The fallback is read only when the primary directory has no row for the ID, including when that ID is the requested root. If neither package advertises the ID, the fault is `missing` with the full route attached.

Both packages draw from one request: a single payload-byte meter and one each of the depth, visit, command and transform-point budgets. Work performed in the fallback is indistinguishable in accounting from work performed in the primary, so exhausting the shared allowance ends the expansion with a budget fault regardless of which package was being read.

Cycle detection keys on the physical node `(package, id)`, not on the numeric ID alone. A route that returns to a node already visited in either package is a cycle fault; this rejects loops that close across the two packages as well as loops inside one. The same numeric ID defined independently by both packages is two distinct nodes, and only the primary copy is ever reachable.

Reports tag every route node and every expanded dependency with its source package: `p0` for primary and `p1` for fallback. Fault routes render each node as `ID@p0` or `ID@p1`; single-package faults keep their plain `ID` rendering. Geometry is unchanged by the fallback machinery itself—an expansion that never consults the fallback produces the same contours as a single-package expansion of the primary.

## Text recipe

Declare `units N` before any glyph. State one command per line in UTF-8. A hash starts a comment. Whitespace separates words. `empty ID` has no body. `outline ID` contains one or more closed contours followed by `end`. Commands resemble the binary outline with absolute decimal coordinates. `compound ID` contains `part TARGET SCALE_X SCALE_Y TRANSLATION_X TRANSLATION_Y` lines followed by `end`. The canonical recipe exporter sorts IDs and uses LF.

## Geometry and visibility

Path coordinates are y-up. SVG inverts the y axis in the transform. Viewports use the inclusive hull of command points, including control points, with padding. Empty glyphs get a nonzero viewport. Geometry measurements include that hull and a distinct endpoint box. Signed area is reported in integer multiples of 1/60 square design units. It follows the ordered closed paths and can be negative. Direction and overlap can make the signed total differ from the filled area.

Expanded geometry equality uses contour and segment order. An equal control hull or equal area alone is insufficient. Approximate fill sampling treats points within the stated tolerance of the polygonized path as boundary. The result reports actual subdivisions and edge tests. The byte format can represent degenerate commands, which consumers may reject with explicit geometry policies.
