//! Software-Rasterizer (orthografisch, Z-Buffer, Lambert) → PNG für Claude-Vision.
//! Bewusst ohne GPU: läuft headless, deterministisch, keine Treiberabhängigkeit.

use image::{Rgba, RgbaImage};
use meshkit::{Mesh, V3};
use nalgebra::{Matrix3, Vector3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Iso,
    IsoBack,
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
}

impl View {
    /// (Azimut, Elevation) in Grad. Azimut 0 = Blick aus -Y (vorne).
    fn angles(self) -> (f32, f32) {
        match self {
            View::Iso => (-35.0, 30.0),
            View::IsoBack => (145.0, 30.0),
            View::Front => (0.0, 0.0),
            View::Back => (180.0, 0.0),
            View::Left => (-90.0, 0.0),
            View::Right => (90.0, 0.0),
            View::Top => (0.0, 89.9),
            View::Bottom => (0.0, -89.9),
        }
    }
}

pub struct Layer<'a> {
    pub mesh: &'a Mesh,
    /// Farbe je Dreieck; `None` → `base`.
    pub face_colors: Option<Vec<[u8; 3]>>,
    pub base: [u8; 3],
}

pub struct Marker {
    pub pos: V3,
    pub radius_px: f32,
    pub color: [u8; 3],
}

pub struct Scene<'a> {
    pub layers: Vec<Layer<'a>>,
    pub markers: Vec<Marker>,
    /// Plattform-Ebene z=0 als Linie/Gitter andeuten.
    pub show_plate: bool,
}

pub const GREY: [u8; 3] = [190, 190, 195];
pub const ORANGE: [u8; 3] = [245, 140, 40];
pub const RED: [u8; 3] = [230, 30, 30];
pub const GREEN: [u8; 3] = [40, 170, 70];
pub const BLUE: [u8; 3] = [70, 120, 230];

pub fn render(scene: &Scene, view: View, size: u32) -> RgbaImage {
    let (az, el) = view.angles();
    let (az, el) = (az.to_radians(), el.to_radians());
    // Kamera-Richtung (vom Ziel zur Kamera)
    let cam = V3::new(az.sin() * el.cos(), -az.cos() * el.cos(), el.sin()).normalize();
    let up_hint = if el.abs() > 1.5 { V3::y() } else { V3::z() };
    let right = up_hint.cross(&cam).normalize();
    let up = cam.cross(&right);
    let rot = Matrix3::from_rows(&[right.transpose(), up.transpose(), cam.transpose()]);

    // Bildausschnitt über alle Ebenen
    let mut lo = Vector3::repeat(f32::INFINITY);
    let mut hi = Vector3::repeat(f32::NEG_INFINITY);
    for l in &scene.layers {
        for v in &l.mesh.vertices {
            let p = rot * v;
            lo = lo.inf(&p);
            hi = hi.sup(&p);
        }
    }
    if !lo.x.is_finite() {
        return RgbaImage::from_pixel(size, size, Rgba([255, 255, 255, 255]));
    }
    let span = (hi.x - lo.x).max(hi.y - lo.y).max(1e-3) * 1.08;
    let cx = (hi.x + lo.x) * 0.5;
    let cy = (hi.y + lo.y) * 0.5;
    let s = size as f32 / span;
    let project = |v: &V3| -> V3 {
        let p = rot * v;
        V3::new((p.x - cx) * s + size as f32 * 0.5, size as f32 * 0.5 - (p.y - cy) * s, p.z)
    };

    let n = (size * size) as usize;
    let mut depth = vec![f32::NEG_INFINITY; n];
    let mut img = RgbaImage::from_pixel(size, size, Rgba([250, 250, 252, 255]));
    let light = (cam * 0.8 + V3::new(0.3, -0.2, 0.6)).normalize();

    if scene.show_plate {
        // Plattform als dünnes Gitter bei z=0, nur sichtbar wo nichts davor liegt (wird zuerst gezeichnet)
        let b = scene
            .layers
            .iter()
            .map(|l| l.mesh.bounds())
            .fold(None::<meshkit::Aabb>, |acc, b| {
                Some(match acc {
                    None => b,
                    Some(a) => meshkit::Aabb {
                        min: [a.min[0].min(b.min[0]), a.min[1].min(b.min[1]), a.min[2].min(b.min[2])],
                        max: [a.max[0].max(b.max[0]), a.max[1].max(b.max[1]), a.max[2].max(b.max[2])],
                    },
                })
            })
            .unwrap();
        let step = 5.0;
        let (x0, x1) = ((b.min[0] / step).floor() * step - step, (b.max[0] / step).ceil() * step + step);
        let (y0, y1) = ((b.min[1] / step).floor() * step - step, (b.max[1] / step).ceil() * step + step);
        let mut x = x0;
        while x <= x1 {
            line(&mut img, project(&V3::new(x, y0, 0.0)), project(&V3::new(x, y1, 0.0)), [215, 215, 220]);
            x += step;
        }
        let mut y = y0;
        while y <= y1 {
            line(&mut img, project(&V3::new(x0, y, 0.0)), project(&V3::new(x1, y, 0.0)), [215, 215, 220]);
            y += step;
        }
    }

    for l in &scene.layers {
        let m = l.mesh;
        for i in 0..m.faces.len() {
            let n_w = m.normal(i);
            let t = m.tri(i);
            let p = [project(&t[0]), project(&t[1]), project(&t[2])];
            let col = l.face_colors.as_ref().map(|c| c[i]).unwrap_or(l.base);
            // beidseitig beleuchten (Innenflächen von Hohlkörpern sichtbar machen)
            let lam = n_w.dot(&light).abs();
            let shade = 0.35 + 0.65 * lam;
            let c = [
                (col[0] as f32 * shade) as u8,
                (col[1] as f32 * shade) as u8,
                (col[2] as f32 * shade) as u8,
            ];
            fill_tri(&mut img, &mut depth, size, p, c);
        }
    }
    for mk in &scene.markers {
        let p = project(&mk.pos);
        disc(&mut img, p.x, p.y, mk.radius_px, mk.color);
    }
    img
}

