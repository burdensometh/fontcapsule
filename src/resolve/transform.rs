use crate::authoring::{Component, Contour, Point};
use crate::wire::Result;

/// Round the exact rational `product / 1000` to the nearest integer, rounding
/// ties away from zero. This is the historical FCP1 stage scaler and is used
/// unchanged for every integer translation so legacy geometry is bit-for-bit
/// preserved.
fn scaled(value: i32, factor: i32) -> i64 {
    let product = i64::from(value) * i64::from(factor);
    if product >= 0 {
        (product + 500) / 1000
    } else {
        (product - 500) / 1000
    }
}

/// Round the exact rational `numerator / denominator` (`denominator > 0`) to the
/// nearest integer, rounding ties away from zero. Used by the half-translation
/// stage, where the scaled coordinate and the fractional translation are summed
/// in one exact fixed-point expression before the stage rounds once.
fn round_half_away(numerator: i64, denominator: i64) -> i64 {
    debug_assert!(denominator > 0);
    let half = denominator / 2;
    if numerator >= 0 {
        (numerator + half) / denominator
    } else {
        (numerator - half) / denominator
    }
}

/// Apply one component stage.
///
/// Components with an integer translation (including every record decoded from a
/// baseline flag-zero package) use the contract's original order: scale, round
/// the scaled point half away from zero, then add the integer translation.
///
/// A component carrying a nonzero half-unit remainder keeps the half displacement
/// through the stage: the exact scaled value and the half translation are added
/// in a `1/2000` fixed-point expression and the stage result is rounded once half
/// away from zero into the integer parent coordinate system. The combined value
/// is `p * scale / 1000 + translation_twice / 2`, evaluated as
/// `(2*p*scale + 1000*translation_twice) / 2000`.
pub fn transform_point(point: Point, component: Component) -> Result<Point> {
    let (x, y) = if component.translation_half == Point::ORIGIN {
        (
            scaled(point.x, component.scale_x) + i64::from(component.translation.x),
            scaled(point.y, component.scale_y) + i64::from(component.translation.y),
        )
    } else {
        let translation_x = i64::from(component.translation_twice().x);
        let translation_y = i64::from(component.translation_twice().y);
        (
            round_half_away(
                2 * i64::from(point.x) * i64::from(component.scale_x) + 1_000 * translation_x,
                2_000,
            ),
            round_half_away(
                2 * i64::from(point.y) * i64::from(component.scale_y) + 1_000 * translation_y,
                2_000,
            ),
        )
    };
    Point::checked(x, y)
}

pub fn transform_contour(mut contour: Contour, components: &[Component]) -> Result<Contour> {
    // A point in a leaf is expressed in its innermost parent's coordinates first.
    let map = |mut point| {
        for &component in components.iter().rev() {
            point = transform_point(point, component)?;
        }
        Ok(point)
    };
    contour.start = map(contour.start)?;
    for segment in &mut contour.segments {
        *segment = segment.map_points(map)?;
    }
    Ok(contour)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn integer_stage(x: i32, scale: i32, tx: i32) -> i32 {
        let component = Component {
            target: 1,
            scale_x: scale,
            scale_y: 1000,
            translation: Point::new(tx, 0),
            translation_half: Point::ORIGIN,
        };
        transform_point(Point::new(x, 0), component).unwrap().x
    }

    fn half_stage(x: i32, scale: i32, twice_x: i32) -> i32 {
        let component = Component::with_half_translation(1, scale, 1000, twice_x, 0);
        transform_point(Point::new(x, 0), component).unwrap().x
    }

    #[test]
    fn legacy_integer_pipeline_is_unchanged_at_crossing_ties() {
        // The specimen chain's inner y stage: 1 * 1500/1000 = 1.5 rounds away to
        // 2, then the integer translation -2 gives 0. Combining before rounding
        // would instead round -0.5 to -1; the legacy two-step order must win.
        assert_eq!(integer_stage(1, 1500, -2), 0);
        // The specimen outer x tie: -6 * 1250/1000 = -7.5 -> -8, plus -8 -> -16.
        assert_eq!(integer_stage(-6, 1250, -8), -16);
        assert_eq!(integer_stage(13, 1250, -8), 8);
        // Plain half-away scale ties.
        assert_eq!(integer_stage(1, 500, 0), 1);
        assert_eq!(integer_stage(-1, 500, 0), -1);
        assert_eq!(integer_stage(1, -500, 0), -1);
        assert_eq!(integer_stage(-1, -500, 0), 1);
    }

    #[test]
    fn paired_half_offsets_land_on_plus_and_minus_one() {
        // Scaled positive half unit (1 * 500/1000 = 0.5) plus +0.5 -> exactly 1.
        assert_eq!(half_stage(1, 500, 1), 1);
        // Symmetric mirror: -0.5 plus -0.5 -> exactly -1.
        assert_eq!(half_stage(1, -500, -1), -1);
        // A half offset of +0.5 on a zero scaled coordinate rounds the exact 0.5
        // tie away from zero to +1; the negative mirror gives -1.
        assert_eq!(half_stage(0, 1000, 1), 1);
        assert_eq!(half_stage(0, 1000, -1), -1);
        // A non-tie sum is rounded with the same half-away rule.
        assert_eq!(half_stage(4, 500, 1), 3); // 2.0 + 0.5 = 2.5 -> 3
        assert_eq!(half_stage(4, -500, -1), -3);
    }

    #[test]
    fn nested_integer_outer_layer_composes_after_half_stage() {
        let inner = Component::with_half_translation(1, 500, 1000, 1, 0);
        let outer = Component::with_half_translation(2, 2000, 1000, 0, 0);
        assert_eq!(inner.translation_half, Point::new(1, 0));
        assert_eq!(outer.translation_half, Point::ORIGIN);
        let once = transform_point(Point::new(1, 0), inner).unwrap();
        assert_eq!(once, Point::new(1, 0));
        let twice = transform_point(once, outer).unwrap();
        assert_eq!(twice, Point::new(2, 0));
    }
}
