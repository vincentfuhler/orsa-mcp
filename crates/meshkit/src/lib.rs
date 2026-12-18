//! Minimaler Dreiecksnetz-Baukasten: STL lesen/schreiben, Primitive, Transformationen,
//! vertikaler Ray-Index. Bewusst unabhängig von mslicer (Lizenz-Trennung, siehe ARCHITECTURE.md).

pub mod lang;
pub mod primitives;
pub mod rays;
pub mod stl;

pub use lang::Lang;

use nalgebra::{Rotation3, Vector3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub type V3 = Vector3<f32>;

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub vertices: Vec<V3>,
    pub faces: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    pub fn size(&self) -> [f32; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }
    pub fn center(&self) -> [f32; 3] {
        [
            (self.max[0] + self.min[0]) * 0.5,
            (self.max[1] + self.min[1]) * 0.5,
            (self.max[2] + self.min[2]) * 0.5,
        ]
    }
}

/// Rotation als Euler-Winkel in Grad (roll=X, pitch=Y, yaw=Z), R = Rz·Ry·Rx.
/// Identisch zur Konvention von mslicer (`Matrix4::from_euler_angles`) und `slicer --rotation`.
pub fn rotation_from_deg(rot_deg: [f32; 3]) -> Rotation3<f32> {
    Rotation3::from_euler_angles(
        rot_deg[0].to_radians(),
        rot_deg[1].to_radians(),
        rot_deg[2].to_radians(),
    )
}

pub fn rotation_to_deg(r: &Rotation3<f32>) -> [f32; 3] {
    let (x, y, z) = r.euler_angles();
    let c = |a: f32| {
        let d = a.to_degrees();
        // Rauschen glätten, damit Ausgaben lesbar bleiben
        let r = (d * 100.0).round() / 100.0;
        if r == -0.0 { 0.0 } else { r }
    };
    [c(x), c(y), c(z)]
}

impl Mesh {
    pub fn new(vertices: Vec<V3>, faces: Vec<[u32; 3]>) -> Self {
        Self { vertices, faces }
    }

    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    pub fn tri(&self, i: usize) -> [V3; 3] {
        let f = self.faces[i];
        [
            self.vertices[f[0] as usize],
            self.vertices[f[1] as usize],
            self.vertices[f[2] as usize],
        ]
    }

    /// Nicht normierte Normale (Länge = 2·Fläche).
    pub fn raw_normal(&self, i: usize) -> V3 {
        let [a, b, c] = self.tri(i);
        (b - a).cross(&(c - a))
    }

    pub fn normal(&self, i: usize) -> V3 {
        let n = self.raw_normal(i);
        let l = n.norm();
        if l > 0.0 { n / l } else { V3::zeros() }
    }

    pub fn face_area(&self, i: usize) -> f32 {
        self.raw_normal(i).norm() * 0.5
    }

    pub fn surface_area(&self) -> f32 {
        (0..self.faces.len()).map(|i| self.face_area(i)).sum()
    }

    /// Volumen über Divergenzsatz (positiv bei nach außen orientierten Normalen).
    pub fn volume(&self) -> f32 {
        let mut v = 0.0f64;
        for i in 0..self.faces.len() {
            let [a, b, c] = self.tri(i);
            v += a.cast::<f64>().dot(&b.cast::<f64>().cross(&c.cast::<f64>())) / 6.0;
        }
        v as f32
    }

    pub fn bounds(&self) -> Aabb {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for v in &self.vertices {
            for k in 0..3 {
                min[k] = min[k].min(v[k]);
                max[k] = max[k].max(v[k]);
            }
        }
        Aabb { min, max }
    }

    pub fn transform_mut(&mut self, f: impl Fn(V3) -> V3) {
        for v in &mut self.vertices {
            *v = f(*v);
        }
    }

    pub fn translate(&mut self, t: V3) {
        self.transform_mut(|v| v + t);
    }

    pub fn scale(&mut self, s: f32) {
        self.transform_mut(|v| v * s);
    }

