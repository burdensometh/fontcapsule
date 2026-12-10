//! Canonical oriented contour normalization.
//!
//! Two closed line contours can denote exactly the same ordered geometry while
//! differing only in where the pen starts (a cyclic rotation of the edge ring)
//! or in how one straight run is split into several collinear `L` commands.
//! This module collapses those representation differences into one
//! deterministic canonical [`Contour`] without changing the oriented geometry:
//!
//! * maximal runs of adjacent, collinear, **same-direction** line edges are
//!   merged, including a run that crosses the implicit `Z` close;
//! * the ring is rotated to a deterministic canonical cut whose closing edge is
//!   still a straight line (the `Z` command always closes with `L`);
//! * traversal direction is never reversed. A reversed ring therefore keeps a
//!   distinct canonical form;
//! * opposite-direction collinear edges (a turn-back along the same line) are
//!   never merged across the direction change, so the turnaround vertex stays;
//! * every curve command is preserved verbatim in order and coordinates.
//!
//! The same routine backs reproducible canonical packages and the semantic
//! comparison mode, so both judge one and the same canonical semantics.

use super::{Contour, Glyph, PackageSpec, Point, Segment};
use std::cmp::Ordering;

/// One directed edge of a closed contour ring.
///
/// `cmd.end()` is the destination vertex; the edge starts at `from`. The ring
/// built from a [`Contour`] additionally contains the implicit `Z` closure as
/// a [`Segment::Line`] edge.
#[derive(Clone, Copy, Debug)]
struct Edge {
    from: Point,
    cmd: Segment,
}

impl Edge {
    fn to(self) -> Point {
        self.cmd.end()
    }

    fn is_line(self) -> bool {
        matches!(self.cmd, Segment::Line(_))
    }
}

/// Total-order key for a segment command, in the same point order used by the
/// binary/text encoders.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SegmentKey {
    Line(i32, i32),
    Quad(i32, i32, i32, i32),
    Cubic(i32, i32, i32, i32, i32, i32),
}

fn segment_key(segment: Segment) -> SegmentKey {
    match segment {
        Segment::Line(end) => SegmentKey::Line(end.x, end.y),
        Segment::Quadratic { control, end } => {
            SegmentKey::Quad(control.x, control.y, end.x, end.y)
        }
        Segment::Cubic { first, second, end } => SegmentKey::Cubic(
            first.x, first.y, second.x, second.y, end.x, end.y,
        ),
    }
}

/// Build the cyclic edge ring of a contour, appending the implicit `Z` closing
/// line from the last command endpoint back to the move start.
fn cycle_edges(contour: &Contour) -> Vec<Edge> {
    let mut edges = Vec::with_capacity(contour.segments.len() + 1);
    let mut current = contour.start;
    for &segment in &contour.segments {
        edges.push(Edge { from: current, cmd: segment });
        current = segment.end();
    }
    edges.push(Edge {
        from: current,
        cmd: Segment::Line(contour.start),
    });
    edges
}

/// Drop zero-length line edges.
///
/// A contour whose last explicit command already returns to the move point is
/// still followed by `Z`, which then contributes a zero-length closing edge;
/// splitting the closing side into explicit commands commonly produces exactly
/// this shape. Such edges carry no geometry and must not block run merging or
/// rotation. Non-zero turn-backs are unaffected.
fn prune_zero_line_edges(edges: Vec<Edge>) -> Vec<Edge> {
    edges
        .into_iter()
        .filter(|edge| !(edge.is_line() && edge.from == edge.to()))
        .collect()
}

/// Full ring normalization pipeline shared by forward and reversed views.
fn normalize_ring(edges: Vec<Edge>) -> Vec<Edge> {
    merge_cycle(prune_zero_line_edges(edges))
}

