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
use meshkit::{Aabb, Lang, Mesh, V3, rays::VerticalIndex};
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
        self.label(Lang::De)
    }

    /// Anzeige in `lang` (Deutsch wie [`Self::label_de`]; Englisch „No risks found“, „Check“,
    /// „Critical“).
    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Level::Green, Lang::De) => "Keine Risiken erkannt",
            (Level::Yellow, Lang::De) => "Prüfen",
            (Level::Red, Lang::De) => "Kritisch",
            (Level::Green, Lang::En) => "No risks found",
            (Level::Yellow, Lang::En) => "Check",
            (Level::Red, Lang::En) => "Critical",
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

    /// Stufe einer Harzfalle nach ihrem Volumen (mm³): Gelb ab `resin_trap_mm3[0]`, Rot ab `[1]`.
    pub fn resin_trap_level(&self, mm3: f32) -> Level {
        at_least(mm3, self.resin_trap_mm3)
    }

    /// Stufe eines geschlossenen Hohlraums nach seinem Volumen (mm³): Rot ab `closed_void_mm3`
    /// (Ablauflöcher; kein Gelb), darunter kein Risiko.
    pub fn closed_void_level(&self, mm3: f32) -> Level {
        at_least(mm3, [self.closed_void_mm3, self.closed_void_mm3])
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
    /// Radius (mm) um `at_mm`, der die ganze Zone umschließt (mindestens 1 mm) – Anker für
    /// Kamera und Puls bei „Zeigen“. Fehlt in älteren Karten (0).
    #[serde(default)]
    pub radius_mm: f32,
    /// Hülle der Zone `[min, max]` (Analyse-Rahmen, mm): betroffene Stützen (Kontakt bis
    /// Landung) bzw. Bereich am Modell. Fehlt in älteren Karten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub box_mm: Option<[[f32; 3]; 2]>,
    /// Blickrichtung für „Zeigen“ (Analyse-Rahmen, Einheitsvektor von der Zone zur Kamera):
    /// bei Mulden (Saugnapf, Harzfalle, Hohlraum) in die Öffnung hinein, bei Unterseiten von
    /// schräg unten, bei Stützen von der Seite – jeweils die Richtung, aus der möglichst viel der
    /// Zone frei zu sehen ist. Fehlt in älteren Karten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_dir: Option<[f32; 3]>,
    /// Betroffene Stützen.
    pub supports: Vec<u32>,
    /// Betroffene Dreiecke des Modells fürs Overlay – Indizes in `faces` des an [`risks_full`]
    /// übergebenen Netzes (Drehung ändert die Reihenfolge nicht). Leer bei reinen Stützen-Zonen
    /// (Schlankheit, lange Stützen, Sichtfläche) und in älteren Karten.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<u32>,
    /// Alltagssprache, z. B. „Lange, dünne Stütze hinten links“.
    pub text: String,
    /// Wert klein dahinter, z. B. „28 mm lang, Ø 0,9 mm“.
    pub value_text: String,
    pub fix: Fix,
    /// Fertige Operationen für `edit_supports` (leer, wenn nur Lage/Preset/Nutzer hilft).
    pub ops: Vec<EditOp>,
    /// Bausteine von `text`/`value_text` für andere Sprachen ([`Self::plain`]); fehlt in
    /// gelesenen Karten (dann gilt der deutsche Text).
    #[serde(skip)]
    #[schemars(skip)]
    words: Option<Words>,
}

