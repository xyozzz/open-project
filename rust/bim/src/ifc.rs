//! Finds the parts of a building in an IFC file and works out their shapes.

use std::collections::{HashMap, HashSet};

use crate::shapes::{Flat, Outline, Place, Triangle, arc, arc_through, extrude, face, sub, tidy, tube};
use crate::step::{Entity, File, Value, read as read_step};
use crate::{Model, Part, Point};

/// Things point at things that point at things: more than this is a loop.
const DEEPEST: usize = 60;
/// Stops a damaged or enormous file from filling the memory.
const MOST_TRIANGLES: usize = 8_000_000;

struct Reader<'a> {
    file: &'a File,
    /// Turns the file's angles into radians.
    angle: f64,
    colours: HashMap<u32, [u8; 3]>,
    /// Shapes used many times, such as one window for the whole street.
    known: HashMap<u32, Shape>,
    skipped: usize,
}

fn list(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::List(l)) => l,
        _ => &[],
    }
}
fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => Some(*n),
        Value::Typed(_, inside) => number(inside.first()),
        _ => None,
    }
}
fn reference(v: Option<&Value>) -> Option<u32> {
    if let Some(Value::Ref(id)) = v { Some(*id) } else { None }
}
fn text(v: Option<&Value>) -> Option<&str> {
    if let Some(Value::Text(t)) = v { Some(t) } else { None }
}
fn word(v: Option<&Value>) -> &str {
    if let Some(Value::Word(w)) = v { w } else { "" }
}
fn refs(v: Option<&Value>) -> impl Iterator<Item = u32> {
    list(v).iter().filter_map(|v| reference(Some(v)))
}

type Shape = Vec<(Triangle, Option<[u8; 3]>)>;

