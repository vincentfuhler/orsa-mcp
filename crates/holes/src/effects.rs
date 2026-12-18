//! Vorher/Nachher je Mulde: Was bewirken Löcher? (Vorschau-Karte L2, Rückmeldung L5)
//!
//! Das Nachher wird nicht geschätzt, sondern auf einer gebohrten Kopie gerechnet
//! ([`preview_effects`]): dasselbe Boolean und dieselbe Analyse wie nach dem echten Bohren, also
//! keine zweite, abweichende Geometrie-Logik. Kosten: Bohren (Manifold, ~10 ms beim Becher,
//! Sekundenbruchteile bis wenige Sekunden bei 0,1–1 Mio. Dreiecken) plus eine Analyse – im
//! Hintergrund unkritisch.

use analyze::{Analysis, AnalysisParams, Cosmetic, Pocket, PocketKind};
use meshkit::{Lang, Mesh, V3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::suggest::{MIN_CAVITY_MM3, MIN_CUP_MM2, MIN_TRAP_MM3};
use crate::{Frame, Hole};

/// Wirkung von Löchern auf eine Mulde (Analyse-Rahmen der Lage, in der gerechnet wurde).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct ZoneEffect {
    pub kind: PocketKind,
    /// Index der Mulde in der Analyse vorher
    pub index: usize,
    /// Kennzahl vorher (Saugnapf: größte Fläche mm², sonst Volumen mm³)
    pub before: f32,
    /// Danach übrig (Art und Kennzahl); `None`: behoben
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<(PocketKind, f32)>,
    /// Löcher, die in diese Mulde münden
    pub holes: Vec<u32>,
    /// Größter Durchmesser dieser Löcher (mm)
    pub diameter_mm: f32,
    /// Vorschau: „Harzfalle 2.510 mm³ → keine“
    pub preview_text: String,
    /// Nach dem Bohren: „Harzfalle behoben – 2 Löcher Ø 3 mm“ bzw. „Harzfalle 2.510 → 640 mm³ – Loch zu klein?“
    pub result_text: String,
}

impl ZoneEffect {
    pub fn fixed(&self) -> bool {
        self.after.is_none()
    }

    /// `(preview_text, result_text)` in `lang` – aus den Feldern gebildet, Deutsch genau wie die
    /// gespeicherten Texte.
    pub fn texts(&self, lang: Lang) -> (String, String) {
        effect_texts(self.kind, self.before, self.after, self.holes.len(), self.diameter_mm, lang)
    }

    /// Texte in `lang` setzen (z. B. für die Oberflächensprache Englisch).
    pub fn localized(mut self, lang: Lang) -> Self {
        (self.preview_text, self.result_text) = self.texts(lang);
        self
    }
}

/// Name der Muldenart in `lang`.
pub fn pocket_name(kind: PocketKind, lang: Lang) -> &'static str {
    match (kind, lang) {
        (PocketKind::SuctionCup, Lang::De) => "Saugnapf",
        (PocketKind::ResinTrap, Lang::De) => "Harzfalle",
        (PocketKind::ClosedCavity, Lang::De) => "Hohlraum",
        (PocketKind::SuctionCup, Lang::En) => "Suction cup",
        (PocketKind::ResinTrap, Lang::En) => "Resin trap",
        (PocketKind::ClosedCavity, Lang::En) => "Cavity",
    }
}

/// Vorschau- und Ergebnistext (siehe [`ZoneEffect::preview_text`], [`ZoneEffect::result_text`]).
fn effect_texts(kind: PocketKind, v: f32, rest: Option<(PocketKind, f32)>, n: usize, dia: f32, lang: Lang) -> (String, String) {
    let name = |k| pocket_name(k, lang);
    let num = |x| num(x, lang);
    let preview_text = match rest {
        None => format!("{} {} {} → {}", name(kind), num(v), unit(kind), lang.pick("keine", "none")),
        Some((k, w)) if k == kind => format!("{} {} → {} {}", name(kind), num(v), num(w), unit(kind)),
        Some((k, w)) => format!("{} {} {} → {} {} {}", name(kind), num(v), unit(kind), name(k), num(w), unit(k)),
    };
    let result_text = match (rest, lang) {
        (None, _) if n == 0 => format!("{} {}", name(kind), lang.pick("behoben", "fixed")),
        (None, Lang::De) => format!(
            "{} behoben – {} Ø {} mm",
            name(kind),
            if n == 1 { "1 Loch".to_owned() } else { format!("{n} Löcher") },
            dia_text(dia, lang)
        ),
        (None, Lang::En) => format!(
            "{} fixed – {} Ø {} mm",
            name(kind),
            if n == 1 { "1 hole".to_owned() } else { format!("{n} holes") },
            dia_text(dia, lang)
        ),
        (Some(_), _) => format!("{preview_text} – {}", lang.pick("Loch zu klein?", "Hole too small?")),
    };
    (preview_text, result_text)
}