/// If adjacent ring edges `prior` (A -> B) and `next` (B -> C) are collinear
/// and point the same way, return the merged endpoint `C`. Zero-length edges
/// and direction reversals are deliberately not merged.
fn merged_line_end(prior: Edge, next: Edge) -> Option<Point> {
    let (Segment::Line(_), Segment::Line(_)) = (prior.cmd, next.cmd) else {
        return None;
    };
    let a = prior.from;
    let b = prior.to();
    let c = next.to();
    let ux = i128::from(b.x) - i128::from(a.x);
    let uy = i128::from(b.y) - i128::from(a.y);
    let vx = i128::from(c.x) - i128::from(b.x);
    let vy = i128::from(c.y) - i128::from(b.y);
    if ux == 0 && uy == 0 || vx == 0 && vy == 0 {
        return None;
    }
    let cross = ux * vy - uy * vx;
    let dot = ux * vx + uy * vy;
    (cross == 0 && dot > 0).then_some(c)
}

/// Greedy maximal run compression along a linear edge sequence.
fn compress_linear(edges: Vec<Edge>) -> Vec<Edge> {
    let mut out = Vec::with_capacity(edges.len());
    for edge in edges {
        let merge = out
            .last()
            .copied()
            .and_then(|last| merged_line_end(last, edge));
        match merge {
            Some(end) => {
                let last = out.last_mut().expect("out has a last edge");
                last.cmd = Segment::Line(end);
            }
            None => out.push(edge),
        }
    }
    out
}

/// Compress every maximal same-direction collinear line run on the ring,
/// including runs crossing the arbitrary cut between the last and first edge.
fn merge_cycle(edges: Vec<Edge>) -> Vec<Edge> {
    let mut edges = compress_linear(edges);
    // A boundary join consumes the old closing/opening pair and moves the cut;
    // each iteration removes at least one edge, so the loop is bounded by the
    // ring size and in practice converges after the single wrap-around join.
    loop {
        if edges.len() < 2 {
            return edges;
        }
        let last = edges.last().copied().expect("non-empty ring");
        let first = edges.first().copied().expect("non-empty ring");
        let Some(merged_end) = merged_line_end(last, first) else {
            return edges;
        };
        let merged_from = last.from;
        edges.pop();
        edges[0] = Edge {
            from: merged_from,
            cmd: Segment::Line(merged_end),
        };
        edges = compress_linear(edges);
    }
}

/// Standard Booth-style index of the lexicographically smallest rotation.
fn min_rotation_index<T: Ord>(items: &[T]) -> usize {
    let n = items.len();
    if n <= 1 {
        return 0;
    }
    let (mut i, mut j, mut k) = (0usize, 1usize, 0usize);
    while i < n && j < n && k < n {
        match items[(i + k) % n].cmp(&items[(j + k) % n]) {
            Ordering::Equal => k += 1,
            Ordering::Greater => {
                i = i + k + 1;
                if i == j {
                    i += 1;
                }
                k = 0;
            }
            Ordering::Less => {
                j = j + k + 1;
                if i == j {
                    j += 1;
                }
                k = 0;
            }
        }
    }
    usize::min(i, j)
}

/// Compare the serialized `Contour` keys for two candidate closing edges.
///
/// Candidate `c` makes edge `c` the implicit `Z` closure: the move point is
/// `edges[c].to()` and the emitted commands are the other ring edges in cyclic
/// order starting at `c + 1`.
fn compare_closure_keys(edges: &[Edge], left: usize, right: usize) -> Ordering {
    let length = edges.len();
    edges[left]
        .to()
        .cmp(&edges[right].to())
        .then_with(|| {
            for offset in 1..length {
                let a = edges[(left + offset) % length];
                let b = edges[(right + offset) % length];
                match segment_key(a.cmd).cmp(&segment_key(b.cmd)) {
                    Ordering::Equal => continue,
                    order => return order,
                }
            }
            Ordering::Equal
        })
}