/// Was die Texte einer Zone außer Art, Stufe, Wert und Ort brauchen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Words {
    place: Place,
    /// Anzahl betroffener Stützen.
    n: usize,
    /// Zusatzwert (Fläche je Stütze, Länge; Saugnapf: 1 = wird zum Hohlraum).
    aux: f32,
    /// Schaft-Ø der ersten Stütze (Schlankheit).
    shaft_mm: f32,
    /// Mindest-Halt-Quote in %.
    q_min: f32,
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
        self.tag_in(Lang::De)
    }

    /// Wie [`Self::tag`] in `lang` („No risks found · uncalibrated“); Trenner immer „ · “, vorn
    /// die Stufe ([`Level::label`]).
    pub fn tag_in(&self, lang: Lang) -> String {
        let base = self.level.label(lang);
        if self.calibrated { base.to_owned() } else { format!("{base} · {}", lang.pick("unkalibriert", "uncalibrated")) }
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
        self.summary(n, Lang::De)
    }

    /// Wie [`Self::summary_de`] in `lang`.
    pub fn summary(&self, n: usize, lang: Lang) -> Vec<[String; 2]> {
        self.summary_levels(n, lang).into_iter().map(|(_, row)| row).collect()
    }

    /// Wie [`Self::summary_de`], mit der Stufe jeder Risiko-Zeile (Farbe und Ampelpunkt in den
    /// Karten); `None` für die Zeile „Weitere Risiken“.
    pub fn summary_levels_de(&self, n: usize) -> Vec<(Option<Level>, [String; 2])> {
        self.summary_levels(n, Lang::De)
    }

    /// Wie [`Self::summary_levels_de`] in `lang` (Texte [`RiskZone::plain`], „More risks“).
    pub fn summary_levels(&self, n: usize, lang: Lang) -> Vec<(Option<Level>, [String; 2])> {
        let shown = self.shown(n);
        let mut rows: Vec<(Option<Level>, [String; 2])> = shown.iter().map(|z| (Some(z.level), z.plain(lang))).collect();
        if self.zones.len() > shown.len() {
            rows.push((None, [lang.pick("Weitere Risiken", "More risks").to_owned(), lang.int(self.zones.len() - shown.len())]));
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

    /// `[Text, Wert]` in `lang` (Deutsch = [`Self::plain_de`]). Gelesene Karten ohne Bausteine
    /// bleiben deutsch.
    pub fn plain(&self, lang: Lang) -> [String; 2] {
        match (lang, &self.words) {
            (Lang::En, Some(w)) => {
                let (a, b) = zone_texts(self.kind, self.level, self.value, self.limit, self.at_mm, w, lang);
                [a, b]
            }
            _ => [self.text.clone(), self.value_text.clone()],
        }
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
        // Bereich: bis zum nächsten Halt (Abstand `d`) um den weitesten Punkt, ± eine Schicht
        let e = V3::new(h.d.max(g.voxel), h.d.max(g.voxel), g.layer);
        raw.push(Raw::new(RiskKind::Span, level, h.d, th.span_mm, h.at, vec![], Fix::AddNear { x: h.at[0], y: h.at[1], z: h.at[2] })
            .ops(vec![add_op(h.at)])
            .area(V3::from(h.at) - e, V3::from(h.at) + e));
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
        // Bereich: Kreis gleicher Fläche um den Anker (+ ein Pixel), zwei Schichten tief
        let r = (i.area_mm2 / std::f32::consts::PI).sqrt() + g.voxel;
        let e = V3::new(r, r, 2.0 * g.layer);
        let mut r = Raw::new(RiskKind::Island, Level::Red, i.area_mm2, [0.0, 0.0], at, vec![], Fix::AddNear { x: at[0], y: at[1], z: at[2] })
            .area(V3::from(at) - e, V3::from(at) + e);
        r.ops = vec![add_op(at)];
        raw.push(r);
    }

    let mut zones: Vec<RiskZone> = merge(raw).into_iter().map(|r| r.finish(&b, set, q_min_pct)).collect();
    attach_faces(&m, &mut zones);
    attach_views(&g, &m, set, &mut zones);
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

/// Kleinster Radius einer Zone um ihren Ort (Kamera und Puls brauchen etwas Fläche).
pub const MIN_RADIUS_MM: f32 = 1.0;

/// Wie [`attach_faces`] eine Zone am Modell aufsucht.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FaceRule {
    /// Abwärts gewandte Dreiecke, die den Bereich berühren (Überhang, Insel, Fläche je Spitze).
    Down,
    /// Dreiecke, die das Höhenband des Bereichs schneiden (Querschnitt: Halt, Abzugsfläche).
    Band,
    /// Zur Mitte der Mulde gewandte Dreiecke mit Mitte im Bereich (Saugnapf, Harzfalle, Hohlraum).
    Inward,
}

fn face_rule(kind: RiskKind) -> Option<FaceRule> {
    match kind {
        RiskKind::Span | RiskKind::TipLoad | RiskKind::Island => Some(FaceRule::Down),
        RiskKind::Hold | RiskKind::PeelArea => Some(FaceRule::Band),
        RiskKind::SuctionCup | RiskKind::ClosedVoid | RiskKind::ResinTrap => Some(FaceRule::Inward),
        // Stützen-Zonen (Overlay färbt die Stützen); flache Unterseite bringt ihre Dreiecke mit
        RiskKind::Slender | RiskKind::LongSupport | RiskKind::Cosmetic | RiskKind::FlatUnderside => None,
    }
}

/// Betroffene Dreiecke des Modells `m` (Analyse-Rahmen) je Zone aus ihrem Bereich – für das
/// Overlay in ORSA. Dreiecke nach Mitten-Höhe sortiert, je Zone nur das passende Höhenfenster.
fn attach_faces(m: &Mesh, zones: &mut [RiskZone]) {
    if !zones.iter().any(|z| z.faces.is_empty() && face_rule(z.kind).is_some()) {
        return;
    }
    struct F {
        c: V3,
        n: V3,
        lo: V3,
        hi: V3,
    }
    let faces: Vec<F> = (0..m.faces.len())
        .map(|i| {
            let t = m.tri(i);
            F { c: (t[0] + t[1] + t[2]) / 3.0, n: m.normal(i), lo: t[0].inf(&t[1]).inf(&t[2]), hi: t[0].sup(&t[1]).sup(&t[2]) }
        })
        .collect();
    let mut order: Vec<u32> = (0..faces.len() as u32).collect();
    order.sort_by(|&a, &b| faces[a as usize].c.z.total_cmp(&faces[b as usize].c.z));
    // höchstes Dreieck: Fenster nach Mitten-Höhe für die Band-Regel
    let tall = faces.iter().map(|f| f.hi.z - f.lo.z).fold(0.0f32, f32::max);
    for zone in zones.iter_mut().filter(|z| z.faces.is_empty()) {
        let (Some(rule), Some([lo, hi])) = (face_rule(zone.kind), zone.box_mm) else { continue };
        let (lo, hi) = (V3::from(lo), V3::from(hi));
        let mid = (lo + hi) * 0.5;
        let reach = if rule == FaceRule::Inward { 0.0 } else { tall };
        let a = order.partition_point(|&i| faces[i as usize].c.z < lo.z - reach);
        let b = order.partition_point(|&i| faces[i as usize].c.z <= hi.z + reach);
        let inside_xy = |c: &V3| c.x >= lo.x && c.x <= hi.x && c.y >= lo.y && c.y <= hi.y;
        let touches = |f: &F| (0..3).all(|k| f.lo[k] <= hi[k] && f.hi[k] >= lo[k]);
        let mut out: Vec<u32> = order[a..b]
            .iter()
            .copied()
            .filter(|&i| {
                let f = &faces[i as usize];
                match rule {
                    FaceRule::Down => f.n.z < -0.05 && touches(f),
                    FaceRule::Band => touches(f),
                    FaceRule::Inward => inside_xy(&f.c) && f.n.dot(&(mid - f.c)) > 0.0,
                }
            })
            .collect();
        out.sort_unstable();
        // Mulden: Hülle auf die gefundenen Dreiecke (samt Ort) schrumpfen – der Suchbereich ist
        // absichtlich großzügig (Kreis der größten Fläche), bei schrägen Mulden oft so groß wie
        // das ganze Modell; „Zeigen“ soll die Mulde zeigen, nicht das Modell
        if rule == FaceRule::Inward && !out.is_empty() {
            let at = V3::from(zone.at_mm);
            let (mut blo, mut bhi) = (at, at);
            for &i in &out {
                blo = blo.inf(&faces[i as usize].lo);
                bhi = bhi.sup(&faces[i as usize].hi);
            }
            zone.box_mm = Some([blo.into(), bhi.into()]);
            zone.radius_mm = hull_radius(at, blo, bhi);
        }
        zone.faces = out;
    }
}

/// Radius um `at`, der die Hülle `[lo, hi]` ganz umschließt (mindestens [`MIN_RADIUS_MM`]).
fn hull_radius(at: V3, lo: V3, hi: V3) -> f32 {
    [lo.x, hi.x]
        .iter()
        .flat_map(|&x| [lo.y, hi.y].map(|y| (x, y)))
        .flat_map(|(x, y)| [lo.z, hi.z].map(|z| (V3::new(x, y, z) - at).norm()))
        .fold(MIN_RADIUS_MM, f32::max)
}

/// Richtungen für die Blickrichtung je Zone (Fibonacci-Kugel).
const VIEW_DIRS: usize = 160;
/// Höchstzahl Stichproben je Zone (Dreiecke bzw. Stützen) für die Blickrichtung.
const VIEW_SAMPLES: usize = 12;

/// Blickrichtung je Zone für „Zeigen“ ([`RiskZone::view_dir`]): Aus welcher Richtung sind
/// möglichst viele Stichpunkte der Zone frei zu sehen (Strahl verlässt das Raster des Modells
/// ohne Material zu treffen), möglichst nah an der Wunschrichtung ihrer Art?
///
/// Wunschrichtung: Mulden (Saugnapf, Harzfalle, Hohlraum) die Öffnung – Mittel der freien
/// Richtungen aus der Mulde heraus, ersatzweise die mittlere Normale ihrer Dreiecke (zeigt vom
/// Muldenboden zur Öffnung); Unterseiten (Überhang, Fläche je Spitze, Insel, flache Unterseite)
/// schräg von unten; Stützen-Zonen von der Seite, leicht von unten; Querschnitte (Halt,
/// Abzugsfläche) von der Seite, leicht von oben. „Seite“ ist die Seite des Modells, auf der die
/// Zone liegt (mittig: vorne).
fn attach_views(g: &Grid, m: &Mesh, set: &SupportSet, zones: &mut [RiskZone]) {
    if zones.is_empty() || g.layers.is_empty() {
        return;
    }
    let dirs = fibonacci_sphere(VIEW_DIRS);
    let b = m.bounds();
    let mid = (V3::from(b.min) + V3::from(b.max)) * 0.5;
    let size = (V3::from(b.max) - V3::from(b.min)).xy().norm().max(1.0);
    let step = 1.5 * g.voxel.max(g.layer);
    for z in zones.iter_mut() {
        let at = V3::from(z.at_mm);
        // Stichpunkte in der Luft vor der Zone
        let mut pts: Vec<V3> = Vec::new();
        let every = |n: usize| n.div_ceil(VIEW_SAMPLES).max(1);
        for &f in z.faces.iter().step_by(every(z.faces.len())) {
            let f = f as usize;
            if f < m.faces.len() {
                let t = m.tri(f);
                pts.push((t[0] + t[1] + t[2]) / 3.0 + m.normal(f) * step);
            }
        }
        for s in z.supports.iter().step_by(every(z.supports.len())).filter_map(|&id| set.get(id)) {
            pts.push((V3::from(s.contact) + V3::from(s.landing)) * 0.5);
        }
        pts.push(at);
        pts.retain(|p| !solid(g, *p));
        // Anteil freier Stichpunkte je Richtung
        let vis: Vec<f32> = dirs
            .iter()
            .map(|d| if pts.is_empty() { 0.0 } else { pts.iter().filter(|p| escapes(g, **p, *d)).count() as f32 / pts.len() as f32 })
            .collect();
        let side = {
            let h = (at - mid).xy();
            if h.norm() > 0.1 * size { V3::new(h.x, h.y, 0.0).normalize() } else { -V3::y() }
        };
        let pref = match z.kind {
            RiskKind::SuctionCup | RiskKind::ResinTrap | RiskKind::ClosedVoid => {
                // nur eine deutliche Richtung zählt (rundum frei bzw. geschlossen: keine)
                let open: V3 = dirs.iter().zip(&vis).map(|(d, v)| d * *v).sum();
                let open_sum: f32 = vis.iter().sum();
                let faces = || z.faces.iter().map(|&f| f as usize).filter(|&f| f < m.faces.len());
                let normal: V3 = faces().map(|f| m.normal(f) * m.face_area(f)).sum();
                let area: f32 = faces().map(|f| m.face_area(f)).sum();
                [(open, 0.1 * open_sum), (normal, 0.2 * area)]
                    .into_iter()
                    .find(|(v, min)| v.norm() > min.max(1e-6))
                    .map_or(side, |(v, _)| v.normalize())
            }
            RiskKind::Span | RiskKind::TipLoad | RiskKind::Island | RiskKind::FlatUnderside => (side * 0.8 - V3::z()).normalize(),
            RiskKind::Slender | RiskKind::LongSupport | RiskKind::Cosmetic => (side - V3::z() * 0.25).normalize(),
            RiskKind::Hold | RiskKind::PeelArea => (side + V3::z() * 0.35).normalize(),
        };
        // frei sichtbar zählt doppelt, Nähe zur Wunschrichtung einfach
        let pref_vis = if pts.is_empty() { 0.0 } else { pts.iter().filter(|p| escapes(g, **p, pref)).count() as f32 / pts.len() as f32 };
        let best = dirs
            .iter()
            .zip(&vis)
            .map(|(d, v)| (*d, 2.0 * v + d.dot(&pref)))
            .fold((pref, 2.0 * pref_vis + 1.0), |a, b| if b.1 > a.1 + 1e-6 { b } else { a })
            .0;
        z.view_dir = Some(best.into());
    }
}

/// `n` gleichmäßig verteilte Einheitsvektoren.
fn fibonacci_sphere(n: usize) -> Vec<V3> {
    let g = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    (0..n)
        .map(|i| {
            let z = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - z * z).sqrt();
            let t = g * i as f32;
            V3::new(r * t.cos(), r * t.sin(), z)
        })
        .collect()
}

