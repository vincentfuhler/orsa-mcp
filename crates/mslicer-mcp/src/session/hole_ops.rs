//! Ablauf- und Belüftungslöcher in der Sitzung (`suggest_holes`, `add_holes`, `remove_holes`).
//!
//! Modell aus ORSA: ORSA bohrt (Befehl `set_holes`, ein ⌘Z-Schritt) und ist die Quelle – danach
//! lädt die Sitzung das gebohrte Netz neu (`export_model`), damit Analyse, Stützen und Slicen
//! dreiecksgenau das Netz sehen, das ORSA zeigt und slict. Modell aus einer Datei: die Sitzung
//! bohrt selbst aus Original plus Löchern.

use anyhow::{Result, anyhow, bail, ensure};
use holes::{Frame, Hole, HolePurpose, HoleSuggestion, NEW_FACE, ZoneEffect};
use meshkit::V3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use supportgen::EditOp;

use super::Session;
use crate::live::LiveLink;

/// Höchstzahl neuer Löcher je `add_holes`.
pub const MAX_ADD: usize = 4;

/// Loch im Analyse-Rahmen, wie `suggest_holes` es liefert (Felder können direkt übernommen werden).
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct HoleInput {
    /// Mitte der Öffnung an der Außenfläche (Analyse-Rahmen, mm)
    pub at_mm: [f32; 3],
    /// Bohrrichtung von der Öffnung in das Modell (Analyse-Rahmen)
    pub dir: [f32; 3],
    /// Durchmesser (mm), Standard 3,0
    pub diameter_mm: Option<f32>,
    /// Tiefe ab der Öffnung (mm) – durch die Wand bis in die Mulde
    pub depth_mm: f32,
    /// drain | vent (Standard drain)
    pub purpose: Option<HolePurpose>,
}

/// Loch zur Anzeige: ID, Analyse-Rahmen (aktuelle Lage), Seite der Öffnung.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct HoleView {
    pub id: u32,
    pub at_mm: [f32; 3],
    pub dir: [f32; 3],
    pub diameter_mm: f32,
    pub depth_mm: f32,
    pub purpose: HolePurpose,
    /// Seite der Öffnung (oben, unten, vorne …) in der aktuellen Lage
    pub side: String,
}

/// Mulden nach einer Änderung (Analyse in der aktuellen Lage).
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PocketSummary {
    /// Saugnäpfe: größte Fläche je Mulde (mm²)
    pub suction_cups_mm2: Vec<f32>,
    /// Harzfallen: Volumen (mm³)
    pub resin_traps_mm3: Vec<f32>,
    /// Geschlossene Hohlräume: Volumen (mm³)
    pub closed_cavities_mm3: Vec<f32>,
}