impl<'a> Reader<'a> {
    fn get(&self, id: Option<u32>) -> Option<&'a Entity> {
        self.file.get(&id?)
    }
    fn at(&self, e: &Entity, place: usize) -> Option<&'a Entity> {
        self.get(reference(e.values.get(place)))
    }

    fn point(&self, e: Option<&Entity>) -> Option<Point> {
        let values = list(e?.values.first());
        let n = |i: usize| number(values.get(i)).unwrap_or(0.0);
        (!values.is_empty()).then(|| [n(0), n(1), n(2)])
    }

    fn place(&self, e: Option<&Entity>) -> Option<Place> {
        let e = e?;
        let at = self.point(self.at(e, 0)).unwrap_or([0.0; 3]);
        let direction = |i: usize| self.point(self.at(e, i));
        if e.kind == "IFCAXIS2PLACEMENT2D" {
            return Place::new(at, [0.0, 0.0, 1.0], direction(1).unwrap_or([1.0, 0.0, 0.0]));
        }
        Place::new(at, direction(1).unwrap_or([0.0, 0.0, 1.0]), direction(2).unwrap_or([1.0, 0.0, 0.0]))
    }

    /// Where a part is: placed in its floor, which is placed in the building, and so on.
    fn whole_place(&self, id: Option<u32>, depth: usize) -> Place {
        let Some(e) = self.get(id).filter(|e| e.kind == "IFCLOCALPLACEMENT" && depth < DEEPEST) else {
            return Place::HERE;
        };
        let own = self.place(self.at(e, 1)).unwrap_or(Place::HERE);
        self.whole_place(reference(e.values.first()), depth + 1).after(&own)
    }

    /// Moves, turns and resizes a shape that is used in several places.
    fn operator(&self, e: Option<&Entity>) -> Option<Place> {
        let e = e?;
        let direction = |i: usize, usual: Point| self.point(self.at(e, i)).unwrap_or(usual);
        let at = self.point(self.at(e, 2)).unwrap_or([0.0; 3]);
        let scale = number(e.values.get(3)).unwrap_or(1.0);
        let (y_scale, z_scale) =
            (number(e.values.get(5)).unwrap_or(scale), number(e.values.get(6)).unwrap_or(scale));
        let x = direction(0, [1.0, 0.0, 0.0]);
        let z = direction(4, [0.0, 0.0, 1.0]);
        let mut p = Place::new(at, z, x)?;
        // The second direction may be the other way round, which makes a mirror image.
        if crate::shapes::dot(direction(1, p.y), p.y) < 0.0 {
            p.y = p.y.map(|v| -v);
        }
        p.x = p.x.map(|v| v * scale);
        p.y = p.y.map(|v| v * y_scale);
        p.z = p.z.map(|v| v * z_scale);
        Some(p)
    }

    /// A curve drawn on a flat surface.
    fn curve(&self, id: Option<u32>, depth: usize) -> Option<Vec<Flat>> {
        Some(self.path(id, depth)?.into_iter().map(|p| [p[0], p[1]]).collect())
    }

    /// Points along a curve.
    fn path(&self, id: Option<u32>, depth: usize) -> Option<Vec<Point>> {
        let e = self.get(id).filter(|_| depth < DEEPEST)?;
        match e.kind.as_str() {
            "IFCPOLYLINE" => {
                refs(e.values.first()).map(|p| self.point(self.get(Some(p)))).collect()
            }
            "IFCINDEXEDPOLYCURVE" => {
                let points = self.point_list(self.at(e, 0));
                let segments = list(e.values.get(1));
                if segments.is_empty() {
                    return Some(points);
                }
                let mut out: Vec<Point> = vec![];
                for s in segments {
                    let Value::Typed(kind, inside) = s else { continue };
                    let places = list(inside.first()).iter().filter_map(|v| number(Some(v)));
                    let ring: Vec<Point> =
                        places.filter_map(|n| points.get((n as usize).checked_sub(1)?).copied()).collect();
                    if out.is_empty() {
                        out.extend(ring.first());
                    }
                    match (kind.as_str(), &ring[..]) {
                        ("IFCARCINDEX", [a, b, c]) => out.extend(arc_through(*a, *b, *c)),
                        _ => out.extend(ring.iter().skip(1)),
                    }
                }
                Some(out)
            }
            "IFCCOMPOSITECURVE" => {
                let mut out: Vec<Point> = vec![];
                for s in refs(e.values.first()) {
                    let segment = self.get(Some(s))?;
                    let mut part = self.path(reference(segment.values.get(2)), depth + 1)?;
                    if word(segment.values.get(1)) == "F" {
                        part.reverse();
                    }
                    out.extend(part);
                }
                Some(out)
            }
            "IFCCIRCLE" => {
                let (p, r) = (self.place(self.at(e, 0))?, number(e.values.get(1))?);
                let ring = arc([0.0; 2], r, 0.0, std::f64::consts::TAU);
                Some(ring.into_iter().map(|q| p.put([q[0], q[1], 0.0])).collect())
            }
            "IFCTRIMMEDCURVE" => {
                let basis = self.at(e, 0)?;
                let point = |i: usize| refs(e.values.get(i)).find_map(|r| self.point(self.get(Some(r))));
                if basis.kind != "IFCCIRCLE" {
                    // A straight line, cut at two points or at two lengths along it.
                    let end = |i: usize| {
                        point(i).or_else(|| {
                            let along = list(e.values.get(i)).iter().find_map(|v| number(Some(v)))?;
                            let (at, way) = (self.point(self.at(basis, 0))?, self.at(basis, 1)?);
                            let size = number(way.values.get(1))? * along;
                            let way = crate::shapes::unit(self.point(self.at(way, 0))?)?;
                            Some(std::array::from_fn(|i| at[i] + way[i] * size))
                        })
                    };
                    return Some(vec![end(1)?, end(2)?]);
                }
                let (p, r) = (self.place(self.at(basis, 0))?, number(basis.values.get(1))?);
                let angle = |i: usize| {
                    if let Some(q) = point(i) {
                        let d = sub(q, p.at);
                        return Some(crate::shapes::dot(d, p.y).atan2(crate::shapes::dot(d, p.x)));
                    }
                    list(e.values.get(i)).iter().find_map(|v| number(Some(v))).map(|n| n * self.angle)
                };
                let (from, mut to) = (angle(1)?, angle(2)?);
                let turn = std::f64::consts::TAU;
                to = from + if word(e.values.get(3)) == "F" {
                    -(from - to).rem_euclid(turn)
                } else {
                    (to - from).rem_euclid(turn)
                };
                let mut ring = vec![[r * from.cos(), r * from.sin()]];
                ring.extend(arc([0.0; 2], r, from, to));
                Some(ring.into_iter().map(|q| p.put([q[0], q[1], 0.0])).collect())
            }
            _ => None,
        }
    }

    /// The outline that a beam, wall or slab is pulled out of.
    fn profile(&self, e: &Entity, depth: usize) -> Option<Outline> {
        let size = |i: usize| number(e.values.get(i)).filter(|n| *n > 0.0);
        let block = |x: f64, y: f64| vec![[-x / 2.0, -y / 2.0], [x / 2.0, -y / 2.0], [x / 2.0, y / 2.0], [-x / 2.0, y / 2.0]];
        let round = |r: f64| arc([0.0; 2], r, 0.0, std::f64::consts::TAU);
        let solid = |edge: Vec<Flat>| Outline { edge, holes: vec![] };
        let outline = match e.kind.as_str() {
            "IFCARBITRARYCLOSEDPROFILEDEF" => {
                return Some(solid(self.curve(reference(e.values.get(2)), 0)?));
            }
            "IFCARBITRARYPROFILEDEFWITHVOIDS" => {
                let holes = refs(e.values.get(3)).filter_map(|c| self.curve(Some(c), 0)).collect();
                return Some(Outline { edge: self.curve(reference(e.values.get(2)), 0)?, holes });
            }
            "IFCDERIVEDPROFILEDEF" if depth < DEEPEST => {
                let mut o = self.profile(self.at(e, 2)?, depth + 1)?;
                let op = self.at(e, 3)?;
                let at = self.point(self.at(op, 2)).unwrap_or([0.0; 3]);
                let x = self.point(self.at(op, 0)).unwrap_or([1.0, 0.0, 0.0]);
                let p = Place::new(at, [0.0, 0.0, 1.0], x)?;
                let scale = number(op.values.get(3)).unwrap_or(1.0);
                for q in o.edge.iter_mut().chain(o.holes.iter_mut().flatten()) {
                    let moved = p.put([q[0] * scale, q[1] * scale, 0.0]);
                    *q = [moved[0], moved[1]];
                }
                return Some(o);
            }
            "IFCRECTANGLEPROFILEDEF" | "IFCROUNDEDRECTANGLEPROFILEDEF" => solid(block(size(3)?, size(4)?)),
            "IFCRECTANGLEHOLLOWPROFILEDEF" => {
                let (x, y, t) = (size(3)?, size(4)?, size(5)?);
                Outline { edge: block(x, y), holes: vec![block((x - 2.0 * t).max(0.0), (y - 2.0 * t).max(0.0))] }
            }
            "IFCCIRCLEPROFILEDEF" => solid(round(size(3)?)),
            "IFCCIRCLEHOLLOWPROFILEDEF" => {
                Outline { edge: round(size(3)?), holes: vec![round((size(3)? - size(4)?).max(0.0))] }
            }
            "IFCELLIPSEPROFILEDEF" => {
                let (a, b) = (size(3)?, size(4)?);
                solid(round(1.0).into_iter().map(|p| [p[0] * a, p[1] * b]).collect())
            }
            "IFCISHAPEPROFILEDEF" => {
                let (w, h, web, flange) = (size(3)? / 2.0, size(4)? / 2.0, size(5)? / 2.0, size(6)?);
                let i = h - flange;
                solid(vec![
                    [-w, -h], [w, -h], [w, -i], [web, -i], [web, i], [w, i], [w, h], [-w, h], [-w, i],
                    [-web, i], [-web, -i], [-w, -i],
                ])
            }
            "IFCLSHAPEPROFILEDEF" => {
                let h = size(3)?;
                let (w, h, t) = (size(4).unwrap_or(h) / 2.0, h / 2.0, size(5)?);
                solid(vec![[-w, -h], [w, -h], [w, -h + t], [-w + t, -h + t], [-w + t, h], [-w, h]])
            }
            "IFCUSHAPEPROFILEDEF" => {
                let (h, w, web, flange) = (size(3)? / 2.0, size(4)? / 2.0, size(5)?, size(6)?);
                solid(vec![
                    [-w, -h], [w, -h], [w, -h + flange], [-w + web, -h + flange], [-w + web, h - flange],
                    [w, h - flange], [w, h], [-w, h],
                ])
            }
            "IFCTSHAPEPROFILEDEF" => {
                let (h, w, web, flange) = (size(3)? / 2.0, size(4)? / 2.0, size(5)? / 2.0, size(6)?);
                solid(vec![
                    [-web, -h], [web, -h], [web, h - flange], [w, h - flange], [w, h], [-w, h],
                    [-w, h - flange], [-web, h - flange],
                ])
            }
            _ => return None,
        };
        // These are drawn around their middle, then moved.
        let p = self.place(self.at(e, 2)).unwrap_or(Place::HERE);
        let put = |q: Flat| {
            let q = p.put([q[0], q[1], 0.0]);
            [q[0], q[1]]
        };
        let ring = |r: Vec<Flat>| r.into_iter().map(put).collect::<Vec<_>>();
        Some(Outline { edge: ring(outline.edge), holes: outline.holes.into_iter().map(ring).collect() })
    }

    /// The corners of a loop around a face.
    fn ring(&self, id: u32) -> Vec<Point> {
        let Some(e) = self.get(Some(id)) else { return vec![] };
        match e.kind.as_str() {
            "IFCPOLYLOOP" => refs(e.values.first()).filter_map(|p| self.point(self.get(Some(p)))).collect(),
            // Curved edges are drawn straight, which is close enough for a plan.
            "IFCEDGELOOP" => refs(e.values.first())
                .filter_map(|edge| {
                    let oriented = self.get(Some(edge))?;
                    let edge = self.at(oriented, 2)?;
                    let vertex = if word(oriented.values.get(3)) == "F" { 1 } else { 0 };
                    self.point(self.at(self.at(edge, vertex)?, 0))
                })
                .collect(),
            _ => vec![],
        }
    }

    fn faces(&self, shell: Option<&Entity>) -> Vec<Triangle> {
        let mut out = vec![];
        for f in shell.into_iter().flat_map(|s| refs(s.values.first())) {
            let Some(f) = self.get(Some(f)) else { continue };
            let (mut edge, mut holes) = (vec![], vec![]);
            for b in refs(f.values.first()) {
                let Some(bound) = self.get(Some(b)) else { continue };
                let ring = reference(bound.values.first()).map(|r| self.ring(r)).unwrap_or_default();
                if bound.kind == "IFCFACEOUTERBOUND" || edge.is_empty() {
                    let before = std::mem::replace(&mut edge, ring);
                    if !before.is_empty() {
                        holes.push(before);
                    }
                } else {
                    holes.push(ring);
                }
            }
            out.extend(face(&edge, &holes));
        }
        out
    }

    fn point_list(&self, e: Option<&Entity>) -> Vec<Point> {
        let points = list(e.and_then(|e| e.values.first()));
        let n = |p: &Value, i: usize| number(list(Some(p)).get(i)).unwrap_or(0.0);
        points.iter().map(|p| [n(p, 0), n(p, 1), n(p, 2)]).collect()
    }

    /// The triangles of one item, before the part is put in its place.
    fn item(&mut self, id: u32, depth: usize) -> Shape {
        let Some(e) = self.get(Some(id)).filter(|_| depth < DEEPEST) else { return vec![] };
        let colour = self.colours.get(&id).copied();
        let plain = |t: Vec<Triangle>| t.into_iter().map(|t| (t, colour)).collect::<Shape>();
        let corner = |points: &[Point], v: &Value| {
            points.get((number(Some(v))? as usize).checked_sub(1)?).copied()
        };
        match e.kind.as_str() {
            "IFCEXTRUDEDAREASOLID" | "IFCEXTRUDEDAREASOLIDTAPERED" => {
                let made = (|| {
                    let outline = self.profile(self.at(e, 0)?, 0)?;
                    let place = self.place(self.at(e, 1)).unwrap_or(Place::HERE);
                    let way = self.point(self.at(e, 2))?;
                    let length = number(e.values.get(3))?;
                    let way = crate::shapes::unit(way)?.map(|v| v * length);
                    let put = |t: Triangle| t.map(|p| place.put(p));
                    Some(extrude(&outline, way).into_iter().map(put).collect())
                })();
                self.skipped += made.is_none() as usize;
                plain(made.unwrap_or_default())
            }
            "IFCSWEPTDISKSOLID" | "IFCSWEPTDISKSOLIDPOLYGONAL" => {
                let path = self.path(reference(e.values.first()), 0);
                let made = path.zip(number(e.values.get(1))).map(|(path, radius)| tube(path, radius));
                self.skipped += made.as_ref().is_none_or(Vec::is_empty) as usize;
                plain(made.unwrap_or_default())
            }
            "IFCREVOLVEDAREASOLID" => {
                let made = (|| {
                    let outline = self.profile(self.at(e, 0)?, 0)?;
                    let place = self.place(self.at(e, 1)).unwrap_or(Place::HERE);
                    let axis = self.at(e, 2)?;
                    let at = self.point(self.at(axis, 0))?;
                    let way = crate::shapes::unit(self.point(self.at(axis, 1))?)?;
                    let angle = number(e.values.get(3))? * self.angle;
                    let steps = (angle.abs() / 0.35).ceil().clamp(1.0, 72.0) as usize;
                    let ring = tidy(outline.edge);
                    let turned = |p: Flat, step: usize| {
                        let a = angle * step as f64 / steps as f64;
                        let d = sub([p[0], p[1], 0.0], at);
                        let (c, along) = (crate::shapes::cross(way, d), crate::shapes::dot(way, d));
                        let q: Point = std::array::from_fn(|i| {
                            at[i] + d[i] * a.cos() + c[i] * a.sin() + way[i] * along * (1.0 - a.cos())
                        });
                        place.put(q)
                    };
                    let mut out = vec![];
                    for s in 0..steps {
                        for i in 0..ring.len() {
                            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
                            out.push([turned(a, s), turned(b, s), turned(b, s + 1)]);
                            out.push([turned(a, s), turned(b, s + 1), turned(a, s + 1)]);
                        }
                    }
                    for s in [0, steps] {
                        out.extend(face(&ring.iter().map(|p| turned(*p, s)).collect::<Vec<_>>(), &[]));
                    }
                    Some(out)
                })();
                self.skipped += made.is_none() as usize;
                plain(made.unwrap_or_default())
            }
            "IFCFACETEDBREP" | "IFCFACETEDBREPWITHVOIDS" | "IFCADVANCEDBREP" => plain(self.faces(self.at(e, 0))),
            "IFCSHELLBASEDSURFACEMODEL" | "IFCFACEBASEDSURFACEMODEL" => {
                plain(refs(e.values.first()).flat_map(|s| self.faces(self.get(Some(s)))).collect())
            }
            "IFCTRIANGULATEDFACESET" => {
                let points = self.point_list(self.at(e, 0));
                let ring = |t: &Value| {
                    let t = list(Some(t));
                    Some([corner(&points, t.first()?)?, corner(&points, t.get(1)?)?, corner(&points, t.get(2)?)?])
                };
                plain(list(e.values.get(3)).iter().filter_map(ring).collect())
            }
            "IFCPOLYGONALFACESET" => {
                let points = self.point_list(self.at(e, 0));
                let ring = |v: &Value| list(Some(v)).iter().filter_map(|n| corner(&points, n)).collect::<Vec<_>>();
                let faces = refs(e.values.get(2)).filter_map(|f| self.get(Some(f)));
                plain(
                    faces
                        .flat_map(|f| {
                            let edge = f.values.first().map(ring).unwrap_or_default();
                            let holes: Vec<Vec<Point>> = list(f.values.get(1)).iter().map(ring).collect();
                            face(&edge, &holes)
                        })
                        .collect(),
                )
            }
            // Only the solid itself; what is cut out of it stays in.
            "IFCBOOLEANCLIPPINGRESULT" | "IFCBOOLEANRESULT" => {
                let mut shape = reference(e.values.get(1)).map(|i| self.item(i, depth + 1)).unwrap_or_default();
                if word(e.values.first()) == "UNION" {
                    shape.extend(reference(e.values.get(2)).map(|i| self.item(i, depth + 1)).unwrap_or_default());
                }
                shape
            }
            "IFCCSGSOLID" => reference(e.values.first()).map(|i| self.item(i, depth + 1)).unwrap_or_default(),
            "IFCMAPPEDITEM" => {
                let Some(map) = reference(e.values.first()) else { return vec![] };
                if !self.known.contains_key(&map) {
                    let Some(source) = self.get(Some(map)) else { return vec![] };
                    let origin = self.place(self.at(source, 0)).unwrap_or(Place::HERE);
                    let inside = self.at(source, 1).map(|r| refs(r.values.get(3)).collect::<Vec<_>>());
                    let mut shape = vec![];
                    for i in inside.unwrap_or_default() {
                        shape.extend(self.item(i, depth + 1).into_iter().map(|(t, c)| (t.map(|p| origin.put(p)), c)));
                    }
                    self.known.insert(map, shape);
                }
                let place = self.operator(self.at(e, 1)).unwrap_or(Place::HERE);
                let shape = &self.known[&map];
                shape.iter().map(|(t, c)| (t.map(|p| place.put(p)), colour.or(*c))).collect()
            }
            _ => {
                self.skipped += 1;
                vec![]
            }
        }
    }

    fn colour_in(&self, id: u32, depth: usize) -> Option<[u8; 3]> {
        let e = self.get(Some(id)).filter(|_| depth < 8)?;
        if e.kind == "IFCCOLOURRGB" {
            let part = |i: usize| (number(e.values.get(i)).unwrap_or(0.5).clamp(0.0, 1.0) * 255.0) as u8;
            return Some([part(1), part(2), part(3)]);
        }
        let inside = e.values.iter().flat_map(|v| match v {
            Value::Ref(id) => vec![*id],
            Value::List(_) => refs(Some(v)).collect(),
            _ => vec![],
        });
        inside.into_iter().find_map(|id| self.colour_in(id, depth + 1))
    }

    /// How many metres one unit of the file is, and how many radians its angles are.
    fn units(&self) -> (f64, f64) {
        let (mut length, mut angle) = (1.0, 1.0);
        let assigned = self.file.values().filter(|e| e.kind == "IFCUNITASSIGNMENT");
        for id in assigned.flat_map(|e| refs(e.values.first())) {
            let Some(e) = self.get(Some(id)) else { continue };
            let size = match e.kind.as_str() {
                "IFCSIUNIT" => match word(e.values.get(2)) {
                    "MILLI" => 0.001,
                    "CENTI" => 0.01,
                    "DECI" => 0.1,
                    "KILO" => 1000.0,
                    _ => 1.0,
                },
                // Such as a foot, which is 0.3048 of a metre, or 304.8 of a millimetre.
                "IFCCONVERSIONBASEDUNIT" => {
                    let Some(measure) = self.at(e, 3) else { continue };
                    let milli = self.at(measure, 1).is_some_and(|u| word(u.values.get(2)) == "MILLI");
                    number(measure.values.first()).unwrap_or(1.0) * if milli { 0.001 } else { 1.0 }
                }
                _ => continue,
            };
            match word(e.values.get(1)) {
                "LENGTHUNIT" => length = size,
                "PLANEANGLEUNIT" => angle = size,
                _ => {}
            }
        }
        (length, angle)
    }
}

