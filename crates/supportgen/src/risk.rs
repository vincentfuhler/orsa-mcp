//! Risikokarte (Konzept Stützen v2, C): Kennzahlen je Zone mit Ampelstufe, Ort, Alltagstext
//! und vorgeschlagenen `EditOp`s.
//!
//! | Kennzahl | Messung |
//! |---|---|
//! | Spannweite | je Schicht: neu hinzukommende Modellpixel (ohne Modell darunter) → Abstand zum nächsten Halt (Modell darunter oder Stützenspitze), exakte euklidische Distanztransformation (Felzenszwalb & Huttenlocher 2012) |
//! | Fläche je Spitze | Unterseiten (θ < `soft_angle_deg`) fein abgetastet, projizierte Fläche dem nächsten Kontakt zugeordnet ÷ Spitzenquerschnitt (≙ 1/q lokal) |
//! | Schlankheit | freie Länge (Kontakt → Landung bzw. Querstrebe) ÷ Schaft-Ø |
//! | Lange Stützen | längste Stütze Kontakt → Landung (mm), auch mit Querstreben |
//! | Halt-Quote | q(z) wie im Lastnachweis der Erzeugung |
//! | Sichtfläche | Kontakte auf Sichtflächen, nicht vom Nutzer gesperrt |
//! | Inseln | Verifikation (Report) |
//! | Flache Unterseite | größte zusammenhängende, fast waagrechte Abwärtsfläche (mm²) bzw. Stützenzahl |
//! | Saugnapf | `Analysis::suction_cups`: größte Fläche zur Folie (mm²) |
//! | Geschlossener Hohlraum | `Analysis::closed_cavities`: Volumen (mm³), orientierungsunabhängig |
//! | Harzfalle | `Analysis::resin_traps`: Volumen (mm³) |
//! | Abzugsfläche | `CrossSection::max_peel_area_mm2` (Querschnitt + Saugnapf, mm²) |
//!
//! Die vier letzten stammen aus der Druckbarkeitsanalyse (`analyze`, gleiche Rotation, Standard-
//! Parameter wie das Werkzeug `analyze`) – dieselben Zahlen, die Claude liest. Einzige Quelle der
//! Risikokarte für die Halt-Karte des MCP, `support_risks` und ORSA: [`risks_full`].
//!
//! Schwellen: [`RiskThresholds`] – Startwerte, **unkalibriert** (Konzept E).

use crate::placement::{self, MIN_PEEL_AREA_MM2, Points, down_angle_deg, tip_area};
use crate::{EditOp, SupportReport, SupportSet, model_voxel};
use analyze::components::label;
use analyze::{Analysis, AnalysisParams, Cosmetic, Pocket};
use analyze::raster::{Grid, rasterize};
use meshkit::{Aabb, Mesh, V3, rays::VerticalIndex};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Ampelstufe.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Green,
    Yellow,
    Red,
}

impl Level {
    /// Anzeige (verspricht keinen Druckerfolg).
    pub fn label_de(self) -> &'static str {
        match self {
            Level::Green => "Keine Risiken erkannt",
            Level::Yellow => "Prüfen",
            Level::Red => "Kritisch",
        }
    }

    /// Ton einer Kartenzeile im Live-Kanal (`[Bezeichnung, Wert, Ton]`): Rot `"bad"`, Gelb
    /// `"warn"`, Grün `"ok"` – ORSA färbt Text und Ampelpunkt danach.
    pub fn tone(self) -> &'static str {
        match self {
            Level::Green => "ok",
            Level::Yellow => "warn",
            Level::Red => "bad",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum RiskKind {
    /// Kragarm/Spannweite: Abstand Überhang → nächster Halt (mm).
    Span,
    /// Projizierte Fläche je Spitze ÷ Spitzenquerschnitt (≙ 1/q lokal).
    TipLoad,
    /// Freie Länge ÷ Schaft-Ø.
    Slender,
    /// Lange Stützen (Kontakt → Landung, mm): kippeln/schwingen auch verstrebt – flacher kippen.
    LongSupport,
    /// Halt-Quote q(z) in % (Lastnachweis).
    Hold,
    /// Kontakte auf Sichtflächen (ohne Zustimmung).
    Cosmetic,
    /// Inseln ohne Halt nach der Verifikation.
    Island,
    /// Große flache Unterseite (Stützenteppich, hohe Abzugskraft): besser kippen.
    FlatUnderside,
    /// Saugnapf (Analyse): zur Folie offene Mulde, größte Fläche in mm².
    SuctionCup,
    /// Geschlossener Hohlraum (Analyse): eingeschlossenes Harz, Volumen in mm³.
    ClosedVoid,
    /// Harzfalle (Analyse): Harz läuft beim Heben nicht ab, Volumen in mm³.
    ResinTrap,
    /// Größte Abzugsfläche (Analyse: Querschnitt + Saugnapf) in mm².
    PeelArea,
}

impl RiskKind {
    /// Risiko aus der Druckbarkeitsanalyse (nicht aus den Stützen).
    pub fn from_analysis(self) -> bool {
        matches!(self, RiskKind::SuctionCup | RiskKind::ClosedVoid | RiskKind::ResinTrap | RiskKind::PeelArea)
    }
}

/// Vorschlag zur Behebung.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Fix {
    /// Stütze nahe diesem Punkt ergänzen (Analyse-Rahmen).
    AddNear { x: f32, y: f32, z: f32 },
    /// Spitze bzw. Schaft dieser Stützen verstärken.
    Thicken { ids: Vec<u32> },
    /// Querstreben zwischen diesen Stützen (erzeugt die Engine selbst; derzeit nicht vorgeschlagen).
    Brace { ids: Vec<u32> },
    /// Lage ändern (Kippen) oder anderes Preset.
    Tilt,
    /// Nutzer fragen (z. B. Narbe auf Sichtfläche zulassen?).
    AskUser,
    /// Ablauf- bzw. Belüftungsloch im CAD vorsehen (Lage hilft nicht).
    CadHole,
}

/// Schwellen [Gelb ab, Rot ab] – Startwerte, zentral, kalibrierbar je Harz (Konzept E).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(default)]
pub struct RiskThresholds {
    /// `false`, bis echte Drucke die Werte bestätigt haben → Anzeige „unkalibriert“.
    pub calibrated: bool,
    /// Spannweite in mm: Gelb über `[0]`, Rot über `[1]`.
    pub span_mm: [f32; 2],
    /// Fläche je Spitze (projizierte Fläche ÷ Spitzenquerschnitt): Gelb über `[0]`, Rot über `[1]`.
    pub area_per_tip: [f32; 2],
    /// Schlankheit (freie Länge ÷ Schaft-Ø): Gelb über `[0]`, Rot über `[1]`.
    pub slenderness: [f32; 2],
    /// Länge der längsten Stütze (mm): Gelb ab `[0]`, Rot über `[1]` – mit und ohne Streben
    /// (die Länge selbst ist das Risiko, nicht nur die Schlankheit).
    pub support_length_mm: [f32; 2],
    /// Halt-Quote als Vielfaches von `min_hold_pct`: Gelb unter `[0]`, Rot unter `[1]`.
    pub hold_of_min: [f32; 2],
    /// Flache Unterseite: Neigung gegen die Waagrechte (Grad), bis zu der eine nach unten
    /// zeigende Fläche als „flach“ gilt.
    pub flat_tilt_deg: f32,
    /// Flache Unterseite: Gelb ab dieser zusammenhängenden Fläche (mm², nur Gelb).
    pub flat_underside_mm2: f32,
    /// Flache Unterseite: Gelb auch über dieser Stützenzahl, sofern eine flache Fläche von
    /// mindestens `flat_underside_min_mm2` da ist (sonst wäre „flache Unterseite“ falsch).
    pub flat_underside_supports: usize,
    pub flat_underside_min_mm2: f32,
    /// Saugnapf, größte Fläche (mm²): Gelb ab `[0]`, Rot ab `[1]`.
    pub suction_cup_mm2: [f32; 2],
    /// Geschlossener Hohlraum, Volumen (mm³): Rot ab diesem Wert (Ablauflöcher).
    pub closed_void_mm3: f32,
    /// Harzfalle, Volumen (mm³): Gelb ab `[0]`, Rot ab `[1]`.
    pub resin_trap_mm3: [f32; 2],
    /// Größte Abzugsfläche (mm²): Gelb ab `[0]`, Rot über `[1]`.
    pub peel_area_mm2: [f32; 2],
}

