//! Deterministische Testteile. Maße in mm, Z = oben (Druckrichtung weg von der Plattform).

use meshkit::{Mesh, V3, primitives::*};

pub const SEG: u32 = 48;

/// 20-mm-Würfel.
pub fn cube() -> Mesh {
    cuboid(V3::zeros(), V3::repeat(20.0))
}

/// Zylinder Ø15 × 30.
pub fn cylinder_part() -> Mesh {
    cylinder(V3::zeros(), V3::new(0.0, 0.0, 30.0), 7.5, SEG)
}

/// Überhang-Testteil (Profil XZ, 10 mm tief):
/// Säule 8 mm breit, 45°-Schräge von z=10 bis z=20, dann 12 mm waagrechte Decke bei z=20.
pub fn overhang() -> Mesh {
    extrude_xz(
        &[(0.0, 0.0), (8.0, 0.0), (8.0, 10.0), (18.0, 20.0), (30.0, 20.0), (30.0, 25.0), (0.0, 25.0)],
        10.0,
    )
}

/// Haken mit hängendem Zahn: Zahn-Unterseite bei z=14 ist eine echte Insel.
pub fn island_hook() -> Mesh {
    extrude_xz(
        &[(0.0, 0.0), (6.0, 0.0), (6.0, 20.0), (24.0, 20.0), (24.0, 14.0), (28.0, 14.0), (28.0, 25.0), (0.0, 25.0)],
        8.0,
    )
}

/// Hohlkugel r=15, Wand 2 mm, ohne Ablaufloch → geschlossener Hohlraum + Saugnapf beim Druck.
pub fn hollow_sphere() -> Mesh {
    let c = V3::new(0.0, 0.0, 15.0);
    let mut m = sphere(c, 15.0, 64);
    m.append(&sphere(c, 13.0, 64).flipped());
    m
}

/// Becher (außen Ø24 × 20, Boden 2 mm), Öffnung nach +Z.
/// So gedruckt: Saugnapf (Öffnung zeigt zur FEP). Um 180° gekippt: Harzfalle.
pub fn cup() -> Mesh {
    // Ring + Boden als ein Rotationskörper → sauber mannigfaltig.
    lathe(&[(0.0, 0.0), (12.0, 0.0), (12.0, 20.0), (10.0, 20.0), (10.0, 2.0), (0.0, 2.0)], SEG)
}

/// Flache Schale (Tablett) `w × d × h`, Wand und Boden `wall` dick, Öffnung nach +Z – ein
/// geschlossener Körper mit rechteckiger Mulde (Boden außen bei z = 0).
pub fn tray(w: f32, d: f32, h: f32, wall: f32) -> Mesh {
    let v = |x: f32, y: f32, z: f32| V3::new(x, y, z);
    let (a, b) = (wall, wall);
    let vertices = vec![
        // 0–3 außen unten, 4–7 außen oben, 8–11 innen oben, 12–15 innen Boden
        v(0.0, 0.0, 0.0),
        v(w, 0.0, 0.0),
        v(w, d, 0.0),
        v(0.0, d, 0.0),
        v(0.0, 0.0, h),
        v(w, 0.0, h),
        v(w, d, h),
        v(0.0, d, h),
        v(a, b, h),
        v(w - a, b, h),
        v(w - a, d - b, h),
        v(a, d - b, h),
        v(a, b, wall),
        v(w - a, b, wall),
        v(w - a, d - b, wall),
        v(a, d - b, wall),
    ];
    // Viereck (CCW von außen gesehen) → zwei Dreiecke
    let mut faces = Vec::new();
    let mut quad = |q: [u32; 4]| {
        faces.push([q[0], q[1], q[2]]);
        faces.push([q[0], q[2], q[3]]);
    };
    quad([0, 3, 2, 1]); // Boden außen (−z)
    quad([0, 1, 5, 4]); // −y
    quad([1, 2, 6, 5]); // +x
    quad([2, 3, 7, 6]); // +y
    quad([3, 0, 4, 7]); // −x
    // Rand oben (+z): Ring zwischen außen und innen
    quad([4, 5, 9, 8]);
    quad([5, 6, 10, 9]);
    quad([6, 7, 11, 10]);
    quad([7, 4, 8, 11]);
    // Innenwände (zur Mulde hin)
    quad([8, 9, 13, 12]);
    quad([9, 10, 14, 13]);
    quad([10, 11, 15, 14]);
    quad([11, 8, 12, 15]);
    quad([12, 13, 14, 15]); // Muldenboden (+z)
    Mesh::new(vertices, faces)
}

/// Rotationskörper aus einem (r, z)-Profil, das bei r=0 beginnt und endet.
pub fn lathe(profile: &[(f32, f32)], seg: u32) -> Mesh {
    use std::f32::consts::TAU;
    let mut m = Mesh::default();
    let n = profile.len();
    let mut ring_idx = Vec::new();
    for &(r, z) in profile {
        if r == 0.0 {
            m.vertices.push(V3::new(0.0, 0.0, z));
            ring_idx.push(vec![(m.vertices.len() - 1) as u32; seg as usize]);
        } else {
            let mut ids = Vec::new();
            for i in 0..seg {
                let t = i as f32 / seg as f32 * TAU;
                m.vertices.push(V3::new(r * t.cos(), r * t.sin(), z));
                ids.push((m.vertices.len() - 1) as u32);
            }
            ring_idx.push(ids);
        }
    }
    for k in 0..n - 1 {
        let (a, b) = (&ring_idx[k], &ring_idx[k + 1]);
        for i in 0..seg as usize {
            let j = (i + 1) % seg as usize;
            // Profil läuft gegen den Uhrzeigersinn in (r,z) → Normalen nach außen
            if a[i] != a[j] {
                m.faces.push([a[i], a[j], b[j]]);
            }
            if b[i] != b[j] {
                m.faces.push([a[i], b[j], b[i]]);
            }
        }
    }
    m
}

pub fn all() -> Vec<(&'static str, Mesh)> {
    let mut cup_down = cup();
    cup_down.rotate(&meshkit::rotation_from_deg([180.0, 0.0, 0.0]));
    vec![
        ("cube", cube()),
        ("cylinder", cylinder_part()),
        ("overhang", overhang()),
        ("island_hook", island_hook()),
        ("hollow_sphere", hollow_sphere()),
        ("cup", cup()),
        ("cup_down", cup_down),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_closed() {
        for (name, m) in all() {
            let e = m.edge_report();
            assert!(e.watertight && e.inconsistent_edges == 0, "{name}: {e:?}");
            assert!(m.volume() > 0.0, "{name}: Volumen {}", m.volume());
        }
        let cup = cup();
        let expect = std::f32::consts::PI * (144.0 * 20.0 - 100.0 * 18.0);
        assert!((cup.volume() - expect).abs() / expect < 0.01, "{}", cup.volume());
        let t = tray(100.0, 70.0, 20.0, 2.0);
        let e = t.edge_report();
        assert!(e.watertight && e.inconsistent_edges == 0, "tray: {e:?}");
        let expect = 100.0 * 70.0 * 20.0 - 96.0 * 66.0 * 18.0;
        assert!((t.volume() - expect).abs() / expect < 1e-3, "{}", t.volume());
    }
}
