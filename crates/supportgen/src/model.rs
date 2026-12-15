//! Stützen-Datenmodell v2 (Konzept Stützen v2, A1).
//!
//! Stützen sind **Daten**, nicht Geometrie: `SupportSet` beschreibt jede Stütze (Kontakt,
//! Maße, Landung, Herkunft, Sperre, stabile ID), den Raft und Querstreben. Das Druck-Netz
//! entsteht ausschließlich in [`crate::print_meshes`] – dieselbe Funktion für Verifikation,
//! Engine-Slice und ORSA (Anzeige, Picking, Slice).
//!
//! Koordinaten: **Analyse-Rahmen** (Modell um `rotation_deg` gedreht, XY zentriert, tiefster
//! Modellpunkt z = 0). Der Druck-Rahmen (Plattform z = 0) liegt um
//! [`SupportSet::model_z_offset`] tiefer.
//!
//! Serialisierung (serde/JSON): `version` = [`SUPPORT_SET_VERSION`]. v1-Daten (ohne `version`,
//! `raft`, `braces`, `base_diameter_mm` …) werden beim Lesen migriert; Daten einer neueren
//! Version werden abgelehnt.
//!
//! Stabilitätsregel: Erzeugungslogik (Paket 1/8) ändert dieses Modul nicht. Neue Felder nur
//! mit `#[serde(default)]` und Versionssprung.

use crate::SupportParams;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Aktuelle Version des serialisierten `SupportSet`.
pub const SUPPORT_SET_VERSION: u32 = 2;

/// Sperrradius um gesperrte Stützen beim Neu-Generieren (mm, 3D-Abstand der Kontakte).
pub const LOCK_RADIUS_MM: f32 = 1.0;

/// Herkunft einer Stütze.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Automatisch: Punkt auf einer Überhangfläche.
    Overhang,
    /// Automatisch: lokaler tiefster Punkt.
    Minimum,
    /// Automatisch: nach unten zeigende Kante.
    Edge,
    /// Automatisch: Restinsel aus der Verifikation.
    Island,
    /// Automatisch: Lastnachweis (Abzugskraft).
    Peel,
    /// Vom Nutzer gesetzt (ORSA).
    #[serde(alias = "user")]
    Manual,
    /// Vom Assistenten (Claude, `edit_supports`) gesetzt.
    #[serde(alias = "claude")]
    Assistant,
}

impl Source {
    /// Vom Generator erzeugt (nicht von Nutzer/Assistent).
    pub fn is_auto(self) -> bool {
        !matches!(self, Source::Manual | Source::Assistant)
    }

    /// Alltagsbegriff für die Anzeige (nie den Rohnamen zeigen).
    pub fn label_de(self) -> &'static str {
        match self {
            Source::Overhang => "Überhang",
            Source::Minimum => "tiefster Punkt",
            Source::Edge => "Kante",
            Source::Island => "Insel",
            Source::Peel => "Abzug",
            Source::Manual => "eigene",
            Source::Assistant => "Claude",
        }
    }
}

/// Wer eine Änderung (`apply_edits`) vornimmt.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    /// Nutzer in ORSA: neue Stützen `Manual`, geänderte/neue Stützen werden gesperrt.
    User,
    /// Claude: neue Stützen `Assistant`, keine automatische Sperre.
    Assistant,
}

impl Actor {
    pub fn source(self) -> Source {
        match self {
            Actor::User => Source::Manual,
            Actor::Assistant => Source::Assistant,
        }
    }
}

fn default_base_diameter() -> f32 {
    SupportParams::default().base_diameter_mm
}