impl Default for RiskThresholds {
    fn default() -> Self {
        Self {
            calibrated: false,
            span_mm: [1.5, 3.0],
            area_per_tip: [70.0, 130.0],
            slenderness: [25.0, 40.0],
            // aus CLAUDE.md (`max_support_length_mm`: OK < 40, Handeln bis 60, > 60 Abbruch),
            // unkalibriert
            support_length_mm: [40.0, 60.0],
            hold_of_min: [1.0, 0.5],
            // Startwerte, unkalibriert: Der 20-mm-Testwürfel (400 mm², ~90 Stützen) ist der
            // Normalfall „flach gestützt“ und bleibt grün; ab ~25 × 25 mm (600 mm², > 100
            // Stützen bei 2,5 mm Raster) überwiegen Stützenteppich, Narben und Abzugskraft – ein
            // Kippen um 30–45° ist dann meist besser (CLAUDE.md: „große flache Unterseiten …
            // lieber kippen“). 500 Stützen ≙ ~2.500 mm² Unterseite: Auslöser für zerklüftete
            // flache Flächen, die einzeln unter 600 mm² bleiben (z. B. Schale mit Rippen).
            flat_tilt_deg: 10.0,
            flat_underside_mm2: 600.0,
            flat_underside_supports: 500,
            flat_underside_min_mm2: 100.0,
            // aus CLAUDE.md („Kennzahlen-Schwellen“), unkalibriert: OK → kein Risiko,
            // „Handeln“ → Gelb, „Abbruch / Nutzer fragen“ → Rot. Ein geschlossener Hohlraum
            // ≥ 50 mm³ ist immer Rot (Ablauflöcher, lässt sich nicht wegorientieren).
            suction_cup_mm2: [10.0, 50.0],
            closed_void_mm3: 50.0,
            resin_trap_mm3: [100.0, 500.0],
            peel_area_mm2: [1500.0, 3000.0],
        }
    }
}

impl RiskThresholds {
    /// Stufe der größten Abzugsfläche (mm²): Gelb ab `peel_area_mm2[0]`, Rot über `[1]`
    /// (CLAUDE.md: < 1.500 OK, 1.500–3.000 kippen, > 3.000 melden).
    pub fn peel_level(&self, mm2: f32) -> Level {
        if mm2 > self.peel_area_mm2[1] {
            Level::Red
        } else if mm2 >= self.peel_area_mm2[0] {
            Level::Yellow
        } else {
            Level::Green
        }
    }

    /// Stufe eines Saugnapfs nach seiner größten Fläche (mm²): Gelb ab `suction_cup_mm2[0]`,
    /// Rot ab `[1]`.
    pub fn suction_level(&self, mm2: f32) -> Level {
        at_least(mm2, self.suction_cup_mm2)
    }
}

/// Eine Risikozone (nur Gelb/Rot; Grün wird nicht aufgeführt).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RiskZone {
    pub id: u32,
    pub kind: RiskKind,
    pub level: Level,
    /// Kennzahl (Einheit je `kind`; Halt in %).
    pub value: f32,
    /// [Gelb, Rot] in derselben Einheit.
    pub limit: [f32; 2],
    /// Ort (Analyse-Rahmen, mm) – Ziel für „Zeigen“.
    pub at_mm: [f32; 3],
    /// Höhenbereich der Zone.
    pub z_mm: [f32; 2],
    /// Betroffene Stützen.
    pub supports: Vec<u32>,
    /// Alltagssprache, z. B. „Lange, dünne Stütze hinten links“.
    pub text: String,
    /// Wert klein dahinter, z. B. „28 mm lang, Ø 0,9 mm“.
    pub value_text: String,
    pub fix: Fix,
    /// Fertige Operationen für `edit_supports` (leer, wenn nur Lage/Preset/Nutzer hilft).
    pub ops: Vec<EditOp>,
}

/// Ergebnis der Prüfung eines `SupportSet`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RiskMap {
    /// Schlechteste Stufe aller Zonen.
    pub level: Level,
    /// Schwellen kalibriert? (bis Konzept E: nein)
    pub calibrated: bool,
    /// `rev` des geprüften `SupportSet`.
    pub rev: u64,
    /// Rot vor Gelb, je Stufe nach Schwere; die ersten drei sind die „Top-3“.
    pub zones: Vec<RiskZone>,
    /// Kleinste Halt-Quote in % und Mindestwert.
    pub min_hold_pct: Option<f32>,
    pub q_min_pct: f32,
    /// [z, q %] – Halt-Quote über der Höhe (≤ 64 Stützstellen, Minimum je Abschnitt).
    pub layers: Vec<[f32; 2]>,
    pub thresholds: RiskThresholds,
}

impl RiskMap {
    /// Tag für die Halt-Karte, z. B. „Keine Risiken erkannt · unkalibriert“.
    pub fn tag(&self) -> String {
        let base = self.level.label_de();
        if self.calibrated { base.to_owned() } else { format!("{base} · unkalibriert") }
    }

    pub fn top(&self, n: usize) -> &[RiskZone] {
        &self.zones[..n.min(self.zones.len())]
    }

    pub fn count(&self, level: Level) -> usize {
        self.zones.iter().filter(|z| z.level == level).count()
    }

    /// Zonen, die die Halt-Karte nennt: die ersten `n`, dazu die große flache Unterseite, falls
    /// sie nicht darunter ist (Hinweis „Lage vorschlagen“ hängt an ihr).
    pub fn shown(&self, n: usize) -> Vec<&RiskZone> {
        let mut v: Vec<&RiskZone> = self.top(n).iter().collect();
        if let Some(f) = self.flat_underside()
            && !v.iter().any(|z| z.id == f.id)
        {
            v.push(f);
        }
        v
    }

    /// Zeilen der Halt-Karte in Alltagssprache: die Zonen aus [`Self::shown`] als `[Text, Wert]`,
    /// danach ggf. „Weitere Risiken“ mit der Anzahl. Gemeinsam für die Karte des MCP und die von
    /// ORSA – beide zeigen damit für denselben Stand dieselben Zeilen.
    pub fn summary_de(&self, n: usize) -> Vec<[String; 2]> {
        self.summary_levels_de(n).into_iter().map(|(_, row)| row).collect()
    }

    /// Wie [`Self::summary_de`], mit der Stufe jeder Risiko-Zeile (Farbe und Ampelpunkt in den
    /// Karten); `None` für die Zeile „Weitere Risiken“.
    pub fn summary_levels_de(&self, n: usize) -> Vec<(Option<Level>, [String; 2])> {
        let shown = self.shown(n);
        let mut rows: Vec<(Option<Level>, [String; 2])> =
            shown.iter().map(|z| (Some(z.level), z.plain_de().map(str::to_owned))).collect();
        if self.zones.len() > shown.len() {
            rows.push((None, ["Weitere Risiken".to_owned(), thousands_de(self.zones.len() - shown.len())]));
        }
        rows
    }

    /// Zone „Große flache Unterseite“, falls erkannt (Hinweis „Lage vorschlagen“).
    pub fn flat_underside(&self) -> Option<&RiskZone> {
        self.zones.iter().find(|z| z.kind == RiskKind::FlatUnderside)
    }
}

impl RiskZone {
    /// `[Text, Wert]` in Alltagssprache, z. B. `["Lange, dünne Stütze hinten links", "28 mm lang, Ø 0,9 mm"]`.
    pub fn plain_de(&self) -> [&str; 2] {
        [&self.text, &self.value_text]
    }
}

/// Parameter der Analyse für die Risikokarte: die Standardwerte des Werkzeugs `analyze`
/// (gestützt, nicht auf der Plattform) – damit nennen Karte und Claude dieselben Zahlen.
pub fn risk_analysis_params() -> AnalysisParams {
    AnalysisParams::default()
}

/// Druckbarkeitsanalyse für die Risikokarte von `set` (Rotation des Satzes, [`risk_analysis_params`]).
pub fn risk_analysis(model: &Mesh, set: &SupportSet) -> Analysis {
    analyze::analyze(model, set.rotation_deg, &risk_analysis_params(), &Cosmetic::default())
}

/// Lässt sich `a` (z. B. die schon vorhandene Analyse einer Sitzung) für die Risikokarte von
/// `set` verwenden – gleiche Rotation, gestützt, gleiche Rasterweite/Schichthöhe wie
/// [`risk_analysis`]? Saugnäpfe, Hohlräume, Harzfallen und Abzugsfläche hängen weder vom
/// kritischen Winkel noch von Sichtflächen ab. (`max_list` sieht man `a` nicht an – das prüft der
/// Aufrufer an seinen Parametern.)
pub fn analysis_fits(a: &Analysis, set: &SupportSet) -> bool {
    let (v, l) = analyze::grid_steps(a.size_mm, &risk_analysis_params());
    a.rotation_deg == set.rotation_deg && !a.on_plate && a.voxel_mm == v && a.layer_mm == l
}

/// Vollständige Risikokarte für `set` am Modell (Modellkoordinaten, wie `generate`): Stützen-
/// Risiken plus Saugnäpfe, geschlossene Hohlräume, Harzfallen und Abzugsfläche aus der Analyse.
/// Inseln ohne Halt kommen aus `report` (Verifikation von `generate`/`apply_edits`).
///
/// **Einzige Quelle** für die Halt-Karte des MCP, das Werkzeug `support_risks` und ORSA – für
/// denselben Stand (Modell, Satz, Bericht) liefern alle dieselbe Karte. Rechenintensiv (rastert
/// das Modell zweimal): in ORSA nur im Hintergrund.
pub fn risks_full(model: &Mesh, set: &SupportSet, report: &SupportReport, th: &RiskThresholds) -> RiskMap {
    risks_with_analysis(model, set, report, &risk_analysis(model, set), th)
}

/// Wie [`risks_full`] mit einer schon berechneten Analyse `a` – nur, wenn
/// [`analysis_fits`]`(a, set)` gilt (sonst weicht die Karte von [`risks_full`] ab).
pub fn risks_with_analysis(model: &Mesh, set: &SupportSet, report: &SupportReport, a: &Analysis, th: &RiskThresholds) -> RiskMap {
    risks_impl(model, set, report, Some(a), th)
}

