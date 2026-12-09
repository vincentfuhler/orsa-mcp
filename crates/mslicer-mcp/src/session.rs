//! Sitzungszustand + Tool-Logik ohne MCP-Abhängigkeit (direkt testbar).

use analyze::{Analysis, AnalysisParams, Cosmetic};
use anyhow::{Context, Result, anyhow, bail};
use meshkit::{EdgeReport, Mesh, V3};
use orient::{Constraints, Scored};
use profile::Profile;
use render::{BLUE, GREEN, GREY, Layer, Marker, ORANGE, RED, Scene, View};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use slice_bridge::SliceReport;
use std::path::{Path, PathBuf};
use supportgen::{EditOp, SupportParams, SupportReport, SupportSet};

use crate::live::{LiveScene, SceneObject};

pub const BUILTIN_PROFILES: &[(&str, &str)] =
    &[("elegoo-saturn-4-ultra-16k", include_str!("../../../profiles/elegoo-saturn-4-ultra-16k.toml"))];

#[derive(Default)]
pub struct Session {
    pub path: Option<PathBuf>,
    pub mesh: Option<Mesh>,
    pub rotation: [f32; 3],
    pub cosmetic: Cosmetic,
    pub analysis: Option<Analysis>,
    pub supports: Option<SupportSet>,
    pub support_report: Option<SupportReport>,
    /// Für die Ergebnis-Karten in mslicer (Netz, Lagevorschläge).
    pub mesh_info: Option<MeshInfo>,
    pub suggestions: Option<Vec<Scored>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct MeshInfo {
    pub path: String,
    pub triangles: usize,
    pub vertices: usize,
    pub size_mm: [f32; 3],
    pub volume_mm3: f32,
    pub surface_mm2: f32,
    pub topology: EdgeReport,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Overlay {
    pub supports: Option<bool>,
    pub overhangs: Option<bool>,
    pub islands: Option<bool>,
    pub cosmetic: Option<bool>,
}

impl Session {
    fn mesh(&self) -> Result<&Mesh> {
        self.mesh.as_ref().ok_or_else(|| anyhow!("Kein Modell geladen – zuerst load_mesh"))
    }

    pub fn load_mesh(&mut self, path: &str, scale: Option<f32>, cosmetic: Option<Cosmetic>) -> Result<MeshInfo> {
        let mut m = meshkit::stl::read(path)?;
        if let Some(s) = scale {
            m.scale(s);
        }
        let topo = m.edge_report();
        let b = m.bounds();
        let size = b.size();
        let mut w = Vec::new();
        if !topo.watertight {
            w.push(format!(
                "Nicht wasserdicht ({} offene, {} nicht-mannigfaltige Kanten) – Analyse/Slicing evtl. fehlerhaft, Netz reparieren",
                topo.boundary_edges, topo.non_manifold_edges
            ));
        }
        if topo.inconsistent_edges > 0 {
            w.push(format!("{} Kanten mit gekippten Normalen", topo.inconsistent_edges));
        }
        let vol = m.volume();
        if vol < 0.0 {
            w.push("Negatives Volumen – Normalen zeigen nach innen".into());
        }
        let maxd = size[0].max(size[1]).max(size[2]);
        if maxd < 2.0 {
            w.push("Sehr klein (< 2 mm) – Einheit Zoll/Meter? `scale` setzen (25.4 bzw. 1000)".into());
        }
        if maxd > 400.0 {
            w.push("Sehr groß (> 400 mm) – Einheit µm/0.1 mm? `scale` prüfen".into());
        }
        let info = MeshInfo {
            path: path.into(),
            triangles: m.faces.len(),
            vertices: m.vertices.len(),
            size_mm: size,
            volume_mm3: vol,
            surface_mm2: m.surface_area(),
            topology: topo,
            warnings: w,
        };
        *self = Session { path: Some(path.into()), mesh: Some(m), cosmetic: cosmetic.unwrap_or_default(), mesh_info: Some(info.clone()), ..Default::default() };
        Ok(info)
    }

    pub fn analyze(&mut self, rot: Option<[f32; 3]>, params: Option<AnalysisParams>, cosmetic: Option<Cosmetic>) -> Result<Analysis> {
        if let Some(c) = cosmetic {
            self.cosmetic = c;
        }
        let rot = rot.unwrap_or(self.rotation);
        if rot != self.rotation {
            self.supports = None;
            self.support_report = None;
        }
        let a = analyze::analyze(self.mesh()?, rot, &params.unwrap_or_default(), &self.cosmetic);
        self.rotation = rot;
        self.analysis = Some(a.clone());
        Ok(a)
    }

    pub fn suggest(&mut self, n: usize, constraints: Option<Constraints>) -> Result<Vec<Scored>> {
        let mut c = constraints.unwrap_or_default();
        if c.cosmetic.is_empty() {
            c.cosmetic = self.cosmetic.clone();
        } else {
            self.cosmetic = c.cosmetic.clone();
        }
        let v = orient::suggest(self.mesh()?, n.clamp(1, 20), &c);
        self.suggestions = Some(v.clone());
        Ok(v)
    }

    pub fn generate_supports(&mut self, rot: Option<[f32; 3]>, params: Option<SupportParams>) -> Result<SupportReport> {
        let rot = rot.unwrap_or(self.rotation);
        self.rotation = rot;
        let (set, rep) = supportgen::generate(self.mesh()?, rot, &params.unwrap_or_default(), &self.cosmetic);
        self.supports = Some(set);
        self.support_report = Some(rep.clone());
        Ok(rep)
    }

    pub fn edit_supports(&mut self, ops: &[EditOp]) -> Result<SupportReport> {
        let mesh = self.mesh.as_ref().ok_or_else(|| anyhow!("Kein Modell geladen"))?;
        let set = self.supports.as_mut().ok_or_else(|| anyhow!("Keine Stützen – zuerst generate_supports"))?;
        let mut tmp = set.clone();
        let rep = supportgen::apply_edits(mesh, &mut tmp, ops, &self.cosmetic).map_err(|e| anyhow!(e))?;
        *set = tmp; // atomar: bei Fehler bleibt der alte Stand
        self.support_report = Some(rep.clone());
        Ok(rep)
    }

    /// Rendert PNGs. Mit Stützen: Druck-Rahmen (angehoben), sonst Analyse-Rahmen.
    pub fn render(&self, views: &[View], ov: &Overlay, size: u32) -> Result<Vec<(View, Vec<u8>)>> {
        let model = self.mesh()?;
        let (oriented, _) = model.oriented(self.rotation);
        let crit = self.analysis.as_ref().map(|a| a.overhang.critical_angle_deg).unwrap_or(40.0);
        let ov_mask = analyze::overhang_mask(&oriented, crit, false, 0.05);
        let cos_mask = self.cosmetic.mask(model);
        let show = |o: Option<bool>| o.unwrap_or(true);
        let colors: Vec<[u8; 3]> = (0..oriented.faces.len())
            .map(|i| match (show(ov.overhangs) && ov_mask[i], show(ov.cosmetic) && cos_mask[i]) {
                (true, true) => [200, 50, 190],
                (true, false) => ORANGE,
                (false, true) => BLUE,
                _ => GREY,
            })
            .collect();
        let (model_mesh, sup_mesh, z_off, islands) = match (&self.supports, show(ov.supports)) {
            (Some(set), true) => {
                let (m, s) = supportgen::print_meshes(&oriented, set);
                let isl = self.support_report.as_ref().map(|r| r.unsupported_islands.clone()).unwrap_or_default();
                (m, Some(s), set.model_z_offset(), isl)
            }
            _ => {
                let isl = self.analysis.as_ref().map(|a| a.islands.items.clone()).unwrap_or_default();
                (oriented.clone(), None, 0.0, isl)
            }
        };
        let mut layers = vec![Layer { mesh: &model_mesh, face_colors: Some(colors), base: GREY }];
        if let Some(s) = &sup_mesh {
            layers.push(Layer { mesh: s, face_colors: None, base: GREEN });
        }
        let markers = if show(ov.islands) {
            islands
                .iter()
                .map(|i| Marker { pos: V3::new(i.anchor_mm[0], i.anchor_mm[1], i.z_mm + z_off), radius_px: 7.0, color: RED })
                .collect()
        } else {
            vec![]
        };
        let scene = Scene { layers, markers, show_plate: true };
        Ok(views.iter().map(|&v| (v, render::png_bytes(&render::render(&scene, v, size.clamp(128, 2048))))).collect())
    }

    pub fn slice(&self, profile: &str, out: &str, offset_mm: Option<[f32; 2]>) -> Result<SliceReport> {
        let (prof, notes) = load_profile_with_notes(profile)?;
        let model = self.mesh()?;
        let (oriented, _) = model.oriented(self.rotation);
        let out = PathBuf::from(out);
        if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).with_context(|| format!("Verzeichnis {}", dir.display()))?;
        }
        if let Some(r) = &self.support_report
            && self.supports.is_some() && !r.unsupported_islands.is_empty() {
                bail!(
                    "{} ungestützte Insel(n) – erst mit edit_supports beheben",
                    r.unsupported_islands.len()
                );
            }
        let (m, s) = match &self.supports {
            Some(set) => supportgen::print_meshes(&oriented, set),
            None => (oriented.clone(), Mesh::default()),
        };
        let meshes: Vec<&Mesh> = if s.faces.is_empty() { vec![&m] } else { vec![&m, &s] };
        let preview_scene = Scene {
            layers: meshes
                .iter()
                .enumerate()
                .map(|(i, mm)| Layer { mesh: mm, face_colors: None, base: if i == 0 { GREY } else { GREEN } })
                .collect(),
            markers: vec![],
            show_plate: false,
        };
        let preview = render::render(&preview_scene, View::Iso, 290);
        let mut rep = slice_bridge::slice(&meshes, &prof, offset_mm.unwrap_or([0.0, 0.0]), &out, Some(&preview))?;
        if self.supports.is_none() {
            rep.warnings.push("Ohne Stützen gesliced: Modell steht direkt auf der Plattform".into());
        }
        rep.warnings.extend(notes);
        if prof.exposure.source.to_lowercase().contains("platzhalter") {
            rep.warnings.push("Belichtungswerte sind Platzhalter – vor echtem Druck für das Harz kalibrieren".into());
        }
        Ok(rep)
    }
}