/// Liegt `p` in Material (Raster des Modells)? Außerhalb des Rasters: nein.
fn solid(g: &Grid, p: V3) -> bool {
    let (x, y) = g.to_px(p.x, p.y);
    let k = (p.z / g.layer).floor();
    if x < 0 || y < 0 || k < 0.0 || x as usize >= g.w || y as usize >= g.h || k as usize >= g.layers.len() {
        return false;
    }
    g.layers[k as usize][g.idx(x as usize, y as usize)] != 0
}

/// Verlässt der Strahl von `p` in Richtung `d` das Raster, ohne Material zu treffen?
fn escapes(g: &Grid, p: V3, d: V3) -> bool {
    let step = 0.7 * g.voxel.min(g.layer);
    let lo = V3::new(g.origin[0], g.origin[1], 0.0);
    let hi = V3::new(g.origin[0] + g.w as f32 * g.voxel, g.origin[1] + g.h as f32 * g.voxel, g.layers.len() as f32 * g.layer);
    let n = ((hi - lo).norm() / step).ceil() as usize + 2;
    // erster Schritt aus dem Stichpunkt heraus (er selbst liegt in der Luft)
    for i in 1..=n {
        let q = p + d * (i as f32 * step);
        if (0..3).any(|k| q[k] < lo[k] || q[k] > hi[k]) {
            return true;
        }
        if solid(g, q) {
            return false;
        }
    }
    true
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
    /// Bereich am Modell (Analyse-Rahmen); `None`: aus den Stützen bzw. nur der Ort.
    bx: Option<(V3, V3)>,
    /// Dreiecke des Modells, falls schon bekannt (flache Unterseite); sonst aus `bx`.
    faces: Vec<u32>,
}

impl Raw {
    fn new(kind: RiskKind, level: Level, value: f32, limit: [f32; 2], at: [f32; 3], supports: Vec<u32>, fix: Fix) -> Self {
        Self { kind, level, value, limit, at, z: [at[2], at[2]], supports, fix, ops: Vec::new(), aux: 0.0, sum: V3::from(at), cnt: 1.0, bx: None, faces: Vec::new() }
    }