fn risks_impl(model: &Mesh, set: &SupportSet, report: &SupportReport, analysis: Option<&Analysis>, th: &RiskThresholds) -> RiskMap {
    let (m, _) = model.oriented(set.rotation_deg);
    let b = m.bounds();
    let v = model_voxel(&m);
    let g = rasterize(&m, v, v, 2);
    let mut raw = Vec::new();

    for h in span_hits(&g, set, th.span_mm[0]) {
        let level = above(h.d, th.span_mm);
        raw.push(Raw::new(RiskKind::Span, level, h.d, th.span_mm, h.at, vec![], Fix::AddNear { x: h.at[0], y: h.at[1], z: h.at[2] })
            .ops(vec![add_op(h.at)]));
    }
    tip_load(&m, set, th, &mut raw);
    slender(set, th, &mut raw);
    long_supports(set, th, &mut raw);
    let a_peel = analyze::peel_areas(&g, false);
    let q_min_pct = if set.params.min_hold_pct > 0.0 { set.params.min_hold_pct } else { crate::SupportParams::default().min_hold_pct };
    let prof = placement::hold_profile(set, &a_peel, g.layer);
    hold(&g, set, &prof, q_min_pct, th, &mut raw);
    for s in set.supports.iter().filter(|s| s.cosmetic && !s.locked) {
        raw.push(Raw::new(RiskKind::Cosmetic, Level::Red, 1.0, [0.0, 0.0], s.contact, vec![s.id], Fix::AskUser));
    }
    flat_underside(&m, set, th, &mut raw);
    if let Some(a) = analysis {
        print_risks(a, &b, th, &mut raw);
    }
    for i in &report.unsupported_islands {
        let at = [i.anchor_mm[0], i.anchor_mm[1], i.z_mm];
        let mut r = Raw::new(RiskKind::Island, Level::Red, i.area_mm2, [0.0, 0.0], at, vec![], Fix::AddNear { x: at[0], y: at[1], z: at[2] });
        r.ops = vec![add_op(at)];
        raw.push(r);
    }

    let mut zones: Vec<RiskZone> = merge(raw).into_iter().map(|r| r.finish(&b, set, q_min_pct)).collect();
    zones.sort_by(|a, b| b.level.cmp(&a.level).then(severity(b).total_cmp(&severity(a))).then(a.kind.cmp(&b.kind)));
    for (i, z) in zones.iter_mut().enumerate() {
        z.id = i as u32 + 1;
    }
    let chunk = prof.len().div_ceil(64).max(1);
    let layers = prof
        .chunks(chunk)
        .map(|c| {
            let m = c.iter().min_by(|a, b| a.2.total_cmp(&b.2)).unwrap();
            [m.0, m.2 * 100.0]
        })
        .collect();
    RiskMap {
        level: zones.iter().map(|z| z.level).max().unwrap_or(Level::Green),
        calibrated: th.calibrated,
        rev: set.rev,
        zones,
        min_hold_pct: prof.iter().map(|p| p.2 * 100.0).min_by(f32::total_cmp),
        q_min_pct,
        layers,
        thresholds: th.clone(),
    }
}

/// Stufe für „größer ist schlechter“.
fn above(v: f32, lim: [f32; 2]) -> Level {
    if v > lim[1] {
        Level::Red
    } else if v > lim[0] {
        Level::Yellow
    } else {
        Level::Green
    }
}

fn severity(z: &RiskZone) -> f32 {
    match z.kind {
        RiskKind::Hold => z.limit[0] / z.value.max(1e-6),
        RiskKind::Cosmetic | RiskKind::Island => 10.0 + z.supports.len() as f32,
        // Kippen behebt meist auch die übrigen gelben Zonen: vor ihnen nennen
        RiskKind::FlatUnderside | RiskKind::PeelArea | RiskKind::LongSupport => 10.0 + z.value / z.limit[0].max(1e-6),
        // Saugnapf, Hohlraum, Harzfalle: Stützen helfen nicht – vor allen anderen nennen
        RiskKind::SuctionCup | RiskKind::ClosedVoid | RiskKind::ResinTrap => 1000.0 + z.value / z.limit[0].max(1e-6),
        _ => z.value / z.limit[0].max(1e-6),
    }
}

fn add_op(at: [f32; 3]) -> EditOp {
    EditOp::Add { x: at[0], y: at[1], z: Some(at[2]), tip_diameter_mm: None, shaft_diameter_mm: None }
}

/// Zone vor dem Zusammenfassen.
struct Raw {
    kind: RiskKind,
    level: Level,
    value: f32,
    limit: [f32; 2],
    at: [f32; 3],
    z: [f32; 2],
    supports: Vec<u32>,
    fix: Fix,
    ops: Vec<EditOp>,
    /// Zusatzwert für den Text (Fläche je Stütze in mm², Länge …).
    aux: f32,
    /// Summe und Anzahl der Orte zusammengefasster Zonen (Ortsangabe im Text = Mittelpunkt).
    sum: V3,
    cnt: f32,
}

impl Raw {
    fn new(kind: RiskKind, level: Level, value: f32, limit: [f32; 2], at: [f32; 3], supports: Vec<u32>, fix: Fix) -> Self {
        Self { kind, level, value, limit, at, z: [at[2], at[2]], supports, fix, ops: Vec::new(), aux: 0.0, sum: V3::from(at), cnt: 1.0 }
    }

    fn ops(mut self, ops: Vec<EditOp>) -> Self {
        self.ops = ops;
        self
    }

    fn worse(&self, o: &Raw) -> bool {
        match self.kind {
            RiskKind::Hold => self.value < o.value,
            _ => self.value > o.value,
        }
    }

    fn finish(self, b: &Aabb, set: &SupportSet, q_min: f32) -> RiskZone {
        let c = self.sum / self.cnt;
        let loc = place_de([c.x, c.y, c.z], b);
        let n = self.supports.len();
        let (text, value_text) = match self.kind {
            RiskKind::Span => (format!("Freier Überhang {loc}"), format!("{} mm bis zur nächsten Stütze", de(self.value, 1))),
            RiskKind::TipLoad => (
                format!("Wenige Stützen für die Fläche {loc}"),
                format!("{} mm² je Stütze", de(self.aux, 0)),
            ),
            RiskKind::Slender => {
                let d = self.supports.first().and_then(|&id| set.get(id)).map_or(0.0, |s| s.shaft_diameter_mm);
                let what = if n > 1 { format!("{} lange, dünne Stützen", thousands_de(n)) } else { "Lange, dünne Stütze".into() };
                (format!("{what} {loc}"), format!("{} mm lang, Ø {} mm", de(self.aux, 0), de(d, 1)))
            }
            RiskKind::LongSupport => {
                let mm = de(self.value, 0);
                let text = if n > 1 { format!("Stützen bis {mm} mm lang – flacher kippen") } else { format!("Stütze {mm} mm lang – flacher kippen") };
                let what = if n > 1 { format!("{} Stützen", thousands_de(n)) } else { "1 Stütze".into() };
                (text, format!("{what} über {} mm", de(self.limit[0], 0)))
            }
            RiskKind::Hold => (
                format!("Zu wenig Halt in {} mm Höhe", de(self.at[2], 0)),
                format!("Halt {} % statt {} %", de(self.value, 2), de(q_min, 1)),
            ),
            RiskKind::Cosmetic => {
                let what = if n > 1 { format!("{} Stützen", thousands_de(n)) } else { "Stütze".into() };
                (format!("{what} auf einer Sichtfläche {loc}"), "Narbe sichtbar".into())
            }
            RiskKind::Island => (
                format!("Teil ohne Halt {loc}"),
                format!("{} mm² in {} mm Höhe", de(self.value, 1), de(self.at[2], 1)),
            ),
            RiskKind::FlatUnderside => (
                FLAT_UNDERSIDE_DE.to_owned(),
                // Stützenzahl steht in der Halt-Karte schon im Block „Stützen“ (jede Kennzahl einmal)
                format!("{} mm² flach", thousands_de(self.value.round() as usize)),
            ),
            RiskKind::SuctionCup => (
                if self.aux > 0.5 { SUCTION_CUP_CLOSING_DE } else { SUCTION_CUP_DE }.to_owned(),
                format!("{} mm²", de(self.value, 0)),
            ),
            RiskKind::ClosedVoid => (CLOSED_VOID_DE.to_owned(), format!("{} mm³", de(self.value, 0))),
            RiskKind::ResinTrap => (
                if self.level == Level::Red { "Große Harzfalle – kippen oder Ablaufloch" } else { "Harzfalle – kippen" }.to_owned(),
                format!("{} mm³", de(self.value, 0)),
            ),
            RiskKind::PeelArea => (
                "Große Abzugsfläche – 30–45° kippen".to_owned(),
                format!("{} mm² in {} mm Höhe", de(self.value, 0), de(self.at[2], 0)),
            ),
        };
        RiskZone {
            id: 0,
            kind: self.kind,
            level: self.level,
            value: self.value,
            limit: self.limit,
            at_mm: self.at,
            z_mm: self.z,
            supports: self.supports,
            text,
            value_text,
            fix: self.fix,
            ops: self.ops,
        }
    }
}

