//! Reads building models (IFC files) and draws them. It has no screens of its own.

mod ifc;
mod render;
mod shapes;
mod step;

pub use render::{Camera, Picture, render};

/// A point or direction, in metres. Z is up.
pub type Point = [f64; 3];

/// One thing in the building, such as a wall or a door.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// Never changes, even when the architect sends a new version of the file.
    pub id: String,
    pub name: String,
    /// "Wall", "Slab" and so on.
    pub kind: String,
    /// The floor of the building it is on, if known.
    pub storey: String,
    pub colour: [u8; 3],
    /// Where its triangles are in `Model::triangles`.
    pub triangles: std::ops::Range<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub parts: Vec<Part>,
    /// Corners are measured from the middle of the building, to stay exact when it is
    /// placed far from the origin.
    pub triangles: Vec<[[f32; 3]; 3]>,
    /// Shapes of a kind this cannot draw yet.
    pub skipped: usize,
}

impl Model {
    /// Reads the contents of an IFC file.
    pub fn read(bytes: &[u8]) -> Result<Model, String> {
        ifc::read(bytes)
    }

    /// Half the size of the box around everything.
    pub fn radius(&self) -> f32 {
        let far = |p: &[f32; 3]| p.iter().map(|v| v * v).sum::<f32>();
        self.triangles.iter().flatten().map(far).fold(0.0, f32::max).sqrt().max(0.5)
    }
}