    /// Bereich `[lo, hi]` am Modell (Analyse-Rahmen).
    fn area(mut self, lo: V3, hi: V3) -> Self {
        self.bx = Some((lo, hi));
        self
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
        let shaft_mm = match self.kind {
            RiskKind::Slender => self.supports.first().and_then(|&id| set.get(id)).map_or(0.0, |s| s.shaft_diameter_mm),
            _ => 0.0,
        };
        let words = Words { place: Place::of([c.x, c.y, c.z], b), n: self.supports.len(), aux: self.aux, shaft_mm, q_min };
        let (text, value_text) = zone_texts(self.kind, self.level, self.value, self.limit, self.at, &words, Lang::De);
        // Hülle: Bereich am Modell, dazu die Stützen (Kontakt bis Landung) und der Ort selbst
        let at = V3::from(self.at);
        let (mut lo, mut hi) = self.bx.unwrap_or((at, at));
        for s in self.supports.iter().filter_map(|&id| set.get(id)) {
            for p in [V3::from(s.contact), V3::from(s.landing)] {
                lo = lo.inf(&p);
                hi = hi.sup(&p);
            }
        }
        lo = lo.inf(&at);
        hi = hi.sup(&at);
        let radius = hull_radius(at, lo, hi);
        RiskZone {
            id: 0,
            kind: self.kind,
            level: self.level,
            value: self.value,
            limit: self.limit,
            at_mm: self.at,
            z_mm: self.z,
            radius_mm: radius,
            box_mm: Some([lo.into(), hi.into()]),
            view_dir: None,
            supports: self.supports,
            faces: self.faces,
            text,
            value_text,
            fix: self.fix,
            ops: self.ops,
            words: Some(words),
        }
    }
}

/// `(Text, Wert)` einer Zone in `lang` – einzige Stelle der Zonentexte (Deutsch landet in
/// `RiskZone::text`/`value_text`).
fn zone_texts(kind: RiskKind, level: Level, value: f32, limit: [f32; 2], at: [f32; 3], w: &Words, lang: Lang) -> (String, String) {
    let num = |x: f32, d: usize| lang.num(x, d);
    let loc = w.place.text(lang);
    let n = w.n;
    let en = lang == Lang::En;
    match kind {
        RiskKind::Span if en => (format!("Unsupported overhang {loc}"), format!("{} mm to the nearest support", num(value, 1))),
        RiskKind::Span => (format!("Freier Überhang {loc}"), format!("{} mm bis zur nächsten Stütze", num(value, 1))),
        RiskKind::TipLoad if en => (format!("Few supports for the area {loc}"), format!("{} mm² per support", num(w.aux, 0))),
        RiskKind::TipLoad => (format!("Wenige Stützen für die Fläche {loc}"), format!("{} mm² je Stütze", num(w.aux, 0))),
        RiskKind::Slender => {
            let what = match (en, n > 1) {
                (true, true) => format!("{} long, thin supports", lang.int(n)),
                (true, false) => "Long, thin support".into(),
                (false, true) => format!("{} lange, dünne Stützen", lang.int(n)),
                (false, false) => "Lange, dünne Stütze".into(),
            };
            let value = match en {
                true => format!("{} mm long, Ø {} mm", num(w.aux, 0), num(w.shaft_mm, 1)),
                false => format!("{} mm lang, Ø {} mm", num(w.aux, 0), num(w.shaft_mm, 1)),
            };
            (format!("{what} {loc}"), value)
        }
        RiskKind::LongSupport => {
            let mm = num(value, 0);
            let lim = num(limit[0], 0);
            match (en, n > 1) {
                (true, true) => (format!("Supports up to {mm} mm long – lay flatter"), format!("{} supports over {lim} mm", lang.int(n))),
                (true, false) => (format!("Support {mm} mm long – lay flatter"), format!("1 support over {lim} mm")),
                (false, true) => (format!("Stützen bis {mm} mm lang – flacher kippen"), format!("{} Stützen über {lim} mm", lang.int(n))),
                (false, false) => (format!("Stütze {mm} mm lang – flacher kippen"), format!("1 Stütze über {lim} mm")),
            }
        }
        RiskKind::Hold if en => (
            format!("Too little hold at {} mm height", num(at[2], 0)),
            format!("Hold {} % instead of {} %", num(value, 2), num(w.q_min, 1)),
        ),
        RiskKind::Hold => (
            format!("Zu wenig Halt in {} mm Höhe", num(at[2], 0)),
            format!("Halt {} % statt {} %", num(value, 2), num(w.q_min, 1)),
        ),
        RiskKind::Cosmetic => {
            let text = match (en, n > 1) {
                (true, true) => format!("{} supports on a visible face {loc}", lang.int(n)),
                (true, false) => format!("Support on a visible face {loc}"),
                (false, true) => format!("{} Stützen auf einer Sichtfläche {loc}", lang.int(n)),
                (false, false) => format!("Stütze auf einer Sichtfläche {loc}"),
            };
            (text, lang.pick("Narbe sichtbar", "Visible scar").into())
        }
        RiskKind::Island if en => (format!("Part without support {loc}"), format!("{} mm² at {} mm height", num(value, 1), num(at[2], 1))),
        RiskKind::Island => (format!("Teil ohne Halt {loc}"), format!("{} mm² in {} mm Höhe", num(value, 1), num(at[2], 1))),
        RiskKind::FlatUnderside => (
            flat_underside_text(lang).to_owned(),
            // Stützenzahl steht in der Halt-Karte schon im Block „Stützen“ (jede Kennzahl einmal)
            format!("{} mm² {}", lang.int(value.round() as usize), lang.pick("flach", "flat")),
        ),
        RiskKind::SuctionCup => {
            let text = match (en, w.aux > 0.5) {
                (true, true) => SUCTION_CUP_CLOSING_EN,
                (true, false) => SUCTION_CUP_EN,
                (false, true) => SUCTION_CUP_CLOSING_DE,
                (false, false) => SUCTION_CUP_DE,
            };
            (text.to_owned(), format!("{} mm²", num(value, 0)))
        }
        RiskKind::ClosedVoid => (lang.pick(CLOSED_VOID_DE, CLOSED_VOID_EN).to_owned(), format!("{} mm³", num(value, 0))),
        RiskKind::ResinTrap => {
            let text = match (en, level == Level::Red) {
                (true, true) => "Large resin trap – tilt or add a drain hole",
                (true, false) => "Resin trap – tilt",
                (false, true) => "Große Harzfalle – kippen oder Ablaufloch",
                (false, false) => "Harzfalle – kippen",
            };
            (text.to_owned(), format!("{} mm³", num(value, 0)))
        }
        RiskKind::PeelArea if en => (
            "Large peel area – tilt 30–45°".to_owned(),
            format!("{} mm² at {} mm height", num(value, 0), num(at[2], 0)),
        ),
        RiskKind::PeelArea => (
            "Große Abzugsfläche – 30–45° kippen".to_owned(),
            format!("{} mm² in {} mm Höhe", num(value, 0), num(at[2], 0)),
        ),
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
            head.bx = match (head.bx, r.bx) {
                (Some((a0, a1)), Some((b0, b1))) => Some((a0.inf(&b0), a1.sup(&b1))),
                (a, b) => a.or(b),
            };
            head.faces.extend(r.faces);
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
    place(at, b, Lang::De)
}

/// Wie [`place_de`] in `lang` („hinten links“ bzw. „at the back left“).
pub fn place(at: [f32; 3], b: &Aabb, lang: Lang) -> String {
    Place::of(at, b).text(lang)
}

/// Drittel des Modells, in dem ein Ort liegt: `row` −1 vorne, 1 hinten; `col` −1 links, 1 rechts;
/// 0 Mitte (bzw. Modell schmaler als 3 mm).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    row: i8,
    col: i8,
}