/// Benachbarte Zonen gleicher Art und Stufe zusammenfassen (Einzelverknüpfung; die schwerste
/// bleibt Kopf, Stützen und Höhenbereich werden vereinigt).
fn merge(raw: Vec<Raw>) -> Vec<Raw> {
    let n = raw.len();
    let near = |a: &Raw, b: &Raw| {
        a.kind == b.kind
            && a.level == b.level
            && match a.kind {
                RiskKind::Hold => (a.at[2] - b.at[2]).abs() <= 2.0,
                RiskKind::Slender | RiskKind::Cosmetic => (V3::from(a.at) - V3::from(b.at)).norm() <= 6.0,
                _ => (V3::from(a.at) - V3::from(b.at)).norm() <= 3.0,
            }
    };
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for i in 0..n {
        for j in i + 1..n {
            if near(&raw[i], &raw[j]) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<Raw>> = BTreeMap::new();
    for (i, r) in raw.into_iter().enumerate() {
        let g = find(&mut parent, i);
        groups.entry(g).or_default().push(r);
    }
    let mut out: Vec<Raw> = Vec::new();
    for (_, mut g) in groups {
        g.sort_by(|a, b| {
            if a.worse(b) {
                std::cmp::Ordering::Less
            } else if b.worse(a) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        let mut it = g.into_iter();
        let mut head = it.next().unwrap();
        for r in it {
            head.z = [head.z[0].min(r.z[0]), head.z[1].max(r.z[1])];
            head.sum += r.sum;
            head.cnt += r.cnt;
            for id in &r.supports {
                if !head.supports.contains(id) {
                    head.supports.push(*id);
                }
            }
            if let (Fix::Thicken { ids: a }, Fix::Thicken { ids: b }) = (&mut head.fix, &r.fix) {
                for id in b {
                    if !a.contains(id) && a.len() < 10 {
                        a.push(*id);
                    }
                }
            }
            if let (Some(EditOp::SetSize { ids, .. }), Some(EditOp::SetSize { ids: b, .. })) = (head.ops.first_mut(), r.ops.first()) {
                for id in b {
                    if !ids.contains(id) && ids.len() < 10 {
                        ids.push(*id);
                    }
                }
            }
        }
        out.push(head);
    }
    // je Art höchstens 20 Zonen (die schwersten)
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then(b.level.cmp(&a.level)));
    let mut per: BTreeMap<RiskKind, usize> = BTreeMap::new();
    out.retain(|r| {
        let c = per.entry(r.kind).or_default();
        *c += 1;
        *c <= 20
    });
    out
}

/// Ort in Alltagsbegriffen (Blick wie Frontansicht: vorne = −Y, links = −X).
pub fn place_de(at: [f32; 3], b: &Aabb) -> String {
    let third = |v: f32, lo: f32, hi: f32, neg: &'static str, pos: &'static str| {
        let w = hi - lo;
        if w < 3.0 {
            return "";
        }
        let f = (v - lo) / w;
        if f < 1.0 / 3.0 {
            neg
        } else if f > 2.0 / 3.0 {
            pos
        } else {
            ""
        }
    };
    let row = third(at[1], b.min[1], b.max[1], "vorne", "hinten");
    let col = third(at[0], b.min[0], b.max[0], "links", "rechts");
    match (row, col) {
        ("", "") => "in der Mitte".into(),
        (r, "") => r.into(),
        ("", c) => c.into(),
        (r, c) => format!("{r} {c}"),
    }
}

/// Zahl mit Komma und Tausenderpunkt („10.360“, „1.234,5“).
fn de(x: f32, decimals: usize) -> String {
    let text = format!("{:.*}", decimals, x.abs());
    let (int, frac) = text.split_once('.').map_or((text.as_str(), None), |(i, f)| (i, Some(f)));
    let sign = if x < 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b)) { "-" } else { "" };
    let int = thousands_de(int.parse().unwrap_or(0));
    match frac {
        Some(f) => format!("{sign}{int},{f}"),
        None => format!("{sign}{int}"),
    }
}

/// Ganze Zahl mit Tausenderpunkt („2.179“).
pub fn thousands_de(n: usize) -> String {
    let d = n.to_string();
    let mut out = String::with_capacity(d.len() + d.len() / 3);
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// Text der Zone [`RiskKind::FlatUnderside`].
pub const FLAT_UNDERSIDE_DE: &str = "Große flache Unterseite – Kippen empfohlen";
/// Texte der Zone [`RiskKind::SuctionCup`] (offen bzw. wird später zum geschlossenen Hohlraum).
pub const SUCTION_CUP_DE: &str = "Saugnapf – kippen oder Belüftungsloch";
pub const SUCTION_CUP_CLOSING_DE: &str = "Saugnapf, wird zum Hohlraum – Belüftungsloch im CAD";
/// Text der Zone [`RiskKind::ClosedVoid`].
pub const CLOSED_VOID_DE: &str = "Geschlossener Hohlraum – Ablauflöcher im CAD";

/// Stufe für „ab Schwelle“ (≥, wie die Tabelle in CLAUDE.md).
fn at_least(v: f32, lim: [f32; 2]) -> Level {
    if v >= lim[1] {
        Level::Red
    } else if v >= lim[0] {
        Level::Yellow
    } else {
        Level::Green
    }
}

/// Risiken aus der Druckbarkeitsanalyse: Saugnäpfe, geschlossene Hohlräume, Harzfallen,
/// Abzugsfläche (Orte im Analyse-Rahmen = Rahmen der Stützen).
fn print_risks(a: &Analysis, b: &Aabb, th: &RiskThresholds, out: &mut Vec<Raw>) {
    let pocket = |kind: RiskKind, level: Level, value: f32, limit: [f32; 2], p: &Pocket, fix: Fix| {
        let at = [p.centroid_mm[0], p.centroid_mm[1], 0.5 * (p.z_from_mm + p.z_to_mm)];
        let mut r = Raw::new(kind, level, value, limit, at, vec![], fix);
        r.z = [p.z_from_mm, p.z_to_mm];
        r
    };
    for p in &a.suction_cups {
        let level = th.suction_level(p.max_area_mm2);
        if level != Level::Green {
            let fix = if p.becomes_closed { Fix::CadHole } else { Fix::Tilt };
            let mut r = pocket(RiskKind::SuctionCup, level, p.max_area_mm2, th.suction_cup_mm2, p, fix);
            r.aux = if p.becomes_closed { 1.0 } else { 0.0 };
            out.push(r);
        }
    }
    let void = [th.closed_void_mm3, th.closed_void_mm3];
    for p in a.closed_cavities.iter().filter(|p| p.volume_mm3 >= th.closed_void_mm3) {
        out.push(pocket(RiskKind::ClosedVoid, Level::Red, p.volume_mm3, void, p, Fix::CadHole));
    }
    for p in &a.resin_traps {
        let level = at_least(p.volume_mm3, th.resin_trap_mm3);
        if level != Level::Green {
            out.push(pocket(RiskKind::ResinTrap, level, p.volume_mm3, th.resin_trap_mm3, p, Fix::Tilt));
        }
    }
    let peel = a.cross_section.max_peel_area_mm2;
    let level = th.peel_level(peel);
    if level != Level::Green {
        let at = [0.5 * (b.min[0] + b.max[0]), 0.5 * (b.min[1] + b.max[1]), a.cross_section.max_peel_z_mm];
        out.push(Raw::new(RiskKind::PeelArea, level, peel, th.peel_area_mm2, at, vec![], Fix::Tilt));
    }
}

/// Größte zusammenhängende, fast waagrechte Abwärtsfläche: Fläche (mm²), Schwerpunkt, Hülle
/// (min, max). Dreiecke hängen über gemeinsame Ecken zusammen (Lage auf 1 µm gerundet, damit
/// auch unverschweißte Netze zusammenhängen).
pub(crate) fn largest_flat_underside(m: &Mesh, tilt_deg: f32) -> Option<(f32, V3, V3, V3)> {
    let cos = tilt_deg.to_radians().cos();
    let flat: Vec<usize> = (0..m.faces.len()).filter(|&i| m.normal(i).z < -cos).collect();
    if flat.is_empty() {
        return None;
    }
    let mut key: std::collections::HashMap<[i64; 3], usize> = std::collections::HashMap::new();
    let mut parent: Vec<usize> = (0..flat.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for (k, &f) in flat.iter().enumerate() {
        for v in m.tri(f) {
            let q = [(v.x * 1000.0).round() as i64, (v.y * 1000.0).round() as i64, (v.z * 1000.0).round() as i64];
            match key.get(&q) {
                Some(&o) => {
                    let (a, b) = (find(&mut parent, k), find(&mut parent, o));
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
                None => {
                    key.insert(q, k);
                }
            }
        }
    }
    // je Gruppe: Fläche, flächengewichtete Mitte, Hülle
    let mut groups: BTreeMap<usize, (f32, V3, V3, V3)> = BTreeMap::new();
    for (k, &f) in flat.iter().enumerate() {
        let g = find(&mut parent, k);
        let t = m.tri(f);
        let a = m.face_area(f);
        let c = (t[0] + t[1] + t[2]) / 3.0;
        let e = groups.entry(g).or_insert((0.0, V3::zeros(), V3::repeat(f32::INFINITY), V3::repeat(f32::NEG_INFINITY)));
        e.0 += a;
        e.1 += c * a;
        for v in t {
            e.2 = e.2.inf(&v);
            e.3 = e.3.sup(&v);
        }
    }
    let (area, sum, lo, hi) = groups.into_values().max_by(|a, b| a.0.total_cmp(&b.0))?;
    (area > 0.0).then(|| (area, sum / area, lo, hi))
}

/// Große flache Unterseite (nur Gelb, Vorschlag: kippen).
fn flat_underside(m: &Mesh, set: &SupportSet, th: &RiskThresholds, out: &mut Vec<Raw>) {
    let Some((area, c, lo, hi)) = largest_flat_underside(m, th.flat_tilt_deg) else { return };
    let many = set.supports.len() > th.flat_underside_supports && area >= th.flat_underside_min_mm2;
    if area < th.flat_underside_mm2 && !many {
        return;
    }
    // Stützen mit Kontakt auf dieser Fläche (Hülle + 0,5 mm)
    let ids = set
        .supports
        .iter()
        .filter(|s| (0..3).all(|k| s.contact[k] >= lo[k] - 0.5 && s.contact[k] <= hi[k] + 0.5))
        .map(|s| s.id)
        .collect();
    let lim = [th.flat_underside_mm2, th.flat_underside_mm2];
    out.push(Raw::new(RiskKind::FlatUnderside, Level::Yellow, area, lim, [c.x, c.y, c.z], ids, Fix::Tilt));
}

/// Treffer der Spannweiten-Prüfung: je Schicht und zusammenhängender Zone der weiteste Punkt.
pub(crate) struct SpanHit {
    pub at: [f32; 3],
    pub d: f32,
}

/// Neu hinzukommende Modellpixel weiter als `limit` (mm) vom nächsten Halt entfernt.
/// Schichten ganz ohne Halt sind Inseln (Verifikation) und werden hier übersprungen.
pub(crate) fn span_hits(g: &Grid, set: &SupportSet, limit: f32) -> Vec<SpanHit> {
    let (w, h, nl) = (g.w, g.h, g.layers.len());
    let mut per: Vec<Vec<(usize, f32)>> = vec![Vec::new(); nl];
    for s in &set.supports {
        let (px, py) = g.to_px(s.contact[0], s.contact[1]);
        if px < 0 || py < 0 || px as usize >= w || py as usize >= h {
            continue;
        }
        let k = (s.contact[2] / g.layer).floor() as isize;
        for kk in [k, k + 1] {
            if kk >= 0 && (kk as usize) < nl {
                per[kk as usize].push((g.idx(px as usize, py as usize), s.tip_diameter_mm * 0.5));
            }
        }
    }
    let mut out = Vec::new();
    for k in 0..nl {
        let cur = &g.layers[k];
        let prev = (k > 0).then(|| &g.layers[k - 1]);
        let new_px = |i: usize| cur[i] == 1 && prev.is_none_or(|p| p[i] == 0);
        // Rechteck um die Schicht
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let mut any_new = false;
        for i in 0..w * h {
            if cur[i] == 1 {
                let (x, y) = (i % w, i / w);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                any_new |= new_px(i);
            }
        }
        if !any_new {
            continue;
        }
        let model_seed = |i: usize| cur[i] == 1 && prev.is_some_and(|p| p[i] == 1);
        let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
        let sub = |x: usize, y: usize| (y + y0) * w + x + x0;
        let ms: Vec<bool> = (0..bw * bh).map(|j| model_seed(sub(j % bw, j / bw))).collect();
        let mut cs = vec![false; bw * bh];
        let mut tip_r = f32::INFINITY;
        for &(i, r) in &per[k] {
            let (x, y) = (i % w, i / w);
            if (x0..=x1).contains(&x) && (y0..=y1).contains(&y) {
                cs[(y - y0) * bw + x - x0] = true;
                tip_r = tip_r.min(r);
            }
        }
        let has_m = ms.iter().any(|&b| b);
        let has_c = tip_r.is_finite();
        if !has_m && !has_c {
            continue;
        }
        let dm = has_m.then(|| edt(&ms, bw, bh));
        let dc = has_c.then(|| edt(&cs, bw, bh));
        let mut mask = vec![0u8; bw * bh];
        let mut dist = vec![0.0f32; bw * bh];
        for j in 0..bw * bh {
            if !new_px(sub(j % bw, j / bw)) {
                continue;
            }
            let a = dm.as_ref().map_or(f32::INFINITY, |d| d[j] * g.voxel);
            let c = dc.as_ref().map_or(f32::INFINITY, |d| (d[j] * g.voxel - tip_r).max(0.0));
            let d = a.min(c);
            if d > limit {
                mask[j] = 1;
                dist[j] = d;
            }
        }
        if !mask.contains(&1) {
            continue;
        }
        let lab = label(&mask, bw, bh, 1, true);
        let mut best = vec![(0.0f32, usize::MAX); lab.count];
        for j in 0..bw * bh {
            let l = lab.label[j];
            if l != u32::MAX && (dist[j] > best[l as usize].0 || best[l as usize].1 == usize::MAX) {
                best[l as usize] = (dist[j], j);
            }
        }
        for (d, j) in best {
            let [x, y] = g.center((j % bw + x0) as f32, (j / bw + y0) as f32);
            out.push(SpanHit { at: [x, y, (k as f32 + 0.5) * g.layer], d });
        }
    }
    out
}

/// Exakte euklidische Distanztransformation (Pixel) zu `seed` (Felzenszwalb & Huttenlocher 2012).
fn edt(seed: &[bool], w: usize, h: usize) -> Vec<f32> {
    const BIG: f64 = 1e12;
    let mut f: Vec<f64> = seed.iter().map(|&s| if s { 0.0 } else { BIG }).collect();
    let n = w.max(h);
    let (mut a, mut d) = (vec![0.0f64; n], vec![0.0f64; n]);
    let (mut v, mut z) = (vec![0usize; n], vec![0.0f64; n + 1]);
    for x in 0..w {
        for y in 0..h {
            a[y] = f[y * w + x];
        }
        dt1(&a[..h], &mut d[..h], &mut v, &mut z);
        for y in 0..h {
            f[y * w + x] = d[y];
        }
    }
    for y in 0..h {
        a[..w].copy_from_slice(&f[y * w..(y + 1) * w]);
        dt1(&a[..w], &mut d[..w], &mut v, &mut z);
        f[y * w..(y + 1) * w].copy_from_slice(&d[..w]);
    }
    f.into_iter().map(|x| x.sqrt() as f32).collect()
}

/// 1D-Distanztransformation (quadratisch) über die untere Hülle der Parabeln.
fn dt1(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let qf = q as f64;
        loop {
            let p = v[k];
            let pf = p as f64;
            let s = ((f[q] + qf * qf) - (f[p] + pf * pf)) / (2.0 * (qf - pf));
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s <= z[k] {
                // k == 0, z[0] = −∞: kann nicht eintreten
                v[0] = q;
                z[1] = f64::INFINITY;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f64::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, dq) in d.iter_mut().enumerate() {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let p = v[k];
        *dq = (q as f64 - p as f64).powi(2) + f[p];
    }
}

/// Einzugsfläche eines Kontakts: projizierte Fläche (mm²) und der fernste zugeordnete Punkt.
pub(crate) struct Trib {
    pub area: f32,
    pub far: V3,
    pub far_d: f32,
}

/// Unterseiten mit Bedarf (θ < `soft_angle_deg`) fein abtasten und jede Probe (projizierte
/// Fläche) dem nächsten Kontakt (3D, bis 3 · `spacing_mm`) zuordnen.
pub(crate) fn tributary(m: &Mesh, idx: &VerticalIndex, set: &SupportSet) -> BTreeMap<u32, Trib> {
    let p = &set.params;
    let s0 = p.spacing_mm.max(0.3);
    let soft = p.soft_angle_deg.max(p.critical_angle_deg);
    let reach = 3.0 * s0;
    let mut pts = Points::new(s0);
    for s in &set.supports {
        pts.insert(V3::from(s.contact), s.id);
    }
    let b = m.bounds();
    let gs = (0.25 * s0).max(0.1);
    let mut trib: BTreeMap<u32, Trib> = BTreeMap::new();
    let mut y = b.min[1] + gs * 0.5;
    while y < b.max[1] {
        let mut x = b.min[0] + gs * 0.5;
        while x < b.max[0] {
            for h in idx.hits(x, y) {
                if down_angle_deg(V3::new(0.0, 0.0, h.nz)).is_none_or(|t| t >= soft) {
                    continue;
                }
                let q = V3::new(x, y, h.z);
                if let Some((d, id)) = pts.nearest(q, reach) {
                    let e = trib.entry(id).or_insert(Trib { area: 0.0, far: q, far_d: -1.0 });
                    e.area += gs * gs;
                    if d > e.far_d {
                        e.far = q;
                        e.far_d = d;
                    }
                }
            }
            x += gs;
        }
        y += gs;
    }
    trib
}

/// Fläche je Spitze ÷ Spitzenquerschnitt.
pub(crate) fn area_per_tip(set: &SupportSet, id: u32, t: &Trib) -> f32 {
    set.get(id).map_or(0.0, |s| t.area / tip_area(s.tip_diameter_mm).max(1e-6))
}

/// Fläche je Spitze als Zonen.
fn tip_load(m: &Mesh, set: &SupportSet, th: &RiskThresholds, out: &mut Vec<Raw>) {
    let idx = VerticalIndex::new(m);
    for (id, t) in tributary(m, &idx, set) {
        let Some(s) = set.get(id) else { continue };
        let ratio = area_per_tip(set, id, &t);
        let level = above(ratio, th.area_per_tip);
        if level == Level::Green {
            continue;
        }
        let at = [t.far.x, t.far.y, t.far.z];
        let mut r = Raw::new(RiskKind::TipLoad, level, ratio, th.area_per_tip, s.contact, vec![id], Fix::AddNear { x: at[0], y: at[1], z: at[2] });
        r.ops = vec![add_op(at)];
        r.aux = t.area;
        out.push(r);
    }
}

/// Schlankheit je Stütze (freie Länge zwischen Kontakt, Querstreben und Landung).
fn slender(set: &SupportSet, th: &RiskThresholds, out: &mut Vec<Raw>) {
    for (s, l_eff) in set.supports.iter().zip(crate::braces::free_lengths(set)) {
        let lambda = l_eff / s.shaft_diameter_mm.max(1e-3);
        let level = above(lambda, th.slenderness);
        if level == Level::Green {
            continue;
        }
        let shaft = ((l_eff / th.slenderness[0]) * 10.0).ceil() / 10.0;
        let mut r = Raw::new(RiskKind::Slender, level, lambda, th.slenderness, s.contact, vec![s.id], Fix::Thicken { ids: vec![s.id] });
        r.ops = vec![EditOp::SetSize { ids: vec![s.id], tip_diameter_mm: None, shaft_diameter_mm: Some(shaft) }];
        r.aux = l_eff;
        out.push(r);
    }
}

/// Lange Stützen: eine Zone (Gelb ab `support_length_mm[0]`, Rot über `[1]`) mit allen Stützen ab
/// der Gelb-Grenze; Ort = längste Stütze. Abhilfe ist die Lage (Kippen), nicht dickere Schäfte.
fn long_supports(set: &SupportSet, th: &RiskThresholds, out: &mut Vec<Raw>) {
    let lim = th.support_length_mm;
    let long: Vec<&crate::Support> = set.supports.iter().filter(|s| s.length_mm() >= lim[0]).collect();
    let Some(top) = long.iter().max_by(|a, b| a.length_mm().total_cmp(&b.length_mm()).then(b.id.cmp(&a.id))) else { return };
    let len = top.length_mm();
    let level = if len > lim[1] { Level::Red } else { Level::Yellow };
    let mut r = Raw::new(RiskKind::LongSupport, level, len, lim, top.contact, long.iter().map(|s| s.id).collect(), Fix::Tilt);
    r.z = [
        long.iter().map(|s| s.contact[2]).fold(f32::INFINITY, f32::min),
        long.iter().map(|s| s.contact[2]).fold(f32::NEG_INFINITY, f32::max),
    ];
    out.push(r);
}

/// Halt-Quote unter der Schwelle: je zusammenhängendem Höhenbereich eine Zone.
fn hold(g: &Grid, set: &SupportSet, prof: &[(f32, f32, f32)], q_min_pct: f32, th: &RiskThresholds, out: &mut Vec<Raw>) {
    let q_min = q_min_pct / 100.0;
    let lim = [q_min_pct * th.hold_of_min[0], q_min_pct * th.hold_of_min[1]];
    let tip_max = set.params.tip_diameter_max_mm;
    for &(z, a, q) in prof {
        if q >= q_min * th.hold_of_min[0] || a < MIN_PEEL_AREA_MM2 {
            continue;
        }
        let level = if q >= q_min * th.hold_of_min[1] { Level::Yellow } else { Level::Red };
        // Ort: Schwerpunkt des Querschnitts
        let k = ((z / g.layer).floor() as usize).min(g.layers.len().saturating_sub(1));
        let (mut sx, mut sy, mut n) = (0.0f64, 0.0f64, 0usize);
        for (i, &v) in g.layers[k].iter().enumerate() {
            if v == 1 {
                sx += (i % g.w) as f64;
                sy += (i / g.w) as f64;
                n += 1;
            }
        }
        let [cx, cy] = if n > 0 { g.center((sx / n as f64) as f32, (sy / n as f64) as f32) } else { [0.0, 0.0] };
        let mut below: Vec<_> = set
            .supports
            .iter()
            .filter(|s| !s.on_model && !s.locked && s.contact[2] <= z && s.tip_diameter_mm < tip_max - 1e-4)
            .collect();
        below.sort_by(|a, b| b.contact[2].total_cmp(&a.contact[2]).then(a.id.cmp(&b.id)));
        let ids: Vec<u32> = below.iter().take(10).map(|s| s.id).collect();
        let (fix, ops) = if ids.is_empty() {
            (Fix::Tilt, vec![])
        } else {
            (
                Fix::Thicken { ids: ids.clone() },
                vec![EditOp::SetSize { ids, tip_diameter_mm: Some(tip_max), shaft_diameter_mm: None }],
            )
        };
        let mut r = Raw::new(RiskKind::Hold, level, q * 100.0, lim, [cx, cy, z], vec![], fix);
        r.ops = ops;
        out.push(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cosmetic, Preset, Source, SupportParams, generate, report};
    use analyze::NormalCone;
    use meshkit::primitives::cuboid;
    use testmodels as tm;

    fn run(m: &Mesh, rot: [f32; 3], p: &SupportParams, c: &Cosmetic) -> (SupportSet, RiskMap) {
        let (set, r) = generate(m, rot, p, c);
        let map = risks_full(m, &set, &r, &RiskThresholds::default());
        (set, map)
    }

    fn has(map: &RiskMap, kind: RiskKind, level: Level) -> bool {
        map.zones.iter().any(|z| z.kind == kind && z.level == level)
    }

    #[test]
    fn edt_matches_brute_force() {
        let (w, h) = (13, 9);
        let seeds = [(2usize, 3usize), (10, 7), (6, 0)];
        let mut s = vec![false; w * h];
        for &(x, y) in &seeds {
            s[y * w + x] = true;
        }
        let d = edt(&s, w, h);
        for y in 0..h {
            for x in 0..w {
                let b = seeds
                    .iter()
                    .map(|&(sx, sy)| (((x as f32 - sx as f32).powi(2) + (y as f32 - sy as f32).powi(2)) as f32).sqrt())
                    .fold(f32::INFINITY, f32::min);
                assert!((d[y * w + x] - b).abs() < 1e-4, "({x},{y}): {} vs {b}", d[y * w + x]);
            }
        }
    }

    #[test]
    fn places_in_everyday_words() {
        let b = Aabb { min: [-10.0, -10.0, 0.0], max: [10.0, 10.0, 5.0] };
        assert_eq!(place_de([-8.0, 8.0, 0.0], &b), "hinten links");
        assert_eq!(place_de([8.0, -8.0, 0.0], &b), "vorne rechts");
        assert_eq!(place_de([0.0, 0.0, 0.0], &b), "in der Mitte");
        assert_eq!(place_de([9.0, 0.0, 0.0], &b), "rechts");
    }

    /// 1: flacher Würfel, Normal → grün, Tag ohne Freigabe-Versprechen. Seine Unterseite
    /// (400 mm², ~90 Stützen) liegt unter der Schwelle „große flache Unterseite“.
    #[test]
    fn flat_cube_is_green() {
        let (set, map) = run(&tm::cube(), [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        assert_eq!(map.level, Level::Green, "{:#?}", map.zones);
        assert_eq!(map.tag(), "Keine Risiken erkannt · unkalibriert");
        assert!(map.min_hold_pct.unwrap() >= map.q_min_pct);
        assert!(!map.layers.is_empty() && map.layers.len() <= 64);
        assert!(map.flat_underside().is_none());
        assert!(map.summary_de(3).is_empty());
        let (area, ..) = largest_flat_underside(&tm::cube(), 10.0).unwrap();
        assert!((area - 400.0).abs() < 0.5, "{area}");
        assert!(area < RiskThresholds::default().flat_underside_mm2);
        assert!(set.supports.len() <= RiskThresholds::default().flat_underside_supports);
    }

    /// Flache Platte 40 × 30 mm (1.200 mm²) → gelb „Große flache Unterseite – Kippen empfohlen“,
    /// Vorschlag Kippen, als erste Zone der Top-3.
    #[test]
    fn large_flat_underside_suggests_tilt() {
        let m = cuboid(V3::zeros(), V3::new(40.0, 30.0, 3.0));
        let (_, map) = run(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let z = map.flat_underside().expect("flache Unterseite");
        assert_eq!(z.level, Level::Yellow);
        assert_eq!(z.text, FLAT_UNDERSIDE_DE);
        assert!((z.value - 1200.0).abs() < 1.0, "{}", z.value);
        assert_eq!(z.value_text, "1.200 mm² flach");
        assert!(matches!(z.fix, Fix::Tilt) && z.ops.is_empty());
        assert!(z.supports.len() > 100, "{}", z.supports.len());
        assert!(map.level >= Level::Yellow);
        let rows = map.summary_de(3);
        assert_eq!(rows[0], [FLAT_UNDERSIDE_DE.to_owned(), z.value_text.clone()]);
        // gekippt (45° um X): keine flache Unterseite mehr
        let (_, tilted) = run(&m, [45.0, 0.0, 0.0], &SupportParams::default(), &Cosmetic::default());
        assert!(tilted.flat_underside().is_none(), "{:#?}", tilted.zones);
    }

    /// Schwellen: unter der Fläche, aber mehr Stützen als `flat_underside_supports` → Hinweis;
    /// ohne flache Fläche (Würfel auf der Ecke) nie.
    #[test]
    fn flat_underside_thresholds() {
        let m = tm::cube();
        let (set, r) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let few = RiskThresholds { flat_underside_supports: set.supports.len() - 1, ..Default::default() };
        assert!(risks_full(&m, &set, &r, &few).flat_underside().is_some());
        let small = RiskThresholds { flat_underside_mm2: 399.0, ..Default::default() };
        assert!(risks_full(&m, &set, &r, &small).flat_underside().is_some());
        assert!(risks_full(&m, &set, &r, &RiskThresholds::default()).flat_underside().is_none());

        let corner = cuboid(V3::zeros(), V3::repeat(13.2));
        let (set, r) = generate(&corner, [45.0, 35.26, 0.0], &SupportParams::default(), &Cosmetic::default());
        let any = RiskThresholds { flat_underside_mm2: 0.0, flat_underside_supports: 0, ..Default::default() };
        assert!(risks_full(&corner, &set, &r, &any).flat_underside().is_none());
        assert_eq!(thousands_de(2179), "2.179");
        assert_eq!(thousands_de(12), "12");
        assert_eq!(de(10360.4, 0), "10.360");
        assert_eq!(de(1234.56, 1), "1.234,6");
        assert_eq!(de(0.5, 2), "0,50");
        assert_eq!(de(-1234.0, 0), "-1.234");
        assert_eq!(de(-0.01, 0), "0");
    }

    /// Ausgedünnte Unterseite: freie Überhänge zwischen den Stützen.
    #[test]
    fn sparse_flat_support_has_span_zones() {
        let m = tm::cube();
        let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        set.retain(|s| s.id % 4 == 0);
        let r = report(&m.oriented([0.0; 3]).0, &set, 0);
        let map = risks_full(&m, &set, &r, &RiskThresholds::default());
        let span = map.zones.iter().find(|z| z.kind == RiskKind::Span).expect("Spannweite");
        assert!(span.value > 1.5 && span.text.starts_with("Freier Überhang"), "{span:?}");
        assert!(span.value_text.ends_with("mm bis zur nächsten Stütze"));
    }

    /// 2: Würfel auf der Ecke, Normal → grün (Lastnachweis erfüllt).
    #[test]
    fn cube_on_corner_is_green() {
        let m = cuboid(V3::zeros(), V3::repeat(13.2));
        let (_, map) = run(&m, [45.0, 35.26, 0.0], &Preset::Normal.params(), &Cosmetic::default());
        assert_eq!(map.level, Level::Green, "{:#?}", map.zones);
    }

    /// 3: Würfel auf der Ecke mit nur der Eck-Stütze (Ergebnis v1) → rot: Halt und Fläche je
    /// Spitze (Spannweite bleibt klein – jede Schicht wächst nur am Rand der vorigen).
    #[test]
    fn single_corner_support_is_red() {
        let model = cuboid(V3::zeros(), V3::repeat(13.2));
        let rot = [45.0, 35.26, 0.0];
        let (mut set, _) = generate(&model, rot, &SupportParams::default(), &Cosmetic::default());
        set.retain(|s| s.source == Source::Minimum);
        assert_eq!(set.supports.len(), 1);
        let r = report(&model.oriented(rot).0, &set, 0);
        let map = risks_full(&model, &set, &r, &RiskThresholds::default());
        assert_eq!(map.level, Level::Red);
        assert!(has(&map, RiskKind::Hold, Level::Red) && has(&map, RiskKind::TipLoad, Level::Red), "{:#?}", map.zones);
        assert!(map.min_hold_pct.unwrap() < 0.1);
        assert_eq!(map.tag(), "Kritisch · unkalibriert");
        let hold = map.zones.iter().find(|z| z.kind == RiskKind::Hold).unwrap();
        assert!(hold.text.starts_with("Zu wenig Halt in "), "{}", hold.text);
        assert!(matches!(&hold.fix, Fix::Thicken { ids } if ids == &vec![set.supports[0].id]));
        // Fläche je Spitze schlägt eine Stütze an der fernsten Stelle vor
        let tl = map.zones.iter().find(|z| z.kind == RiskKind::TipLoad).unwrap();
        assert!(matches!(tl.fix, Fix::AddNear { .. }) && matches!(tl.ops[0], EditOp::Add { .. }));
    }

    /// 4: Haken (Lage 0): die 25 mm langen Stützen unter dem Arm sind verstrebt (Konzept B4) →
    /// keine Schlankheits-Zone. Ohne Streben und mit dem Preset-Schaft (Stand vor den Streben)
    /// → gelb, Alltagstext, Vorschlag dickerer Schaft.
    #[test]
    fn hook_long_supports_are_braced() {
        let m = tm::island_hook();
        let (mut set, map) = run(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        assert!(!set.braces.is_empty());
        assert!(!map.zones.iter().any(|z| z.kind == RiskKind::Slender), "{:#?}", map.zones);
        assert!(!map.zones.iter().any(|z| z.kind == RiskKind::LongSupport), "25 mm < 40 mm");

        set.braces.clear();
        for s in &mut set.supports {
            s.shaft_diameter_mm = 0.9;
        }
        let r = report(&m.oriented([0.0; 3]).0, &set, 0);
        let map = risks_full(&m, &set, &r, &RiskThresholds::default());
        assert_eq!(map.level, Level::Yellow, "{:#?}", map.zones);
        let top = &map.top(3)[0];
        assert_eq!(top.kind, RiskKind::Slender);
        assert!(top.text.contains("lange, dünne Stütze") || top.text.contains("Lange, dünne Stütze"), "{}", top.text);
        assert_eq!(top.value_text, "25 mm lang, Ø 0,9 mm");
        assert!(matches!(&top.ops[0], EditOp::SetSize { shaft_diameter_mm: Some(d), .. } if *d >= 1.0));
        assert_eq!(map.tag(), "Prüfen · unkalibriert");
    }

    /// Lange Stützen (Schwellen aus CLAUDE.md): < 40 mm keine Zone, 40–60 mm Gelb, > 60 mm Rot –
    /// mit Streben genauso (die Länge ist das Risiko); Abhilfe Kippen, Text in Alltagssprache.
    #[test]
    fn long_supports_thresholds() {
        let m = tm::cube();
        let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let th = RiskThresholds::default();
        let b = m.oriented([0.0; 3]).0.bounds();
        let zone = |set: &SupportSet| {
            let mut raw = Vec::new();
            long_supports(set, &th, &mut raw);
            assert!(raw.len() <= 1);
            raw.pop().map(|r| r.finish(&b, set, 1.5))
        };
        let len = |set: &mut SupportSet, i: usize, l: f32| set.supports[i].landing[2] = set.supports[i].contact[2] - l;
        assert!(zone(&set).is_none());
        len(&mut set, 0, 39.9);
        assert!(zone(&set).is_none());
        len(&mut set, 0, 40.0);
        let z = zone(&set).unwrap();
        assert_eq!((z.level, z.fix.clone()), (Level::Yellow, Fix::Tilt));
        assert_eq!(z.text, "Stütze 40 mm lang – flacher kippen");
        assert_eq!(z.value_text, "1 Stütze über 40 mm");
        len(&mut set, 0, 60.0);
        assert_eq!(zone(&set).unwrap().level, Level::Yellow);
        len(&mut set, 1, 97.0);
        let z = zone(&set).unwrap();
        assert_eq!(z.level, Level::Red);
        assert_eq!(z.text, "Stützen bis 97 mm lang – flacher kippen");
        assert_eq!(z.value_text, "2 Stützen über 40 mm");
        assert_eq!(z.supports, vec![set.supports[0].id, set.supports[1].id]);
        assert_eq!(z.at_mm, set.supports[1].contact);
        // mit Querstrebe gleiche Stufe
        let (a, c) = (set.supports[0].id, set.supports[1].id);
        set.braces.push(crate::Brace { a, b: c, z_mm: [-1.0, 7.0], diameter_mm: 0.63 });
        assert_eq!(zone(&set).unwrap().level, Level::Red);
    }

    /// T11: Becher, Öffnung zur Folie (cup.stl-artig) → Rot „Saugnapf“ (≈ 314 mm² ≥ 50) als erste
    /// Zone, Tag „Kritisch“, Vorschlag Kippen; die Fläche ist die der Analyse (gleiche Zahl wie
    /// bei Claude).
    #[test]
    fn cup_suction_is_red() {
        let m = tm::cup();
        let (set, map) = run(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        assert_eq!(map.level, Level::Red, "{:#?}", map.zones);
        assert_eq!(map.tag(), "Kritisch · unkalibriert");
        let z = &map.zones[0];
        assert_eq!((z.kind, z.level), (RiskKind::SuctionCup, Level::Red), "{:#?}", map.zones);
        assert_eq!(z.text, SUCTION_CUP_DE);
        assert!((z.value - 314.0).abs() < 20.0, "{}", z.value);
        assert_eq!(z.value_text, format!("{} mm²", de(z.value, 0)));
        assert!(matches!(z.fix, Fix::Tilt) && z.ops.is_empty());
        assert_eq!(map.summary_de(3)[0], [SUCTION_CUP_DE.to_owned(), z.value_text.clone()]);
        let a = risk_analysis(&m, &set);
        assert_eq!(z.value, a.suction_cups[0].max_area_mm2);
        assert!(z.z_mm[1] > z.z_mm[0]);
    }

    /// Schwellen aus CLAUDE.md: Saugnapf < 10 kein Risiko, ≥ 10 Gelb, ≥ 50 Rot; Harzfalle ≥ 100
    /// Gelb, ≥ 500 Rot; Abzugsfläche ≥ 1.500 Gelb, > 3.000 Rot; Hohlraum ≥ 50 mm³ Rot.
    #[test]
    fn analysis_thresholds() {
        let m = tm::cup();
        let (set, r) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let a = risk_analysis(&m, &set);
        let area = a.suction_cups[0].max_area_mm2;
        let level = |th: RiskThresholds| {
            let map = risks_with_analysis(&m, &set, &r, &a, &th);
            map.zones.iter().find(|z| z.kind == RiskKind::SuctionCup).map(|z| z.level)
        };
        assert_eq!(level(RiskThresholds { suction_cup_mm2: [area - 1.0, area + 1.0], ..Default::default() }), Some(Level::Yellow));
        assert_eq!(level(RiskThresholds { suction_cup_mm2: [area + 1.0, area + 2.0], ..Default::default() }), None);
        assert_eq!(level(RiskThresholds::default()), Some(Level::Red));
        assert_eq!(at_least(10.0, [10.0, 50.0]), Level::Yellow);
        assert_eq!(at_least(9.9, [10.0, 50.0]), Level::Green);
        assert_eq!(at_least(50.0, [10.0, 50.0]), Level::Red);
        let th = RiskThresholds::default();
        assert_eq!((th.suction_cup_mm2, th.closed_void_mm3, th.resin_trap_mm3, th.peel_area_mm2), ([10.0, 50.0], 50.0, [100.0, 500.0], [1500.0, 3000.0]));
    }

    /// Becher umgedreht (Öffnung nach unten, gestützt): Harzfalle ≈ 5.650 mm³ ≥ 500 → Rot.
    /// Hohlkugel: geschlossener Hohlraum → Rot mit Ablauflöchern im CAD (orientierungsunabhängig).
    #[test]
    fn resin_trap_and_closed_void_are_red() {
        let (_, map) = run(&tm::cup(), [180.0, 0.0, 0.0], &SupportParams::default(), &Cosmetic::default());
        let z = map.zones.iter().find(|z| z.kind == RiskKind::ResinTrap).expect("Harzfalle");
        assert_eq!(z.level, Level::Red);
        assert!(z.text.contains("Harzfalle") && z.value_text.ends_with("mm³"), "{z:?}");
        assert!(!map.zones.iter().any(|z| z.kind == RiskKind::SuctionCup), "{:#?}", map.zones);

        let (_, map) = run(&tm::hollow_sphere(), [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let z = map.zones.iter().find(|z| z.kind == RiskKind::ClosedVoid).expect("Hohlraum");
        assert_eq!((z.level, &z.fix), (Level::Red, &Fix::CadHole));
        assert_eq!(z.text, CLOSED_VOID_DE);
        assert!(z.value > 8000.0, "{}", z.value);
        assert!(map.top(3).iter().any(|z| z.kind == RiskKind::ClosedVoid), "{:#?}", map.zones);
        let cup = map.zones.iter().find(|z| z.kind == RiskKind::SuctionCup).expect("Saugnapf");
        assert_eq!((cup.text.as_str(), &cup.fix), (SUCTION_CUP_CLOSING_DE, &Fix::CadHole));
    }

    /// Große Abzugsfläche: Platte 60 × 40 mm (2.400 mm²) → Gelb „Große Abzugsfläche“, kippen;
    /// die flache Unterseite steht trotzdem in der Zusammenfassung.
    #[test]
    fn large_peel_area_is_yellow() {
        let m = cuboid(V3::zeros(), V3::new(60.0, 40.0, 3.0));
        let (_, map) = run(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let z = map.zones.iter().find(|z| z.kind == RiskKind::PeelArea).expect("Abzugsfläche");
        assert_eq!(z.level, Level::Yellow);
        assert!((z.value - 2400.0).abs() < 60.0, "{}", z.value);
        assert!(z.text.starts_with("Große Abzugsfläche") && z.value_text.contains("mm² in"), "{z:?}");
        assert!(map.summary_de(1).iter().any(|r| r[0] == FLAT_UNDERSIDE_DE), "{:?}", map.summary_de(1));
    }

    /// T11a: Abzugsfläche über 3.000 mm² ist Rot (wie `tray.stl` flach, 10.499 mm²) – in der
    /// Zone, in der Gesamtstufe (Tag „Kritisch“) und in der Zeile der Halt-Karte; die
    /// Stufenlogik folgt CLAUDE.md (≥ 1.500 Gelb, > 3.000 Rot).
    #[test]
    fn very_large_peel_area_is_red() {
        let m = cuboid(V3::zeros(), V3::new(120.0, 90.0, 3.0));
        let (_, map) = run(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let z = map.zones.iter().find(|z| z.kind == RiskKind::PeelArea).expect("Abzugsfläche");
        assert!((z.value - 10_800.0).abs() < 300.0, "{}", z.value);
        assert_eq!(z.level, Level::Red, "{z:?}");
        assert_eq!((map.level, map.tag().as_str()), (Level::Red, "Kritisch · unkalibriert"));
        let rows = map.summary_levels_de(3);
        let row = rows.iter().find(|(_, r)| r[0] == z.text).expect("Zeile Abzugsfläche");
        assert_eq!(row.0, Some(Level::Red));
        assert_eq!(rows.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(), map.summary_de(3));
        assert_eq!(Level::Red.tone(), "bad");

        let th = RiskThresholds::default();
        assert_eq!(th.peel_level(10_499.0), Level::Red);
        assert_eq!(th.peel_level(3000.0), Level::Yellow);
        assert_eq!(th.peel_level(3000.5), Level::Red);
        assert_eq!(th.peel_level(1500.0), Level::Yellow);
        assert_eq!(th.peel_level(1499.0), Level::Green);
    }

    /// Die vorhandene Analyse (passende Lage, Standardraster) ergibt dieselbe Karte wie
    /// `risks_full`; eine andere Rasterweite oder Lage passt nicht.
    #[test]
    fn reused_analysis_gives_same_map() {
        let m = tm::cup();
        let (set, r) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let full = risks_full(&m, &set, &r, &RiskThresholds::default());
        let p = AnalysisParams { critical_angle_deg: 35.0, ..Default::default() };
        let a = analyze::analyze(&m, [0.0; 3], &p, &Cosmetic { cones: vec![NormalCone { dir: [0.0, 0.0, 1.0], angle_deg: 10.0 }], faces: vec![] });
        assert!(analysis_fits(&a, &set));
        let reused = risks_with_analysis(&m, &set, &r, &a, &RiskThresholds::default());
        assert_eq!(serde_json::to_value(&full).unwrap(), serde_json::to_value(&reused).unwrap());
        let coarse = analyze::analyze(&m, [0.0; 3], &AnalysisParams { voxel_mm: Some(0.5), ..Default::default() }, &Cosmetic::default());
        assert!(!analysis_fits(&coarse, &set));
        let turned = analyze::analyze(&m, [90.0, 0.0, 0.0], &AnalysisParams::default(), &Cosmetic::default());
        assert!(!analysis_fits(&turned, &set));
    }

    /// 5: Unterseite ist Sichtfläche und Meiden ist aus → rot (Kontakte auf Sichtfläche);
    /// alle Stützen entfernt → rot (Insel ohne Halt).
    #[test]
    fn cosmetic_contacts_and_islands_are_red() {
        let m = tm::cube();
        let c = Cosmetic { cones: vec![NormalCone { dir: [0.0, 0.0, -1.0], angle_deg: 10.0 }], faces: vec![] };
        let p = SupportParams { avoid_cosmetic: false, ..Default::default() };
        let (_, map) = run(&m, [0.0; 3], &p, &c);
        assert_eq!(map.level, Level::Red);
        let z = &map.top(3)[0];
        assert_eq!(z.kind, RiskKind::Cosmetic);
        assert!(z.text.contains("Sichtfläche") && z.supports.len() > 50, "{} ({})", z.text, z.supports.len());

        let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        set.retain(|_| false);
        let r = report(&m.oriented([0.0; 3]).0, &set, 0);
        let map = risks_full(&m, &set, &r, &RiskThresholds::default());
        assert!(has(&map, RiskKind::Island, Level::Red), "{:#?}", map.zones);
        assert!(map.zones.iter().any(|z| z.text.starts_with("Teil ohne Halt")));
    }
}
