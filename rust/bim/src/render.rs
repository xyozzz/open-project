//! Draws a model into a picture, without needing a graphics card.

use crate::Model;

/// Looks at a point from a distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub target: [f32; 3],
    /// Angles in radians: around the building, and up from the ground.
    pub around: f32,
    pub up: f32,
    pub distance: f32,
}

pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue.
    pub pixels: Vec<[u8; 3]>,
    /// Which part is seen at each pixel, or `u32::MAX`.
    pub parts: Vec<u32>,
}

impl Picture {
    pub fn part_at(&self, x: usize, y: usize) -> Option<usize> {
        let part = *self.parts.get(y * self.width + x).filter(|_| x < self.width)?;
        (part != u32::MAX).then_some(part as usize)
    }
}

type V = [f32; 3];
/// How big things look: more is like a longer lens.
pub const ZOOM: f32 = 1.1;
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Camera {
    /// Sees all of a model from the front corner.
    pub fn around(model: &Model) -> Camera {
        let mut camera = Camera { target: [0.0; 3], around: -0.9, up: 0.45, distance: 0.0 };
        let [right, up, forward] = camera.directions();
        // How far back each corner needs the camera to be, to be inside the picture.
        let needed = |p: &V| dot(*p, right).abs().max(dot(*p, up).abs()) * 2.0 * ZOOM - dot(*p, forward);
        let furthest = model.triangles.iter().flatten().map(needed).fold(0.0, f32::max);
        camera.distance = (furthest * 1.05).max(0.1);
        camera
    }

    /// Right, up and towards the building, as seen by the camera.
    pub fn directions(&self) -> [V; 3] {
        let (s, c) = self.around.sin_cos();
        let (us, uc) = self.up.sin_cos();
        let forward = [-c * uc, -s * uc, -us];
        let right = [-s, c, 0.0];
        [right, cross(right, forward), forward]
    }
}

/// `colour` gives each part's colour, or `None` to leave it out.
pub fn render(
    model: &Model,
    camera: &Camera,
    width: usize,
    height: usize,
    background: [u8; 3],
    colour: impl Fn(usize) -> Option<[u8; 3]>,
) -> Picture {
    let count = width * height;
    let mut picture = Picture { width, height, pixels: vec![background; count], parts: vec![u32::MAX; count] };
    let mut nearness = vec![0.0_f32; count]; // 1 / distance, so nothing drawn is 0
    let [right, up, forward] = camera.directions();
    let eye: V = std::array::from_fn(|i| camera.target[i] - forward[i] * camera.distance);
    let zoom = height.min(width) as f32 * ZOOM;
    let near = (camera.distance * 0.01).max(0.01);
    let light = {
        // Over the viewer's left shoulder, so that every side that is seen has some light.
        let l: V = std::array::from_fn(|i| -forward[i] - right[i] * 0.45 + up[i] * 0.7);
        l.map(|v| v / dot(l, l).sqrt())
    };

    for (number, part) in model.parts.iter().enumerate() {
        let Some(base) = colour(number) else { continue };
        for t in model.triangles.get(part.triangles.clone()).unwrap_or_default() {
            let normal = cross(sub(t[1], t[0]), sub(t[2], t[0]));
            let size = dot(normal, normal).sqrt();
            if size <= 0.0 || !size.is_finite() {
                continue;
            }
            let shade = 0.45 + 0.55 * (dot(normal, light) / size).abs();
            let shaded = base.map(|c| (c as f32 * shade) as u8);
            let seen = t.map(|p| {
                let d = sub(p, eye);
                [dot(d, right), dot(d, up), dot(d, forward)]
            });
            // Cut off what is behind the viewer: up to four corners are left.
            let mut corners = [[0.0; 3]; 4];
            let mut used = 0;
            for i in 0..3 {
                let (a, b) = (seen[i], seen[(i + 1) % 3]);
                if a[2] >= near {
                    corners[used] = a;
                    used += 1;
                }
                if (a[2] >= near) != (b[2] >= near) {
                    let part = (near - a[2]) / (b[2] - a[2]);
                    corners[used] = std::array::from_fn(|k| a[k] + (b[k] - a[k]) * part);
                    corners[used][2] = near;
                    used += 1;
                }
            }
            let flat = |c: V| {
                let close = 1.0 / c[2];
                [width as f32 / 2.0 + c[0] * close * zoom, height as f32 / 2.0 - c[1] * close * zoom, close]
            };
            for i in 2..used {
                let t = [flat(corners[0]), flat(corners[i - 1]), flat(corners[i])];
                fill(&mut picture, &mut nearness, t, number as u32, shaded);
            }
        }
    }
    outline(&mut picture, &nearness);
    picture
}