/// Eine Stütze (Analyse-Rahmen, mm).
///
/// Landung: `on_model == false` → Fuß auf dem Raft (`landing.z = -raft.lift_mm`),
/// sonst auf dem Modell bei `landing`. Geometrie heute senkrecht (Kontakt und Landung haben
/// gleiches XY).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Support {
    /// Stabil über Bearbeiten/Verschieben/Neu-Generieren (gesperrte); nie wiederverwendet.
    pub id: u32,
    /// Kontaktpunkt auf der Modell-Unterseite.
    pub contact: [f32; 3],
    /// Flächennormale (nach außen, normiert) am Kontakt; `None` = unbekannt (v1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f32; 3]>,
    /// Landepunkt (z < 0 = Raft).
    pub landing: [f32; 3],
    /// Fuß steht auf dem Modell statt auf dem Raft.
    pub on_model: bool,
    /// Ø der Kontaktspitze (Narbengröße).
    pub tip_diameter_mm: f32,
    pub shaft_diameter_mm: f32,
    /// Ø des Fußes auf dem Raft (v1: aus `params.base_diameter_mm`).
    #[serde(default = "default_base_diameter")]
    pub base_diameter_mm: f32,
    pub source: Source,
    /// Kontakt liegt auf einer Sichtfläche.
    #[serde(default)]
    pub cosmetic: bool,
    /// Bleibt beim Neu-Generieren erhalten (Nutzer-/Claude-Entscheidung).
    #[serde(default)]
    pub locked: bool,
    /// Zone/Insel/Streben-Verbund (optional, vom Generator vergeben).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
}

impl Support {
    /// Senkrechte Länge Kontakt → Landung.
    pub fn length_mm(&self) -> f32 {
        self.contact[2] - self.landing[2]
    }
}

/// Querstrebe zwischen den Schäften zweier Stützen. Erzeugt die Engine nach jeder Erzeugung bzw.
/// Änderung neu (`braces::finalize`), nicht einzeln editierbar.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Brace {
    /// Stützen-IDs der beiden Enden.
    pub a: u32,
    pub b: u32,
    /// Höhe (Analyse-Rahmen) am Schaft von `a` bzw. `b`.
    pub z_mm: [f32; 2],
    pub diameter_mm: f32,
}

/// Raft (Grundplatte) – Umriss je Fuß-Gruppe eine konvexe Hülle der Pads (Fuß plus Rand),
/// einzelne Füße ein rundes Pad (`geometry::raft_outlines`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Raft {
    pub thickness_mm: f32,
    /// Rand um die Füße.
    pub margin_mm: f32,
    /// Abstand Raft-Oberkante → tiefster Modellpunkt.
    pub lift_mm: f32,
}

impl Raft {
    pub fn from_params(p: &SupportParams) -> Self {
        Self { thickness_mm: p.raft_thickness_mm, margin_mm: p.raft_margin_mm, lift_mm: p.lift_mm }
    }
}

/// Alle Stützen eines Modells (eine Rotation).
///
/// `params` hält die Einstellungen der Erzeugung; geometrisch wirken davon nur
/// `tip_length_mm`, `tip_penetration_mm` und `segments`. Raft-Maße stehen in `raft`,
/// Stützen-Maße je Stütze.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "SupportSetRepr")]
pub struct SupportSet {
    /// Immer [`SUPPORT_SET_VERSION`] nach dem Lesen.
    pub version: u32,
    pub rotation_deg: [f32; 3],
    pub params: SupportParams,
    pub supports: Vec<Support>,
    pub braces: Vec<Brace>,
    pub raft: Raft,
    /// Nächste freie ID (IDs werden nie wiederverwendet).
    pub next_id: u32,
    /// Änderungszähler (für Abgleich Engine ↔ ORSA); `apply_edits` erhöht ihn.
    pub rev: u64,
}

/// Unterschied zweier Stände (für Hervorhebung und Verlauf).
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct SupportDiff {
    pub added: Vec<u32>,
    pub removed: Vec<u32>,
    pub changed: Vec<u32>,
}

impl SupportDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

impl SupportSet {
    /// Leerer Satz; Raft aus `params`.
    pub fn new(rotation_deg: [f32; 3], params: SupportParams) -> Self {
        Self {
            version: SUPPORT_SET_VERSION,
            rotation_deg,
            raft: Raft::from_params(&params),
            params,
            supports: Vec::new(),
            braces: Vec::new(),
            next_id: 1,
            rev: 0,
        }
    }