impl Place {
    fn of(at: [f32; 3], b: &Aabb) -> Self {
        let third = |v: f32, lo: f32, hi: f32| -> i8 {
            let w = hi - lo;
            if w < 3.0 {
                return 0;
            }
            let f = (v - lo) / w;
            if f < 1.0 / 3.0 {
                -1
            } else if f > 2.0 / 3.0 {
                1
            } else {
                0
            }
        };
        Self { row: third(at[1], b.min[1], b.max[1]), col: third(at[0], b.min[0], b.max[0]) }
    }

    fn text(self, lang: Lang) -> String {
        let row = match self.row {
            -1 => lang.pick("vorne", "front"),
            1 => lang.pick("hinten", "back"),
            _ => "",
        };
        let col = match self.col {
            -1 => lang.pick("links", "left"),
            1 => lang.pick("rechts", "right"),
            _ => "",
        };
        match (lang, row, col) {
            (Lang::De, "", "") => "in der Mitte".into(),
            (Lang::De, r, "") => r.into(),
            (Lang::De, "", c) => c.into(),
            (Lang::De, r, c) => format!("{r} {c}"),
            (Lang::En, "", "") => "in the middle".into(),
            (Lang::En, r, "") => format!("at the {r}"),
            (Lang::En, "", c) => format!("on the {c}"),
            (Lang::En, r, c) => format!("at the {r} {c}"),
        }
    }
}

/// Ganze Zahl mit Tausenderpunkt („2.179“).
pub fn thousands_de(n: usize) -> String {
    Lang::De.int(n)
}

/// Text der Zone [`RiskKind::FlatUnderside`].
pub const FLAT_UNDERSIDE_DE: &str = "Große flache Unterseite – Kippen empfohlen";
/// Texte der Zone [`RiskKind::SuctionCup`] (offen bzw. wird später zum geschlossenen Hohlraum).
pub const SUCTION_CUP_DE: &str = "Saugnapf – kippen oder Belüftungsloch";
pub const SUCTION_CUP_CLOSING_DE: &str = "Saugnapf, wird zum Hohlraum – Belüftungsloch im CAD";
/// Text der Zone [`RiskKind::ClosedVoid`].
pub const CLOSED_VOID_DE: &str = "Geschlossener Hohlraum – Ablauflöcher im CAD";
/// Englische Gegenstücke (Oberflächensprache Englisch, [`RiskZone::plain`]).
pub const FLAT_UNDERSIDE_EN: &str = "Large flat underside – tilting recommended";
pub const SUCTION_CUP_EN: &str = "Suction cup – tilt or add a vent hole";
pub const SUCTION_CUP_CLOSING_EN: &str = "Suction cup, becomes a cavity – vent hole in CAD";
pub const CLOSED_VOID_EN: &str = "Closed cavity – drain holes in CAD";

/// Text der Zone [`RiskKind::FlatUnderside`] in `lang` – ORSA erkennt daran den Hinweis „Lage
/// vorschlagen“ ([`is_flat_underside_text`]).
pub fn flat_underside_text(lang: Lang) -> &'static str {
    lang.pick(FLAT_UNDERSIDE_DE, FLAT_UNDERSIDE_EN)
}

/// Ist `text` der Text der flachen Unterseite (in irgendeiner Sprache)?
pub fn is_flat_underside_text(text: &str) -> bool {
    text == FLAT_UNDERSIDE_DE || text == FLAT_UNDERSIDE_EN
}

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
        // Bereich: Kreis der größten Fläche (großzügig, auch für längliche Mulden) über die Höhe;
        // die Dreiecke filtert [`attach_faces`] auf die zur Mulde gewandten Flächen
        let r = 1.3 * (p.max_area_mm2 / std::f32::consts::PI).sqrt() + a.voxel_mm;
        let lo = V3::new(at[0] - r, at[1] - r, p.z_from_mm - a.layer_mm);
        let hi = V3::new(at[0] + r, at[1] + r, p.z_to_mm + a.layer_mm);
        let mut r = Raw::new(kind, level, value, limit, at, vec![], fix).area(lo, hi);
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
    for p in a.closed_cavities.iter().filter(|p| th.closed_void_level(p.volume_mm3) != Level::Green) {
        out.push(pocket(RiskKind::ClosedVoid, th.closed_void_level(p.volume_mm3), p.volume_mm3, void, p, Fix::CadHole));
    }
    for p in &a.resin_traps {
        let level = th.resin_trap_level(p.volume_mm3);
        if level != Level::Green {
            out.push(pocket(RiskKind::ResinTrap, level, p.volume_mm3, th.resin_trap_mm3, p, Fix::Tilt));
        }
    }
    let peel = a.cross_section.max_peel_area_mm2;
    let level = th.peel_level(peel);
    if level != Level::Green {
        let at = [0.5 * (b.min[0] + b.max[0]), 0.5 * (b.min[1] + b.max[1]), a.cross_section.max_peel_z_mm];
        // Bereich: Querschnitt in dieser Höhe (Band um das Modell, ± eine Schicht)
        let lo = V3::new(b.min[0], b.min[1], at[2] - a.layer_mm);
        let hi = V3::new(b.max[0], b.max[1], at[2] + a.layer_mm);
        out.push(Raw::new(RiskKind::PeelArea, level, peel, th.peel_area_mm2, at, vec![], Fix::Tilt).area(lo, hi));
    }
}

/// Größte zusammenhängende, fast waagrechte Abwärtsfläche: Fläche (mm²), Schwerpunkt, Hülle
/// (min, max). Dreiecke hängen über gemeinsame Ecken zusammen (Lage auf 1 µm gerundet, damit
/// auch unverschweißte Netze zusammenhängen).
#[cfg(test)]
pub(crate) fn largest_flat_underside(m: &Mesh, tilt_deg: f32) -> Option<(f32, V3, V3, V3)> {
    largest_flat_underside_faces(m, tilt_deg).map(|(a, c, lo, hi, _)| (a, c, lo, hi))
}