fn fill(picture: &mut Picture, nearness: &mut [f32], t: [V; 3], part: u32, colour: [u8; 3]) {
    let [a, b, c] = t;
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area == 0.0 || !area.is_finite() {
        return;
    }
    let least = |i: usize| a[i].min(b[i]).min(c[i]).floor().max(0.0) as usize;
    let most = |i: usize, end: usize| (a[i].max(b[i]).max(c[i]).ceil().max(0.0) as usize).min(end);
    let (left, right) = (least(0), most(0, picture.width));
    for y in least(1)..most(1, picture.height) {
        let py = y as f32 + 0.5;
        // Each edge gives the part of the line that is on its inner side.
        let (mut from, mut to) = (left as f32, right as f32);
        for (p, q) in [(a, b), (b, c), (c, a)] {
            let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
            let (slope, start) = (-dy / area, (dx * (py - p[1]) + dy * p[0]) / area);
            if slope > 0.0 {
                from = from.max(-start / slope - 0.5);
            } else if slope < 0.0 {
                to = to.min(-start / slope + 0.5);
            } else if start < 0.0 {
                to = -1.0;
            }
        }
        let (from, to) = (from.ceil().max(left as f32) as usize, (to.max(0.0).ceil() as usize).min(right));
        if from >= to {
            continue;
        }
        let share = |x: f32| {
            let v = ((x - a[0]) * (c[1] - a[1]) - (py - a[1]) * (c[0] - a[0])) / area;
            let w = ((b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (x - a[0])) / area;
            a[2] + (b[2] - a[2]) * v + (c[2] - a[2]) * w
        };
        let (first, step) = (share(from as f32 + 0.5), share(from as f32 + 1.5) - share(from as f32 + 0.5));
        let row = y * picture.width;
        for x in from..to {
            let close = first + step * (x - from) as f32;
            let i = row + x;
            if close > nearness[i] {
                nearness[i] = close;
                picture.pixels[i] = colour;
                picture.parts[i] = part;
            }
        }
    }
}

/// Thin dark lines where one part ends and another begins.
fn outline(picture: &mut Picture, nearness: &[f32]) {
    let w = picture.width;
    for y in 0..picture.height.saturating_sub(1) {
        for x in 0..w.saturating_sub(1) {
            let i = y * w + x;
            for j in [i + 1, i + w] {
                if picture.parts[i] != picture.parts[j] {
                    // On the nearer of the two, so that the line belongs to what is in front.
                    let k = if nearness[i] >= nearness[j] { i } else { j };
                    if nearness[k] > 0.0 {
                        picture.pixels[k] = picture.pixels[k].map(|c| (c as f32 * 0.55) as u8);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Part;

    fn part(triangles: std::ops::Range<usize>) -> Part {
        let text = String::new;
        Part { id: text(), name: text(), kind: text(), storey: text(), colour: [200; 3], triangles }
    }

    #[test]
    fn the_nearer_part_is_seen_and_hidden_ones_are_not() {
        // Two walls, one behind the other, looked at along Y.
        let wall = |y: f32, s: f32| [
            [[-s, y, -s], [s, y, -s], [s, y, s]],
            [[-s, y, -s], [s, y, s], [-s, y, s]],
        ];
        let triangles = [wall(-2.0, 1.0), wall(2.0, 3.0)].concat();
        let model = Model { parts: vec![part(0..2), part(2..4)], triangles, skipped: 0 };
        let camera = Camera { target: [0.0; 3], around: -std::f32::consts::FRAC_PI_2, up: 0.0, distance: 10.0 };
        let all = render(&model, &camera, 200, 200, [255; 3], |_| Some([200; 3]));
        assert_eq!(all.part_at(100, 100), Some(0));
        assert_eq!(all.part_at(100, 60), Some(1));
        assert_eq!(all.part_at(2, 2), None);
        assert_eq!(all.part_at(500, 2), None);
        // There are no gaps where the triangles meet.
        assert!((85..115).all(|x| (85..115).all(|y| all.part_at(x, y) == Some(0))));
        let one = render(&model, &camera, 200, 200, [255; 3], |p| (p == 1).then_some([200; 3]));
        assert_eq!(one.part_at(100, 100), Some(1));

        // From inside, part of everything is behind the viewer.
        for distance in [0.5, 2.0, 2.001] {
            render(&model, &Camera { distance, ..camera }, 50, 50, [0; 3], |_| Some([9; 3]));
        }
        render(&model, &camera, 0, 0, [0; 3], |_| Some([9; 3]));
    }
}
