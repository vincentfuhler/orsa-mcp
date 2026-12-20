//! Sitzungszustand + Tool-Logik ohne MCP-Abhängigkeit (direkt testbar).

use analyze::{Analysis, AnalysisParams, Cosmetic};
use anyhow::{Context, Result, anyhow, bail};
use meshkit::{EdgeReport, Lang, Mesh, V3};
use orient::{Constraints, Scored};
use profile::Profile;
use render::{BLUE, GREEN, GREY, Layer, Marker, ORANGE, RED, Scene, View};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use slice_bridge::SliceReport;
use std::path::{Path, PathBuf};
use supportgen::{EditOp, RiskMap, RiskThresholds, SupportParams, SupportReport, SupportSet};

use crate::live::{LiveLink, LiveScene, SceneObject};

mod hole_ops;
pub use hole_ops::{HoleChange, HoleInput};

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
    /// Risikokarte zu `supports` (nach jedem generate/edit neu, [`supportgen::risks_full`]).
    pub risks: Option<RiskMap>,
    /// Analyse, auf der die Risikokarte aufbaut (Saugnäpfe, Hohlräume, Harzfallen, Abzugsfläche):
    /// die von `analyze`, wenn Lage und Raster passen ([`supportgen::analysis_fits`]), sonst
    /// eigens berechnet. Gilt für `mesh` (beim Laden zurückgesetzt).
    risk_analysis: Option<Analysis>,
    /// Für die Ergebnis-Karten in ORSA (Netz, Lagevorschläge).
    pub mesh_info: Option<MeshInfo>,
    pub suggestions: Option<Vec<Scored>>,
    /// Herkunft aus ORSA (`load_from_mslicer`): Modell-ID für `replaces`, Name, Zuordnung der
    /// Dreiecke der exportierten STL zu `mesh`.
    pub mslicer: Option<MslicerModel>,
    /// In ORSA per Klick gewählte Sichtflächen (Regionen, Indizes in `mesh`); gelten
    /// zusätzlich zu `cosmetic` in analyze/suggest/generate/render.
    pub picked: Vec<Vec<u32>>,
    /// Die aktuelle Rotation ist in ORSA nur als Vorschau gezeigt (noch nicht übernommen).
    pub preview: bool,
    /// Rotation, die das Modell in ORSA hat (zuletzt übernommen; relativ zum Export).
    pub applied_rotation: [f32; 3],
    /// Stand vor der Vorschau (für „Verwerfen“).
    saved: Option<Saved>,
    /// Stand der Stützen in ORSA beim letzten Abgleich ([`Self::sync_from_orsa`]): weicht ORSA
    /// davon ab, hat der Nutzer dort geändert (Menüband) – dann gilt der Stand aus ORSA.
    orsa_mark: Option<OrsaMark>,
    /// Löcher am Modell (Modellrahmen, siehe `holes::Hole`); `mesh` ist das gebohrte Netz.
    pub holes: Vec<holes::Hole>,
    /// Oberflächensprache von ORSA für alles, was der Nutzer dort sieht (Karten, Statuszeilen,
    /// Szenentitel, Lochtexte); vor jedem Werkzeugaufruf aus `current.toml` ([`ui_language`]).
    pub lang: Lang,
    /// Ungebohrtes Netz (nur für Modelle aus einer Datei; bei Modellen aus ORSA bohrt ORSA)
    original: Option<Mesh>,
    /// Je Dreieck von `mesh` sein Dreieck in `original` (`holes::NEW_FACE`: Lochwand)
    face_origin: Option<Vec<u32>>,
    /// Kennung der Löcher in ORSA beim letzten Laden (`holes_hash` aus `export_model`)
    orsa_holes: Option<String>,
    /// Letzte Lochvorschläge (Analyse-Rahmen) samt Rotation – `add_holes` per Index
    pub hole_suggestions: Option<([f32; 3], Vec<holes::HoleSuggestion>)>,
}

/// Kennung des Stützen-Stands in ORSA (Antwort von `supports`).
#[derive(Clone, Debug, PartialEq)]
struct OrsaMark {
    /// `hash` des `SupportSet` in ORSA (`"none"`: keine passenden Stützen)
    hash: String,
    /// Drehung des Modells seit dem Export (`None`: unbekannt)
    rotation: Option<[f32; 3]>,
}

impl OrsaMark {
    fn from_reply(v: &serde_json::Value) -> Option<Self> {
        Some(Self {
            hash: v["hash"].as_str()?.to_owned(),
            rotation: serde_json::from_value(v["rotation_deg"].clone()).ok(),
        })
    }

    /// Lage und Stützen unverändert?
    fn same(&self, other: &Self) -> bool {
        let rot = match (self.rotation, other.rotation) {
            (Some(a), Some(b)) => same_rotation(a, b),
            (None, None) => true,
            _ => false,
        };
        self.hash == other.hash && rot
    }
}

/// Gleiche Drehung (R = Rz·Ry·Rx) bis auf 0,05°, unabhängig von der Euler-Darstellung.
fn same_rotation(a: [f32; 3], b: [f32; 3]) -> bool {
    let d = meshkit::rotation_from_deg(a) * meshkit::rotation_from_deg(b).inverse();
    d.angle() < 0.05f32.to_radians()
}

/// Stand vor einer Lage-Vorschau.
struct Saved {
    rotation: [f32; 3],
    analysis: Option<Analysis>,
    supports: Option<SupportSet>,
    support_report: Option<SupportReport>,
    risks: Option<RiskMap>,
}