/// Choose the deterministic canonical cut: the lexicographically smallest
/// serialized contour among cuts whose closing edge is a straight line.
fn choose_closure(edges: &[Edge]) -> usize {
    let line_candidates: Vec<usize> = (0..edges.len()).filter(|&index| edges[index].is_line()).collect();
    debug_assert!(!line_candidates.is_empty(), "the implicit Z edge is always a line");

    // Pure line ring: every cut is legal and the contour key is exactly the
    // lexicographically smallest rotation of the vertex sequence.
    if line_candidates.len() == edges.len() {
        let vertices = edges.iter().map(|edge| edge.to()).collect::<Vec<Point>>();
        return min_rotation_index(&vertices);
    }

    // Mixed ring with curves: narrow by the move-point prefix, then compare
    // the full serialized command streams among tied candidates.
    let min_start = line_candidates
        .iter()
        .map(|&index| edges[index].to())
        .min()
        .expect("line candidates exist");
    let tied = line_candidates
        .into_iter()
        .filter(|&index| edges[index].to() == min_start)
        .collect::<Vec<_>>();
    let mut best = tied[0];
    for &candidate in &tied[1..] {
        if compare_closure_keys(edges, candidate, best) == Ordering::Less {
            best = candidate;
        }
    }
    best
}

/// Rebuild a [`Contour`] whose implicit closing edge is ring edge `closure`.
fn contour_from_closure(edges: &[Edge], closure: usize) -> Contour {
    let length = edges.len();
    let start = edges[closure].to();
    let mut segments = Vec::with_capacity(length - 1);
    for offset in 1..length {
        segments.push(edges[(closure + offset) % length].cmd);
    }
    Contour { start, segments }
}

/// Canonicalize one closed contour using the shared oriented semantics.
///
/// The result is independent of the original pen start and of how collinear
/// same-direction straight runs were segmented. Direction is preserved and
/// curve commands are unchanged apart from cyclic repositioning.
pub fn canonicalize_contour(contour: &Contour) -> Contour {
    let ring = normalize_ring(cycle_edges(contour));
    if ring.is_empty() {
        // Entirely stationary line geometry: keep one deterministic degenerate
        // command rather than an empty contour (the model requires a command).
        return Contour {
            start: contour.start,
            segments: vec![Segment::Line(contour.start)],
        };
    }
    let closure = choose_closure(&ring);
    contour_from_closure(&ring, closure)
}

/// Alias for [`canonicalize_contour`] under the normalization vocabulary.
pub fn normalize_contour(contour: &Contour) -> Contour {
    canonicalize_contour(contour)
}

/// Short alias for [`canonicalize_contour`].
pub fn canonicalize(contour: &Contour) -> Contour {
    canonicalize_contour(contour)
}

/// Alias returning the canonical form under the "canonical contour" name.
pub fn canonical_contour(contour: &Contour) -> Contour {
    canonicalize_contour(contour)
}

/// Canonicalize a slice of contours, keeping contour order.
pub fn canonicalize_contours(contours: &[Contour]) -> Vec<Contour> {
    contours.iter().map(canonicalize_contour).collect()
}

/// Reverse the orientation of a ring: flip every edge (curve controls are
/// reordered appropriately) and traverse the flipped edges in reverse order.
fn reverse_ring(edges: &[Edge]) -> Vec<Edge> {
    let mut reversed = Vec::with_capacity(edges.len());
    for edge in edges.iter().rev() {
        let from = edge.to();
        let cmd = match edge.cmd {
            Segment::Line(_) => Segment::Line(edge.from),
            Segment::Quadratic { control, end: _ } => {
                Segment::Quadratic { control, end: edge.from }
            }
            Segment::Cubic { first, second, end: _ } => Segment::Cubic {
                first: second,
                second: first,
                end: edge.from,
            },
        };
        reversed.push(Edge { from, cmd });
    }
    reversed
}

/// Canonicalize the contour obtained by traversing the input ring backwards.
///
/// Used by semantic comparison to classify a canonical mismatch as a pure
/// orientation reversal rather than a real shape change.
pub fn canonicalize_reversed_contour(contour: &Contour) -> Contour {
    let ring = normalize_ring(reverse_ring(&cycle_edges(contour)));
    if ring.is_empty() {
        return Contour {
            start: contour.start,
            segments: vec![Segment::Line(contour.start)],
        };
    }
    let closure = choose_closure(&ring);
    contour_from_closure(&ring, closure)
}