fn unit(kind: PocketKind) -> &'static str {
    if kind == PocketKind::SuctionCup { "mm²" } else { "mm³" }
}

fn value(kind: PocketKind, p: &Pocket) -> f32 {
    if kind == PocketKind::SuctionCup { p.max_area_mm2 } else { p.volume_mm3 }
}

fn relevant(kind: PocketKind, p: &Pocket) -> bool {
    match kind {
        PocketKind::SuctionCup => p.max_area_mm2 >= MIN_CUP_MM2,
        PocketKind::ResinTrap => p.volume_mm3 >= MIN_TRAP_MM3,
        PocketKind::ClosedCavity => p.volume_mm3 >= MIN_CAVITY_MM3,
    }
}

/// Zahl deutsch: Tausenderpunkt, Dezimalkomma (unter 10 eine Nachkommastelle).
#[cfg(test)]
pub(crate) fn de(x: f32) -> String {
    num(x, Lang::De)
}

/// Zahl in `lang` mit Tausendertrenner (unter 10 eine Nachkommastelle).
fn num(x: f32, lang: Lang) -> String {
    if x.abs() < 10.0 {
        let (s, p) = (format!("{x:.1}"), lang.pick(".", ","));
        return s.replace('.', p);
    }
    let out = lang.int(format!("{:.0}", x.abs()).parse::<usize>().unwrap_or(0));
    if x < 0.0 { format!("-{out}") } else { out }
}

fn lists(a: &Analysis) -> [(PocketKind, &[Pocket]); 3] {
    [
        (PocketKind::SuctionCup, &a.suction_cups),
        (PocketKind::ResinTrap, &a.resin_traps),
        (PocketKind::ClosedCavity, &a.closed_cavities),
    ]
}

/// Überlappen sich zwei Mulden (Höhe und Lage)?
fn overlaps(a: &Pocket, b: &Pocket) -> bool {
    let z = a.z_from_mm <= b.z_to_mm && b.z_from_mm <= a.z_to_mm;
    let r = |p: &Pocket| (p.max_area_mm2 / std::f32::consts::PI).sqrt();
    let d = ((a.centroid_mm[0] - b.centroid_mm[0]).powi(2) + (a.centroid_mm[1] - b.centroid_mm[1]).powi(2)).sqrt();
    z && d <= r(a) + r(b) + 1.0
}

/// Mündet das Loch (Analyse-Rahmen) in die Mulde? Inneres Ende in Höhe und Fläche der Mulde.
fn opens_into(h: &Hole, p: &Pocket) -> bool {
    let end = V3::from(h.at_mm) + V3::from(h.dir).normalize() * h.depth_mm;
    let r = (p.max_area_mm2 / std::f32::consts::PI).sqrt() * 1.5 + h.diameter_mm;
    let d = ((end.x - p.centroid_mm[0]).powi(2) + (end.y - p.centroid_mm[1]).powi(2)).sqrt();
    end.z >= p.z_from_mm - 1.0 && end.z <= p.z_to_mm + 1.0 && d <= r
}

/// Vorher/Nachher je relevanter Mulde von `before` (Löcher `holes` im Analyse-Rahmen von
/// `before`). Aufgeführt werden Mulden, in die ein Loch mündet oder deren Wert sich ändert;
/// danach zählt jede überlappende Mulde über der Schwelle (auch eine andere Art, z. B. wird ein
/// Hohlraum mit nur einem Loch zur Harzfalle).
pub fn zone_effects(before: &Analysis, after: &Analysis, holes: &[Hole]) -> Vec<ZoneEffect> {
    zone_effects_in(before, after, holes, Lang::De)
}