/// Wie [`largest_flat_underside`], dazu die Dreiecke der Fläche (aufsteigend).
fn largest_flat_underside_faces(m: &Mesh, tilt_deg: f32) -> Option<(f32, V3, V3, V3, Vec<u32>)> {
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
    // je Gruppe: Fläche, flächengewichtete Mitte, Hülle, Dreiecke
    type Group = (f32, V3, V3, V3, Vec<u32>);
    let mut groups: BTreeMap<usize, Group> = BTreeMap::new();
    for (k, &f) in flat.iter().enumerate() {
        let g = find(&mut parent, k);
        let t = m.tri(f);
        let a = m.face_area(f);
        let c = (t[0] + t[1] + t[2]) / 3.0;
        let e = groups.entry(g).or_insert((0.0, V3::zeros(), V3::repeat(f32::INFINITY), V3::repeat(f32::NEG_INFINITY), Vec::new()));
        e.0 += a;
        e.1 += c * a;
        for v in t {
            e.2 = e.2.inf(&v);
            e.3 = e.3.sup(&v);
        }
        e.4.push(f as u32);
    }
    let (area, sum, lo, hi, faces) = groups.into_values().max_by(|a, b| a.0.total_cmp(&b.0))?;
    (area > 0.0).then(|| (area, sum / area, lo, hi, faces))
}