/// Return a canonicalized copy of a glyph: outline contours are normalized;
/// empty glyphs and compound part lists (including part order and transforms)
/// are preserved exactly.
pub fn canonicalize_glyph(glyph: Glyph) -> Glyph {
    match glyph {
        Glyph::Empty => Glyph::Empty,
        Glyph::Compound(parts) => Glyph::Compound(parts),
        Glyph::Outline(contours) => {
            Glyph::Outline(contours.into_iter().map(|contour| canonicalize_contour(&contour)).collect())
        }
    }
}

/// Return a canonicalized copy of a package specification. IDs, units and
/// entry order are preserved; every local outline is normalized. Encoding the
/// result with [`crate::authoring::encode_package`] yields reproducible bytes
/// for contours that are semantically the same oriented line/curve shape.
pub fn canonicalize_spec(spec: PackageSpec) -> PackageSpec {
    PackageSpec {
        units_per_em: spec.units_per_em,
        entries: spec
            .entries
            .into_iter()
            .map(|(id, glyph)| (id, canonicalize_glyph(glyph)))
            .collect(),
    }
}

/// Alias for [`canonicalize_spec`] using the package vocabulary.
pub fn canonicalize_package(spec: PackageSpec) -> PackageSpec {
    canonicalize_spec(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_contour(start: Point, ends: &[(i32, i32)]) -> Contour {
        Contour {
            start,
            segments: ends
                .iter()
                .map(|&(x, y)| Segment::Line(Point::new(x, y)))
                .collect(),
        }
    }

    fn rectangle(start: Point) -> Contour {
        // CCW in y-up: bottom edge right, right edge up, top left, close down.
        let _ = start;
        line_contour(Point::new(0, 0), &[(10, 0), (10, 10), (0, 10)])
    }

    #[test]
    fn rotated_and_split_rectangle_canonicalize_to_same_contour() {
        let original = rectangle(Point::new(0, 0));
        // Same rectangle, pen starts at (10, 0); the entering bottom edge is the
        // implicit Z close, so no zero-length closing command is needed.
        let rotated_clean = line_contour(Point::new(10, 0), &[(10, 10), (0, 10), (0, 0)]);
        // The same rotated spelling with the closing bottom run split at (5, 0)
        // and written explicitly back to the move point before Z.
        let rotated_split = line_contour(
            Point::new(10, 0),
            &[(10, 10), (0, 10), (0, 0), (5, 0), (10, 0)],
        );
        let expected = line_contour(Point::new(0, 0), &[(10, 0), (10, 10), (0, 10)]);
        for variant in [&original, &rotated_clean, &rotated_split] {
            let canonical = canonicalize_contour(variant);
            assert_eq!(canonical, expected);
            // Canonical form is stable under re-canonicalization.
            assert_eq!(canonicalize_contour(&canonical), canonical);
        }
    }

    #[test]
    fn split_run_crossing_the_close_is_merged() {
        // Start on the top edge so the wrapped run is split by M/Z.
        let crossed = line_contour(Point::new(5, 10), &[(0, 10), (0, 0), (10, 0), (10, 10), (5, 10)]);
        let canonical = canonicalize_contour(&crossed);
        assert_eq!(
            canonical,
            line_contour(Point::new(0, 0), &[(10, 0), (10, 10), (0, 10)])
        );
    }

    #[test]
    fn reversed_rectangle_keeps_distinct_canonical_orientation() {
        let ccw = rectangle(Point::new(0, 0));
        let cw = line_contour(Point::new(0, 0), &[(0, 10), (10, 10), (10, 0)]);
        let a = canonicalize_contour(&ccw);
        let b = canonicalize_contour(&cw);
        assert_ne!(a, b);
        assert_eq!(canonicalize_reversed_contour(&cw), a);
        assert_eq!(canonicalize_reversed_contour(&ccw), b);
    }

    #[test]
    fn same_line_turnback_survives_canonicalization() {
        // Bottom edge goes out to (10,0), back to (5,0), then out again;
        // the turnaround vertex must remain after normalization.
        let spike = line_contour(
            Point::new(0, 0),
            &[(10, 0), (5, 0), (10, 0), (10, 10), (0, 10)],
        );
        // A differently split and rotated spelling of the same spike.
        let spike_variant = line_contour(
            Point::new(10, 10),
            &[(0, 10), (0, 0), (3, 0), (10, 0), (5, 0), (10, 0)],
        );
        let canonical = canonicalize_contour(&spike);
        assert_eq!(canonical, canonicalize_contour(&spike_variant));
        let plain = rectangle(Point::new(0, 0));
        assert_ne!(canonical, canonicalize_contour(&plain));
        // The turn-back is not misclassified as pure reversal of the rectangle.
        assert_ne!(canonicalize_reversed_contour(&spike), canonicalize_contour(&plain));
    }

    #[test]
    fn curves_are_preserved_and_rotated_at_line_cuts() {
        let contour = Contour::new(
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
        let canonical = canonicalize_contour(&contour);
        // All curve commands survive with identical control/end coordinates.
        let curve_points: Vec<Segment> = canonical
            .segments
            .iter()
            .copied()
            .filter(|segment| !matches!(segment, Segment::Line(_)))
            .collect();
        let original_curves: Vec<Segment> = contour
            .segments
            .iter()
            .copied()
            .filter(|segment| !matches!(segment, Segment::Line(_)))
            .collect();
        assert_eq!(curve_points, original_curves);
        // Idempotent.
        assert_eq!(canonicalize_contour(&canonical), canonical);

        // Moving one quadratic control point is a real change.
        let mutated = Contour::new(
            Point::new(-5, 1),
            vec![
                Segment::Line(Point::new(7, -3)),
                Segment::Quadratic {
                    control: Point::new(12, 8),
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
        assert_ne!(canonicalize_contour(&mutated), canonical);
    }

    #[test]
    fn min_rotation_matches_brute_force() {
        let cases: &[&[i32]] = &[
            &[3, 1, 2],
            &[2, 2, 1, 2, 2],
            &[1, 1, 1, 1],
            &[0, 9, 0, 1],
            &[5],
            &[],
            &[2, 1, 3, 1, 2, 1],
        ];
        for &items in cases {
            if items.is_empty() {
                continue;
            }
            let got = min_rotation_index(items);
            let brute = (0..items.len())
                .min_by(|&a, &b| {
                    let ra = items[a..].iter().chain(&items[..a]);
                    let rb = items[b..].iter().chain(&items[..b]);
                    ra.cmp(rb)
                })
                .unwrap();
            // Ties (periodic sequences) may choose different indices but must
            // yield the same rotated sequence.
            let rotate = |start: usize| {
                items[start..]
                    .iter()
                    .chain(&items[..start])
                    .copied()
                    .collect::<Vec<_>>()
            };
            assert_eq!(rotate(got), rotate(brute));
        }
    }

    #[test]
    fn entirely_stationary_line_contour_canonicalizes_deterministically() {
        let stationary = line_contour(Point::new(4, 4), &[(4, 4), (4, 4)]);
        let canonical = canonicalize_contour(&stationary);
        assert_eq!(canonical, line_contour(Point::new(4, 4), &[(4, 4)]));
        assert_eq!(canonicalize_contour(&canonical), canonical);
    }

    #[test]
    fn spec_canonicalization_preserves_compounds_and_ids() {
        let spec = PackageSpec::new(
            1000,
            vec![
                (7, Glyph::Empty),
                (
                    5,
                    Glyph::Outline(vec![line_contour(
                        Point::new(10, 0),
                        &[(10, 10), (0, 10), (0, 0), (5, 0), (10, 0)],
                    )]),
                ),
                (
                    30,
                    Glyph::Compound(vec![super::super::Component::identity(5)]),
                ),
            ],
        );
        let canonical = canonicalize_spec(spec);
        assert_eq!(canonical.units_per_em, 1000);
        assert_eq!(canonical.entries.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [7, 5, 30]);
        match &canonical.entries[2].1 {
            Glyph::Compound(parts) => assert_eq!(parts, &[super::super::Component::identity(5)]),
            _ => panic!("compound must be preserved"),
        }
        match &canonical.entries[1].1 {
            Glyph::Outline(contours) => {
                assert_eq!(contours[0], rectangle(Point::new(0, 0)));
            }
            _ => panic!("outline expected"),
        }
    }
}
