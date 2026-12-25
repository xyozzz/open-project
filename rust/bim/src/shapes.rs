//! Placing things in space and turning outlines into triangles.

use crate::Point;

pub type Flat = [f64; 2];
pub type Triangle = [Point; 3];

pub fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn unit(a: Point) -> Option<Point> {
    let length = dot(a, a).sqrt();
    (length > 1e-12 && length.is_finite()).then(|| a.map(|v| v / length))
}

/// Three directions and an origin. Moves points from one place to another.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub x: Point,
    pub y: Point,
    pub z: Point,
    pub at: Point,
}

impl Place {
    pub const HERE: Place =
        Place { x: [1.0, 0.0, 0.0], y: [0.0, 1.0, 0.0], z: [0.0, 0.0, 1.0], at: [0.0; 3] };

    /// Upright along `z`, with X as close to `x` as it can be.
    pub fn new(at: Point, z: Point, x: Point) -> Option<Place> {
        let z = unit(z)?;
        let spare = if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let flat = |x: Point| {
            let along = dot(x, z);
            unit([x[0] - along * z[0], x[1] - along * z[1], x[2] - along * z[2]])
        };
        let x = flat(x).or(flat(spare))?;
        Some(Place { x, y: cross(z, x), z, at })
    }

    pub fn turn(&self, p: Point) -> Point {
        std::array::from_fn(|i| self.x[i] * p[0] + self.y[i] * p[1] + self.z[i] * p[2])
    }
    pub fn put(&self, p: Point) -> Point {
        let t = self.turn(p);
        [t[0] + self.at[0], t[1] + self.at[1], t[2] + self.at[2]]
    }
    /// Does `inner` first, then this.
    pub fn after(&self, inner: &Place) -> Place {
        Place { x: self.turn(inner.x), y: self.turn(inner.y), z: self.turn(inner.z), at: self.put(inner.at) }
    }
}

/// An outline with holes in it.
#[derive(Clone, Debug, Default)]
pub struct Outline {
    pub edge: Vec<Flat>,
    pub holes: Vec<Vec<Flat>>,
}

/// Leaves out the last corner if it repeats the first, and corners on top of each other.
pub fn tidy(mut ring: Vec<Flat>) -> Vec<Flat> {
    let near = |a: &Flat, b: &Flat| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 1e-9;
    ring.dedup_by(|a, b| near(a, b));
    while ring.len() > 1 && near(&ring[0], &ring[ring.len() - 1]) {
        ring.pop();
    }
    ring
}

/// Cuts an outline into triangles of corner numbers, counting through the edge and holes.
fn cut(edge: &[Flat], holes: &[Vec<Flat>]) -> (Vec<Flat>, Vec<usize>) {
    let mut corners = edge.to_vec();
    let mut starts = vec![];
    for hole in holes.iter().filter(|h| h.len() > 2) {
        starts.push(corners.len());
        corners.extend(hole);
    }
    let mut triangles: Vec<usize> = vec![];
    if edge.len() > 2 {
        earcut::Earcut::new().earcut(corners.iter().copied(), &starts, &mut triangles);
    }
    (corners, triangles)
}

/// Pulls a flat outline along `by`, like toothpaste out of a tube.
pub fn extrude(outline: &Outline, by: Point) -> Vec<Triangle> {
    let edge = tidy(outline.edge.clone());
    let holes: Vec<Vec<Flat>> = outline.holes.iter().cloned().map(tidy).collect();
    let (corners, cuts) = cut(&edge, &holes);
    let low = |p: Flat| [p[0], p[1], 0.0];
    let high = |p: Flat| [p[0] + by[0], p[1] + by[1], by[2]];
    let mut out = vec![];
    for t in cuts.as_chunks::<3>().0 {
        out.push([low(corners[t[0]]), low(corners[t[1]]), low(corners[t[2]])]);
        out.push([high(corners[t[0]]), high(corners[t[1]]), high(corners[t[2]])]);
    }
    for ring in std::iter::once(&edge).chain(&holes) {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            out.push([low(a), low(b), high(b)]);
            out.push([low(a), high(b), high(a)]);
        }
    }
    out
}

