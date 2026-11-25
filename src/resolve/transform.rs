use crate::authoring::{Component, Contour, Point};
use crate::wire::Result;

fn scaled(value: i32, factor: i32) -> i64 {
    let product = i64::from(value) * i64::from(factor);
    if product >= 0 {
        (product + 500) / 1000
    } else {
        (product - 500) / 1000
    }
}

pub fn transform_point(point: Point, component: Component) -> Result<Point> {
    Point::checked(
        scaled(point.x, component.scale_x) + i64::from(component.translation.x),
        scaled(point.y, component.scale_y) + i64::from(component.translation.y),
    )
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