/// "IFCWALLSTANDARDCASE" becomes "Wall".
fn kind_name(kind: &str) -> String {
    let plain = kind.trim_start_matches("IFC").trim_end_matches("STANDARDCASE").trim_end_matches("ELEMENTEDCASE");
    let nice = match plain {
        "BUILDINGELEMENTPROXY" => "Other",
        "FURNISHINGELEMENT" => "Furniture",
        "CURTAINWALL" => "Curtain wall",
        "FLOWTERMINAL" => "Terminal",
        "FLOWSEGMENT" => "Pipe or duct",
        "FLOWFITTING" => "Fitting",
        "STAIRFLIGHT" => "Stairs",
        "REINFORCINGBAR" => "Reinforcement",
        _ => "",
    };
    if !nice.is_empty() {
        return nice.into();
    }
    let lower = plain.to_lowercase();
    let mut letters = lower.chars();
    letters.next().map(|c| c.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
}

fn usual_colour(kind: &str) -> [u8; 3] {
    match kind {
        "Wall" => [205, 180, 150],
        "Slab" | "Footing" | "Pile" => [170, 170, 170],
        "Roof" | "Covering" => [170, 95, 75],
        "Window" | "Curtain wall" | "Plate" => [140, 185, 215],
        "Door" => [140, 100, 70],
        "Beam" | "Column" | "Member" => [150, 155, 165],
        "Site" => [135, 165, 110],
        _ => [185, 185, 175],
    }
}

pub fn read(bytes: &[u8]) -> Result<Model, String> {
    let file = read_step(bytes)?;
    let mut r = Reader { file: &file, angle: 1.0, colours: HashMap::new(), known: HashMap::new(), skipped: 0 };
    let (metres, angle) = r.units();
    r.angle = angle;
    for e in file.values().filter(|e| e.kind == "IFCSTYLEDITEM") {
        let colour = refs(e.values.get(1)).find_map(|s| r.colour_in(s, 0));
        if let (Some(item), Some(colour)) = (reference(e.values.first()), colour) {
            r.colours.insert(item, colour);
        }
    }

    // Which floor each part is on. Parts of a part, such as a stair's steps, follow it.
    let mut inside: HashMap<u32, u32> = HashMap::new();
    for e in file.values() {
        let (whole, parts) = match e.kind.as_str() {
            "IFCRELCONTAINEDINSPATIALSTRUCTURE" => (e.values.get(5), e.values.get(4)),
            "IFCRELAGGREGATES" => (e.values.get(4), e.values.get(5)),
            _ => continue,
        };
        if let Some(whole) = reference(whole) {
            inside.extend(refs(parts).map(|p| (p, whole)));
        }
    }
    let storey = |mut id: u32| {
        for _ in 0..DEEPEST {
            id = *inside.get(&id)?;
            let e = file.get(&id)?;
            if e.kind == "IFCBUILDINGSTOREY" {
                return text(e.values.get(2)).map(str::to_owned);
            }
        }
        None
    };

    let mut ids: Vec<u32> = file.keys().copied().collect();
    ids.sort();
    let mut parts = vec![];
    let mut shapes: Vec<Triangle> = vec![];
    let mut used = HashSet::new();
    for id in ids {
        let e = &file[&id];
        if matches!(e.kind.as_str(), "IFCOPENINGELEMENT" | "IFCSPACE" | "IFCGRID" | "IFCANNOTATION" | "IFCVIRTUALELEMENT") {
            continue;
        }
        let Some(shape) = r.at(e, 6).filter(|s| s.kind == "IFCPRODUCTDEFINITIONSHAPE") else { continue };
        let views: Vec<&Entity> = refs(shape.values.get(2)).filter_map(|v| r.get(Some(v))).collect();
        let named = |names: &[&str]| views.iter().find(|v| names.contains(&text(v.values.get(1)).unwrap_or_default()));
        // Files also hold centre lines and simple boxes for the same part.
        let body = named(&["Body", "Facetation", "Tessellation", "Brep", "Surface"]);
        let body = body.or(views.iter().find(|v| !matches!(text(v.values.get(1)), Some("Axis" | "Box" | "FootPrint" | "Annotation"))));
        let Some(body) = body else { continue };
        let place = r.whole_place(reference(e.values.get(5)), 0);
        let items: Vec<u32> = refs(body.values.get(3)).collect();
        let (first, mut colour) = (shapes.len(), None);
        for item in items {
            for (t, c) in r.item(item, 0) {
                let t = t.map(|p| place.put(p).map(|v| v * metres));
                if t.iter().flatten().all(|v| v.is_finite() && v.abs() < 1e9) {
                    shapes.push(t);
                    colour = colour.or(c);
                }
            }
        }
        if shapes.len() > MOST_TRIANGLES {
            return Err("the model is too big".into());
        }
        if shapes.len() == first {
            continue;
        }
        let kind = kind_name(&e.kind);
        let mut own = text(e.values.first()).unwrap_or_default().to_owned();
        if own.is_empty() || !used.insert(own.clone()) {
            own = format!("#{id}");
        }
        let name = text(e.values.get(2)).filter(|n| !n.is_empty()).unwrap_or(&kind).to_owned();
        parts.push(Part {
            id: own,
            name,
            storey: storey(id).unwrap_or_default(),
            colour: colour.unwrap_or(usual_colour(&kind)),
            kind,
            triangles: first..shapes.len(),
        });
    }
    if parts.is_empty() {
        return Err("it has no shapes that can be drawn".into());
    }

    let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in shapes.iter().flatten() {
        for i in 0..3 {
            low[i] = low[i].min(p[i]);
            high[i] = high[i].max(p[i]);
        }
    }
    let middle: Point = std::array::from_fn(|i| (low[i] + high[i]) / 2.0);
    let triangles = shapes.iter().map(|t| t.map(|p| sub(p, middle).map(|v| v as f32))).collect();
    Ok(Model { parts, triangles, skipped: r.skipped })
}