/// Fills a flat face anywhere in space.
pub fn face(edge: &[Point], holes: &[Vec<Point>]) -> Vec<Triangle> {
    // The direction the face looks in, which also works for faces that are not convex.
    let mut n = [0.0; 3];
    for i in 0..edge.len() {
        let (a, b) = (edge[i], edge[(i + 1) % edge.len()]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let Some(plane) = edge.first().and_then(|at| Place::new(*at, n, [1.0, 0.0, 0.0])) else { return vec![] };
    let flat = |p: &Point| {
        let d = sub(*p, plane.at);
        [dot(d, plane.x), dot(d, plane.y)]
    };
    let ring = |r: &[Point]| r.iter().map(flat).collect::<Vec<Flat>>();
    let (_, cuts) = cut(&ring(edge), &holes.iter().map(|h| ring(h)).collect::<Vec<_>>());
    let corners: Vec<Point> =
        edge.iter().copied().chain(holes.iter().filter(|h| h.len() > 2).flatten().copied()).collect();
    cuts.as_chunks::<3>().0.iter().map(|t| [corners[t[0]], corners[t[1]], corners[t[2]]]).collect()
}

/// Points along an arc, not counting the first.
pub fn arc(centre: Flat, radius: f64, from: f64, to: f64) -> Vec<Flat> {
    let steps = ((to - from).abs() / 0.35).ceil().clamp(1.0, 72.0) as i32;
    let angle = |i: i32| from + (to - from) * i as f64 / steps as f64;
    (1..=steps)
        .map(|i| [centre[0] + radius * angle(i).cos(), centre[1] + radius * angle(i).sin()])
        .collect()
}

/// A round bar or pipe that follows a path.
pub fn tube(mut path: Vec<Point>, radius: f64) -> Vec<Triangle> {
    path.dedup_by(|a, b| dot(sub(*a, *b), sub(*a, *b)) < 1e-18);
    let ways: Vec<Point> = path.windows(2).filter_map(|p| unit(sub(p[1], p[0]))).collect();
    if ways.is_empty() || ways.len() + 1 != path.len() {
        return vec![];
    }
    // Bars are thin and there can be thousands, so six sides are enough.
    const SIDES: usize = 6;
    let mut side = [1.0, 0.0, 0.0];
    let mut rings: Vec<Vec<Point>> = vec![];
    for (i, at) in path.iter().enumerate() {
        let (before, after) = (ways[i.saturating_sub(1)], ways[i.min(ways.len() - 1)]);
        let way = [before[0] + after[0], before[1] + after[1], before[2] + after[2]];
        // Keeping the last side stops the tube from twisting.
        let Some(place) = Place::new(*at, way, side).or(Place::new(*at, after, side)) else { return vec![] };
        side = place.x;
        let angle = |n: usize| n as f64 / SIDES as f64 * std::f64::consts::TAU;
        let corner = |n| place.put([radius * f64::cos(angle(n)), radius * f64::sin(angle(n)), 0.0]);
        rings.push((0..SIDES).map(corner).collect());
    }
    let mut out = vec![];
    for r in rings.windows(2) {
        for i in 0..SIDES {
            let j = (i + 1) % SIDES;
            out.push([r[0][i], r[0][j], r[1][j]]);
            out.push([r[0][i], r[1][j], r[1][i]]);
        }
    }
    for end in [&rings[0], &rings[rings.len() - 1]] {
        out.extend(face(end, &[]));
    }
    out
}

/// The arc through three points anywhere in space, not counting the first.
pub fn arc_through(a: Point, b: Point, c: Point) -> Vec<Point> {
    let Some(plane) = Place::new(a, cross(sub(b, a), sub(c, a)), sub(b, a)) else { return vec![b, c] };
    let flat = |p: Point| [dot(sub(p, a), plane.x), dot(sub(p, a), plane.y)];
    flat_arc_through(flat(a), flat(b), flat(c)).into_iter().map(|p| plane.put([p[0], p[1], 0.0])).collect()
}

fn flat_arc_through(a: Flat, b: Flat, c: Flat) -> Vec<Flat> {
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if d.abs() < 1e-12 {
        return vec![b, c]; // in a straight line
    }
    let s = |p: Flat| p[0] * p[0] + p[1] * p[1];
    let x = (s(a) * (b[1] - c[1]) + s(b) * (c[1] - a[1]) + s(c) * (a[1] - b[1])) / d;
    let y = (s(a) * (c[0] - b[0]) + s(b) * (a[0] - c[0]) + s(c) * (b[0] - a[0])) / d;
    let angle = |p: Flat| (p[1] - y).atan2(p[0] - x);
    let radius = ((a[0] - x).powi(2) + (a[1] - y).powi(2)).sqrt();
    let turn = std::f64::consts::TAU;
    let (from, through, to) = (angle(a), angle(b), angle(c));
    // Go whichever way round passes the middle point.
    let (mid, end) = ((through - from).rem_euclid(turn), (to - from).rem_euclid(turn));
    let end = if mid <= end { end } else { end - turn };
    arc([x, y], radius, from, from + end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tube_keeps_its_thickness_round_corners() {
        let path = vec![[0.0; 3], [0.0, 0.0, 2.0], [2.0, 0.0, 2.0], [2.0, 2.0, 2.0]];
        let tube = tube(path, 0.1);
        assert_eq!(tube.len(), 3 * 12 + 2 * 4);
        for p in tube.iter().flatten() {
            assert!((-0.11..=2.11).contains(&p[0]) && (-0.11..=2.11).contains(&p[1]), "{p:?}");
        }
        assert!(super::tube(vec![[1.0; 3], [1.0; 3]], 0.1).is_empty());
    }

    #[test]
    fn arcs_in_space() {
        let quarter = arc_through([1.0, 5.0, 0.0], [0.5_f64.sqrt(), 5.0, 0.5_f64.sqrt()], [0.0, 5.0, 1.0]);
        for p in &quarter {
            assert!((p[0].hypot(p[2]) - 1.0).abs() < 1e-9 && (p[1] - 5.0).abs() < 1e-9, "{p:?}");
        }
        assert!(quarter.last().unwrap()[2] > 0.999);
    }
}