    pub fn rotate(&mut self, r: &Rotation3<f32>) {
        self.transform_mut(|v| r * v);
    }

    /// Rotiert, setzt auf z=0 und zentriert XY auf den Ursprung.
    /// Liefert den angewandten Versatz (nach der Rotation) zurück.
    pub fn oriented(&self, rot_deg: [f32; 3]) -> (Mesh, V3) {
        let mut m = self.clone();
        m.rotate(&rotation_from_deg(rot_deg));
        let b = m.bounds();
        let off = V3::new(
            -(b.min[0] + b.max[0]) * 0.5,
            -(b.min[1] + b.max[1]) * 0.5,
            -b.min[2],
        );
        m.translate(off);
        (m, off)
    }

    pub fn append(&mut self, other: &Mesh) {
        let base = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&other.vertices);
        self.faces
            .extend(other.faces.iter().map(|f| [f[0] + base, f[1] + base, f[2] + base]));
    }

    pub fn flipped(mut self) -> Self {
        for f in &mut self.faces {
            f.swap(1, 2);
        }
        self
    }

    /// Kanten-Topologie: (Randkanten, nicht-mannigfaltige Kanten).
    pub fn edge_report(&self) -> EdgeReport {
        let mut map: HashMap<(u32, u32), (u32, i32)> = HashMap::new();
        for f in &self.faces {
            for k in 0..3 {
                let (a, b) = (f[k], f[(k + 1) % 3]);
                let key = (a.min(b), a.max(b));
                let e = map.entry(key).or_insert((0, 0));
                e.0 += 1;
                e.1 += if a < b { 1 } else { -1 };
            }
        }
        let mut r = EdgeReport::default();
        for (_, (n, dir)) in map {
            match n {
                1 => r.boundary_edges += 1,
                2 if dir != 0 => r.inconsistent_edges += 1,
                2 => {}
                _ => r.non_manifold_edges += 1,
            }
        }
        r.watertight = r.boundary_edges == 0 && r.non_manifold_edges == 0;
        r
    }

    /// Verschmilzt identische Vertices (z. B. nach STL-Import).
    pub fn weld(&mut self) {
        self.weld_map();
    }

    /// Wie [`Self::weld`]; liefert je ursprünglichem Dreieck seinen neuen Index (`None`:
    /// entartet und entfernt).
    pub fn weld_map(&mut self) -> Vec<Option<u32>> {
        let mut map: HashMap<[u32; 3], u32> = HashMap::new();
        let mut verts = Vec::new();
        let mut remap = Vec::with_capacity(self.vertices.len());
        for v in &self.vertices {
            let key = [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
            let id = *map.entry(key).or_insert_with(|| {
                verts.push(*v);
                (verts.len() - 1) as u32
            });
            remap.push(id);
        }
        self.vertices = verts;
        let mut faces = Vec::with_capacity(self.faces.len());
        let face_map = self
            .faces
            .iter()
            .map(|f| {
                let f = [remap[f[0] as usize], remap[f[1] as usize], remap[f[2] as usize]];
                (f[0] != f[1] && f[1] != f[2] && f[0] != f[2]).then(|| {
                    faces.push(f);
                    (faces.len() - 1) as u32
                })
            })
            .collect();
        self.faces = faces;
        face_map
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct EdgeReport {
    pub watertight: bool,
    pub boundary_edges: u32,
    pub non_manifold_edges: u32,
    /// Kanten, deren beide Dreiecke gleich orientiert sind (gekippte Normalen).
    pub inconsistent_edges: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_volume_and_topology() {
        let m = primitives::cuboid(V3::zeros(), V3::new(10.0, 20.0, 30.0));
        assert!((m.volume() - 6000.0).abs() < 1e-2);
        let e = m.edge_report();
        assert!(e.watertight && e.inconsistent_edges == 0, "{e:?}");
    }

    #[test]
    fn euler_roundtrip() {
        let r = [30.0, -20.0, 75.0];
        let back = rotation_to_deg(&rotation_from_deg(r));
        for k in 0..3 {
            assert!((r[k] - back[k]).abs() < 0.05);
        }
    }
}