/// Ergebnis von `apply_orientation`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PreviewOutcome {
    /// Lage übernommen (Original in ORSA gedreht, auf der Platte)
    pub applied: bool,
    /// Vorschau verworfen (Lage wie vorher)
    pub discarded: bool,
    /// Rotation, die jetzt gilt
    pub rotation_deg: [f32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub struct MslicerModel {
    pub id: Option<u32>,
    pub name: String,
    /// je Dreieck der STL (= Dreieck in ORSA) sein Index in `mesh`
    pub face_map: Vec<Option<u32>>,
}

/// Eine Sichtfläche aus ORSA, ausgewertet für Claude.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct VisibleRegion {
    /// Richtung in Alltagsbegriffen (Modellrahmen, vorne = −Y): oben, unten, vorne, hinten, links, rechts
    pub side: String,
    /// Mittlere Normale (flächengewichtet) in Modellkoordinaten
    pub normal_model: [f32; 3],
    /// Dieselbe im Analyse-Rahmen (aktuelle Rotation); nur für übernommene Flächen
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal_analysis: Option<[f32; 3]>,
    pub area_mm2: f32,
    pub triangles: usize,
    /// Dreiecks-Indizes (wie in ORSA bzw. der exportierten STL)
    pub faces: Vec<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct VisibleFaces {
    pub model: String,
    /// In die Sitzung übernommen (Netz passt): analyze/suggest/generate meiden diese Flächen.
    pub applied: bool,
    /// Wahl läuft in ORSA noch (Nutzer hat „Fertig“ noch nicht geklickt).
    pub picking: bool,
    pub regions: Vec<VisibleRegion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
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
    /// Aus ORSA übernommene Sichtflächen (load_from_mslicer)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible_faces: Option<String>,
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
        self.load_mesh_mapped(path, scale, cosmetic).map(|(info, _)| info)
    }

    /// Modell aus ORSA (Antwort von `export_model`): wie [`Self::load_mesh`], merkt Modell-ID und
    /// Namen (die Live-Szene dreht dann das Original statt einer Kopie) und übernimmt dort
    /// gespeicherte Sichtflächen.
    pub fn load_from_mslicer(&mut self, export: &serde_json::Value, cosmetic: Option<Cosmetic>) -> Result<MeshInfo> {
        let path = export["path"].as_str().ok_or_else(|| anyhow!("ORSA lieferte keinen Pfad: {export}"))?;
        let (mut info, face_map) = self.load_mesh_mapped(path, None, cosmetic)?;
        let name = export["name"].as_str().unwrap_or("Modell").to_owned();
        let id = export["id"].as_u64().and_then(|i| u32::try_from(i).ok());
        self.mslicer = Some(MslicerModel { id, name, face_map });
        // Löcher (Rahmen von export_model = Modellrahmen der Sitzung); das Netz ist schon gebohrt
        self.holes = serde_json::from_value(export["holes"].clone()).unwrap_or_default();
        self.orsa_holes = Some(export["holes_hash"].as_str().map(str::to_owned).unwrap_or_else(|| holes::holes_hash(&self.holes)));
        let regions: Vec<Vec<u32>> = serde_json::from_value(export["visible_faces"].clone()).unwrap_or_default();
        if !regions.is_empty() {
            let n = self.set_picked(&regions);
            info.visible_faces = Some(format!("{n} Sichtfläche(n) aus ORSA übernommen"));
        }
        self.mesh_info = Some(info.clone());
        Ok(info)
    }

    /// Übernimmt Sichtflächen aus ORSA (Dreiecks-Indizes der exportierten STL); liefert die
    /// Zahl der übernommenen Regionen.
    pub fn set_picked(&mut self, regions: &[Vec<u32>]) -> usize {
        self.picked = regions.iter().map(|r| self.map_faces(r)).filter(|r| !r.is_empty()).collect();
        self.analysis = None;
        self.picked.len()
    }

    /// Dreiecks-Indizes aus ORSA (STL-Reihenfolge) → Indizes in `mesh`, sortiert.
    fn map_faces(&self, faces: &[u32]) -> Vec<u32> {
        let map = self.mslicer.as_ref().map(|m| &m.face_map);
        let n_faces = self.mesh.as_ref().map_or(0, |m| m.faces.len());
        let mut v: Vec<u32> = faces
            .iter()
            .filter_map(|&f| match map {
                Some(map) => map.get(f as usize).copied().flatten(),
                None => Some(f),
            })
            .filter(|&f| (f as usize) < n_faces)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Antwort von `visible_faces` (ORSA) auswerten: Passt sie zum geladenen Modell (gleiche
    /// ID bzw. Name und Dreieckszahl), werden die Flächen übernommen und im Modell- und
    /// Analyse-Rahmen beschrieben; sonst nur gemeldet.
    pub fn apply_visible_faces(&mut self, v: &serde_json::Value) -> VisibleFaces {
        let model = v["name"].as_str().unwrap_or("Modell").to_owned();
        let picking = v["picking"].as_bool().unwrap_or(false);
        let empty = Vec::new();
        let raw = v["regions"].as_array().unwrap_or(&empty);
        let regions: Vec<Vec<u32>> =
            raw.iter().map(|r| serde_json::from_value(r["faces"].clone()).unwrap_or_default()).collect();
        let same = self.mslicer.as_ref().is_some_and(|m| {
            let id_ok = match m.id {
                Some(id) => v["id"].as_u64() == Some(id as u64),
                None => m.name == model,
            };
            id_ok && v["triangles"].as_u64() == Some(m.face_map.len() as u64)
        });
        let mut notes = Vec::new();
        let out: Vec<VisibleRegion> = if same {
            self.set_picked(&regions);
            regions
                .iter()
                .filter_map(|r| {
                    let mapped = self.map_faces(r);
                    (!mapped.is_empty()).then(|| self.describe_region(r, &mapped)).flatten()
                })
                .collect()
        } else {
            notes.push(format!(
                "Nicht in die Sitzung übernommen: „{model}“ ist nicht das geladene Modell (oder es wurde geändert) – \
zuerst load_from_mslicer"
            ));
            raw.iter()
                .zip(&regions)
                .map(|(r, faces)| {
                    let n: [f32; 3] = serde_json::from_value(r["normal"].clone()).unwrap_or_default();
                    VisibleRegion {
                        side: side_label(&V3::from(n)).into(),
                        normal_model: n,
                        normal_analysis: None,
                        area_mm2: r["area_mm2"].as_f64().unwrap_or(0.0) as f32,
                        triangles: faces.len(),
                        faces: faces.clone(),
                    }
                })
                .collect()
        };
        if picking {
            notes.push("Wahl läuft in ORSA noch – nach „Fertig“ erneut abfragen".into());
        } else if out.is_empty() {
            notes.push("Keine Sichtflächen gewählt".into());
        }
        VisibleFaces { model, applied: same, picking, regions: out, notes }
    }

    /// Sichtflächen für Analyse/Stützen: `cosmetic` plus die in ORSA gewählten Flächen.
    pub fn effective_cosmetic(&self) -> Cosmetic {
        let mut c = self.cosmetic.clone();
        c.faces.extend(self.picked.iter().flatten());
        c
    }

    /// Region (Indizes in `mesh`) als Bericht: Richtung, Normale (Modell- und Analyse-Rahmen), Fläche.
    pub fn describe_region(&self, faces_stl: &[u32], faces: &[u32]) -> Option<VisibleRegion> {
        let m = self.mesh.as_ref()?;
        let mut sum = V3::zeros();
        let mut area = 0.0;
        for &f in faces {
            let n = m.raw_normal(f as usize);
            sum += n;
            area += m.face_area(f as usize);
        }
        let n = sum.try_normalize(1e-12).unwrap_or_else(V3::zeros);
        let na = meshkit::rotation_from_deg(self.rotation) * n;
        let r3 = |x: f32| (x * 1000.0).round() / 1000.0;
        Some(VisibleRegion {
            side: side_label(&n).into(),
            normal_model: [r3(n.x), r3(n.y), r3(n.z)],
            normal_analysis: Some([r3(na.x), r3(na.y), r3(na.z)]),
            area_mm2: (area * 10.0).round() / 10.0,
            triangles: faces.len(),
            faces: faces_stl.to_vec(),
        })
    }

    fn load_mesh_mapped(&mut self, path: &str, scale: Option<f32>, cosmetic: Option<Cosmetic>) -> Result<(MeshInfo, Vec<Option<u32>>)> {
        let (mut m, face_map) = meshkit::stl::read_with_face_map(path)?;
        if let Some(s) = scale {
            m.scale(s);
        }
        let topo = m.edge_report();
        let b = m.bounds();
        let size = b.size();
        let vol = m.volume();
        let w = mesh_warnings(&topo, vol, size, Lang::De);
        let info = MeshInfo {
            path: path.into(),
            triangles: m.faces.len(),
            vertices: m.vertices.len(),
            size_mm: size,
            volume_mm3: vol,
            surface_mm2: m.surface_area(),
            topology: topo,
            warnings: w,
            visible_faces: None,
        };
        *self = Session {
            path: Some(path.into()),
            mesh: Some(m),
            cosmetic: cosmetic.unwrap_or_default(),
            mesh_info: Some(info.clone()),
            lang: self.lang,
            ..Default::default()
        };
        Ok((info, face_map))
    }

    /// Analyse ohne Vorschau (Rotation gilt sofort).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn analyze(&mut self, rot: Option<[f32; 3]>, params: Option<AnalysisParams>, cosmetic: Option<Cosmetic>) -> Result<Analysis> {
        self.analyze_with_preview(rot, params, cosmetic, false)
    }

    /// Standard für `analyze`: Vorschau, wenn das Modell aus ORSA stammt, die Live-Ansicht
    /// läuft und die Rotation von der übernommenen abweicht.
    pub fn default_preview(&self, rot: Option<[f32; 3]>, live: bool) -> bool {
        live && self.mslicer.as_ref().is_some_and(|m| m.id.is_some()) && rot.unwrap_or(self.rotation) != self.applied_rotation
    }

    /// Wie [`Self::analyze`]; `preview`: Lage in ORSA nur als Vorschau zeigen (Original bleibt,
    /// bis der Nutzer übernimmt). Ohne Vorschau gilt die Rotation sofort als übernommen.
    pub fn analyze_with_preview(
        &mut self,
        rot: Option<[f32; 3]>,
        params: Option<AnalysisParams>,
        cosmetic: Option<Cosmetic>,
        preview: bool,
    ) -> Result<Analysis> {
        self.mesh()?;
        if preview && !self.preview {
            self.saved = Some(Saved {
                rotation: self.rotation,
                analysis: self.analysis.clone(),
                supports: self.supports.clone(),
                support_report: self.support_report.clone(),
                risks: self.risks.clone(),
            });
        }
        if let Some(c) = cosmetic {
            self.cosmetic = c;
        }
        let rot = rot.unwrap_or(self.rotation);
        if rot != self.rotation {
            self.supports = None;
            self.support_report = None;
            self.risks = None;
        }
        let params = params.unwrap_or_default();
        let a = analyze::analyze(self.mesh()?, rot, &params, &self.effective_cosmetic());
        // für die Risikokarte merken (nur ohne gekürzte Listen; Lage/Raster prüft `analysis_fits`)
        if params.max_list >= supportgen::risk::risk_analysis_params().max_list {
            self.risk_analysis = Some(a.clone());
        }
        self.rotation = rot;
        self.analysis = Some(a.clone());
        self.preview = preview;
        if !preview {
            self.applied_rotation = rot;
            self.saved = None;
        }
        Ok(a)
    }

    /// Vorschau in der Sitzung übernehmen (ORSA hat das Original gedreht).
    fn accept_preview(&mut self) {
        self.preview = false;
        self.applied_rotation = self.rotation;
        self.saved = None;
    }

    /// Vorschau in der Sitzung verwerfen: Stand davor (Rotation, Analyse, Stützen) zurück.
    fn drop_preview(&mut self) {
        if let Some(saved) = self.saved.take() {
            self.rotation = saved.rotation;
            self.analysis = saved.analysis;
            self.supports = saved.supports;
            self.support_report = saved.support_report;
            self.risks = saved.risks;
        }
        self.preview = false;
    }

    /// `apply_orientation`: Vorschau in ORSA übernehmen bzw. verwerfen und die Sitzung
    /// angleichen. Hat der Nutzer schon in ORSA geklickt, meldet ORSA das (`already`).
    pub fn resolve_preview(&mut self, live: &mut LiveLink, discard: bool) -> Result<PreviewOutcome> {
        let cmd = if discard { "discard_preview" } else { "apply_preview" };
        let reply = live.request(serde_json::json!({ "cmd": cmd }));
        let note = match reply {
            Ok(v) if v["already"] == true => Some("in ORSA bereits übernommen".to_owned()),
            Ok(_) => None,
            // mslicer kennt keine offene Vorschau
            Err(e) if crate::live::rejected_by_gui(&e) => {
                if !self.preview {
                    Some("keine Vorschau offen – es gilt die übernommene Lage".to_owned())
                } else if discard {
                    Some(format!("{e:#}"))
                } else {
                    self.drop_preview();
                    bail!("{e:#} – vom Nutzer verworfen? Lage nicht übernommen; bei Bedarf analyze erneut (Vorschau)");
                }
            }
            Err(e) => Some(format!("ORSA nicht erreichbar, nur in der Sitzung: {e:#}")),
        };
        if discard {
            self.drop_preview();
        } else {
            self.accept_preview();
        }
        Ok(PreviewOutcome { applied: !discard, discarded: discard, rotation_deg: self.rotation, note })
    }

    pub fn suggest(&mut self, n: usize, constraints: Option<Constraints>) -> Result<Vec<Scored>> {
        let mut c = constraints.unwrap_or_default();
        if !c.cosmetic.is_empty() {
            self.cosmetic = c.cosmetic.clone();
        }
        c.cosmetic = self.effective_cosmetic();
        let v = orient::suggest(self.mesh()?, n.clamp(1, 20), &c);
        self.suggestions = Some(v.clone());
        Ok(v)
    }

    pub fn generate_supports(&mut self, rot: Option<[f32; 3]>, params: Option<SupportParams>) -> Result<SupportReport> {
        self.check_applied(rot)?;
        let rot = rot.unwrap_or(self.rotation);
        self.rotation = rot;
        let params = params.unwrap_or_default();
        let cosmetic = self.effective_cosmetic();
        // gesperrte Stützen (Nutzer in ORSA) bleiben bei gleicher Lage erhalten
        let (set, rep) = match &self.supports {
            Some(prev) if prev.rotation_deg == rot && prev.locked().next().is_some() => {
                supportgen::regenerate(self.mesh()?, prev, &params, &cosmetic)
            }
            _ => supportgen::generate(self.mesh()?, rot, &params, &cosmetic),
        };
        self.supports = Some(set);
        self.support_report = Some(rep.clone());
        self.update_risks()?;
        Ok(rep)
    }

    pub fn edit_supports(&mut self, ops: &[EditOp]) -> Result<SupportReport> {
        let cosmetic = self.effective_cosmetic();
        let mesh = self.mesh.as_ref().ok_or_else(|| anyhow!("Kein Modell geladen"))?;
        let set = self.supports.as_mut().ok_or_else(|| anyhow!("Keine Stützen – zuerst generate_supports"))?;
        let mut tmp = set.clone();
        let rep = supportgen::apply_edits(mesh, &mut tmp, ops, &cosmetic, supportgen::Actor::Assistant).map_err(|e| anyhow!(e))?;
        *set = tmp; // atomar: bei Fehler bleibt der alte Stand
        self.support_report = Some(rep.clone());
        self.update_risks()?;
        Ok(rep)
    }

    /// Risikokarte zum aktuellen Stützen-Stand neu berechnen – dieselbe wie
    /// [`supportgen::risks_full`] (ORSA rechnet genau so). Die Analyse der Sitzung wird
    /// wiederverwendet, wenn sie passt, sonst neu berechnet und gemerkt.
    fn update_risks(&mut self) -> Result<()> {
        let (Some(set), Some(rep)) = (&self.supports, &self.support_report) else {
            self.risks = None;
            return Ok(());
        };
        let mesh = self.mesh.as_ref().ok_or_else(|| anyhow!("Kein Modell geladen"))?;
        if !self.risk_analysis.as_ref().is_some_and(|a| supportgen::analysis_fits(a, set)) {
            self.risk_analysis = Some(supportgen::risk_analysis(mesh, set));
        }
        let a = self.risk_analysis.as_ref().expect("eben gesetzt");
        self.risks = Some(supportgen::risks_with_analysis(mesh, set, rep, a, &RiskThresholds::default()));
        Ok(())
    }

    /// Analyse, auf der [`Self::risks`] aufbaut (passt zu `supports`).
    pub fn risk_analysis(&self) -> Option<&Analysis> {
        self.risk_analysis.as_ref().filter(|a| self.supports.as_ref().is_some_and(|set| supportgen::analysis_fits(a, set)))
    }

    /// `support_risks`: Risikokarte (berechnet sie bei Bedarf).
    pub fn support_risks(&mut self) -> Result<RiskMap> {
        if self.supports.is_none() {
            bail!("Keine Stützen – zuerst generate_supports");
        }
        if self.risks.is_none() {
            self.update_risks()?;
        }
        self.risks.clone().ok_or_else(|| anyhow!("Risikokarte nicht verfügbar"))
    }

    /// Rendert PNGs. Mit Stützen: Druck-Rahmen (angehoben), sonst Analyse-Rahmen.
    pub fn render(&self, views: &[View], ov: &Overlay, size: u32) -> Result<Vec<(View, Vec<u8>)>> {
        let model = self.mesh()?;
        let (oriented, _) = model.oriented(self.rotation);
        let crit = self.analysis.as_ref().map(|a| a.overhang.critical_angle_deg).unwrap_or(40.0);
        let ov_mask = analyze::overhang_mask(&oriented, crit, false, 0.05);
        let cos_mask = self.effective_cosmetic().mask(model);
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
                let (m, s) = supportgen::print_scene(&oriented, set);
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

    /// Stützen/Slicen erst nach Übernahme der Lage: keine offene Vorschau, und bei einem Modell
    /// aus ORSA keine andere Rotation als die übernommene.
    fn check_applied(&self, rot: Option<[f32; 3]>) -> Result<()> {
        if self.preview {
            bail!("Lage ist erst als Vorschau gezeigt – der Nutzer muss sie in ORSA übernehmen (oder apply_orientation nach seiner Zustimmung)");
        }
        let linked = self.mslicer.as_ref().is_some_and(|m| m.id.is_some());
        if linked && rot.is_some_and(|r| r != self.applied_rotation) {
            bail!("Neue Lage zuerst mit analyze(rotation_deg) als Vorschau zeigen und übernehmen lassen");
        }
        Ok(())
    }

    pub fn slice(&self, profile: &str, out: &str, offset_mm: Option<[f32; 2]>) -> Result<SliceResult> {
        self.check_applied(None)?;
        let (prof, notes, current) = load_profile_with_notes(profile)?;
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
            Some(set) => supportgen::print_scene(&oriented, set),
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
        Ok(SliceResult { report: rep, printer_confirmed: current.and_then(|c| c.printer_confirmed) })
    }
}

impl Session {
    /// Abgleich mit ORSA vor support-bezogenen Werkzeugen: Hat der Nutzer seit dem letzten
    /// Abgleich im Menüband Stützen erzeugt, gesetzt oder gelöscht (oder das Modell gedreht),
    /// gilt der Stand aus ORSA – was zuletzt geändert wurde, gilt. Hat die Sitzung noch kein
    /// Modell bzw. passt die Lage nicht mehr, wird es dazu wie `load_from_mslicer` geladen.
    /// Eigene Änderungen gehen wie bisher per Szene an ORSA ([`Self::remember_orsa`] merkt danach
    /// den Stand dort). Ohne erreichbares ORSA, für ein Modell aus einer Datei und während einer
    /// Lage-Vorschau: nichts. Liefert einen Hinweis für das Werkzeugergebnis.
    pub fn sync_from_orsa(&mut self, live: &mut LiveLink) -> Option<String> {
        if self.preview {
            return None;
        }
        let linked = self.mslicer.as_ref().and_then(|m| m.id);
        if self.mesh.is_some() && linked.is_none() {
            return None;
        }
        let mut cmd = serde_json::json!({"cmd": "supports"});
        if let Some(id) = linked {
            cmd["id"] = serde_json::json!(id);
        }
        let v = live.request(cmd).ok()?;
        let model_id = v["model_id"].as_u64().and_then(|i| u32::try_from(i).ok())?;
        let mut mark = OrsaMark::from_reply(&v)?;
        let mut same_model = linked == Some(model_id)
            && self.mesh.is_some()
            && self.mslicer.as_ref().is_some_and(|m| v["triangles"].as_u64() == Some(m.face_map.len() as u64))
            && mark.rotation.is_some_and(|r| same_rotation(r, self.applied_rotation));
        // Löcher in ORSA geändert (⌘Z, Menü, Projekt geladen): Modell so neu laden, wie ORSA es
        // jetzt hat (gebohrtes Netz, Lage seit dem Export eingerechnet → Drehung 0)
        let mut hole_note = None;
        if linked == Some(model_id)
            && self.mesh.is_some()
            && let Some(hash) = v["holes_hash"].as_str()
            && self.orsa_holes.as_deref() != Some(hash)
        {
            let export = live.request(serde_json::json!({"cmd": "export_model", "id": model_id})).ok()?;
            if export["id"].as_u64() != Some(model_id as u64) {
                return None;
            }
            let cosmetic = self.cosmetic.clone();
            self.load_from_mslicer(&export, Some(cosmetic)).ok()?;
            hole_note = Some(format!(
                "Löcher in ORSA geändert (jetzt {}) – Modell neu geladen, Lage gilt als Ausgangslage [0, 0, 0]",
                self.holes.len()
            ));
            mark.rotation = Some([0.0; 3]);
            same_model = true;
        }
        let previous = self.orsa_mark.clone();
        if previous.as_ref().is_some_and(|p| p.same(&mark)) {
            return hole_note; // ORSA unverändert: der Stand der Sitzung ist der neuere
        }
        let raw = &v["support_set"];
        if raw.is_null() {
            // in ORSA keine (passenden) Stützen mehr, zuvor schon abgeglichen: dort gelöscht
            let removed = previous.as_ref().is_some_and(|p| p.hash != mark.hash)
                && self.supports.is_some()
                && linked == Some(model_id);
            if removed {
                self.supports = None;
                self.support_report = None;
                self.risks = None;
            }
            if linked == Some(model_id) {
                self.orsa_mark = Some(mark);
            }
            let note = removed.then(|| "In ORSA gibt es keine passenden Stützen mehr (gelöscht oder Modell gedreht) – \
die Sitzung hat jetzt auch keine".to_owned());
            return join_notes(hole_note, note);
        }
        if raw["geometry"].as_u64() != Some(supportgen::GEOMETRY_VERSION as u64) {
            return Some("Stützen aus ORSA nicht übernommen: andere Geometrie-Version (ORSA und orsa-mcp gleich aktuell halten)".into());
        }
        let mut set: SupportSet = serde_json::from_value(raw["set"].clone()).ok()?;
        let mut loaded = None;
        if !same_model {
            // Modell fehlt oder liegt in ORSA anders: so laden, wie ORSA es jetzt hat
            let export = live.request(serde_json::json!({"cmd": "export_model", "id": model_id})).ok()?;
            if export["id"].as_u64() != Some(model_id as u64) {
                return None; // ältere ORSA-Version ohne `id`: anderes Modell möglich
            }
            let cosmetic = (linked == Some(model_id)).then(|| self.cosmetic.clone());
            self.load_from_mslicer(&export, cosmetic).ok()?;
            loaded = self.mslicer.as_ref().map(|m| m.name.clone());
        }
        // ORSA liefert den Rahmen von `export_model` (Drehung 0): hier gilt die übernommene Lage
        set.rotation_deg = self.rotation;
        let cosmetic = self.effective_cosmetic();
        let mut tmp = set.clone();
        let report = supportgen::apply_edits(self.mesh.as_ref()?, &mut tmp, &[], &cosmetic, supportgen::Actor::Assistant).ok()?;
        let n = set.supports.len();
        let own = set.supports.iter().filter(|s| s.source == supportgen::Source::Manual).count();
        self.supports = Some(set);
        self.support_report = Some(report);
        let _ = self.update_risks();
        self.orsa_mark = Some(mark);
        let mut note = format!("Stützen aus ORSA übernommen: {n}");
        if own > 0 {
            note.push_str(&format!(" (davon {own} vom Nutzer gesetzt)"));
        }
        if let Some(name) = loaded {
            note.push_str(&format!(" – Modell „{name}“ dazu aus ORSA geladen"));
        }
        join_notes(hole_note, Some(note))
    }

    /// Nach einer Szene an ORSA: Stand dort merken (ORSA hat die Stützen der Sitzung übernommen –
    /// oder nicht); erst eine spätere Änderung in ORSA zählt dann als neuer.
    pub fn remember_orsa(&mut self, live: &mut LiveLink) {
        let Some(id) = self.mslicer.as_ref().and_then(|m| m.id) else { return };
        if let Ok(v) = live.request(serde_json::json!({"cmd": "supports", "id": id}))
            && v["model_id"].as_u64() == Some(id as u64)
        {
            self.orsa_mark = OrsaMark::from_reply(&v);
        }
    }

    /// Aktuelle Szene im Druck-Rahmen für die Live-Ansicht (ORSA-GUI).
    pub fn live_scene(&self) -> Option<(String, LiveScene)> {
        let model = self.mesh.as_ref()?;
        let (oriented, _) = model.oriented(self.rotation);
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.lang.pick("Modell", "Model").into());
        let r = self.rotation;
        let l = self.lang;
        // aus mslicer geladen: das Original dort drehen statt eine Kopie zu zeigen
        let replaces = self.mslicer.as_ref().and_then(|m| m.id);
        let mut objs = Vec::new();
        let (islands, z_off) = match &self.supports {
            Some(set) => {
                let (m, s) = supportgen::print_scene(&oriented, set);
                objs.push(SceneObject {
                    name: format!("{name} (ORSA)"),
                    mesh: m,
                    color: [0.72, 0.72, 0.78],
                    role: Some("model"),
                    replaces,
                    points: None,
                });
                objs.push(SceneObject {
                    name: format!("{} ({})", l.pick("Stützen + Raft", "Supports + Raft"), set.supports.len()),
                    mesh: s,
                    color: [0.15, 0.7, 0.3],
                    role: Some("supports"),
                    replaces: None,
                    points: None,
                });
                let isl = self.support_report.as_ref().map(|r| r.unsupported_islands.clone()).unwrap_or_default();
                (isl, set.model_z_offset())
            }
            None => {
                objs.push(SceneObject {
                    name: format!("{name} (ORSA)"),
                    mesh: oriented,
                    color: [0.72, 0.72, 0.78],
                    role: Some("model"),
                    replaces,
                    points: None,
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
            // Hinweis, kein Druckobjekt: mslicer zeigt die Punkte (ältere Versionen die Kugeln)
            let points: Vec<[f32; 3]> = islands.iter().map(|i| [i.anchor_mm[0], i.anchor_mm[1], i.z_mm + z_off]).collect();
            let mut markers = Mesh::default();
            for p in &points {
                markers.append(&meshkit::primitives::sphere(V3::new(p[0], p[1], p[2]), 0.8, 16));
            }
            objs.push(SceneObject {
                name: format!("{} ({})", l.pick("Inseln ohne Halt", "Islands without hold"), islands.len()),
                mesh: markers,
                color: [0.95, 0.1, 0.1],
                role: Some("marker"),
                replaces: None,
                points: Some(points),
            });
        }
        let sup = self.supports.as_ref().map(|s| format!(" · {} {}", l.int(s.supports.len()), l.pick("Stützen", "supports"))).unwrap_or_default();
        let prefix = if self.preview { l.pick("Vorschau · ", "Preview · ") } else { "" };
        let title = format!("{prefix}{name} · Rotation {}{sup}", crate::cards::rot_in(r, l));
        let scene = LiveScene {
            objects: objs,
            rotation_deg: Some(r),
            supports: self.supports.as_ref().map(|s| s.supports.len()),
            preview: self.preview,
            support_set: self.supports.clone(),
        };
        Some((title, scene))
    }
}

/// Warnungen zum Netz (Topologie, Volumen, Größe). Deutsch für Claude (mit Werkzeughinweisen,
/// `MeshInfo::warnings`); Englisch für die Netz-Karte in ORSA.
pub fn mesh_warnings(topo: &EdgeReport, volume: f32, size: [f32; 3], lang: Lang) -> Vec<String> {
    let en = lang == Lang::En;
    let mut w = Vec::new();
    if !topo.watertight {
        w.push(match en {
            true => format!(
                "Not watertight ({} open, {} non-manifold edges) – analysis/slicing may be wrong, repair the mesh",
                lang.int(topo.boundary_edges),
                lang.int(topo.non_manifold_edges)
            ),
            false => format!(
                "Nicht wasserdicht ({} offene, {} nicht-mannigfaltige Kanten) – Analyse/Slicing evtl. fehlerhaft, Netz reparieren",
                topo.boundary_edges, topo.non_manifold_edges
            ),
        });
    }
    if topo.inconsistent_edges > 0 {
        w.push(match en {
            true => format!("{} edges with flipped normals", lang.int(topo.inconsistent_edges)),
            false => format!("{} Kanten mit gekippten Normalen", topo.inconsistent_edges),
        });
    }
    if volume < 0.0 {
        w.push(lang.pick("Negatives Volumen – Normalen zeigen nach innen", "Negative volume – normals point inwards").into());
    }
    let maxd = size[0].max(size[1]).max(size[2]);
    if maxd < 2.0 {
        w.push(
            lang.pick(
                "Sehr klein (< 2 mm) – Einheit Zoll/Meter? `scale` setzen (25.4 bzw. 1000)",
                "Very small (< 2 mm) – unit inches or meters? Scale by 25.4 or 1000",
            )
            .into(),
        );
    }
    if maxd > 400.0 {
        w.push(lang.pick("Sehr groß (> 400 mm) – Einheit µm/0.1 mm? `scale` prüfen", "Very large (> 400 mm) – unit µm or 0.1 mm? Check the scale").into());
    }
    w
}

/// Zwei Hinweise zu einem verbinden.
fn join_notes(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    }
}

/// Richtung einer Normale in Alltagsbegriffen (Z oben, vorne = −Y wie die Frontansicht).
pub fn side_label(n: &V3) -> &'static str {
    let a = n.abs();
    if a.z >= a.x && a.z >= a.y {
        if n.z >= 0.0 { "oben" } else { "unten" }
    } else if a.y >= a.x {
        if n.y <= 0.0 { "vorne" } else { "hinten" }
    } else if n.x >= 0.0 {
        "rechts"
    } else {
        "links"
    }
}

/// Ergebnis von [`Session::slice`]: Report des Slicers, dazu ob der Drucker in ORSA bestätigt ist
/// (nur bei der ORSA-Auswahl als Profil; `None` auch bei älteren ORSA-Versionen).
#[derive(Clone, Debug, Serialize)]
pub struct SliceResult {
    #[serde(flatten)]
    pub report: SliceReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub printer_confirmed: Option<bool>,
}

impl std::ops::Deref for SliceResult {
    type Target = SliceReport;
    fn deref(&self) -> &SliceReport {
        &self.report
    }
}

/// Gewählter Drucker laut ORSA (`current.toml`) für Statusberichte.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PrinterState {
    pub name: String,
    /// Bewusst gewählt bzw. bestätigt; `None`: ORSA-Version ohne Druckerwahl.
    pub confirmed: Option<bool>,
    /// Dateiendung, die der Drucker annimmt (fehlt sie: goo).
    pub format: String,
}

impl From<&profile::Current> for PrinterState {
    fn from(c: &profile::Current) -> Self {
        let format = c.output_format.as_deref().map(|f| f.trim().trim_start_matches('.')).filter(|f| !f.is_empty());
        Self {
            name: c.printer_name.clone(),
            confirmed: c.printer_confirmed,
            format: format.unwrap_or(profile::FALLBACK_FORMAT).to_ascii_lowercase(),
        }
    }
}

/// Art des Werkzeugteils (`tool_part` aus `list_models`: `calibration_body` | `tank_grip`) des
/// ORSA-Modells `name`. `None` bei gewöhnlichen Modellen, unbekanntem Namen, ohne erreichbares
/// ORSA oder bei einer älteren ORSA ohne das Feld. Tragen mehrere Modelle den Namen, zählt es nur,
/// wenn alle Werkzeugteile sind (ein gewöhnliches Modell wird nie gesperrt).
pub fn orsa_tool_part(live: &mut LiveLink, name: &str) -> Option<String> {
    let v = live.request(serde_json::json!({"cmd": "list_models"})).ok()?;
    let same: Vec<&serde_json::Value> = v["models"].as_array()?.iter().filter(|m| m["name"] == name).collect();
    let kinds: Vec<&str> = same.iter().filter_map(|m| m["tool_part"].as_str()).collect();
    (!same.is_empty() && kinds.len() == same.len()).then(|| kinds[0].to_owned())
}

/// Meldung für Werkzeuge, die an Werkzeugteilen nichts tun (Stützen, Risiken, Löcher, Laden).
pub fn tool_part_refusal(name: &str, kind: &str, lang: Lang) -> String {
    let what = match (kind, lang) {
        ("calibration_body", Lang::De) => "ein Kalibrierkörper",
        ("calibration_body", Lang::En) => "a calibration body",
        ("tank_grip", Lang::De) => "ein Griff zur Tankreinigung",
        ("tank_grip", Lang::En) => "a tank-cleaning grip",
        (_, Lang::De) => "ein Werkzeugteil",
        (_, Lang::En) => "a tool part",
    };
    match lang {
        Lang::De => format!(
            "„{name}“ ist {what} (Werkzeugteil) und wird flach ohne Stützen gedruckt – keine Stützen, Risikoprüfung oder Löcher. Nichts zu tun."
        ),
        Lang::En => format!(
            "“{name}” is {what} (tool part) and is printed flat without supports – no supports, risk checks or holes. Nothing to do."
        ),
    }
}

impl Session {
    /// Fehler, wenn das geladene ORSA-Modell ein Werkzeugteil ist (Kalibrierkörper, Griff zur
    /// Tankreinigung): dafür gibt es keine Stützen, Risikoprüfung und Löcher.
    pub fn refuse_tool_part(&self, live: &mut LiveLink) -> Result<()> {
        let Some(m) = &self.mslicer else { return Ok(()) };
        match orsa_tool_part(live, &m.name) {
            Some(kind) => bail!("{}", tool_part_refusal(&m.name, &kind, self.lang)),
            None => Ok(()),
        }
    }
}

/// Oberflächensprache laut ORSA-Auswahl (`current.toml`, Feld `ui_language`); fehlt die Datei
/// oder das Feld (ältere ORSA): Deutsch. Billig genug für jeden Werkzeugaufruf.
pub fn ui_language() -> Lang {
    profile::config_dir()
        .and_then(|d| profile::Current::load(&d).ok())
        .and_then(|c| c.ui_language)
        .map_or(Lang::De, |c| Lang::from_code(&c))
}

/// Drucker aus der ORSA-Auswahl, falls lesbar.
pub fn orsa_printer() -> Option<PrinterState> {
    profile::Current::load(&profile::config_dir()?).ok().map(|c| PrinterState::from(&c))
}

/// `mslicer` bzw. `orsa` (Standard) = aktuelle Auswahl in der ORSA-GUI (Drucker + Harzprofil,
/// Ausgabeformat des Druckers); dann auch die gelesene Auswahl.
pub fn load_profile_with_notes(name_or_path: &str) -> Result<(Profile, Vec<String>, Option<profile::Current>)> {
    if name_or_path == "mslicer" || name_or_path.eq_ignore_ascii_case("orsa") {
        let dir = profile::config_dir().ok_or_else(|| anyhow!("ORSA-Konfigurationsordner unbekannt"))?;
        let current = profile::Current::load(&dir)?;
        let (p, notes) = profile::from_current(&dir, &current)?;
        return Ok((p, notes, Some(current)));
    }
    Ok((load_profile(name_or_path)?, Vec::new(), None))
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
pub(crate) mod tests {
    use super::*;

    pub(crate) fn stl(name: &str) -> String {
        let dir = std::env::temp_dir().join("mslicer_mcp_session_tests");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.stl"));
        let m = testmodels::all().into_iter().find(|(n, _)| *n == name).unwrap().1;
        // erst unter eigenem Namen schreiben, dann umbenennen: parallele Tests mit demselben
        // Modell lesen sonst eine halb geschriebene Datei
        let tmp = dir.join(format!("{name}.{:?}.tmp", std::thread::current().id()));
        meshkit::stl::write_binary(&tmp, &m).unwrap();
        std::fs::rename(&tmp, &p).unwrap();
        p.display().to_string()
    }

    /// T11 / Abnahme (2): Die Risikokarte der Sitzung (Halt-Karte, `support_risks`) ist genau die
    /// von `supportgen::risks_full` – also die, die ORSA (`compute_risks`) für denselben Stand
    /// zeigt. Becher (Öffnung zur Folie) → Rot „Saugnapf“; die Analyse von `analyze` wird
    /// wiederverwendet, nach einer anderen Lage neu berechnet.
    #[test]
    fn session_risks_equal_engine_risks() {
        let mut s = Session::default();
        s.load_mesh(&stl("cup"), None, None).unwrap();
        let a = s.analyze(Some([0.0; 3]), None, None).unwrap();
        assert!(a.suction_cups[0].max_area_mm2 >= 50.0, "{:?}", a.suction_cups);
        s.generate_supports(None, None).unwrap();
        let mine = s.support_risks().unwrap();
        let (mesh, set, rep) = (s.mesh.as_ref().unwrap(), s.supports.as_ref().unwrap(), s.support_report.as_ref().unwrap());
        let engine = supportgen::risks_full(mesh, set, rep, &RiskThresholds::default());
        assert_eq!(serde_json::to_value(&mine).unwrap(), serde_json::to_value(&engine).unwrap());
        assert_eq!(mine.zones[0].kind, supportgen::RiskKind::SuctionCup);
        assert_eq!(mine.zones[0].level, supportgen::Level::Red);
        assert_eq!(mine.zones[0].value, a.suction_cups[0].max_area_mm2, "dieselbe Zahl wie analyze");
        assert!(s.risk_analysis().is_some());

        // gröbere Analyse (eigene Rasterweite) wird nicht übernommen: Karte bleibt gleich
        let coarse = AnalysisParams { voxel_mm: Some(0.5), ..Default::default() };
        s.analyze(Some([0.0; 3]), Some(coarse), None).unwrap();
        s.generate_supports(None, None).unwrap();
        let (mesh, set, rep) = (s.mesh.as_ref().unwrap(), s.supports.as_ref().unwrap(), s.support_report.as_ref().unwrap());
        let engine = supportgen::risks_full(mesh, set, rep, &RiskThresholds::default());
        assert_eq!(serde_json::to_value(s.support_risks().unwrap()).unwrap(), serde_json::to_value(&engine).unwrap());

        // gekippt (Öffnung zur Seite): kein Saugnapf mehr
        s.analyze(Some([90.0, 0.0, 0.0]), None, None).unwrap();
        s.generate_supports(None, None).unwrap();
        let turned = s.support_risks().unwrap();
        assert!(!turned.zones.iter().any(|z| z.kind == supportgen::RiskKind::SuctionCup), "{:#?}", turned.zones);
    }

    /// Sitzung mit Modell und Stützen (Risikokarte wie nach `generate_supports`).
    pub(crate) fn with_supports(mesh: Mesh, set: SupportSet, rep: SupportReport) -> Session {
        let mut s = Session { mesh: Some(mesh), rotation: set.rotation_deg, ..Default::default() };
        (s.supports, s.support_report) = (Some(set), Some(rep));
        s.update_risks().unwrap();
        s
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

    /// Lage-Vorschau (Modell aus ORSA): Stützen/Slicen erst nach Übernahme; Verwerfen stellt
    /// den Stand davor wieder her; lehnt ORSA ab (verworfen), wird nichts übernommen.
    #[test]
    fn preview_then_discard_or_apply() {
        let (port, rx) = crate::live::tests::fake_gui_with(|v| match v["cmd"].as_str().unwrap() {
            "apply_preview" => r#"ok {"applied":true,"rotation_deg":[90,0,0]}"#.into(),
            "discard_preview" => r#"ok {"discarded":true}"#.into(),
            _ => "ok".into(),
        });
        let mut live = LiveLink::new(true, port, None);
        let mut s = Session::default();
        s.load_mesh(&stl("island_hook"), None, None).unwrap();
        s.mslicer = Some(MslicerModel { id: Some(3), name: "Hook".into(), face_map: Vec::new() });
        s.analyze(Some([0.0; 3]), None, None).unwrap();
        let before = s.generate_supports(None, None).unwrap().count;
        assert!(s.default_preview(Some([90.0, 0.0, 0.0]), true));
        assert!(!s.default_preview(Some([90.0, 0.0, 0.0]), false), "ohne Live-Ansicht keine Vorschau");
        assert!(!s.default_preview(Some([0.0; 3]), true), "übernommene Lage");

        s.analyze_with_preview(Some([90.0, 0.0, 0.0]), None, None, true).unwrap();
        assert!(s.preview && s.supports.is_none());
        let (title, scene) = s.live_scene().unwrap();
        assert!(scene.preview && title.starts_with("Vorschau"), "{title}");
        assert!(scene.objects.iter().all(|o| o.role != Some("supports")));
        assert!(s.generate_supports(None, None).is_err());
        assert!(s.slice("elegoo-saturn-4-ultra-16k", "/tmp/x.goo", None).is_err());

        let o = s.resolve_preview(&mut live, true).unwrap();
        assert!(o.discarded && !s.preview && s.rotation == [0.0; 3]);
        assert_eq!(s.supports.as_ref().map(|x| x.supports.len()), Some(before));

        s.analyze_with_preview(Some([90.0, 0.0, 0.0]), None, None, true).unwrap();
        let o = s.resolve_preview(&mut live, false).unwrap();
        assert!(o.applied && o.note.is_none() && s.applied_rotation == [90.0, 0.0, 0.0]);
        assert!(s.generate_supports(None, None).is_ok());
        assert!(s.generate_supports(Some([0.0; 3]), None).is_err(), "andere Lage nur über Vorschau");
        // nichts offen: freundlich, keine Änderung
        let cmds: Vec<String> = rx.try_iter().map(|v| v["cmd"].as_str().unwrap().to_owned()).collect();
        assert_eq!(cmds, ["hello", "discard_preview", "apply_preview"]);

        // in mslicer schon verworfen → nicht übernehmen, Sitzung zurück
        let (port, _rx) = crate::live::tests::fake_gui_with(|_| "err Keine Lage-Vorschau offen".into());
        let mut live = LiveLink::new(true, port, None);
        s.analyze_with_preview(Some([0.0, 90.0, 0.0]), None, None, true).unwrap();
        assert!(s.resolve_preview(&mut live, false).is_err());
        assert!(!s.preview && s.rotation == [90.0, 0.0, 0.0]);
        let o = s.resolve_preview(&mut live, false).unwrap();
        assert!(o.note.is_some_and(|n| n.contains("keine Vorschau")));
    }

    /// Fake-ORSA für den Stützen-Abgleich: Modell „Hook“ (ID 7) in Weltlage, Stützen-Stand
    /// veränderbar (wie Menüband bzw. Übernahme einer Szene).
    pub(crate) struct FakeOrsa {
        pub set: Option<SupportSet>,
        pub rotation: [f32; 3],
    }

    fn orsa_hash(set: Option<&SupportSet>) -> String {
        set.map_or("none".into(), |s| format!("{:x}", serde_json::to_string(s).unwrap().len() as u64 * 31 + s.rev))
    }

    /// Modell wie ORSA es exportiert (verschoben), Pfad der STL und das eingelesene Netz.
    pub(crate) fn orsa_world_model() -> (String, Mesh, usize) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mslicer_mcp_sync_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Hook.stl");
        let mut m = testmodels::island_hook();
        m.translate(V3::new(30.0, -10.0, 5.0));
        meshkit::stl::write_binary(&path, &m).unwrap();
        let (read, _) = meshkit::stl::read_with_face_map(path.to_str().unwrap()).unwrap();
        (path.display().to_string(), read, m.faces.len())
    }

    pub(crate) fn fake_orsa(
        path: String,
        triangles: usize,
        state: std::sync::Arc<std::sync::Mutex<FakeOrsa>>,
    ) -> (u16, std::sync::mpsc::Receiver<serde_json::Value>) {
        crate::live::tests::fake_gui_with(move |v| {
            let st = state.lock().unwrap();
            match v["cmd"].as_str().unwrap() {
                "supports" => format!(
                    "ok {}",
                    serde_json::json!({
                        "model_id": 7, "name": "Hook", "triangles": triangles, "rotation_deg": st.rotation,
                        "rev": st.set.as_ref().map(|s| s.rev), "hash": orsa_hash(st.set.as_ref()),
                        "count": st.set.as_ref().map_or(0, |s| s.supports.len()),
                        "support_set": st.set.as_ref().map(|s| serde_json::json!({"geometry": supportgen::GEOMETRY_VERSION, "set": s})),
                    })
                ),
                "export_model" => format!(
                    "ok {}",
                    serde_json::json!({"path": path, "name": "Hook", "triangles": triangles, "id": 7, "visible_faces": []})
                ),
                _ => "ok".into(),
            }
        })
    }

    /// S1: Stützen aus dem ORSA-Menüband kennt die Sitzung ohne Zutun (Modell wird dazu geladen);
    /// unverändert kein erneutes Übernehmen; Änderungen im Menüband (Stütze gelöscht, alles
    /// gelöscht) kommen an; eigene Änderungen, die ORSA übernommen hat, bleiben (kein Pingpong).
    /// Rahmen: dieselben Stützen und dasselbe Druck-Netz wie in ORSA, keine Verschiebung.
    #[test]
    fn supports_from_orsa_sync() {
        let (path, exported, triangles) = orsa_world_model();
        // Menüband: Engine auf dem Netz in Weltlage, Drehung 0 (= Rahmen von export_model)
        let (ribbon, _) = supportgen::generate(&exported, [0.0; 3], &supportgen::Preset::Normal.params(), &Cosmetic::default());
        assert!(ribbon.supports.len() > 5);
        let state = std::sync::Arc::new(std::sync::Mutex::new(FakeOrsa { set: Some(ribbon.clone()), rotation: [0.0; 3] }));
        let (port, _rx) = fake_orsa(path, triangles, state.clone());
        let mut live = LiveLink::new(false, port, None);

        let mut s = Session::default();
        let note = s.sync_from_orsa(&mut live).expect("übernommen");
        assert!(note.contains(&format!("übernommen: {}", ribbon.supports.len())) && note.contains("geladen"), "{note}");
        assert_eq!(s.supports.as_ref().unwrap().supports, ribbon.supports, "identische Stützen");
        assert!(s.support_report.as_ref().unwrap().unsupported_islands.is_empty());
        assert!(s.support_risks().is_ok(), "Halt-Prüfung kennt die Stützen");
        assert_eq!(s.sync_from_orsa(&mut live), None, "unverändert");

        // Rahmen-Roundtrip: Szene an ORSA = Stand aus ORSA, Druck-Netz deckungsgleich
        let (_, scene) = s.live_scene().unwrap();
        let mut back = scene.support_set.clone().unwrap();
        back.rotation_deg = [0.0; 3]; // so übernimmt ORSA (`adopt_supports`)
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&ribbon).unwrap());
        let (want_model, want_sup) = supportgen::print_scene(&exported.oriented([0.0; 3]).0, &ribbon);
        let sup = scene.objects.iter().find(|o| o.role == Some("supports")).unwrap();
        let model = scene.objects.iter().find(|o| o.role == Some("model")).unwrap();
        assert_eq!(sup.mesh.vertices, want_sup.vertices);
        assert!((V3::from(model.mesh.bounds().min) - V3::from(want_model.bounds().min)).norm() < 1e-4);

        // Menüband: Nutzer löscht eine Stütze → neuer Stand gilt
        let gone = ribbon.supports[0].id;
        {
            let mut st = state.lock().unwrap();
            let set = st.set.as_mut().unwrap();
            set.remove(gone);
            set.rev += 1;
        }
        let note = s.sync_from_orsa(&mut live).unwrap();
        assert!(note.contains(&format!("übernommen: {}", ribbon.supports.len() - 1)) && !note.contains("geladen"), "{note}");
        assert!(s.supports.as_ref().unwrap().get(gone).is_none());

        // Claude ändert, ORSA übernimmt die Szene: Sitzung bleibt, kein erneutes Übernehmen
        let other = ribbon.supports[1].id;
        s.edit_supports(&[EditOp::Remove { id: other }]).unwrap();
        state.lock().unwrap().set = s.supports.clone();
        s.remember_orsa(&mut live);
        assert_eq!(s.sync_from_orsa(&mut live), None);
        assert!(s.supports.as_ref().unwrap().get(other).is_none());

        // Menüband: alle Stützen gelöscht
        state.lock().unwrap().set = None;
        let note = s.sync_from_orsa(&mut live).unwrap();
        assert!(note.contains("keine"), "{note}");
        assert!(s.supports.is_none() && s.support_risks().is_err());
        assert_eq!(s.sync_from_orsa(&mut live), None);

        // übernommene Lage (90° um X): Stützen im gedrehten Rahmen, Modell bleibt geladen
        s.analyze(Some([90.0, 0.0, 0.0]), None, None).unwrap();
        let (mut turned, _) = supportgen::generate(&exported, [90.0, 0.0, 0.0], &Default::default(), &Cosmetic::default());
        turned.rotation_deg = [0.0; 3];
        *state.lock().unwrap() = FakeOrsa { set: Some(turned.clone()), rotation: [90.0, 0.0, 0.0] };
        let note = s.sync_from_orsa(&mut live).unwrap();
        assert!(!note.contains("geladen"), "{note}");
        assert_eq!(s.rotation, [90.0, 0.0, 0.0]);
        let set = s.supports.as_ref().unwrap();
        assert_eq!((set.rotation_deg, &set.supports), ([90.0, 0.0, 0.0], &turned.supports));
        assert!(s.support_report.as_ref().unwrap().unsupported_islands.is_empty());

        // Nutzer dreht das Modell in ORSA anders: Modell neu laden (Lage wie in ORSA)
        state.lock().unwrap().rotation = [0.0, 0.0, 0.0];
        state.lock().unwrap().set = Some(ribbon.clone());
        let note = s.sync_from_orsa(&mut live).unwrap();
        assert!(note.contains("geladen"), "{note}");
        assert_eq!((s.rotation, s.applied_rotation), ([0.0; 3], [0.0; 3]));

        // Vorschau offen bzw. Modell aus Datei: kein Abgleich
        s.preview = true;
        state.lock().unwrap().set = None;
        assert_eq!(s.sync_from_orsa(&mut live), None);
        assert!(s.supports.is_some());
        let mut f = Session::default();
        f.load_mesh(&stl("cube"), None, None).unwrap();
        assert_eq!(f.sync_from_orsa(&mut live), None);
        // ORSA nicht erreichbar: wie bisher
        let mut none = LiveLink::new(false, 1, None);
        let mut e = Session::default();
        assert_eq!(e.sync_from_orsa(&mut none), None);
        assert!(e.mesh.is_none());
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
