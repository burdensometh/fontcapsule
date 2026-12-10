# FCP1 binary and recipe contracts

All IDs are nonzero unsigned 32-bit integers. The package encodes glyph identity and geometry. It carries no text mapping, kerning, executable instructions or hints. Coordinates in the persistent model are signed design units with magnitude at most 1,000,000,000. Design units per em are in 16…16,384.

Two container revisions share one envelope. A package begins with ASCII `FCP1` (revision 1) or `FCP2` (revision 2). The header, directory, framing rules, empty and compound payloads, and the per-row payload CRC are identical between revisions. Only the outline payload body changes: FCP2 frames the contours so any one of them can be read and verified without reading the others. An FCP1 reader's framing is unchanged, and every FCP1 package remains readable byte for byte.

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

### FCP2 framed outline payload

In revision 2 the outline marker stays `0xa1`, but the body is split into independently addressed contour blocks. All integers in the frame use the same canonical ULEB128 and ZigZag rules as revision 1.

| Part | Contents |
| --- | --- |
| Marker | `0xa1` |
| Contour count | Positive ULEB128 |
| Directory length | Positive ULEB128 byte length of the offset directory |
| Offset directory | One ULEB128 per contour: the absolute payload offset of that contour's block, strictly increasing; the first entry points directly after the directory |
| Contour blocks | One byte sequence per contour, byte-identical to an FCP1 contour (segment count, `M`, deltas and segments, `Z`) |
| Block CRC table | One little-endian CRC-32 per contour in contour order, covering exactly that contour block; the table ends the payload exactly |

The row payload CRC still covers the complete payload including frame and CRC table. The block CRC table begins at `payload length - 4 * contour count`, so its placement needs no separate length field. A reader seeking one contour reads only the frame header, the offset directory, the requested block and that block's four CRC bytes; it never seeks through another contour block. For a glyph of 512 equal-length small contours this stays at roughly one fifth of the glyph payload and is bounded by a quarter.

Each contour block carries its own CRC, so damage inside one block is reported against that block's position while every healthy block stays independently verifiable. The framing itself (count, directory length, offsets and table placement) is validated before any block is read, and a malformed frame fails closed for every contour read. Whole-glyph consumers decode all blocks and verify the complete payload, so a package with any damaged contour block or CRC table entry cannot produce a full expansion, preview or sheet cell: the record is rejected as a checksum fault rather than partially rendered.

Revision 1 packages have no per-contour frame. Their readers decode the whole outline payload as before; contour-level access on such a package reads the complete record and selects the requested contour from it.


A compound payload contains its positive part count. Each part stores target ID, x/y scale and x/y translation, in that order. Scales are signed nonzero thousandths with magnitude at most 64,000. Each point undergoes each component transform from inner to outer. At each stage it is scaled, rounded to the nearest integer with half away from zero, and translated in the parent coordinate system. The result of each stage must be within the coordinate limit. Sibling parts contribute contours in part order. A reference to an empty glyph adds no contour and still consumes a visit. Storage of the same target ID does not make two part occurrences interchangeable.

## Text recipe

Declare `units N` before any glyph. State one command per line in UTF-8. A hash starts a comment. Whitespace separates words. `empty ID` has no body. `outline ID` contains one or more closed contours followed by `end`. Commands resemble the binary outline with absolute decimal coordinates. `compound ID` contains `part TARGET SCALE_X SCALE_Y TRANSLATION_X TRANSLATION_Y` lines followed by `end`. The canonical recipe exporter sorts IDs and uses LF.

## Geometry and visibility

Path coordinates are y-up. SVG inverts the y axis in the transform. Viewports use the inclusive hull of command points, including control points, with padding. Empty glyphs get a nonzero viewport. Geometry measurements include that hull and a distinct endpoint box. Signed area is reported in integer multiples of 1/60 square design units. It follows the ordered closed paths and can be negative. Direction and overlap can make the signed total differ from the filled area.

Expanded geometry equality uses contour and segment order. An equal control hull or equal area alone is insufficient. Approximate fill sampling treats points within the stated tolerance of the polygonized path as boundary. The result reports actual subdivisions and edge tests. The byte format can represent degenerate commands, which consumers may reject with explicit geometry policies.