/// Große flache Unterseite (nur Gelb, Vorschlag: kippen).
fn flat_underside(m: &Mesh, set: &SupportSet, th: &RiskThresholds, out: &mut Vec<Raw>) {
    let Some((area, c, lo, hi, faces)) = largest_flat_underside_faces(m, th.flat_tilt_deg) else { return };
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
    let mut r = Raw::new(RiskKind::FlatUnderside, Level::Yellow, area, lim, [c.x, c.y, c.z], ids, Fix::Tilt).area(lo, hi);
    r.faces = faces;
    out.push(r);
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
        let (c, f) = (V3::from(s.contact), t.far);
        let e = V3::repeat(0.25 * set.params.spacing_mm.max(0.3));
        let mut r = Raw::new(RiskKind::TipLoad, level, ratio, th.area_per_tip, s.contact, vec![id], Fix::AddNear { x: at[0], y: at[1], z: at[2] })
            .area(c.inf(&f) - e, c.sup(&f) + e);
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
        let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (i, &v) in g.layers[k].iter().enumerate() {
            if v == 1 {
                let (x, y) = ((i % g.w) as f32, (i / g.w) as f32);
                sx += x as f64;
                sy += y as f64;
                n += 1;
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
        let [cx, cy] = if n > 0 { g.center((sx / n as f64) as f32, (sy / n as f64) as f32) } else { [0.0, 0.0] };
        // Bereich: Querschnitt dieser Schicht (Band um das Modell, ± eine Schicht)
        let (lo, hi) = if n > 0 {
            let ([ax, ay], [bx, by]) = (g.center(x0, y0), g.center(x1, y1));
            let h = 0.5 * g.voxel;
            (V3::new(ax - h, ay - h, z - g.layer), V3::new(bx + h, by + h, z + g.layer))
        } else {
            (V3::new(cx, cy, z - g.layer), V3::new(cx, cy, z + g.layer))
        };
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
        let mut r = Raw::new(RiskKind::Hold, level, q * 100.0, lim, [cx, cy, z], vec![], fix).area(lo, hi);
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

    fn de(x: f32, decimals: usize) -> String {
        Lang::De.num(x, decimals)
    }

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
        // P9e: Stufen für die Lagekarte des MCP aus denselben Schwellen
        let lv = |f: fn(&RiskThresholds, f32) -> Level, xs: [f32; 4]| xs.map(|x| f(&th, x));
        use Level::{Green as G, Red as R, Yellow as Y};
        assert_eq!(lv(RiskThresholds::resin_trap_level, [99.0, 100.0, 499.0, 2510.0]), [G, Y, Y, R]);
        assert_eq!(lv(RiskThresholds::closed_void_level, [0.0, 49.9, 50.0, 9000.0]), [G, G, R, R]);
        assert_eq!(lv(RiskThresholds::suction_level, [9.9, 10.0, 49.9, 50.0]), [G, Y, Y, R]);
        assert_eq!(lv(RiskThresholds::peel_level, [1499.0, 1500.0, 3000.0, 3001.0]), [G, Y, Y, R]);
    }

    /// P9a: Blickrichtung für „Zeigen“ – bei Mulden in die Öffnung hinein (Becher gekippt wie im
    /// Befund: Harzfalle; Becher schräg mit Öffnung zur Folie: Saugnapf), bei Unterseiten von
    /// unten. Die Hülle der Mulde liegt in der Mulde (nicht das ganze Modell).
    #[test]
    fn view_dir_looks_into_the_opening() {
        let m = tm::cup();
        for (rot, kind) in [([180.0, -45.0, 180.0], RiskKind::ResinTrap), ([0.0, 45.0, 0.0], RiskKind::SuctionCup), ([180.0, 0.0, 0.0], RiskKind::ResinTrap), ([0.0; 3], RiskKind::SuctionCup)] {
            let (_, map) = run(&m, rot, &SupportParams::default(), &Cosmetic::default());
            let z = map.zones.iter().find(|z| z.kind == kind).unwrap_or_else(|| panic!("{rot:?}: {kind:?} fehlt"));
            // Öffnung des Bechers: seine Achse +Z, gedreht
            let open = meshkit::rotation_from_deg(rot) * V3::z();
            let v = V3::from(z.view_dir.expect("Blickrichtung"));
            assert!((v.norm() - 1.0).abs() < 1e-4);
            assert!(v.dot(&open) > 0.9, "{rot:?}: Blick {v:?} nicht in die Öffnung {open:?}");
            // Hülle: Innenraum des Bechers (Ø 20 mm, 18 mm tief), nicht der ganze Becher (Ø 24 mm)
            let [lo, hi] = z.box_mm.unwrap();
            let size = V3::from(hi) - V3::from(lo);
            let (b, _) = m.oriented(rot);
            let whole = V3::from(b.bounds().max) - V3::from(b.bounds().min);
            assert!(size.norm() < 0.95 * whole.norm(), "{rot:?}: Hülle {size:?} ≈ Modell {whole:?}");
        }
        // Unterseite (Überhang am Napf-Boden): von unten
        let (_, map) = run(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let under: Vec<&RiskZone> = map.zones.iter().filter(|z| matches!(z.kind, RiskKind::Span | RiskKind::TipLoad)).collect();
        assert!(!under.is_empty(), "{:#?}", map.zones);
        for z in under {
            assert!(z.view_dir.unwrap()[2] < -0.3, "{:?}: {:?}", z.kind, z.view_dir);
        }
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

    /// Paket 9: Jede Zone hat einen Anker (Ort + Radius ≥ 1 mm) innerhalb der Hülle von Modell und
    /// Stützen und eine Geometrie fürs Overlay: Bereichs-Zonen Dreiecke des Modells, Stützen-Zonen
    /// ihre Stützen. Hülle enthält den Ort, Dreiecks-Indizes gültig und aufsteigend.
    #[test]
    fn every_zone_has_anchor_and_geometry() {
        let corner = cuboid(V3::zeros(), V3::repeat(13.2));
        let plate = cuboid(V3::zeros(), V3::new(120.0, 90.0, 3.0));
        let mut cases: Vec<(&str, Mesh, [f32; 3], SupportSet, SupportReport)> = Vec::new();
        let mut add = |name: &'static str, m: Mesh, rot: [f32; 3], edit: &dyn Fn(&mut SupportSet)| {
            let (mut set, _) = generate(&m, rot, &SupportParams::default(), &Cosmetic::default());
            edit(&mut set);
            let r = report(&m.oriented(rot).0, &set, 0);
            cases.push((name, m, rot, set, r));
        };
        add("Napf", tm::cup(), [0.0; 3], &|_| {});
        add("Harzfalle", tm::cup(), [180.0, 0.0, 0.0], &|_| {});
        add("Platte", plate, [0.0; 3], &|_| {});
        add("Ecke", corner, [45.0, 35.26, 0.0], &|s| s.retain(|s| s.source == Source::Minimum));
        add("dünn", tm::cube(), [0.0; 3], &|s| s.retain(|s| s.id % 4 == 0));
        add("Insel", tm::cube(), [0.0; 3], &|s| s.retain(|_| false));
        add("Haken", tm::island_hook(), [0.0; 3], &|s| {
            s.braces.clear();
            for x in &mut s.supports {
                x.shaft_diameter_mm = 0.5;
                x.landing[2] = x.contact[2] - 45.0;
            }
        });
        let mut kinds = std::collections::BTreeSet::new();
        for (name, m, rot, set, r) in &cases {
            let map = risks_full(m, set, r, &RiskThresholds::default());
            let b = m.oriented(*rot).0.bounds();
            let (mut lo, mut hi) = (V3::from(b.min), V3::from(b.max));
            for s in &set.supports {
                for p in [V3::from(s.contact), V3::from(s.landing)] {
                    lo = lo.inf(&p);
                    hi = hi.sup(&p);
                }
            }
            assert!(!map.zones.is_empty(), "{name}: keine Zonen");
            for z in &map.zones {
                kinds.insert(z.kind);
                let at = V3::from(z.at_mm);
                let eps = 1e-3;
                assert!((0..3).all(|k| at[k] >= lo[k] - eps && at[k] <= hi[k] + eps), "{name} {:?}: Anker {at:?} außerhalb {lo:?}–{hi:?}", z.kind);
                assert!(z.radius_mm >= MIN_RADIUS_MM, "{name} {:?}: Radius {}", z.kind, z.radius_mm);
                let [blo, bhi] = z.box_mm.expect("Hülle");
                assert!((0..3).all(|k| blo[k] <= z.at_mm[k] + eps && z.at_mm[k] <= bhi[k] + eps), "{name} {:?}: Ort nicht in der Hülle", z.kind);
                // die Kugel um den Anker umschließt die Hülle
                for c in [blo, bhi] {
                    assert!((V3::from(c) - at).norm() <= z.radius_mm + eps, "{name} {:?}: Hülle größer als Radius", z.kind);
                }
                assert!(z.faces.windows(2).all(|w| w[0] < w[1]) && z.faces.iter().all(|&f| (f as usize) < m.faces.len()));
                let v = V3::from(z.view_dir.expect("Blickrichtung"));
                assert!((v.norm() - 1.0).abs() < 1e-4, "{name} {:?}: Blickrichtung {v:?}", z.kind);
                match face_rule(z.kind) {
                    Some(_) => assert!(!z.faces.is_empty(), "{name} {:?}: keine Dreiecke", z.kind),
                    None if z.kind == RiskKind::FlatUnderside => assert!(!z.faces.is_empty()),
                    None => assert!(!z.supports.is_empty() && z.faces.is_empty(), "{name} {:?}: Stützen-Zone ohne Stützen", z.kind),
                }
            }
        }
        for k in [RiskKind::SuctionCup, RiskKind::ResinTrap, RiskKind::PeelArea, RiskKind::FlatUnderside, RiskKind::Hold, RiskKind::TipLoad, RiskKind::Span, RiskKind::Island, RiskKind::Slender, RiskKind::LongSupport] {
            assert!(kinds.contains(&k), "{k:?} nicht geprüft: {kinds:?}");
        }
    }

    /// Paket 9: „Lange Stützen“ nennt genau die Stützen ab der Gelb-Grenze (40 mm); die Hülle
    /// reicht vom höchsten Kontakt bis zur tiefsten Landung.
    #[test]
    fn long_support_zone_lists_its_supports() {
        let m = tm::cube();
        let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let long: Vec<u32> = set.supports.iter().step_by(7).map(|s| s.id).collect();
        for s in set.supports.iter_mut().filter(|s| long.contains(&s.id)) {
            s.landing[2] = s.contact[2] - 45.0;
        }
        let r = report(&m.oriented([0.0; 3]).0, &set, 0);
        let map = risks_full(&m, &set, &r, &RiskThresholds::default());
        let z = map.zones.iter().find(|z| z.kind == RiskKind::LongSupport).expect("lange Stützen");
        let mut ids = z.supports.clone();
        ids.sort_unstable();
        assert_eq!(ids, long);
        let [lo, hi] = z.box_mm.unwrap();
        let min_landing = set.supports.iter().filter(|s| long.contains(&s.id)).map(|s| s.landing[2]).fold(f32::INFINITY, f32::min);
        assert!((lo[2] - min_landing).abs() < 1e-4 && hi[2] >= z.at_mm[2]);
        assert!(z.faces.is_empty());
    }

    /// Paket 9: Die Dreiecke des Saugnapfs (Becher, Öffnung zur Folie) liegen in der Napf-Fläche:
    /// innen (Radius ≤ 10 mm), zwischen Boden innen (z = 2) und Rand (z = 20), der Mulde
    /// zugewandt – Boden innen und Innenwand sind dabei, Außenwand, Rand und Unterseite nicht.
    #[test]
    fn suction_cup_faces_lie_in_the_cup() {
        let m = tm::cup();
        let (set, r) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let map = risks_full(&m, &set, &r, &RiskThresholds::default());
        let z = map.zones.iter().find(|z| z.kind == RiskKind::SuctionCup).expect("Saugnapf");
        let (o, _) = m.oriented([0.0; 3]);
        assert!(!z.faces.is_empty());
        let (mut floor, mut wall) = (0, 0);
        for &f in &z.faces {
            let t = o.tri(f as usize);
            let c = (t[0] + t[1] + t[2]) / 3.0;
            let n = o.normal(f as usize);
            let r = c.xy().norm();
            assert!(r <= 10.0 + 1e-3, "Dreieck {f} außerhalb der Mulde: r = {r}");
            assert!(c.z >= 2.0 - 1e-3 && c.z <= 20.0 + 1e-3, "Dreieck {f}: z = {}", c.z);
            if n.z > 0.9 {
                floor += 1;
                assert!((c.z - 2.0).abs() < 1e-3, "Boden innen bei z = 2: {}", c.z);
            } else if n.z.abs() < 0.1 {
                wall += 1;
                assert!(n.xy().dot(&(-c.xy())) > 0.0, "Wand nach innen");
            }
        }
        assert!(floor > 0 && wall > 0, "Boden {floor}, Wand {wall}");
        // Hülle = Napf-Fläche (P9a: nicht der Suchkreis ×1,3)
        let [lo, hi] = z.box_mm.unwrap();
        assert!(lo[0] >= -10.0 - 1e-3 && hi[0] <= 10.0 + 1e-3 && lo[2] >= 2.0 - 1e-3 && hi[2] <= 20.0 + 1e-3, "{lo:?} {hi:?}");
        // Anker in der Mulde
        assert!(V3::from(z.at_mm).xy().norm() < 1.0 && z.at_mm[2] > 2.0 && z.at_mm[2] < 20.0, "{:?}", z.at_mm);
    }

    /// Ältere Karten ohne Overlay-Felder bleiben lesbar (Radius 0, keine Hülle, keine Dreiecke).
    #[test]
    fn zone_without_overlay_fields_deserializes() {
        let m = tm::cup();
        let (set, r) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let map = risks_full(&m, &set, &r, &RiskThresholds::default());
        let mut v = serde_json::to_value(&map.zones[0]).unwrap();
        assert!(v.get("faces").is_some() && v.get("radius_mm").is_some());
        assert!(v.get("view_dir").is_some());
        for k in ["radius_mm", "box_mm", "faces", "view_dir"] {
            v.as_object_mut().unwrap().remove(k);
        }
        let old: RiskZone = serde_json::from_value(v).unwrap();
        assert_eq!((old.radius_mm, old.box_mm, old.faces.len(), old.view_dir), (0.0, None, 0, None));
        assert_eq!(old.text, map.zones[0].text);
    }

    /// Oberflächensprache Englisch: jede Zonenart englisch, ohne deutsche Wörter und deutsche
    /// Zahlen; Deutsch unverändert (= `text`/`value_text`); Tag mit „ · “ wie auf Deutsch.
    /// Gelesene Karten (ohne Bausteine) bleiben deutsch.
    #[test]
    fn zone_texts_follow_language() {
        let th = RiskThresholds::default();
        let mut maps = Vec::new();
        // Spannweite: ausgedünnte Unterseite; Inseln: keine Stützen
        let cube = tm::cube();
        let (set, _) = generate(&cube, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        for keep in [4, 1_000_000] {
            let mut s = set.clone();
            s.retain(|x| x.id % keep == 0);
            let r = report(&cube.oriented([0.0; 3]).0, &s, 0);
            maps.push(risks_full(&cube, &s, &r, &th));
        }
        // Halt-Quote und Fläche je Spitze: eine Stütze unter der Ecke
        let corner = cuboid(V3::zeros(), V3::repeat(13.2));
        let rot = [45.0, 35.26, 0.0];
        let (mut s, _) = generate(&corner, rot, &SupportParams::default(), &Cosmetic::default());
        s.retain(|x| x.source == Source::Minimum);
        let r = report(&corner.oriented(rot).0, &s, 0);
        maps.push(risks_full(&corner, &s, &r, &th));
        // Sichtfläche, lange Stützen, flache Unterseite, Abzugsfläche, Saugnapf, Harzfalle, Hohlraum
        let c = Cosmetic { cones: vec![NormalCone { dir: [0.0, 0.0, -1.0], angle_deg: 10.0 }], faces: vec![] };
        maps.push(run(&cube, [0.0; 3], &SupportParams { avoid_cosmetic: false, ..Default::default() }, &c).1);
        maps.push(run(&tm::island_hook(), [0.0; 3], &SupportParams { lift_mm: 20.0, ..Default::default() }, &Cosmetic::default()).1);
        maps.push(run(&cuboid(V3::zeros(), V3::new(120.0, 90.0, 3.0)), [0.0; 3], &SupportParams::default(), &Cosmetic::default()).1);
        maps.push(run(&tm::cup(), [0.0; 3], &SupportParams::default(), &Cosmetic::default()).1);
        maps.push(run(&tm::cup(), [180.0, -45.0, 180.0], &SupportParams::default(), &Cosmetic::default()).1);
        maps.push(run(&tm::hollow_sphere(), [0.0; 3], &SupportParams::default(), &Cosmetic::default()).1);

        let mut kinds = std::collections::BTreeSet::new();
        for map in &maps {
            for z in &map.zones {
                kinds.insert(z.kind);
                assert_eq!(z.plain(Lang::De), [z.text.clone(), z.value_text.clone()]);
                let en = z.plain(Lang::En);
                assert_ne!(en[0], z.text, "{:?} nicht übersetzt", z.kind);
                let traces = meshkit::lang::german_traces(&en.join(" | "));
                assert!(traces.is_empty(), "{:?}: {en:?} enthält {traces:?}", z.kind);
            }
            let tag = map.tag_in(Lang::En);
            assert!(meshkit::lang::german_traces(&tag).is_empty() && tag.ends_with(" · uncalibrated"), "{tag}");
            assert_eq!(map.tag_in(Lang::De), map.tag());
            for (_, row) in map.summary_levels(3, Lang::En) {
                assert!(meshkit::lang::german_traces(&row.join(" ")).is_empty(), "{row:?}");
            }
            assert_eq!(map.summary(3, Lang::De), map.summary_de(3));
        }
        for k in [RiskKind::Span, RiskKind::TipLoad, RiskKind::LongSupport, RiskKind::Hold, RiskKind::Cosmetic, RiskKind::Island] {
            assert!(kinds.contains(&k), "{k:?} fehlt: {kinds:?}");
        }
        for k in [RiskKind::FlatUnderside, RiskKind::SuctionCup, RiskKind::ClosedVoid, RiskKind::ResinTrap, RiskKind::PeelArea] {
            assert!(kinds.contains(&k), "{k:?} fehlt: {kinds:?}");
        }
        assert_eq!(Level::Green.label(Lang::En), "No risks found");
        assert!(is_flat_underside_text(FLAT_UNDERSIDE_EN) && is_flat_underside_text(FLAT_UNDERSIDE_DE));
        let b = Aabb { min: [0.0; 3], max: [30.0; 3] };
        assert_eq!(place([1.0, 29.0, 0.0], &b, Lang::En), "at the back left");
        assert_eq!(place([1.0, 29.0, 0.0], &b, Lang::De), "hinten links");
        assert_eq!(place([15.0, 2.0, 0.0], &b, Lang::En), "at the front");
        assert_eq!(place([29.0, 15.0, 0.0], &b, Lang::En), "on the right");
        assert_eq!(place([15.0, 15.0, 0.0], &b, Lang::En), "in the middle");

        // gelesene Karte: keine Bausteine → deutsch
        let z: RiskZone = serde_json::from_value(serde_json::to_value(&maps[0].zones[0]).unwrap()).unwrap();
        assert_eq!(z.plain(Lang::En), [z.text.clone(), z.value_text.clone()]);
    }
}