impl Session {
    /// Aktuelle Szene im Druck-Rahmen für die Live-Ansicht (mslicer-GUI).
    pub fn live_scene(&self) -> Option<(String, LiveScene)> {
        let model = self.mesh.as_ref()?;
        let (oriented, _) = model.oriented(self.rotation);
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Modell".into());
        let r = self.rotation;
        let mut objs = Vec::new();
        let (islands, z_off) = match &self.supports {
            Some(set) => {
                let (m, s) = supportgen::print_meshes(&oriented, set);
                objs.push(SceneObject {
                    name: format!("{name} (mslicer-ai)"),
                    mesh: m,
                    color: [0.72, 0.72, 0.78],
                    role: Some("model"),
                });
                objs.push(SceneObject {
                    name: format!("Stützen + Raft ({})", set.supports.len()),
                    mesh: s,
                    color: [0.15, 0.7, 0.3],
                    role: Some("supports"),
                });
                let isl = self.support_report.as_ref().map(|r| r.unsupported_islands.clone()).unwrap_or_default();
                (isl, set.model_z_offset())
            }
            None => {
                objs.push(SceneObject {
                    name: format!("{name} (mslicer-ai)"),
                    mesh: oriented,
                    color: [0.72, 0.72, 0.78],
                    role: Some("model"),
                });
                let isl = self
                    .analysis
                    .as_ref()
                    .filter(|a| a.rotation_deg == self.rotation)
                    .map(|a| a.islands.items.clone())
                    .unwrap_or_default();
                (isl, 0.0)
            }
        };
        if !islands.is_empty() {
            let mut markers = Mesh::default();
            for i in &islands {
                markers.append(&meshkit::primitives::sphere(
                    V3::new(i.anchor_mm[0], i.anchor_mm[1], i.z_mm + z_off),
                    0.8,
                    16,
                ));
            }
            objs.push(SceneObject {
                name: format!("Inseln ({}) – Marker, nicht drucken", islands.len()),
                mesh: markers,
                color: [0.95, 0.1, 0.1],
                role: None,
            });
        }
        let sup = self.supports.as_ref().map(|s| format!(" · {} Stützen", s.supports.len())).unwrap_or_default();
        let title = format!("{name} · Rotation [{:.0}, {:.0}, {:.0}]°{sup}", r[0], r[1], r[2]);
        let scene = LiveScene {
            objects: objs,
            rotation_deg: Some(r),
            supports: self.supports.as_ref().map(|s| s.supports.len()),
        };
        Some((title, scene))
    }
}