    /// z-Versatz Analyse-Rahmen → Druck-Rahmen (Plattform z = 0).
    pub fn model_z_offset(&self) -> f32 {
        self.raft.thickness_mm + self.raft.lift_mm
    }

    /// Hängt `s` mit neuer ID an und liefert sie (`s.id` wird überschrieben).
    pub fn push(&mut self, mut s: Support) -> u32 {
        s.id = self.next_id;
        self.next_id += 1;
        self.supports.push(s);
        self.next_id - 1
    }

    pub fn get(&self, id: u32) -> Option<&Support> {
        self.supports.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Support> {
        self.supports.iter_mut().find(|s| s.id == id)
    }

    /// Entfernt eine Stütze samt ihrer Querstreben.
    pub fn remove(&mut self, id: u32) -> Option<Support> {
        let i = self.supports.iter().position(|s| s.id == id)?;
        self.braces.retain(|b| b.a != id && b.b != id);
        Some(self.supports.remove(i))
    }

    /// Entfernt alle Stützen, für die `keep` false liefert (samt Querstreben).
    pub fn retain(&mut self, mut keep: impl FnMut(&Support) -> bool) {
        let mut gone = Vec::new();
        self.supports.retain(|s| {
            let k = keep(s);
            if !k {
                gone.push(s.id);
            }
            k
        });
        self.braces.retain(|b| !gone.contains(&b.a) && !gone.contains(&b.b));
    }

    pub fn locked(&self) -> impl Iterator<Item = &Support> {
        self.supports.iter().filter(|s| s.locked)
    }

    /// Was sich gegenüber `before` geändert hat (nach ID).
    pub fn diff(&self, before: &SupportSet) -> SupportDiff {
        let mut d = SupportDiff::default();
        for s in &self.supports {
            match before.get(s.id) {
                None => d.added.push(s.id),
                Some(o) if o != s => d.changed.push(s.id),
                _ => {}
            }
        }
        d.removed = before.supports.iter().filter(|o| self.get(o.id).is_none()).map(|o| o.id).collect();
        d
    }
}

/// Lese-Form: deckt v1 (ohne `version`, `raft`, `braces`, `rev`) und v2 ab.
#[derive(Deserialize)]
struct SupportSetRepr {
    #[serde(default = "v1")]
    version: u32,
    rotation_deg: [f32; 3],
    #[serde(default)]
    params: SupportParams,
    #[serde(default)]
    supports: Vec<Support>,
    #[serde(default)]
    braces: Vec<Brace>,
    raft: Option<Raft>,
    next_id: Option<u32>,
    #[serde(default)]
    rev: u64,
}

fn v1() -> u32 {
    1
}

impl TryFrom<SupportSetRepr> for SupportSet {
    type Error = String;

    fn try_from(r: SupportSetRepr) -> Result<Self, String> {
        if r.version > SUPPORT_SET_VERSION {
            return Err(format!(
                "SupportSet v{} ist neuer als diese Engine (v{SUPPORT_SET_VERSION})",
                r.version
            ));
        }
        let mut supports = r.supports;
        if r.version < 2 {
            // v1: Fuß-Ø global aus den Parametern
            for s in &mut supports {
                s.base_diameter_mm = r.params.base_diameter_mm;
            }
        }
        let max_id = supports.iter().map(|s| s.id).max().unwrap_or(0);
        Ok(Self {
            version: SUPPORT_SET_VERSION,
            rotation_deg: r.rotation_deg,
            raft: r.raft.unwrap_or_else(|| Raft::from_params(&r.params)),
            params: r.params,
            supports,
            braces: r.braces,
            next_id: r.next_id.unwrap_or(1).max(max_id + 1),
            rev: r.rev,
        })
    }
}