/// Wie [`zone_effects`], Texte in `lang`.
pub fn zone_effects_in(before: &Analysis, after: &Analysis, holes: &[Hole], lang: Lang) -> Vec<ZoneEffect> {
    let mut out = Vec::new();
    for (kind, list) in lists(before) {
        for (index, p) in list.iter().enumerate() {
            // Saugnapf, der zum Hohlraum wird: zählt beim Hohlraum
            if !relevant(kind, p) || (kind == PocketKind::SuctionCup && p.becomes_closed) {
                continue;
            }
            let v = value(kind, p);
            let mut rest: Option<(PocketKind, f32)> = None;
            for (k2, l2) in lists(after) {
                for q in l2.iter().filter(|q| relevant(k2, q) && overlaps(p, q)) {
                    if k2 == PocketKind::SuctionCup && q.becomes_closed {
                        continue;
                    }
                    let w = value(k2, q);
                    // gleiche Art bevorzugt, sonst die größere Rest-Mulde
                    let better = match rest {
                        None => true,
                        Some((k, x)) => (k2 == kind && k != kind) || (k2 == k && w > x),
                    };
                    if better {
                        rest = Some((k2, w));
                    }
                }
            }
            let ids: Vec<&Hole> = holes.iter().filter(|h| opens_into(h, p)).collect();
            // nur zu dünne Löcher in der Mulde: Harz läuft nicht ab (Oberflächenspannung, setzt
            // sich zu) – die Mulde bleibt, auch wenn das Raster sie geöffnet sieht
            if !ids.is_empty() && ids.iter().all(|h| h.diameter_mm < crate::MIN_DRAIN_DIAMETER_MM) {
                rest = Some((kind, v));
            }
            let changed = match rest {
                None => true,
                Some((k, w)) => k != kind || (w - v).abs() > 0.05 * v,
            };
            if ids.is_empty() && !changed {
                continue;
            }
            let dia = ids.iter().map(|h| h.diameter_mm).fold(0.0, f32::max);
            let n = ids.len();
            let (preview_text, result_text) = effect_texts(kind, v, rest, n, dia, lang);
            out.push(ZoneEffect {
                kind,
                index,
                before: v,
                after: rest,
                holes: ids.iter().map(|h| h.id).collect(),
                diameter_mm: dia,
                preview_text,
                result_text,
            });
        }
    }
    out
}

/// Durchmesser ohne überflüssige Nachkommastelle: 3 → „3“, 2,5 → „2,5“ (Englisch „2.5“).
fn dia_text(d: f32, lang: Lang) -> String {
    if (d - d.round()).abs() < 0.05 { format!("{:.0}", d) } else { format!("{d:.1}").replace('.', lang.pick(",", ".")) }
}

/// Vorschau: bohrt `new` (Modellrahmen) in eine Kopie von `model` (das aktuelle, ggf. schon
/// gebohrte Netz), analysiert sie wie `before` (gleiche Lage und Rasterweite) und liefert
/// Vorher/Nachher samt Analyse danach. Das Netz selbst bleibt unverändert.
pub fn preview_effects(
    model: &Mesh,
    rot_deg: [f32; 3],
    new: &[Hole],
    before: &Analysis,
    cosmetic: &Cosmetic,
) -> anyhow::Result<(Vec<ZoneEffect>, Analysis)> {
    preview_effects_in(model, rot_deg, new, before, cosmetic, Lang::De)
}

/// Wie [`preview_effects`], Texte in `lang`.
pub fn preview_effects_in(
    model: &Mesh,
    rot_deg: [f32; 3],
    new: &[Hole],
    before: &Analysis,
    cosmetic: &Cosmetic,
    lang: Lang,
) -> anyhow::Result<(Vec<ZoneEffect>, Analysis)> {
    let drilled = crate::drill(model, new)?;
    let params = AnalysisParams { voxel_mm: Some(before.voxel_mm), layer_mm: Some(before.layer_mm), on_plate: before.on_plate, ..Default::default() };
    let mut cos = cosmetic.clone();
    cos.faces.clear(); // Indizes passen nicht zum gebohrten Netz (für Mulden ohne Belang)
    let after = analyze::analyze(&drilled, rot_deg, &params, &cos);
    let frame = Frame::of(model, rot_deg);
    let in_frame: Vec<Hole> = new.iter().map(|h| frame.hole_to_analysis(h)).collect();
    Ok((zone_effects_in(before, &after, &in_frame, lang), after))
}