/// `mslicer` (Standard) = aktuelle Auswahl in der mslicer-GUI (Drucker + Harzprofil).
pub fn load_profile_with_notes(name_or_path: &str) -> Result<(Profile, Vec<String>)> {
    if name_or_path == "mslicer" {
        let dir = profile::mslicer_config_dir().ok_or_else(|| anyhow!("mslicer-Konfigurationsordner unbekannt"))?;
        return profile::from_mslicer_selection(&dir);
    }
    Ok((load_profile(name_or_path)?, Vec::new()))
}

pub fn load_profile(name_or_path: &str) -> Result<Profile> {
    if let Some((_, s)) = BUILTIN_PROFILES.iter().find(|(n, _)| *n == name_or_path) {
        return Profile::from_toml(s);
    }
    if Path::new(name_or_path).exists() {
        return Profile::load(name_or_path);
    }
    bail!(
        "Profil '{name_or_path}' unbekannt. Eingebaut: {}",
        std::iter::once("mslicer").chain(BUILTIN_PROFILES.iter().map(|(n, _)| *n)).collect::<Vec<_>>().join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stl(name: &str) -> String {
        let dir = std::env::temp_dir().join("mslicer_mcp_session_tests");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.stl"));
        let m = testmodels::all().into_iter().find(|(n, _)| *n == name).unwrap().1;
        meshkit::stl::write_binary(&p, &m).unwrap();
        p.display().to_string()
    }

    #[test]
    fn full_pipeline_island_hook() {
        let mut s = Session::default();
        let info = s.load_mesh(&stl("island_hook"), None, None).unwrap();
        assert!(info.topology.watertight);
        let sugg = s.suggest(3, None).unwrap();
        assert!(!sugg.is_empty());
        let a = s.analyze(Some([0.0; 3]), None, None).unwrap();
        assert!(a.islands.count >= 1, "angehoben: Boden + Zahn");
        let r = s.generate_supports(None, None).unwrap();
        assert!(r.unsupported_islands.is_empty(), "{:?}", r.unsupported_islands);
        let imgs = s.render(&[View::Iso, View::Front], &Overlay::default(), 256).unwrap();
        assert_eq!(imgs.len(), 2);
        let out = std::env::temp_dir().join("mslicer_mcp_session_tests/hook.goo");
        let rep = s.slice("elegoo-saturn-4-ultra-16k", out.to_str().unwrap(), None).unwrap();
        assert!(rep.verified.decoded && rep.verified.first_empty_layer.is_none(), "{rep:?}");
        assert!(rep.height_mm > 25.0 + 5.0);
    }

    #[test]
    fn edit_failure_keeps_state() {
        let mut s = Session::default();
        s.load_mesh(&stl("cube"), None, None).unwrap();
        let r0 = s.generate_supports(Some([0.0; 3]), None).unwrap();
        assert!(s.edit_supports(&[EditOp::Remove { id: 1 }, EditOp::Remove { id: 999_999 }]).is_err());
        assert_eq!(s.supports.as_ref().unwrap().supports.len(), r0.count);
    }
}
