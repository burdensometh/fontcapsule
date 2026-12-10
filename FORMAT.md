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
| 14 | 2 | Flags; bit 0 (`0x0001`) marks package-wide half-unit translation fields, all other bits zero |
| 16 | 8 | Total file size |
| 24 | 4 | CRC of complete directory |
| 28 | 4 | CRC of first 28 header bytes |

The directory starts at byte 32. Its rows are strictly increasing by ID.

| Offset in row | Bytes | Contents |
| --- | --- | --- |
| 0 | 4 | ID |
| 4 | 1 | Kind, 0 empty, 1 outline, 2 compound |
| 5 | 1 | Flags; bit 0 (`0x01`) marks a compound record whose translation fields are half-unit counts; zero otherwise and on other kinds |
| 6 | 2 | Reserved, zero |
| 8 | 8 | Absolute payload start |
| 16 | 4 | Payload length greater than zero |
| 20 | 4 | Payload CRC |
| 24 | 8 | Reserved, zero |

The writer places payloads consecutively in ID order. The reader accepts gaps and payloads in a different physical order. Payloads must lie in the declared bytes after the directory. Overlapping in-range rows form an invalid connected group. Touching intervals are legal. Global header, directory checksum, declared length and identity-order errors stop opening. Row-specific faults stay attached to their owner.

Each payload begins with `0xa0 | kind`. Empty has no following field. Variable unsigned integers use canonical ULEB128 with a maximum of five bytes for u32. Signed integers use ZigZag of i32 followed by ULEB128. A payload only accepts its defined fields through its exact end.

An outline payload contains its positive contour count. A contour contains its positive drawing segment count followed by a literal ASCII `M`, its two deltas, the declared drawing segments and a literal `Z`. Drawing segments are `L` with one point, `Q` with a control point and an endpoint, and `C` with two control points and an endpoint. Each contour starts differential prediction at (0, 0). Each subsequent encoded point, including a control point, becomes the predictor. Closing does not move the predictor into the next contour.

A compound payload contains its positive part count. Each part stores target ID, x/y scale and x/y translation, in that order. Scales are signed nonzero thousandths with magnitude at most 64,000. Translation fields are signed design-unit integers in the baseline encoding. Half-unit translations extend the format through a flag: when header flag bit 0 is set, every compound record in the package uses half-unit translation fields; when a compound directory row has flag bit 0 set, only that record does. In a flagged scope each translation pair is a ZigZag i32 count of half design units, `h = 2 * t` (so `1` is 0.5 and `-1` is -0.5). A writer uses the record-local flag for records that contain an odd half-count and leaves the header flags zero; a reader accepts either flag placement. A flag bit unknown to the reader stops opening the package as a version error, while an unsupported row flag stays attached to that row's owner.

Each point undergoes each component transform from inner to outer. At every stage the result is an integer design-unit point and must be within the coordinate limit. For an ordinary integer translation (including every record of a flag-zero package and every even half-count), the stage keeps the baseline order exactly: scale the coordinate by the thousandths factor, round the scaled value to the nearest integer with half away from zero, then add the integer translation in the parent coordinate system. For a component whose decoded half-count is odd (a genuine half-unit remainder), the half displacement is retained through the stage: the exact scaled value and the translation are combined before the single stage rounding, evaluated exactly as `round_half_away((2 * p * scale + 1000 * h) / 2000)` where `h` is the signed half-count. The worked mirror pair is a leaf point `p = 1` with scale `500` (exact scaled value 0.5): the right part uses `h = 1` (translation +0.5) and lands at `(2*1*500 + 1000*1)/2000 = 1`; the symmetric part uses scale `-500` and `h = -1` and lands at `-1`. Applying further integer scale or mirror stages afterwards uses the unchanged baseline stage rule, so save, reopen, expansion and preview agree. Sibling parts contribute contours in part order. A reference to an empty glyph adds no contour and still consumes a visit. Storage of the same target ID does not make two part occurrences interchangeable.

## Text recipe

Declare `units N` before any glyph. State one command per line in UTF-8. A hash starts a comment. Whitespace separates words. `empty ID` has no body. `outline ID` contains one or more closed contours followed by `end`. Commands resemble the binary outline with absolute decimal coordinates; outline coordinates are signed integers. `compound ID` contains `part TARGET SCALE_X SCALE_Y TRANSLATION_X TRANSLATION_Y` lines followed by `end`. Part translations accept whole design units and exact halves (`0`, `-8`, `0.5`, `-0.5`, `1.5`, `.5`); any finer fraction is rejected rather than rounded. A recipe containing an odd half translation is encoded with the half-translation row flag and its fields are stored as half-counts; integer-only recipes encode byte-for-byte as the baseline. The canonical recipe exporter sorts IDs, uses LF, renders even half-counts as integers and odd half-counts with one `.5` digit, and its output repacks to the identical package bytes.

## Geometry and visibility

Path coordinates are y-up. SVG inverts the y axis in the transform. Viewports use the inclusive hull of command points, including control points, with padding. Empty glyphs get a nonzero viewport. Geometry measurements include that hull and a distinct endpoint box. Signed area is reported in integer multiples of 1/60 square design units. It follows the ordered closed paths and can be negative. Direction and overlap can make the signed total differ from the filled area.

Expanded geometry equality uses contour and segment order. An equal control hull or equal area alone is insufficient. Approximate fill sampling treats points within the stated tolerance of the polygonized path as boundary. The result reports actual subdivisions and edge tests. The byte format can represent degenerate commands, which consumers may reject with explicit geometry policies.
