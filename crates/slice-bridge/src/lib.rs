//! Einzige Stelle, die mslicer-Code linkt. Nutzt nur dessen öffentliche API
//! (`slicer::slicer::Slicer`, `slicer::util::export_raster`, `goo_format::File`).

use anyhow::{Context, Result, bail};
use image::RgbaImage;
use meshkit::Mesh;
use mslicer_common::{
    progress::Progress,
    serde::{DynamicSerializer, SizedString, SliceDeserializer},
    slice::{
        ExposureConfig, Height, SliceConfig, SliceMode, SlicedFile, Supersample,
        format::{CtbFormat, RasterFormat},
    },
    units::{Milimeters, MilimetersPerMinute, Seconds},
};
use mslicer_slicer::{
    geometry::{bounds::Bounds3D, mesh::Mesh as MsMesh},
    slicer::{Slicer, SlicerModel},
    util::{encode_raster_layers, export_raster},
};
use nalgebra::{Vector2, Vector3};
use profile::Profile;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SliceReport {
    pub output: String,
    pub format: String,
    pub printer: String,
    pub layers: u32,
    pub layer_height_mm: f32,
    pub height_mm: f32,
    pub print_time_min: f32,
    pub file_size_bytes: u64,
    /// Gesamtvolumen laut Rasterung (Modell + Stützen + Raft), ml.
    pub resin_ml: f32,
    pub max_layer_area_mm2: f32,
    pub footprint_mm: [f32; 2],
    pub verified: Verification,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Verification {
    /// Datei wurde neu eingelesen und dekodiert.
    pub decoded: bool,
    pub decoded_layers: usize,
    pub resolution: [u32; 2],
    pub nonempty_layers: usize,
    pub first_empty_layer: Option<usize>,
}

pub fn slice_config(p: &Profile) -> SliceConfig {
    let e = &p.exposure;
    let exp = |t: f32, lift: f32, ls: f32, rs: f32| ExposureConfig {
        exposure_time: Seconds::new(t),
        exposure_delay: Seconds::new(e.exposure_delay_s),
        pwm: (e.pwm_percent.clamp(0.0, 100.0) * 2.55) as u8,
        lift_distance: Milimeters::new(lift),
        lift_speed: MilimetersPerMinute::new(ls).convert(),
        retract_speed: MilimetersPerMinute::new(rs).convert(),
    };
    SliceConfig {
        mode: SliceMode::Raster,
        supersample: Supersample::splat(1),
        exposure_remap: Default::default(),
        platform_resolution: Vector2::new(p.printer.resolution_px[0], p.printer.resolution_px[1]),
        platform_size: Vector3::from(p.printer.build_volume_mm).map(Milimeters::new),
        slice_height: Milimeters::new(e.layer_height_mm),
        exposure_config: exp(e.exposure_s, e.lift_distance_mm, e.lift_speed_mm_min, e.retract_speed_mm_min),
        first_exposure_config: exp(
            e.bottom_exposure_s,
            e.bottom_lift_distance_mm,
            e.bottom_lift_speed_mm_min,
            e.bottom_retract_speed_mm_min,
        ),
        first_layers: Height::Layers(e.bottom_layers),
        transition_layers: Height::Layers(e.transition_layers),
    }
}

/// Format-Schlüssel des Profils (siehe [`profile::FORMATS`]) → mslicer-Format. Nie
/// `Ctb(Unknown)` – das kann mslicer nicht schreiben.
pub fn raster_format(key: &str) -> Result<RasterFormat> {
    Ok(match key {
        "goo" => RasterFormat::Goo,
        "ctb" => RasterFormat::Ctb(CtbFormat::Encrypted),
        "ctb-legacy" => RasterFormat::Ctb(CtbFormat::Legacy),
        "nanodlp" => RasterFormat::NanoDLP,
        other => bail!("Format „{other}“ wird vom Slicer nicht unterstützt (unterstützt: {})", profile::FORMATS.join(", ")),
    })
}

/// `meshes`: Druck-Rahmen (mm, Plattform z=0, XY relativ zur Plattformmitte nach `offset_mm`).
pub fn slice(meshes: &[&Mesh], profile: &Profile, offset_mm: [f32; 2], out: &Path, preview: Option<&RgbaImage>) -> Result<SliceReport> {
    let cfg = slice_config(profile);
    let fmt = raster_format(&profile.printer.format)?;
    let want = profile::format_extension(&profile.printer.format);
    let ext = out.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if !ext.eq_ignore_ascii_case(want) {
        bail!("Ausgabedatei muss .{want} heißen (Format des Druckers „{}“)", profile.printer.name);
    }
    let res = profile.printer.resolution_px;
    let vol = profile.printer.build_volume_mm;
    let sx = res[0] as f32 / vol[0];
    let sy = res[1] as f32 / vol[1];

    let mut warnings = Vec::new();
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    let mut models = Vec::new();
    for m in meshes {
        if m.faces.is_empty() {
            continue;
        }
        let b = m.bounds();
        for k in 0..3 {
            lo[k] = lo[k].min(b.min[k]);
            hi[k] = hi[k].max(b.max[k]);
        }
        let verts: Vec<Vector3<f32>> = m
            .vertices
            .iter()
            .map(|v| {
                Vector3::new(
                    (v.x + offset_mm[0]) * sx + res[0] as f32 * 0.5,
                    (v.y + offset_mm[1]) * sy + res[1] as f32 * 0.5,
                    v.z,
                )
            })
            .collect();
        let mesh = MsMesh::new(verts, m.faces.clone());
        let bounds = Bounds3D::from_mesh(&mesh);
        models.push(SlicerModel { mesh, bounds, exposure: 255 });
    }
    if models.is_empty() {
        bail!("Nichts zu slicen");
    }
    if lo[2] < -1e-3 {
        bail!("Geometrie unter der Plattform (z_min = {:.3} mm)", lo[2]);
    }
    for k in 0..2 {
        let half = vol[k] * 0.5;
        if lo[k] + offset_mm[k] < -half || hi[k] + offset_mm[k] > half {
            bail!(
                "Teil ragt in {} über die Plattform hinaus ({:.1}…{:.1} mm, erlaubt ±{:.1})",
                ["X", "Y"][k],
                lo[k] + offset_mm[k],
                hi[k] + offset_mm[k],
                half
            );
        }
    }
    if hi[2] > vol[2] {
        bail!("Teil ist {:.1} mm hoch, Bauraum {:.0} mm", hi[2], vol[2]);
    }
    if lo[2] > 0.5 {
        warnings.push(format!("Tiefster Punkt {:.2} mm über der Plattform – haftet nicht (Raft fehlt?)", lo[2]));
    }

    let slicer = Slicer::new(cfg.clone(), models);
    let layers = slicer.slice_raster();
    let n_layers = layers.len() as u32;
    let px_area = (vol[0] / res[0] as f32) * (vol[1] / res[1] as f32);
    let max_area = layers.iter().map(|l| l.area).max().unwrap_or(0) as f32 * px_area;
    let voxels: u64 = layers.iter().map(|l| l.area).sum();
    let resin_ml = voxels as f32 * px_area * profile.exposure.layer_height_mm / 1000.0;
    let print_time = cfg.print_time(n_layers);

    let mut file: Box<dyn SlicedFile + Send + Sync> = match fmt {
        RasterFormat::Goo => Box::new(goo_file(&cfg, layers, &profile.printer)),
        _ => export_raster(&Progress::new(), &cfg, layers, voxels, fmt),
    };
    // ctb braucht ein Vorschaubild (sonst Division durch null in mslicer): ohne eigenes ein leeres
    match preview {
        Some(p) => file.set_preview(p),
        None => file.set_preview(&RgbaImage::new(64, 64)),
    }
    let mut ser = DynamicSerializer::new();
    file.serialize(&mut ser, &Progress::new());
    let bytes = ser.into_inner();
    std::fs::write(out, &bytes).with_context(|| format!("Schreiben {}", out.display()))?;

    let verified = verify(out, &profile.printer.format)?;
    if verified.decoded && verified.decoded_layers as u32 != n_layers {
        bail!("Rücklesen: {} statt {} Schichten", verified.decoded_layers, n_layers);
    }
    if !verified.decoded {
        warnings.push(format!("Rücklese-Prüfung gibt es nur für .goo – .{want} nicht dekodiert"));
    }
    if let Some(k) = verified.first_empty_layer {
        warnings.push(format!("Leere Schicht {k} im Stapel – Teil würde zerfallen"));
    }

    Ok(SliceReport {
        output: out.display().to_string(),
        format: profile.printer.format.clone(),
        printer: profile.printer.name.clone(),
        layers: n_layers,
        layer_height_mm: profile.exposure.layer_height_mm,
        height_mm: hi[2],
        print_time_min: print_time.get::<mslicer_common::units::Second>() / 60.0,
        file_size_bytes: bytes.len() as u64,
        resin_ml,
        max_layer_area_mm2: max_area,
        footprint_mm: [hi[0] - lo[0], hi[1] - lo[1]],
        verified,
        warnings,
    })
}

/// .goo wie `export_raster`, Kopf nach dem Drucker: `per_layer_settings` (Saturn 4 Ultra 16K:
/// `false`, sonst bleibt Z bei 0.0) und Druckername (höchstens 32 Byte, an einer Zeichengrenze
/// gekürzt).
fn goo_file(cfg: &SliceConfig, layers: Vec<mslicer_common::slice::Layer>, printer: &profile::Printer) -> mslicer_goo::File {
    let encoded = encode_raster_layers::<mslicer_goo::LayerEncoder, _, _>(&Progress::new(), cfg, layers);
    let mut file = mslicer_goo::File::from_layers(cfg, encoded);
    file.header.per_layer_settings = printer.goo_per_layer_settings;
    if let Some(name) = &printer.goo_printer_name {
        let mut end = name.len().min(32);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        file.header.printer_name = SizedString::new(&name.as_bytes()[..end]);
        file.header.printer_type = SizedString::new(&name.as_bytes()[..end]);
    }
    file
}

/// Liest die geschriebene Datei mit dem goo-Decoder neu ein.
pub fn verify(path: &Path, format: &str) -> Result<Verification> {
    if format != "goo" {
        return Ok(Verification { decoded: false, decoded_layers: 0, resolution: [0, 0], nonempty_layers: 0, first_empty_layer: None });
    }
    let raw = std::fs::read(path)?;
    let mut des = SliceDeserializer::new(&raw);
    let goo = mslicer_goo::File::deserialize(&mut des)?;
    let layers = goo.layers(&Progress::new());
    let nonempty: Vec<bool> = layers.iter().map(|l| l.area > 0).collect();
    let last = nonempty.iter().rposition(|&x| x);
    let first_empty = last.and_then(|last| nonempty[..=last].iter().position(|&x| !x));
    Ok(Verification {
        decoded: true,
        decoded_layers: layers.len(),
        resolution: [goo.header.x_resolution as u32, goo.header.y_resolution as u32],
        nonempty_layers: nonempty.iter().filter(|&&x| x).count(),
        first_empty_layer: first_empty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_cube_to_goo_and_read_back() {
        let p = Profile::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles/elegoo-saturn-4-ultra-16k.toml")).unwrap();
        let (m, _) = testmodels::cube().oriented([0.0; 3]);
        let out = std::env::temp_dir().join("slice_bridge_cube.goo");
        let r = slice(&[&m], &p, [0.0, 0.0], &out, None).unwrap();
        assert_eq!(r.layers, 400);
        assert!(r.verified.decoded && r.verified.nonempty_layers == 400, "{:?}", r.verified);
        assert_eq!(r.verified.resolution, [15120, 6230]);
        assert!((r.max_layer_area_mm2 - 400.0).abs() < 2.0, "{}", r.max_layer_area_mm2);
        assert!((r.resin_ml - 8.0).abs() < 0.1, "{}", r.resin_ml);
        assert!(slice(&[&m], &p, [100.0, 0.0], &out, None).is_err(), "außerhalb der Plattform");
    }

    fn read_goo(path: &Path) -> mslicer_goo::File {
        let raw = std::fs::read(path).unwrap();
        mslicer_goo::File::deserialize(&mut SliceDeserializer::new(&raw)).unwrap()
    }

    /// Saturn 4 Ultra 16K: .goo mit `per_layer_settings = false` (Firmware V1.5.7 bliebe sonst
    /// bei Z = 0.0) und Druckername wie SatelLite; Schicht-Z steigt bis Schichtzahl × Schichthöhe.
    /// Ohne Angabe (anderer Drucker) bleibt der mslicer-Standard `true`.
    #[test]
    fn goo_header_per_printer() {
        let mut p = Profile::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles/elegoo-saturn-4-ultra-16k.toml")).unwrap();
        assert!(!p.printer.goo_per_layer_settings);
        let (m, _) = testmodels::cube().oriented([0.0; 3]);
        let dir = std::env::temp_dir().join(format!("slice_bridge_goo_header_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("s4u.goo");
        let r = slice(&[&m], &p, [0.0, 0.0], &out, None).unwrap();
        let goo = read_goo(&out);
        assert!(!goo.header.per_layer_settings);
        assert_eq!(goo.header.printer_name.to_string(), "ELEGOO Saturn 4 Ultra 16K");
        assert_eq!(goo.header.printer_type.to_string(), "ELEGOO Saturn 4 Ultra 16K");
        let z: Vec<f32> = goo.layers.iter().map(|l| l.layer_position_z.raw()).collect();
        assert_eq!(z.len(), r.layers as usize);
        assert!(z[0] > 0.0 && z.windows(2).all(|w| w[1] > w[0]), "{z:?}");
        let top = r.layers as f32 * p.exposure.layer_height_mm;
        assert!((z[z.len() - 1] - top).abs() < 1e-3, "{} != {top}", z[z.len() - 1]);

        // anderer Drucker ohne Angaben (Standardwerte, siehe profile-Tests; kleineres Panel)
        (p.printer.resolution_px, p.printer.build_volume_mm) = ([1620, 2560], [82.62, 130.56, 160.0]);
        (p.printer.goo_per_layer_settings, p.printer.goo_printer_name) = (true, None);
        let out = dir.join("other.goo");
        slice(&[&m], &p, [0.0, 0.0], &out, None).unwrap();
        let goo = read_goo(&out);
        assert!(goo.header.per_layer_settings);
        assert_eq!(goo.header.printer_name.to_string(), "standard");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Andere Formate des Druckers: .ctb (v5/v4) und .nanodlp werden geschrieben (ohne
    /// Rücklese-Prüfung), die Endung muss passen; Unbekanntes ist ein Fehler.
    #[test]
    fn slice_cube_other_formats() {
        let mut p = Profile::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles/elegoo-saturn-4-ultra-16k.toml")).unwrap();
        // kleineres Panel: schneller
        (p.printer.resolution_px, p.printer.build_volume_mm) = ([1620, 2560], [82.62, 130.56, 160.0]);
        let (m, _) = testmodels::cube().oriented([0.0; 3]);
        let dir = std::env::temp_dir().join(format!("slice_bridge_formats_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (format, ext) in [("ctb", "ctb"), ("ctb-legacy", "ctb"), ("nanodlp", "nanodlp")] {
            p.printer.format = format.into();
            let out = dir.join(format!("cube_{format}.{ext}"));
            let r = slice(&[&m], &p, [0.0, 0.0], &out, None).unwrap();
            assert_eq!((r.format.as_str(), r.layers), (format, 400));
            assert!(!r.verified.decoded && r.warnings.iter().any(|w| w.contains("nur für .goo")), "{r:?}");
            assert!(std::fs::metadata(&out).unwrap().len() > 0);
            let e = slice(&[&m], &p, [0.0, 0.0], &dir.join("x.goo"), None).unwrap_err().to_string();
            assert!(e.contains(&format!(".{ext}")), "{e}");
        }
        assert!(raster_format("svg").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
