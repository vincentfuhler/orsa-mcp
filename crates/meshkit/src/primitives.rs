//! Geschlossene, nach außen orientierte Primitive (CCW von außen gesehen).

use crate::{Mesh, V3};
use nalgebra::Vector2;
use std::f32::consts::TAU;

pub fn cuboid(min: V3, max: V3) -> Mesh {
    let v = |x: f32, y: f32, z: f32| V3::new(x, y, z);
    let (a, b) = (min, max);
    let vertices = vec![
        v(a.x, a.y, a.z),
        v(b.x, a.y, a.z),
        v(b.x, b.y, a.z),
        v(a.x, b.y, a.z),
        v(a.x, a.y, b.z),
        v(b.x, a.y, b.z),
        v(b.x, b.y, b.z),
        v(a.x, b.y, b.z),
    ];
    let faces = vec![
        [0, 2, 1],
        [0, 3, 2], // unten (-z)
        [4, 5, 6],
        [4, 6, 7], // oben (+z)
        [0, 1, 5],
        [0, 5, 4], // -y
        [2, 3, 7],
        [2, 7, 6], // +y
        [1, 2, 6],
        [1, 6, 5], // +x
        [3, 0, 4],
        [3, 4, 7], // -x
    ];
    Mesh::new(vertices, faces)
}

fn basis(axis: V3) -> (V3, V3) {
    let w = axis.normalize();
    let helper = if w.z.abs() < 0.9 { V3::z() } else { V3::x() };
    let u = helper.cross(&w).normalize();
    let v = w.cross(&u);
    (u, v)
}

/// Kegelstumpf von `p0` (Radius `r0`) nach `p1` (Radius `r1`). Radius 0 erzeugt eine Spitze.
pub fn frustum(p0: V3, r0: f32, p1: V3, r1: f32, seg: u32) -> Mesh {
    let axis = p1 - p0;
    let (u, v) = basis(axis);
    let mut m = Mesh::default();
    let ring = |m: &mut Mesh, c: V3, r: f32| -> Vec<u32> {
        if r <= 0.0 {
            m.vertices.push(c);
            let i = (m.vertices.len() - 1) as u32;
            return vec![i; seg as usize];
        }
        (0..seg)
            .map(|i| {
                let t = i as f32 / seg as f32 * TAU;
                m.vertices.push(c + (u * t.cos() + v * t.sin()) * r);
                (m.vertices.len() - 1) as u32
            })
            .collect()
    };
    let a = ring(&mut m, p0, r0);
    let b = ring(&mut m, p1, r1);
    let n = seg as usize;
    for i in 0..n {
        let j = (i + 1) % n;
        if r0 > 0.0 {
            m.faces.push([a[i], a[j], b[j]]);
        }
        if r1 > 0.0 {
            m.faces.push([a[i], b[j], b[i]]);
        }
    }
    if r0 > 0.0 {
        m.vertices.push(p0);
        let c = (m.vertices.len() - 1) as u32;
        for i in 0..n {
            m.faces.push([c, a[(i + 1) % n], a[i]]);
        }
    }
    if r1 > 0.0 {
        m.vertices.push(p1);
        let c = (m.vertices.len() - 1) as u32;
        for i in 0..n {
            m.faces.push([c, b[i], b[(i + 1) % n]]);
        }
    }
    m
}

pub fn cylinder(p0: V3, p1: V3, r: f32, seg: u32) -> Mesh {
    frustum(p0, r, p1, r, seg)
}

/// UV-Kugel.
pub fn sphere(c: V3, r: f32, seg: u32) -> Mesh {
    let stacks = (seg / 2).max(3);
    let mut m = Mesh::default();
    m.vertices.push(c - V3::z() * r); // Südpol 0
    for s in 1..stacks {
        let phi = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * s as f32 / stacks as f32;
        for i in 0..seg {
            let t = i as f32 / seg as f32 * TAU;
            m.vertices
                .push(c + V3::new(phi.cos() * t.cos(), phi.cos() * t.sin(), phi.sin()) * r);
        }
    }
    m.vertices.push(c + V3::z() * r);
    let north = (m.vertices.len() - 1) as u32;
    let idx = |s: u32, i: u32| 1 + (s - 1) * seg + (i % seg);
    for i in 0..seg {
        m.faces.push([0, idx(1, i + 1), idx(1, i)]);
        m.faces
            .push([north, idx(stacks - 1, i), idx(stacks - 1, i + 1)]);
    }
    for s in 1..stacks - 1 {
        for i in 0..seg {
            let (a, b, c2, d) = (idx(s, i), idx(s, i + 1), idx(s + 1, i + 1), idx(s + 1, i));
            m.faces.push([a, b, c2]);
            m.faces.push([a, c2, d]);
        }
    }
    m
}