/// Ergebnis von `suggest_holes`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct HoleReport {
    pub rotation_deg: [f32; 3],
    /// Vorschläge (Index = `suggestions` in add_holes)
    pub suggestions: Vec<HoleSuggestion>,
    /// Schon gebohrte Löcher
    pub existing: Vec<HoleView>,
    pub pockets: PocketSummary,
    /// Vorher/Nachher je Mulde, wenn alle Vorschläge gebohrt würden (auf einer Kopie gerechnet)
    pub effects: Vec<ZoneEffect>,
    /// Vorschläge liegen in ORSA als Vorschau (Bohren/Verwerfen), Netz unverändert
    pub preview_in_orsa: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Ergebnis von `add_holes` / `remove_holes`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct HoleChange {
    pub holes: Vec<HoleView>,
    pub added: Vec<u32>,
    pub removed: Vec<u32>,
    /// Stützen, deren Kontakt im Loch lag (verworfen)
    pub removed_supports: usize,
    pub volume_before_mm3: f32,
    pub volume_mm3: f32,
    /// Mulden danach
    pub pockets: PocketSummary,
    /// Vorher/Nachher je betroffener Mulde („Harzfalle behoben – 1 Loch Ø 3 mm“)
    pub effects: Vec<ZoneEffect>,
    /// Stützen danach neu erzeugt (Anzahl), im selben ⌘Z-Schritt wie die Löcher
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regenerated_supports: Option<usize>,
    /// Risikokarte danach (Ampel), falls Stützen da sind
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risks: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

fn r3(v: [f32; 3]) -> [f32; 3] {
    v.map(|x| (x * 1000.0).round() / 1000.0)
}

impl Session {
    fn frame(&self) -> Result<Frame> {
        Ok(Frame::of(self.mesh()?, self.rotation))
    }

    fn hole_views(&self) -> Result<Vec<HoleView>> {
        let f = self.frame()?;
        Ok(self
            .holes
            .iter()
            .map(|h| {
                let a = f.hole_to_analysis(h);
                HoleView {
                    id: h.id,
                    at_mm: r3(a.at_mm),
                    dir: r3(a.dir),
                    diameter_mm: h.diameter_mm,
                    depth_mm: h.depth_mm,
                    purpose: h.purpose,
                    side: holes::side_label(-V3::from(a.dir)).into(),
                }
            })
            .collect())
    }

    /// Analyse der aktuellen Lage (Standardwerte, Sichtflächen) – für Vorschläge und als Grundlage
    /// der Risikokarte, wenn sie passt.
    fn fresh_analysis(&mut self) -> Result<analyze::Analysis> {
        let a = analyze::analyze(self.mesh()?, self.rotation, &analyze::AnalysisParams::default(), &self.effective_cosmetic());
        self.risk_analysis = Some(a.clone());
        Ok(a)
    }

    fn pockets(a: &analyze::Analysis) -> PocketSummary {
        let r1 = |x: f32| (x * 10.0).round() / 10.0;
        PocketSummary {
            suction_cups_mm2: a.suction_cups.iter().map(|p| r1(p.max_area_mm2)).collect(),
            resin_traps_mm3: a.resin_traps.iter().map(|p| r1(p.volume_mm3)).collect(),
            closed_cavities_mm3: a.closed_cavities.iter().map(|p| r1(p.volume_mm3)).collect(),
        }
    }

    /// `suggest_holes`: Vorschläge zur aktuellen Lage für Saugnäpfe, Harzfallen und Hohlräume.
    /// `preview`: Vorschläge in ORSA als Vorschau ablegen (Standard: an, wenn das Modell aus ORSA
    /// stammt) – ORSA zeigt sie mit „Bohren“/„Verwerfen“, das Netz bleibt unverändert.
    pub fn suggest_holes(&mut self, live: &mut LiveLink, preview: Option<bool>) -> Result<HoleReport> {
        if self.preview {
            bail!("Lage ist erst als Vorschau gezeigt – Löcher erst nach dem Übernehmen vorschlagen");
        }
        let a = self.fresh_analysis()?;
        let s = holes::suggest_holes(self.mesh()?, self.rotation, &a, &self.effective_cosmetic());
        let mut notes = Vec::new();
        let covered = |kind: analyze::PocketKind, i: usize| s.iter().any(|h| h.zone.kind == kind && h.zone.index == i);
        for (i, p) in a.closed_cavities.iter().enumerate().filter(|(_, p)| p.volume_mm3 >= 50.0) {
            if !covered(analyze::PocketKind::ClosedCavity, i) {
                notes.push(format!("Hohlraum {:.0} mm³: kein Ort ohne Sichtfläche bzw. mit passender Wand gefunden", p.volume_mm3));
            }
        }
        for (i, p) in a.resin_traps.iter().enumerate().filter(|(_, p)| p.volume_mm3 >= 100.0) {
            if !covered(analyze::PocketKind::ResinTrap, i) {
                notes.push(format!("Harzfalle {:.0} mm³: kein geeigneter Ort – kippen", p.volume_mm3));
            }
        }
        for (i, p) in a.suction_cups.iter().enumerate().filter(|(_, p)| p.max_area_mm2 >= 10.0 && !p.becomes_closed) {
            if !covered(analyze::PocketKind::SuctionCup, i) {
                notes.push(format!("Saugnapf {:.0} mm²: kein geeigneter Ort – kippen", p.max_area_mm2));
            }
        }
        // Nachher auf einer gebohrten Kopie (exakt wie nach dem Bohren, Netz bleibt)
        let frame = self.frame()?;
        let first = holes::next_id(&self.holes);
        let new: Vec<Hole> = s.iter().enumerate().map(|(i, h)| h.to_hole(first + i as u32, &frame)).collect();
        let effects = match new.is_empty() {
            true => Vec::new(),
            false => holes::preview_effects_in(self.mesh()?, self.rotation, &new, &a, &self.effective_cosmetic(), self.lang)?.0,
        };
        let linked = self.mslicer.as_ref().and_then(|m| m.id);
        let mut preview_in_orsa = false;
        if let Some(id) = linked.filter(|_| preview.unwrap_or(true) && !new.is_empty()) {
            // Rahmen von export_model = Modellrahmen der Sitzung
            let cmd = serde_json::json!({"cmd": "hole_preview", "id": id, "holes": new, "effects": effects, "regenerate_supports": true});
            match live.request(cmd) {
                Ok(_) => preview_in_orsa = true,
                Err(e) => notes.push(format!("Vorschau in ORSA nicht möglich: {e:#}")),
            }
        }
        self.hole_suggestions = Some((self.rotation, s.clone()));
        Ok(HoleReport {
            rotation_deg: self.rotation,
            suggestions: s,
            existing: self.hole_views()?,
            pockets: Self::pockets(&a),
            effects,
            preview_in_orsa,
            notes,
        })
    }

    /// `add_holes`: neue Löcher (Analyse-Rahmen bzw. Indizes aus dem letzten `suggest_holes`).
    /// `regenerate`: vorhandene Stützen danach neu erzeugen (Standard; sonst nur Stützen im Loch
    /// verwerfen).
    pub fn add_holes(&mut self, live: &mut LiveLink, input: &[HoleInput], suggestions: &[usize], regenerate: bool) -> Result<HoleChange> {
        let n = input.len() + suggestions.len();
        ensure!(n > 0, "keine Löcher angegeben (holes oder suggestions)");
        ensure!(n <= MAX_ADD, "höchstens {MAX_ADD} Löcher je Aufruf ({n} angegeben)");
        self.check_applied(None)?;
        let frame = self.frame()?;
        let mut new: Vec<Hole> = Vec::new();
        let mut id = holes::next_id(&self.holes);
        for &i in suggestions {
            let (rot, list) = self.hole_suggestions.as_ref().ok_or_else(|| anyhow!("zuerst suggest_holes"))?;
            ensure!(*rot == self.rotation, "Vorschläge gehören zu einer anderen Lage – suggest_holes neu");
            let s = list.get(i).ok_or_else(|| anyhow!("Vorschlag {i} gibt es nicht ({} Vorschläge)", list.len()))?;
            new.push(s.to_hole(id, &frame));
            id += 1;
        }
        for h in input {
            let a = Hole {
                id,
                at_mm: h.at_mm,
                dir: h.dir,
                diameter_mm: h.diameter_mm.unwrap_or(holes::DEFAULT_DIAMETER_MM),
                depth_mm: h.depth_mm,
                purpose: h.purpose.unwrap_or(HolePurpose::Drain),
            };
            a.validate()?;
            new.push(frame.hole_to_model(&a));
            id += 1;
        }
        let added: Vec<u32> = new.iter().map(|h| h.id).collect();
        let mut list = self.holes.clone();
        list.extend(new.iter().cloned());
        let mut change = self.apply_holes(live, list, &new, regenerate)?;
        change.added = added;
        Ok(change)
    }

    /// `remove_holes`: Löcher entfernen (`ids`, oder alle).
    pub fn remove_holes(&mut self, live: &mut LiveLink, ids: &[u32], all: bool, regenerate: bool) -> Result<HoleChange> {
        self.check_applied(None)?;
        ensure!(!self.holes.is_empty(), "Das Modell hat keine Löcher");
        let removed: Vec<u32> = match all {
            true => self.holes.iter().map(|h| h.id).collect(),
            false => {
                ensure!(!ids.is_empty(), "ids angeben oder all: true");
                for id in ids {
                    ensure!(self.holes.iter().any(|h| h.id == *id), "Loch {id} gibt es nicht");
                }
                ids.to_vec()
            }
        };
        let list: Vec<Hole> = self.holes.iter().filter(|h| !removed.contains(&h.id)).cloned().collect();
        let gone: Vec<Hole> = self.holes.iter().filter(|h| removed.contains(&h.id)).cloned().collect();
        let mut change = self.apply_holes(live, list, &gone, regenerate)?;
        change.removed = removed;
        Ok(change)
    }

    /// Neue Lochliste (Modellrahmen) anwenden: bohren (ORSA bzw. selbst), Stützen im Loch
    /// verwerfen, Analyse und Risikokarte neu.
    /// `changed`: hinzugefügte bzw. entfernte Löcher (für Vorher/Nachher).
    fn apply_holes(&mut self, live: &mut LiveLink, list: Vec<Hole>, changed: &[Hole], regenerate: bool) -> Result<HoleChange> {
        let volume_before = self.mesh()?.volume();
        let before = self.fresh_analysis()?;
        let frame_before = self.frame()?;
        let changed_in_frame: Vec<Hole> = changed.iter().map(|h| frame_before.hole_to_analysis(h)).collect();
        let support_params = self.supports.as_ref().map(|s| s.params.clone());
        let mut notes = Vec::new();
        let removed_supports;
        match self.mslicer.as_ref().and_then(|m| m.id) {
            Some(id) => {
                // Stützen erzeugt die Sitzung danach selbst neu (gleiche Engine) und schickt sie per
                // Szene – ORSA nimmt sie in denselben ⌘Z-Schritt auf wie die Löcher
                let cmd = serde_json::json!({"cmd": "set_holes", "id": id, "holes": list, "regenerate_supports": false});
                let reply = live.request(cmd)?;
                removed_supports = reply["removed_supports"].as_u64().unwrap_or(0) as usize;
                // ORSA ist die Quelle: gebohrtes Netz und Stützen von dort
                let export = live.request(serde_json::json!({"cmd": "export_model", "id": id}))?;
                let cosmetic = self.cosmetic.clone();
                self.load_from_mslicer(&export, Some(cosmetic))?;
                if let Some(n) = self.sync_from_orsa(live) {
                    notes.push(n);
                }
                notes.push("Modell aus ORSA neu geladen – die aktuelle Lage gilt jetzt als [0, 0, 0]".into());
            }
            None => {
                removed_supports = self.drill_locally(list)?;
            }
        }
        let mut regenerated_supports = None;
        if let (true, Some(params)) = (regenerate, support_params) {
            let rep = self.generate_supports(None, Some(params))?;
            regenerated_supports = Some(rep.count);
        }
        let a = self.fresh_analysis()?;
        if self.supports.is_some() {
            self.update_risks()?;
        }
        // Vorher/Nachher: Der Analyse-Rahmen hängt nur von der Drucklage ab (XY-Mitte, Unterkante),
        // nach dem Neuladen aus ORSA (Lage 0 = dieselbe Drucklage) also derselbe wie vorher
        let effects = holes::zone_effects_in(&before, &a, &changed_in_frame, self.lang);
        self.hole_suggestions = None;
        let info_mesh = self.mesh()?.clone();
        if let Some(info) = self.mesh_info.as_mut() {
            info.triangles = info_mesh.faces.len();
            info.vertices = info_mesh.vertices.len();
            info.volume_mm3 = info_mesh.volume();
            info.topology = info_mesh.edge_report();
        }
        Ok(HoleChange {
            holes: self.hole_views()?,
            added: Vec::new(),
            removed: Vec::new(),
            removed_supports,
            volume_before_mm3: (volume_before * 10.0).round() / 10.0,
            volume_mm3: (self.mesh()?.volume() * 10.0).round() / 10.0,
            pockets: Self::pockets(&a),
            effects,
            regenerated_supports,
            risks: self.risks.as_ref().map(|r| r.tag()),
            notes,
        })
    }

    /// Modell aus einer Datei: aus dem Original neu bohren; Sichtflächen und Stützen folgen.
    /// Liefert die Zahl verworfener Stützen.
    fn drill_locally(&mut self, list: Vec<Hole>) -> Result<usize> {
        let current = self.mesh()?.clone();
        let original = self.original.clone().unwrap_or_else(|| current.clone());
        let (mesh, origin) = holes::drill_mapped(&original, &list)?;
        // Sichtflächen (Indizes in `mesh`) über das Original ins neue Netz
        if !self.picked.is_empty() {
            let to_orig = |f: u32| match &self.face_origin {
                Some(o) => o.get(f as usize).copied().filter(|&x| x != NEW_FACE),
                None => Some(f),
            };
            let picked: Vec<Vec<u32>> = self
                .picked
                .iter()
                .map(|r| {
                    let orig: std::collections::HashSet<u32> = r.iter().filter_map(|&f| to_orig(f)).collect();
                    (0..origin.len() as u32).filter(|&i| orig.contains(&origin[i as usize])).collect()
                })
                .filter(|r: &Vec<u32>| !r.is_empty())
                .collect();
            self.picked = picked;
        }
        // Stützen mit Kontakt im Loch (Rahmen der Stützen = Analyse-Rahmen vor dem Bohren)
        let mut removed = 0;
        if let Some(set) = self.supports.clone() {
            let frame = Frame::of(&current, set.rotation_deg);
            let in_frame: Vec<Hole> = list.iter().map(|h| frame.hole_to_analysis(h)).collect();
            let ops: Vec<EditOp> = set
                .supports
                .iter()
                .filter(|s| in_frame.iter().any(|h| h.contains(V3::from(s.contact), s.tip_diameter_mm * 0.5 + 0.2)))
                .map(|s| EditOp::Remove { id: s.id })
                .collect();
            removed = ops.len();
            let mut tmp = set;
            let rep = supportgen::apply_edits(&mesh, &mut tmp, &ops, &self.effective_cosmetic(), supportgen::Actor::Assistant)
                .map_err(|e| anyhow!(e))?;
            self.supports = Some(tmp);
            self.support_report = Some(rep);
        }
        self.original = (!list.is_empty()).then_some(original);
        self.face_origin = (!list.is_empty()).then_some(origin);
        self.holes = list;
        self.mesh = Some(mesh);
        self.analysis = None;
        self.risk_analysis = None;
        self.risks = None;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::stl;
    use super::*;

    /// Becher (Datei): vorschlagen, bohren, Saugnapf weg; Stütze im Loch verworfen; entfernen
    /// stellt das Original her. Mehr als 4 Löcher je Aufruf: Fehler.
    #[test]
    fn file_model_suggest_add_remove() {
        let mut live = LiveLink::new(false, 1, None);
        let mut s = Session::default();
        s.load_mesh(&stl("cup"), None, None).unwrap();
        s.analyze(Some([0.0; 3]), None, None).unwrap();
        s.generate_supports(None, None).unwrap();
        let before = s.mesh.as_ref().unwrap().clone();
        let rep = s.suggest_holes(&mut live, None).unwrap();
        assert_eq!(rep.suggestions.len(), 1, "{rep:#?}");
        assert_eq!(rep.pockets.suction_cups_mm2.len(), 1);
        assert!(!rep.preview_in_orsa, "Datei: keine Vorschau in ORSA");
        assert!(rep.effects.len() == 1 && rep.effects[0].fixed(), "{:?}", rep.effects);
        assert_eq!(s.mesh.as_ref().unwrap().faces.len(), before.faces.len(), "Vorschlag bohrt nicht");
        // eine Stütze genau unter das Loch setzen: muss verworfen werden
        let at = rep.suggestions[0].at_mm;
        s.edit_supports(&[EditOp::Add { x: at[0], y: at[1], z: None, tip_diameter_mm: None, shaft_diameter_mm: None }]).unwrap();
        let n = s.supports.as_ref().unwrap().supports.len();
        let c = s.add_holes(&mut live, &[], &[0], false).unwrap();
        assert_eq!(c.added, vec![1]);
        assert_eq!(c.effects.len(), 1);
        assert!(c.effects[0].result_text.starts_with("Saugnapf behoben – 1 Loch Ø 3 mm"), "{:?}", c.effects);
        assert!(c.regenerated_supports.is_none());
        assert!(c.removed_supports >= 1, "{c:#?}");
        assert_eq!(s.supports.as_ref().unwrap().supports.len(), n - c.removed_supports);
        assert!(c.pockets.suction_cups_mm2.is_empty(), "{c:#?}");
        assert!(c.volume_mm3 < c.volume_before_mm3);
        assert!(c.risks.is_some());
        assert_eq!(c.holes[0].side, "unten");
        assert!(s.mesh.as_ref().unwrap().edge_report().watertight);

        let too_many: Vec<HoleInput> = (0..5)
            .map(|i| HoleInput { at_mm: [i as f32, 0.0, 0.0], dir: [0.0, 0.0, 1.0], diameter_mm: None, depth_mm: 3.0, purpose: None })
            .collect();
        assert!(s.add_holes(&mut live, &too_many, &[], true).unwrap_err().to_string().contains("höchstens 4"));

        let c = s.remove_holes(&mut live, &[], true, true).unwrap();
        assert!(c.regenerated_supports.is_some_and(|n| n > 0), "Stützen neu erzeugt");
        assert_eq!(c.removed, vec![1]);
        assert!(s.holes.is_empty());
        let m = s.mesh.as_ref().unwrap();
        assert_eq!((m.vertices.len(), m.faces.len()), (before.vertices.len(), before.faces.len()));
        assert_eq!(c.pockets.suction_cups_mm2.len(), 1, "Saugnapf wieder da");
    }

    /// Fake-ORSA mit Löchern: `set_holes` bohrt (wie ORSA) und schreibt das gebohrte Netz als
    /// Export; `undo` stellt den Stand davor her (wie ⌘Z).
    struct FakeHoles {
        path: std::path::PathBuf,
        original: meshkit::Mesh,
        holes: Vec<Hole>,
        before: Vec<Vec<Hole>>,
        triangles: usize,
    }

    impl FakeHoles {
        fn write(&mut self) {
            let m = holes::drill(&self.original, &self.holes).unwrap();
            meshkit::stl::write_binary(&self.path, &m).unwrap();
            self.triangles = m.faces.len();
        }
    }

    /// Live-Abgleich: Claude bohrt → ORSA hat das Loch (gebohrtes Netz, ein Schritt); ⌘Z in ORSA
    /// → beim nächsten Werkzeug sieht die Sitzung das ungebohrte Netz und keine Löcher.
    #[test]
    fn orsa_drills_and_undo_is_seen() {
        use std::sync::{Arc, Mutex};
        let dir = std::env::temp_dir().join(format!("orsa_mcp_holes_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut original = testmodels::cup();
        original.translate(V3::new(20.0, -5.0, 3.0)); // Weltlage wie export_model
        let mut fake = FakeHoles { path: dir.join("Becher.stl"), original, holes: vec![], before: vec![], triangles: 0 };
        fake.write();
        let state = Arc::new(Mutex::new(fake));
        let st = state.clone();
        let (port, rx) = crate::live::tests::fake_gui_with(move |v| {
            let mut f = st.lock().unwrap();
            match v["cmd"].as_str().unwrap() {
                "export_model" => format!(
                    "ok {}",
                    serde_json::json!({"path": f.path, "name": "Becher", "triangles": f.triangles, "id": 7,
                        "visible_faces": [], "holes": f.holes, "holes_hash": holes::holes_hash(&f.holes)})
                ),
                "supports" => format!(
                    "ok {}",
                    serde_json::json!({"model_id": 7, "name": "Becher", "triangles": f.triangles, "rotation_deg": [0, 0, 0],
                        "hash": "none", "support_set": null, "holes_hash": holes::holes_hash(&f.holes)})
                ),
                "set_holes" => {
                    let list: Vec<Hole> = serde_json::from_value(v["holes"].clone()).unwrap();
                    let prev = std::mem::replace(&mut f.holes, list);
                    f.before.push(prev);
                    f.write();
                    format!("ok {}", serde_json::json!({"holes": f.holes.len(), "triangles": f.triangles, "removed_supports": 0}))
                }
                _ => "ok".into(),
            }
        });
        let mut live = LiveLink::new(false, port, None);
        let mut s = Session::default();
        let export = live.request(serde_json::json!({"cmd": "export_model"})).unwrap();
        s.load_from_mslicer(&export, None).unwrap();
        let t0 = s.mesh.as_ref().unwrap().faces.len();
        let rep = s.suggest_holes(&mut live, None).unwrap();
        assert_eq!(rep.suggestions.len(), 1);
        assert!(rep.preview_in_orsa, "{rep:#?}");
        assert!(state.lock().unwrap().holes.is_empty(), "Vorschau bohrt nicht");
        let c = s.add_holes(&mut live, &[], &[0], true).unwrap();
        assert_eq!((c.added.clone(), s.holes.len()), (vec![1], 1));
        assert!(c.pockets.suction_cups_mm2.is_empty(), "{c:#?}");
        {
            let f = state.lock().unwrap();
            assert_eq!(f.holes.len(), 1, "ORSA hat das Loch");
            assert_eq!(s.mesh.as_ref().unwrap().faces.len(), f.triangles, "Sitzung = gebohrtes Netz aus ORSA");
            // Loch im Rahmen von ORSA (Weltlage) liegt unter dem Becherboden
            let h = &f.holes[0];
            assert!((h.at_mm[0] - 20.0).abs() < 0.5 && (h.at_mm[1] + 5.0).abs() < 0.5 && (h.at_mm[2] - 3.0).abs() < 0.1, "{h:?}");
        }
        let cmds: Vec<String> = rx.try_iter().map(|v| v["cmd"].as_str().unwrap().to_owned()).collect();
        assert!(cmds.contains(&"set_holes".to_owned()) && cmds.contains(&"hole_preview".to_owned()), "{cmds:?}");
        assert_eq!(s.sync_from_orsa(&mut live), None, "unverändert");

        // ⌘Z in ORSA
        {
            let mut f = state.lock().unwrap();
            f.holes = f.before.pop().unwrap();
            f.write();
        }
        let note = s.sync_from_orsa(&mut live).expect("Änderung erkannt");
        assert!(note.contains("Löcher in ORSA geändert (jetzt 0)"), "{note}");
        assert!(s.holes.is_empty());
        assert_eq!(s.mesh.as_ref().unwrap().faces.len(), t0);
        let rep = s.suggest_holes(&mut live, Some(false)).unwrap();
        assert_eq!(rep.pockets.suction_cups_mm2.len(), 1, "Saugnapf wieder da");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