fn fill_tri(img: &mut RgbaImage, depth: &mut [f32], size: u32, p: [V3; 3], c: [u8; 3]) {
    let minx = p.iter().map(|v| v.x).fold(f32::INFINITY, f32::min).floor().max(0.0) as i32;
    let maxx = p.iter().map(|v| v.x).fold(f32::NEG_INFINITY, f32::max).ceil().min(size as f32 - 1.0) as i32;
    let miny = p.iter().map(|v| v.y).fold(f32::INFINITY, f32::min).floor().max(0.0) as i32;
    let maxy = p.iter().map(|v| v.y).fold(f32::NEG_INFINITY, f32::max).ceil().min(size as f32 - 1.0) as i32;
    let area = (p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[2].x - p[0].x) * (p[1].y - p[0].y);
    if area.abs() < 1e-9 {
        return;
    }
    for y in miny..=maxy {
        for x in minx..=maxx {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = ((p[1].x - px) * (p[2].y - py) - (p[2].x - px) * (p[1].y - py)) / area;
            let w1 = ((p[2].x - px) * (p[0].y - py) - (p[0].x - px) * (p[2].y - py)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                continue;
            }
            let z = w0 * p[0].z + w1 * p[1].z + w2 * p[2].z;
            let i = (y as u32 * size + x as u32) as usize;
            if z > depth[i] {
                depth[i] = z;
                img.put_pixel(x as u32, y as u32, Rgba([c[0], c[1], c[2], 255]));
            }
        }
    }
}

fn line(img: &mut RgbaImage, a: V3, b: V3, c: [u8; 3]) {
    let steps = ((b.x - a.x).abs().max((b.y - a.y).abs()) as i32).max(1);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let (x, y) = (a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
        if x >= 0.0 && y >= 0.0 && (x as u32) < img.width() && (y as u32) < img.height() {
            img.put_pixel(x as u32, y as u32, Rgba([c[0], c[1], c[2], 255]));
        }
    }
}

fn disc(img: &mut RgbaImage, cx: f32, cy: f32, r: f32, c: [u8; 3]) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    for y in (cy - r - 1.0) as i32..=(cy + r + 1.0) as i32 {
        for x in (cx - r - 1.0) as i32..=(cx + r + 1.0) as i32 {
            if x < 0 || y < 0 || x >= w || y >= h {
                continue;
            }
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if d <= r {
                let edge = d > r - 1.5;
                let col = if edge { [255, 255, 255] } else { c };
                img.put_pixel(x as u32, y as u32, Rgba([col[0], col[1], col[2], 255]));
            }
        }
    }
}

pub fn png_bytes(img: &RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).expect("PNG-Encoding");
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use meshkit::primitives::cuboid;

    #[test]
    fn renders_something() {
        let m = cuboid(V3::zeros(), V3::repeat(10.0));
        let scene = Scene { layers: vec![Layer { mesh: &m, face_colors: None, base: GREY }], markers: vec![], show_plate: true };
        for v in [View::Iso, View::Top, View::Bottom, View::Front] {
            let img = render(&scene, v, 128);
            let non_bg = img.pixels().filter(|p| p.0 != [250, 250, 252, 255]).count();
            assert!(non_bg > 128 * 128 / 4, "{v:?}: {non_bg}");
        }
        assert!(png_bytes(&render(&scene, View::Iso, 64)).starts_with(&[0x89, b'P', b'N', b'G']));
    }
}