fn signed_area(p: &[Vector2<f32>]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (u, v) = (p[i], p[(i + 1) % p.len()]);
        a += u.x * v.y - v.x * u.y;
    }
    a * 0.5
}

/// Ear-Clipping für einfache Polygone (CCW). Liefert Indexdreiecke.
pub fn triangulate(poly: &[Vector2<f32>]) -> Vec<[u32; 3]> {
    let mut idx: Vec<usize> = (0..poly.len()).collect();
    let mut out = Vec::new();
    let cross = |a: Vector2<f32>, b: Vector2<f32>, c: Vector2<f32>| {
        (b - a).x * (c - a).y - (b - a).y * (c - a).x
    };
    let mut guard = 0;
    while idx.len() > 3 && guard < 10_000 {
        guard += 1;
        let n = idx.len();
        let mut clipped = false;
        for k in 0..n {
            let (ia, ib, ic) = (idx[(k + n - 1) % n], idx[k], idx[(k + 1) % n]);
            let (a, b, c) = (poly[ia], poly[ib], poly[ic]);
            if cross(a, b, c) <= 1e-9 {
                continue; // reflex
            }
            let inside = idx.iter().any(|&j| {
                if j == ia || j == ib || j == ic {
                    return false;
                }
                let p = poly[j];
                cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0
            });
            if inside {
                continue;
            }
            out.push([ia as u32, ib as u32, ic as u32]);
            idx.remove(k);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if idx.len() == 3 {
        out.push([idx[0] as u32, idx[1] as u32, idx[2] as u32]);
    }
    out
}

/// Extrudiert ein einfaches Polygon in der XY-Ebene von z0 nach z1.
pub fn extrude(poly: &[Vector2<f32>], z0: f32, z1: f32) -> Mesh {
    let mut p = poly.to_vec();
    if signed_area(&p) < 0.0 {
        p.reverse();
    }
    let n = p.len() as u32;
    let mut m = Mesh::default();
    for q in &p {
        m.vertices.push(V3::new(q.x, q.y, z0));
    }
    for q in &p {
        m.vertices.push(V3::new(q.x, q.y, z1));
    }
    for t in triangulate(&p) {
        m.faces.push([t[0], t[2], t[1]]); // Boden zeigt nach -z
        m.faces.push([t[0] + n, t[1] + n, t[2] + n]);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        m.faces.push([i, j, j + n]);
        m.faces.push([i, j + n, i + n]);
    }
    m
}

/// Profil in der XZ-Ebene (x, z), extrudiert entlang +Y um `depth`.
pub fn extrude_xz(profile: &[(f32, f32)], depth: f32) -> Mesh {
    let poly: Vec<_> = profile.iter().map(|&(x, z)| Vector2::new(x, z)).collect();
    let mut m = extrude(&poly, 0.0, depth);
    // (x, y, z) -> (x, -z... ) : XY-Profil nach XZ drehen (Rotation um X um +90°)
    m.transform_mut(|v| V3::new(v.x, -v.z, v.y));
    let b = m.bounds();
    m.translate(V3::new(0.0, -b.min[1], 0.0));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(m: &Mesh, vol: f32, tol: f32) {
        let e = m.edge_report();
        assert!(e.watertight && e.inconsistent_edges == 0, "{e:?}");
        assert!((m.volume() - vol).abs() < tol, "vol {} vs {}", m.volume(), vol);
    }

    #[test]
    fn primitives_are_closed_and_outward() {
        check(&cylinder(V3::zeros(), V3::new(0.0, 0.0, 10.0), 5.0, 64), 785.4, 10.0);
        check(&frustum(V3::zeros(), 2.0, V3::new(3.0, 1.0, 5.0), 0.0, 32), 0.0, 1e9);
        assert!(frustum(V3::zeros(), 2.0, V3::new(0.0, 0.0, 6.0), 0.0, 64).volume() > 24.0);
        check(&sphere(V3::new(1.0, 2.0, 3.0), 10.0, 64), 4188.8, 60.0);
        let l = extrude_xz(&[(0.0, 0.0), (10.0, 0.0), (10.0, 2.0), (2.0, 2.0), (2.0, 8.0), (0.0, 8.0)], 5.0);
        check(&l, (20.0 + 12.0) * 5.0, 1e-3);
        let b = l.bounds();
        assert!((b.max[2] - 8.0).abs() < 1e-5 && (b.size()[1] - 5.0).abs() < 1e-5);
    }
}
