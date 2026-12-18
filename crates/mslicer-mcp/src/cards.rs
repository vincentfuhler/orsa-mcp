//! Ergebnis-Karten für die rechte Karte in ORSA (Befehl `card` im Live-Kanal).
//!
//! Eine Karte gehört zu einem Reiter des Menübands (`model`, `orient`, `supports`) und
//! ersetzt dort die lokalen Werte der App, solange die Sitzung zum angezeigten Modell passt.
//! Zeilen sind `[Bezeichnung, Wert]` oder `[Bezeichnung, Wert, Ton]` mit Ton `"bad"` (Rot),
//! `"warn"` (Gelb) oder `"ok"` (unbekannt = normal). Risiko-Zeilen tragen als viertes Element
//! `"dot"`: ORSA zeichnet davor einen Ampelpunkt in der Farbe des Tons. Ein Block mit
//! `"collapsed": true` erscheint in ORSA als zugeklappter Abschnitt (fehlt das Feld: offen).
//!
//! Sprache: die Oberflächensprache von ORSA (`Session::lang`). Zahlen deutsch mit Dezimalkomma
//! und Tausenderpunkt („10.360 mm²“, „2.179“), englisch mit Dezimalpunkt und Tausenderkomma
//! („10,360 mm²“). Tags bleiben „<Stufe> · <Zusatz>“ (ORSA färbt nach dem Teil vor „ · “).

use meshkit::Lang;
use serde_json::{Value, json};
use supportgen::risk::{Level, RiskKind, RiskThresholds};

use crate::session::Session;

/// Drehung „138,5° / −33,0° / −76,0°“ wie in ORSA (eine Nachkommastelle, Komma, echtes
/// Minuszeichen, keine „−0,0°“).
pub(crate) fn rot(r: [f32; 3]) -> String {
    rot_in(r, Lang::De)
}

/// Wie [`rot`] in `lang` („138.5° / −33.0° / −76.0°“).
pub(crate) fn rot_in(r: [f32; 3], lang: Lang) -> String {
    r.map(|x| format!("{}°", lang.num((x * 10.0).round() / 10.0 + 0.0, 1)).replace('-', "−")).join(" / ")
}

fn row(a: &str, b: impl Into<String>) -> Value {
    json!([a, b.into()])
}

fn row_tone(a: &str, b: impl Into<String>, warn: bool) -> Value {
    json!([a, b.into(), if warn { "warn" } else { "ok" }])
}

/// Zeile in der Farbe der Stufe (`Level::tone`), ohne Ampelpunkt.
fn row_level(a: &str, b: impl Into<String>, level: Level) -> Value {
    json!([a, b.into(), level.tone()])
}

/// Risiko-Zeile: Farbe der Stufe und Ampelpunkt davor.
fn risk_row(a: &str, b: impl Into<String>, level: Level) -> Value {
    json!([a, b.into(), level.tone(), "dot"])
}

fn block(head: impl Into<String>, tag: &str, rows: Vec<Value>) -> Value {
    json!({"head": head.into(), "tag": tag, "rows": rows})
}

/// Block, den ORSA zugeklappt zeigt (Kopf „Details“ zum Aufklappen).
fn collapsed(head: impl Into<String>, rows: Vec<Value>) -> Value {
    json!({"head": head.into(), "tag": "", "rows": rows, "collapsed": true})
}

fn letter(n: usize) -> char {
    (b'A' + n.min(25) as u8) as char
}

fn card(tab: &str, title: &str, blocks: Vec<Value>) -> Value {
    json!({"tab": tab, "title": title, "blocks": blocks})
}

/// Bezeichnungen der Karten je Sprache (Englisch wie die Begriffe in ORSA).
#[derive(Clone, Copy, PartialEq, Eq)]
enum T {
    Mesh,
    Topology,
    Closed,
    Open,
    OpenEdges,
    NonManifold,
    FlippedNormals,
    Unit,
    Assumed,
    Millimeters,
    LongestEdge,
    Warnings,
    Placements,
    Placement,
    Preview,
    Current,
    Rank,
    Height,
    SupportArea,
    Islands,
    SuctionCups,
    ResinTraps,
    ClosedCavities,
    MaxPeel,
    None,
    UpTo,
    Hold,
    Supports,
    Count,
    OwnSupports,
    LongestSupport,
    OnModel,
    IslandsWithoutHold,
    ContactsOnVisible,
    Risks,
    Details,
    HoldRatio,
    Target,
    TotalHeight,
    Raft,
}

impl T {
    fn of(self, lang: Lang) -> &'static str {
        let (de, en) = match self {
            T::Mesh => ("Netz", "Mesh"),
            T::Topology => ("Topologie", "Topology"),
            T::Closed => ("geschlossen", "closed"),
            T::Open => ("offen", "open"),
            T::OpenEdges => ("Offene Kanten", "Open edges"),
            T::NonManifold => ("Nicht-mannigfaltige Kanten", "Non-manifold edges"),
            T::FlippedNormals => ("Gekippte Normalen", "Flipped normals"),
            T::Unit => ("Einheit", "Unit"),
            T::Assumed => ("Angenommen", "Assumed"),
            T::Millimeters => ("Millimeter", "Millimeters"),
            T::LongestEdge => ("Größte Kante", "Longest edge"),
            T::Warnings => ("Warnungen", "Warnings"),
            T::Placements => ("Lagevorschläge", "Placement suggestions"),
            T::Placement => ("Lage", "Placement"),
            T::Preview => ("Vorschau", "Preview"),
            T::Current => ("aktiv", "current"),
            T::Rank => ("Rang", "Rank"),
            T::Height => ("Höhe", "Height"),
            T::SupportArea => ("Stützfläche", "Support area"),
            T::Islands => ("Inseln", "Islands"),
            T::SuctionCups => ("Saugnäpfe", "Suction cups"),
            T::ResinTraps => ("Harzfallen", "Resin traps"),
            T::ClosedCavities => ("Geschlossene Hohlräume", "Closed cavities"),
            T::MaxPeel => ("Max. Abzugsfläche", "Max. peel area"),
            T::None => ("keine", "none"),
            T::UpTo => ("bis", "up to"),
            T::Hold => ("Halt", "Hold"),
            T::Supports => ("Stützen", "Supports"),
            T::Count => ("Anzahl", "Count"),
            T::OwnSupports => ("davon selbst gesetzt", "of which placed by you"),
            T::LongestSupport => ("Längste Stütze", "Longest support"),
            T::OnModel => ("Landen auf dem Modell", "Standing on the model"),
            T::IslandsWithoutHold => ("Inseln ohne Halt", "Islands without hold"),
            T::ContactsOnVisible => ("Kontakte auf Sichtflächen", "Contacts on visible faces"),
            T::Risks => ("Risiken", "Risks"),
            T::Details => ("Details", "Details"),
            T::HoldRatio => ("Halt-Quote (min.)", "Hold ratio (min.)"),
            T::Target => ("Ziel", "target"),
            T::TotalHeight => ("Gesamthöhe", "Total height"),
            T::Raft => ("Raft", "Raft"),
        };
        lang.pick(de, en)
    }
}

/// Reiter Modell: „Netz“ (Topologie und Einheit).
pub fn model(s: &Session) -> Option<Value> {
    let l = s.lang;
    let t = |x: T| x.of(l);
    let i = s.mesh_info.as_ref()?;
    let topo = &i.topology;
    let longest = i.size_mm.iter().cloned().fold(0.0, f32::max);
    let mut blocks = vec![
        block(
            t(T::Topology),
            t(if topo.watertight { T::Closed } else { T::Open }),
            vec![
                row_tone(t(T::OpenEdges), l.int(topo.boundary_edges), topo.boundary_edges > 0),
                row_tone(t(T::NonManifold), l.int(topo.non_manifold_edges), topo.non_manifold_edges > 0),
                row_tone(t(T::FlippedNormals), l.int(topo.inconsistent_edges), topo.inconsistent_edges > 0),
            ],
        ),
        block(
            t(T::Unit),
            "",
            vec![row(t(T::Assumed), t(T::Millimeters)), row(t(T::LongestEdge), format!("{} mm", l.num(longest, 1)))],
        ),
    ];
    // aus den Kennzahlen in der Sprache der Karte (Wortlaut deutsch wie `MeshInfo::warnings`)
    let warnings = crate::session::mesh_warnings(topo, i.volume_mm3, i.size_mm, l);
    if !warnings.is_empty() {
        blocks.push(block(t(T::Warnings), "", warnings.iter().map(|w| row_tone(w, "", true)).collect()));
    }
    Some(card("model", t(T::Mesh), blocks))
}

/// Mulden-Zeile der Lagekarte: Wert der größten Mulde (bei mehreren mit Anzahl, „2 · bis
/// 2.510 mm³“) in der Farbe ihrer Stufe – dieselbe Stufe wie die Zone der Halt-Karte
/// (`RiskThresholds`, eine Zone je Mulde, die größte bestimmt die Farbe).
fn pocket_row(label: &str, values: &[f32], unit: &str, lang: Lang, level: impl Fn(f32) -> Level) -> Value {
    let max = values.iter().copied().fold(0.0, f32::max);
    let text = match values.len() {
        0 => T::None.of(lang).to_owned(),
        1 => format!("{} {unit}", lang.num(max, 0)),
        k => format!("{} · {} {} {unit}", lang.int(k), T::UpTo.of(lang), lang.num(max, 0)),
    };
    row_level(label, text, if values.is_empty() { Level::Green } else { level(max) })
}

/// Schwellen der Risikokarte der Sitzung (sonst die Standardwerte – dieselben wie dort).
fn thresholds(s: &Session) -> RiskThresholds {
    s.risks.as_ref().map(|m| m.thresholds.clone()).unwrap_or_default()
}

/// Reiter Ausrichten: aktuelle Lage (Analyse) und Lagevorschläge. Saugnapf, Harzfalle,
/// Hohlraum und Abzugsfläche mit Wert und in der Stufe der Halt-Karte.
pub fn orient(s: &Session) -> Option<Value> {
    let l = s.lang;
    let t = |x: T| x.of(l);
    let th = thresholds(s);
    let mut blocks = Vec::new();
    let mut active = None;
    if let Some(a) = &s.analysis {
        active = Some(a.rotation_deg);
        let area = |p: &[analyze::Pocket]| p.iter().map(|p| p.max_area_mm2).collect::<Vec<_>>();
        let volume = |p: &[analyze::Pocket]| p.iter().map(|p| p.volume_mm3).collect::<Vec<_>>();
        let mut b = block(
            format!("{} A · {}", t(T::Placement), rot_in(a.rotation_deg, l)),
            t(if s.preview { T::Preview } else { T::Current }),
            vec![
                row(t(T::Height), format!("{} mm", l.num(a.size_mm[2], 1))),
                row(t(T::SupportArea), format!("{} mm²", l.num(a.overhang.area_mm2, 0))),
                row_tone(t(T::Islands), l.int(a.islands.count), a.islands.count > 0),
                pocket_row(t(T::SuctionCups), &area(&a.suction_cups), "mm²", l, |x| th.suction_level(x)),
                pocket_row(t(T::ResinTraps), &volume(&a.resin_traps), "mm³", l, |x| th.resin_trap_level(x)),
                pocket_row(t(T::ClosedCavities), &volume(&a.closed_cavities), "mm³", l, |x| th.closed_void_level(x)),
                row_level(
                    t(T::MaxPeel),
                    format!("{} mm²", l.num(a.cross_section.max_peel_area_mm2, 0)),
                    th.peel_level(a.cross_section.max_peel_area_mm2),
                ),
            ],
        );
        b["active"] = json!(true);
        blocks.push(b);
    }
    for o in s.suggestions.iter().flatten().take(3) {
        let same = active.is_some_and(|r| r.iter().zip(o.rotation_deg).all(|(a, b)| (a - b).abs() < 0.05));
        if same {
            continue; // steht bereits als aktuelle Lage oben
        }
        let m = &o.metrics;
        // größte Mulde je Art (ältere Ergebnisse ohne Maximum: die Summe)
        let top = |max: f32, sum: f32| {
            let v = if max > 0.0 { max } else { sum };
            if v > 0.0 { vec![v] } else { Vec::new() }
        };
        let mut rows = vec![
            row(t(T::Height), format!("{} mm", l.num(m.height_mm, 0))),
            row(t(T::SupportArea), format!("{} mm²", l.num(m.overhang_mm2, 0))),
            row(t(T::Islands), l.int(m.islands)),
            pocket_row(t(T::SuctionCups), &top(m.max_suction_mm2, m.suction_mm2), "mm²", l, |x| th.suction_level(x)),
            pocket_row(t(T::ResinTraps), &top(m.max_resin_trap_mm3, m.resin_trap_mm3), "mm³", l, |x| th.resin_trap_level(x)),
        ];
        // Hohlräume hängen nicht von der Lage ab: nur nennen, wenn es welche gibt
        let cavity = top(m.max_closed_cavity_mm3, m.closed_cavity_mm3);
        if !cavity.is_empty() {
            rows.push(pocket_row(t(T::ClosedCavities), &cavity, "mm³", l, |x| th.closed_void_level(x)));
        }
        rows.push(row_level(t(T::MaxPeel), format!("{} mm²", l.num(m.max_peel_area_mm2, 0)), th.peel_level(m.max_peel_area_mm2)));
        let head = format!("{} {} · {}", t(T::Placement), letter(blocks.len()), rot_in(o.rotation_deg, l));
        blocks.push(block(head, &format!("{} {}", t(T::Rank), o.rank), rows));
    }
    (!blocks.is_empty()).then(|| card("orient", t(T::Placements), blocks))
}

/// Reiter Stützen: „Halt“ – immer in dieser Reihenfolge und mit denselben Bezeichnungen wie
/// die Halt-Karte von ORSA (`interface/cards.rs`, `supports_result`):
/// 1. „Stützen“: Anzahl, davon selbst gesetzt, längste Stütze, auf dem Modell, Inseln, Sichtflächen;
/// 2. „Risiken“: Tag + Top-3 in Alltagssprache (Texte und Auswahl der Engine,
///    `RiskMap::summary_levels` – Stützen- und Analyse-Risiken wie Saugnapf, Hohlraum, Harzfalle);
/// 3. „Details“ (zugeklappt): Halt-Quote, Gesamthöhe, Raft, Kräfte, übrige Hinweise.
///
/// Jede Kennzahl genau einmal; Hinweise des Reports, die schon als Zeile dastehen, entfallen.
/// Der Tag verspricht keinen Druckerfolg („Keine Risiken erkannt · unkalibriert“).
pub fn supports(s: &Session) -> Option<Value> {
    let l = s.lang;
    let t = |x: T| x.of(l);
    let r = s.support_report.as_ref()?;
    let open = r.unsupported_islands.len();
    let own = s.supports.as_ref().map_or(0, |set| set.supports.iter().filter(|x| x.locked).count());
    let mut rows = vec![row(t(T::Count), l.int(r.count))];
    if own > 0 {
        rows.push(row(t(T::OwnSupports), l.int(own)));
    }
    rows.push(row_tone(t(T::LongestSupport), format!("{} mm", l.num(r.max_support_length_mm, 0)), r.max_support_length_mm >= 40.0));
    if r.on_model > 0 {
        rows.push(row(t(T::OnModel), l.int(r.on_model)));
    }
    rows.push(row_tone(t(T::IslandsWithoutHold), l.int(open), open > 0));
    if r.contacts_on_cosmetic > 0 {
        rows.push(row_tone(t(T::ContactsOnVisible), l.int(r.contacts_on_cosmetic), true));
    }
    let mut blocks = vec![block(t(T::Supports), "", rows)];

    let mut hold_shown = false;
    let mut kinds_shown = Vec::new();
    if let Some(m) = &s.risks {
        // Texte und Auswahl zentral aus der Engine (dieselben wie in der Halt-Karte von ORSA)
        let zones = m.shown(3);
        let shown = zones.len();
        kinds_shown = zones.iter().map(|z| z.kind).collect();
        hold_shown = kinds_shown.contains(&RiskKind::Hold);
        // je Risiko-Zeile die Stufe (Rot „bad“, Gelb „warn“) samt Ampelpunkt; „Weitere Risiken“ normal
        let rows: Vec<Value> = (m.summary_levels(3, l).into_iter())
            .map(|(level, [a, b])| match level {
                Some(level) => risk_row(&a, b, level),
                None => row(&a, b),
            })
            .collect();
        debug_assert_eq!(rows.iter().filter(|r| r.get(3).is_some()).count(), shown);
        blocks.push(block(t(T::Risks), &m.tag_in(l), rows));
    }

    let mut details = Vec::new();
    if let (Some(q), Some(m)) = (r.min_hold_pct, &s.risks)
        && !hold_shown
    {
        let text = format!("{} % ({} {} %)", l.num(q, 2), t(T::Target), l.num(m.q_min_pct, 1));
        details.push(row_tone(t(T::HoldRatio), text, q < m.q_min_pct));
    }
    details.push(row(t(T::TotalHeight), format!("{} mm", l.num(r.total_height_mm, 1))));
    if let Some([x, y]) = r.raft_size_mm {
        details.push(row(t(T::Raft), format!("{} × {} mm", l.num(x, 0), l.num(y, 0))));
    }
    // Werte der Analyse der Risikokarte (gleiche Lage wie die Stützen); steht die Kennzahl schon
    // unter „Risiken“, nicht noch einmal
    if let (Some(a), Some(m)) = (s.risk_analysis(), &s.risks) {
        let th = &m.thresholds;
        if !kinds_shown.contains(&RiskKind::SuctionCup) {
            let suction: f32 = a.suction_cups.iter().map(|p| p.max_area_mm2).fold(0.0, f32::max);
            details.push(row_level(
                t(T::SuctionCups),
                if a.suction_cups.is_empty() { t(T::None).into() } else { format!("{} mm²", l.num(suction, 0)) },
                th.suction_level(suction),
            ));
        }
        if !kinds_shown.contains(&RiskKind::PeelArea) {
            let peel = a.cross_section.max_peel_area_mm2;
            details.push(row_level(t(T::MaxPeel), format!("{} mm²", l.num(peel, 0)), th.peel_level(peel)));
        }
    }
    details.extend(r.warnings.iter().filter_map(|w| plain_warning(w)).map(|w| row_tone(&w, "", true)));
    blocks.push(collapsed(t(T::Details), details));
    Some(card("supports", t(T::Hold), blocks))
}

/// Hinweis des Stützen-Reports für die Karte: `None`, wenn die Kennzahl schon als Zeile dasteht
/// (Inseln, Sichtflächen, längste Stütze, auf dem Modell, Halt-Quote); sonst ohne Werkzeugnamen
/// und Entwicklerjargon. (Die Hinweise der Engine sind deutsch und stehen alle schon als Zeile da;
/// übrig bleiben nur fremde, die unübersetzt durchgehen.)
fn plain_warning(w: &str) -> Option<String> {
    const SHOWN: [&str; 5] = ["ohne Halt", "auf Sichtflächen", "Längste Stütze", "auf dem Modell", "Halt-Quote"];
    if SHOWN.iter().any(|k| w.contains(k)) {
        return None;
    }
    let mut w = w.to_owned();
    // „(support_risks)“, „– edit_supports nötig“ u. ä.: Werkzeugnamen gehören nicht in die Karte
    while let Some(start) = w.find(" (").filter(|&i| w[i..].find(')').is_some_and(|e| w[i + 2..i + e].contains('_'))) {
        let end = start + w[start..].find(')').unwrap() + 1;
        w.replace_range(start..end, "");
    }
    for jargon in [", Querstreben fehlen in v0", " in v0", " – edit_supports nötig"] {
        w = w.replace(jargon, "");
    }
    let w = w.trim().to_owned();
    (!w.is_empty()).then_some(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_numbers() {
        assert_eq!(Lang::De.num(26.61, 1), "26,6");
        assert_eq!(Lang::De.num(10360.2, 0), "10.360");
        assert_eq!(Lang::De.num(1234.56, 2), "1.234,56");
        assert_eq!(Lang::De.int(2179), "2.179");
        assert_eq!(rot([138.45, -33.0, -75.98]), "138,5° / −33,0° / −76,0°");
        assert_eq!(rot([43.46, 13.71, -0.04]), "43,5° / 13,7° / 0,0°");
        assert_eq!(rot_in([138.45, -33.0, -75.98], Lang::En), "138.5° / −33.0° / −76.0°");
    }

    /// Halt-Karte: Tag ohne Freigabe-Versprechen, Top-3 in Alltagssprache.
    #[test]
    fn supports_card_shows_tag_and_top3() {
        let mut s = Session::default();
        let m = testmodels::island_hook();
        // 20 mm Hub: Stützen unter dem Arm 40 mm lang → „lange Stützen“ gelb (verstrebt, also
        // keine Schlankheits-Zone mehr)
        let p = supportgen::SupportParams { lift_mm: 20.0, ..Default::default() };
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &p, &Default::default());
        let risks = supportgen::risks_full(&m, &set, &rep, &Default::default());
        s.mesh = Some(m);
        (s.supports, s.support_report, s.risks) = (Some(set), Some(rep), Some(risks.clone()));
        let c = supports(&s).unwrap();
        let b = &c["blocks"][1];
        assert_eq!(b["head"], "Risiken");
        assert_eq!(b["tag"], "Prüfen · unkalibriert");
        let rows = b["rows"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() <= 4);
        assert_eq!(rows[0][0], risks.zones[0].text.as_str());
        assert!(rows[0][0].as_str().unwrap().ends_with("mm lang – flacher kippen"), "{rows:?}");
        assert_eq!(rows[0][2], "warn");
        assert!(c["blocks"].as_array().unwrap().iter().all(|b| b["tag"] != "bestanden"));
        assert!(c["blocks"][0]["rows"].as_array().unwrap().len() <= 6);

        // ohne Risiken: „Keine Risiken erkannt · unkalibriert“, keine Zeilen
        let m = testmodels::cube();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        s.risks = Some(supportgen::risks_full(&m, &set, &rep, &Default::default()));
        (s.supports, s.support_report) = (Some(set), Some(rep));
        let c = supports(&s).unwrap();
        assert_eq!(c["blocks"][1]["tag"], "Keine Risiken erkannt · unkalibriert");
        assert!(c["blocks"][1]["rows"].as_array().unwrap().is_empty());
    }

    /// T11: Becher (Öffnung zur Folie) → „Risiken“ Kritisch mit „Saugnapf“ als erster Zeile –
    /// dieselben Zeilen wie die Engine (`summary_de`, wie ORSA); der Saugnapf steht nicht noch
    /// einmal unter „Details“. Flacher Würfel bleibt „Keine Risiken erkannt“.
    #[test]
    fn supports_card_shows_suction_cup() {
        let m = testmodels::cup();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let engine = supportgen::risks_full(&m, &set, &rep, &Default::default());
        let s = crate::session::tests::with_supports(m, set, rep);
        let c = supports(&s).unwrap();
        let b = &c["blocks"][1];
        assert_eq!(b["tag"], "Kritisch · unkalibriert");
        let rows = b["rows"].as_array().unwrap();
        assert_eq!(rows[0][0], supportgen::risk::SUCTION_CUP_DE);
        assert_eq!((rows[0][2].as_str(), rows[0][3].as_str()), (Some("bad"), Some("dot")));
        let texts: Vec<[String; 2]> = rows.iter().map(|r| [r[0].as_str().unwrap().into(), r[1].as_str().unwrap().into()]).collect();
        assert_eq!(texts, engine.summary_de(3));
        let details = c["blocks"][2].to_string();
        assert!(!details.contains("Saugnäpfe") && details.contains("Max. Abzugsfläche"), "{details}");

        let m = testmodels::cube();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let s = crate::session::tests::with_supports(m, set, rep);
        let c = supports(&s).unwrap();
        assert_eq!(c["blocks"][1]["tag"], "Keine Risiken erkannt · unkalibriert");
        assert!(c["blocks"][1]["rows"].as_array().unwrap().is_empty());
        assert!(c["blocks"][2].to_string().contains("\"Saugnäpfe\",\"keine\""), "{}", c["blocks"][2]);
    }

    /// T11a: große flache Platte (wie `tray.stl` flach, > 3.000 mm² Abzugsfläche) → Zeile
    /// „Große Abzugsfläche“ Rot (`"bad"`) mit Ampelpunkt, Tag „Kritisch“; jede Risiko-Zeile
    /// trägt die Stufe ihrer Zone, „Weitere Risiken“ keinen Punkt.
    #[test]
    fn supports_card_marks_red_peel_area() {
        let m = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::new(120.0, 90.0, 3.0));
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let s = crate::session::tests::with_supports(m, set, rep);
        let map = s.risks.clone().unwrap();
        let c = supports(&s).unwrap();
        let b = &c["blocks"][1];
        assert_eq!(b["tag"], "Kritisch · unkalibriert");
        let rows = b["rows"].as_array().unwrap();
        let peel = rows.iter().find(|r| r[0].as_str().unwrap().starts_with("Große Abzugsfläche")).expect("Abzugsfläche");
        assert_eq!((peel[2].as_str(), peel[3].as_str()), (Some("bad"), Some("dot")), "{peel:?}");
        for (r, (level, text)) in rows.iter().zip(map.summary_levels_de(3)) {
            assert_eq!(r[0], text[0].as_str());
            match level {
                Some(l) => assert_eq!((r[2].as_str(), r[3].as_str()), (Some(l.tone()), Some("dot")), "{r:?}"),
                None => assert!(r.get(2).is_none(), "{r:?}"),
            }
        }
    }

    /// Große flache Unterseite: Hinweis der Engine als erste Risiko-Zeile (gleicher Text wie in
    /// ORSA), Stützenzahl mit Tausenderpunkt.
    #[test]
    fn supports_card_shows_flat_underside() {
        let mut s = Session::default();
        let m = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::new(40.0, 30.0, 3.0));
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let risks = supportgen::risks_full(&m, &set, &rep, &Default::default());
        let count = set.supports.len();
        s.mesh = Some(m);
        (s.supports, s.support_report, s.risks) = (Some(set), Some(rep), Some(risks.clone()));
        let c = supports(&s).unwrap();
        let rows = c["blocks"][1]["rows"].as_array().unwrap();
        assert_eq!(rows[0][0], supportgen::risk::FLAT_UNDERSIDE_DE);
        assert_eq!(rows[0][1], risks.flat_underside().unwrap().value_text.as_str());
        let stuetzen = &c["blocks"][0]["rows"][0];
        assert_eq!(stuetzen[0], "Anzahl");
        assert_eq!(stuetzen[1], supportgen::risk::thousands_de(count).as_str());
        // die Stützenzahl steht nur einmal in der Karte
        let all = c.to_string();
        assert_eq!(all.matches(&format!("\"{}\"", supportgen::risk::thousands_de(count))).count(), 1, "{all}");
    }

    /// Halt-Karte nach einem Lauf mit langen Stützen: Reihenfolge Stützen → Risiken → Details
    /// (zugeklappt), jede Bezeichnung einmal, kein Entwicklerjargon („v0“, Werkzeugnamen).
    #[test]
    fn supports_card_order_and_plain_language() {
        let mut s = Session::default();
        let m = testmodels::island_hook();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let risks = supportgen::risks_full(&m, &set, &rep, &Default::default());
        let mut rep = rep;
        rep.max_support_length_mm = 97.0;
        rep.warnings = vec![
            "Längste Stütze 97 mm – kritisch (über 60 mm), flacher kippen".into(),
            "Halt-Quote 0.10 % bei z = 3.0 mm unter Mindestwert 1 % – Teil kann abreißen (support_risks)".into(),
            "Raft ragt über die Plattform (check_bounds)".into(),
        ];
        s.mesh = Some(m);
        (s.supports, s.support_report, s.risks) = (Some(set), Some(rep), Some(risks));
        let c = supports(&s).unwrap();
        let blocks = c["blocks"].as_array().unwrap();
        let heads: Vec<&str> = blocks.iter().map(|b| b["head"].as_str().unwrap()).collect();
        assert_eq!(heads, ["Stützen", "Risiken", "Details"]);
        assert_eq!(blocks[2]["collapsed"], true);
        assert!(blocks[..2].iter().all(|b| b.get("collapsed").is_none()));
        let labels: Vec<&str> =
            blocks.iter().flat_map(|b| b["rows"].as_array().unwrap()).map(|r| r[0].as_str().unwrap()).collect();
        let mut unique = labels.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), labels.len(), "{labels:?}");
        let all = c.to_string();
        assert_eq!(all.matches("Längste Stütze").count(), 1, "{all}");
        assert_eq!(all.matches("97 mm").count(), 1, "{all}");
        assert!(!all.contains("v0") && !all.contains("support_risks") && !all.contains("check_bounds"), "{all}");
        assert!(all.contains("Raft ragt über die Plattform"), "{all}");
    }

    #[test]
    fn plain_warnings() {
        assert_eq!(plain_warning("2 Insel(n) weiterhin ohne Halt – edit_supports nötig"), None);
        assert_eq!(plain_warning("Längste Stütze 97 mm – kritisch (über 60 mm), flacher kippen"), None);
        assert_eq!(plain_warning("Etwas (foo_bar) passt nicht"), Some("Etwas passt nicht".into()));
        assert_eq!(plain_warning("Hinweis (siehe oben)"), Some("Hinweis (siehe oben)".into()));
    }

    /// P9e: Lagekarte mit Becher gekippt wie im Befund (Harzfalle 2.510 mm³): „Harzfallen“ mit
    /// Volumen und in derselben Stufe wie die Zone der Halt-Karte (Rot); Saugnapf mit Fläche,
    /// Hohlraum mit Volumen, Abzugsfläche – Stufen aus `RiskThresholds`, auch in den Vorschlägen.
    #[test]
    fn orient_card_uses_risk_levels_and_values() {
        let m = testmodels::cup();
        let rot = [180.0, -45.0, 180.0];
        let (set, rep) = supportgen::generate(&m, rot, &Default::default(), &Default::default());
        let map = supportgen::risks_full(&m, &set, &rep, &Default::default());
        let zone = map.zones.iter().find(|z| z.kind == RiskKind::ResinTrap).expect("Harzfalle");
        assert_eq!(zone.level, Level::Red);
        let mut s = Session::default();
        s.analysis = Some(supportgen::risk_analysis(&m, &set));
        s.risks = Some(map.clone());
        // Kennzahlen wie in älteren Ergebnissen (ohne Maximum je Mulde) bleiben lesbar
        let mut metrics: orient::Metrics = serde_json::from_value(json!({
            "height_mm": 31.1, "overhang_mm2": 100.0, "cosmetic_overhang_mm2": 0.0, "flat_down_mm2": 0.0,
            "islands": 0, "max_peel_area_mm2": 1600.0, "suction_mm2": 30.0, "resin_trap_mm3": 0.0,
            "closed_cavity_mm3": 60.0, "fits_plate": true
        }))
        .expect("älteres Ergebnis ohne Maximum lesbar");
        assert_eq!(metrics.max_closed_cavity_mm3, 0.0);
        metrics.max_suction_mm2 = 20.0;
        let sugg = orient::Scored {
            rank: 2,
            rotation_deg: [0.0, 45.0, 0.0],
            down_dir: [0.0, 0.0, -1.0],
            score: 1.0,
            terms: Default::default(),
            metrics,
            rationale: String::new(),
        };
        s.suggestions = Some(vec![sugg]);
        let c = orient(&s).unwrap();
        let rows = |b: usize| c["blocks"][b]["rows"].as_array().unwrap().clone();
        let find = |b: usize, label: &str| rows(b).into_iter().find(|r| r[0] == label).unwrap_or_else(|| panic!("{label} fehlt: {c}"));
        let trap = find(0, "Harzfallen");
        assert_eq!(trap[1], zone.value_text.as_str(), "Volumen wie in der Halt-Karte");
        assert_eq!(trap[2], zone.level.tone(), "Stufe wie in der Halt-Karte");
        assert_eq!(find(0, "Saugnäpfe")[1], "keine");
        assert_eq!(find(0, "Geschlossene Hohlräume")[1], "keine");
        // Vorschlag: größter Saugnapf (20 mm², Gelb), Hohlraum 60 mm³ (Rot), Abzug 1.600 mm² (Gelb)
        assert_eq!(find(1, "Saugnäpfe"), json!(["Saugnäpfe", "20 mm²", "warn"]));
        assert_eq!(find(1, "Harzfallen"), json!(["Harzfallen", "keine", "ok"]));
        assert_eq!(find(1, "Geschlossene Hohlräume"), json!(["Geschlossene Hohlräume", "60 mm³", "bad"]));
        assert_eq!(find(1, "Max. Abzugsfläche"), json!(["Max. Abzugsfläche", "1.600 mm²", "warn"]));
        // mehrere Mulden: Anzahl und größte
        assert_eq!(pocket_row("Saugnäpfe", &[12.0, 60.0], "mm²", Lang::De, |x| RiskThresholds::default().suction_level(x)), json!(["Saugnäpfe", "2 · bis 60 mm²", "bad"]));
    }

    #[test]
    fn empty_session_has_no_cards() {
        let s = Session::default();
        assert!(model(&s).is_none() && orient(&s).is_none() && supports(&s).is_none());
    }

    /// Sitzungen für die Sprachtests: Becher gekippt mit Analyse, Vorschau, Vorschlägen und
    /// defektem Netz; dazu Saugnapf, lange Stützen, Abzugsfläche, flache Unterseite, Hohlraum.
    pub(crate) fn sessions(lang: Lang) -> Vec<Session> {
        let mut out = Vec::new();
        // Becher gekippt: Harzfalle; Analyse, Vorschau und ein Vorschlag mit mehreren Mulden
        let m = testmodels::cup();
        let rot = [180.0, -45.0, 180.0];
        let (set, rep) = supportgen::generate(&m, rot, &Default::default(), &Default::default());
        let mut s = crate::session::tests::with_supports(m.clone(), set, rep);
        s.analysis = Some(supportgen::risk_analysis(&m, s.supports.as_ref().unwrap()));
        s.preview = true;
        let mut metrics: orient::Metrics = serde_json::from_value(json!({
            "height_mm": 1031.1, "overhang_mm2": 12345.0, "cosmetic_overhang_mm2": 0.0, "flat_down_mm2": 0.0,
            "islands": 1200, "max_peel_area_mm2": 3600.5, "suction_mm2": 30.0, "resin_trap_mm3": 0.0,
            "closed_cavity_mm3": 60.0, "fits_plate": true
        }))
        .unwrap();
        metrics.max_suction_mm2 = 20.5;
        let o = |rank: usize, r: [f32; 3]| orient::Scored {
            rank,
            rotation_deg: r,
            down_dir: [0.0, 0.0, -1.0],
            score: 1.0,
            terms: Default::default(),
            metrics: metrics.clone(),
            rationale: String::new(),
        };
        s.suggestions = Some(vec![o(1, rot), o(2, [12.34, -45.67, 0.0]), o(3, [0.0, 90.0, 0.0])]);
        s.mesh_info = Some(crate::session::MeshInfo {
            path: "cup.stl".into(),
            triangles: 12345,
            vertices: 6000,
            size_mm: [1234.5, 0.5, 20.0],
            volume_mm3: -5.0,
            surface_mm2: 1.0,
            topology: meshkit::EdgeReport { watertight: false, boundary_edges: 1234, non_manifold_edges: 2, inconsistent_edges: 3 },
            warnings: Vec::new(),
            visible_faces: None,
        });
        out.push(s);
        // Becher aufrecht (Saugnapf), Haken mit langen Stützen, große Platte (Abzugsfläche),
        // flache Platte (flache Unterseite), Hohlkugel (Hohlraum)
        for (m, p) in [
            (testmodels::cup(), supportgen::SupportParams::default()),
            (testmodels::island_hook(), supportgen::SupportParams { lift_mm: 20.0, ..Default::default() }),
            (meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::new(120.0, 90.0, 3.0)), Default::default()),
            (meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::new(40.0, 30.0, 3.0)), Default::default()),
            (testmodels::hollow_sphere(), Default::default()),
        ] {
            let (set, rep) = supportgen::generate(&m, [0.0; 3], &p, &Default::default());
            out.push(crate::session::tests::with_supports(m, set, rep));
        }
        for s in &mut out {
            s.lang = lang;
            // ein selbst gesetzter Stütze, damit „davon selbst gesetzt“ erscheint
            if let Some(x) = s.supports.as_mut().and_then(|set| set.supports.first_mut()) {
                x.locked = true;
            }
        }
        out
    }

    /// Oberflächensprache: dieselben Karten (Netz, Lagevorschläge, Halt) deutsch und englisch.
    /// Englisch ohne deutsche Wörter und Zahlen, gleiche Gestalt (Zeilen, Töne, Punkte), Tags mit
    /// „ · “ und der Stufe vorn; Deutsch unverändert (Wortlaut der Engine).
    #[test]
    fn cards_follow_ui_language() {
        let all = |l: Lang| -> Vec<Value> {
            sessions(l).iter().flat_map(|s| [model(s), orient(s), supports(s)]).flatten().collect()
        };
        let (de, en) = (all(Lang::De), all(Lang::En));
        assert_eq!(de.len(), en.len());
        let titles: Vec<&str> = en.iter().map(|c| c["title"].as_str().unwrap()).collect();
        for t in ["Mesh", "Placement suggestions", "Hold"] {
            assert!(titles.contains(&t), "{titles:?}");
        }
        for (d, e) in de.iter().zip(&en) {
            let text = e.to_string();
            let traces = meshkit::lang::german_traces(&text);
            assert!(traces.is_empty(), "{traces:?} in {text}");
            // gleiche Gestalt: Blöcke, Zeilen, Töne und Ampelpunkte, Zustand zugeklappt/aktiv
            let shape = |c: &Value| -> Vec<(usize, Vec<Value>, Value, Value)> {
                (c["blocks"].as_array().unwrap().iter())
                    .map(|b| {
                        let rows = b["rows"].as_array().unwrap();
                        (rows.len(), rows.iter().map(|r| json!([r.get(2), r.get(3)])).collect(), b["collapsed"].clone(), b["active"].clone())
                    })
                    .collect()
            };
            assert_eq!(shape(d), shape(e), "{d}\n{e}");
            // Tags: Teil vor „ · “ ist die Stufe – auf Englisch die Begriffe der Engine
            for (bd, be) in d["blocks"].as_array().unwrap().iter().zip(e["blocks"].as_array().unwrap()) {
                let (td, te) = (bd["tag"].as_str().unwrap(), be["tag"].as_str().unwrap());
                assert_eq!(td.matches(" · ").count(), te.matches(" · ").count(), "{td} / {te}");
                if bd["head"] == "Risiken" {
                    let level = ["Keine Risiken erkannt", "Prüfen", "Kritisch"].iter().position(|l| td.starts_with(l)).unwrap();
                    assert!(te.starts_with(["No risks found", "Check", "Critical"][level]), "{te}");
                }
            }
        }
        // Halt-Karte grün: „No risks found · uncalibrated“
        let mut s = Session::default();
        s.lang = Lang::En;
        let m = testmodels::cube();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        s.risks = Some(supportgen::risks_full(&m, &set, &rep, &Default::default()));
        (s.mesh, s.supports, s.support_report) = (Some(m), Some(set), Some(rep));
        let c = supports(&s).unwrap();
        assert_eq!(c["blocks"][1]["tag"], "No risks found · uncalibrated");
        assert_eq!(c["blocks"][1]["head"], "Risks");
        // Zahlen englisch
        let orient_en = en.iter().find(|c| c["tab"] == "orient").unwrap().to_string();
        assert!(orient_en.contains("12,345 mm²") && orient_en.contains("Placement B · 12.3° / −45.7° / 0.0°"), "{orient_en}");
        assert!(orient_en.contains("\"Rank 2\"") && orient_en.contains("\"Preview\""), "{orient_en}");
        let model_en = en.iter().find(|c| c["tab"] == "model").unwrap().to_string();
        assert!(model_en.contains("\"1,234\"") && model_en.contains("1,234.5 mm") && model_en.contains("\"open\""), "{model_en}");
        // Deutsch wie bisher
        let model_de = de.iter().find(|c| c["tab"] == "model").unwrap().to_string();
        assert!(model_de.contains("\"Netz\"") && model_de.contains("1.234,5 mm") && model_de.contains("Nicht wasserdicht (1234 offene"), "{model_de}");
    }

    /// Vorher/Nachher der Löcher (Vorschau in ORSA, Ergebnis von add_holes) in beiden Sprachen.
    #[test]
    fn hole_effects_follow_ui_language() {
        use analyze::Pocket;
        let cube = testmodels::cube();
        let mut before = analyze::analyze(&cube, [0.0; 3], &analyze::AnalysisParams::default(), &analyze::Cosmetic::default());
        let mut after = before.clone();
        let at = |x: f32, area: f32, volume: f32| Pocket { z_from_mm: 2.0, z_to_mm: 8.0, max_area_mm2: area, volume_mm3: volume, centroid_mm: [x, 0.0], becomes_closed: false };
        before.suction_cups = vec![at(0.0, 313.0, 2000.0), at(300.0, 25.0, 100.0), at(500.0, 60.0, 300.0)];
        before.resin_traps = vec![at(100.0, 100.0, 2510.0), at(400.0, 400.0, 1_234_567.0)];
        before.closed_cavities = vec![at(200.0, 100.0, 800.0)];
        after.suction_cups = vec![at(500.0, 9.4, 30.0)];
        after.resin_traps = vec![at(100.0, 100.0, 640.0), at(200.0, 100.0, 300.0), at(400.0, 400.0, 12_345.0)];
        after.closed_cavities = Vec::new();
        let hole = |id: u32, x: f32, d: f32| holes::Hole { id, at_mm: [x, 0.0, -1.0], dir: [0.0, 0.0, 1.0], diameter_mm: d, depth_mm: 5.0, purpose: holes::HolePurpose::Drain };
        let list = [hole(1, 0.0, 3.0), hole(2, 100.0, 2.5), hole(3, 200.0, 3.0), hole(4, 200.0, 3.0), hole(5, 400.0, 2.0), hole(6, 500.0, 2.0)];
        let de = holes::zone_effects(&before, &after, &list);
        let en = holes::zone_effects_in(&before, &after, &list, Lang::En);
        assert_eq!(de, holes::zone_effects_in(&before, &after, &list, Lang::De));
        assert_eq!(de.len(), en.len());
        for (d, e) in de.iter().zip(&en) {
            assert_eq!((d.preview_text.clone(), d.result_text.clone()), d.texts(Lang::De));
            let text = format!("{} | {}", e.preview_text, e.result_text);
            assert!(meshkit::lang::german_traces(&text).is_empty(), "{text}");
            assert_eq!(e.clone().localized(Lang::De), *d);
        }
        let all: Vec<String> = en.iter().flat_map(|e| [e.preview_text.clone(), e.result_text.clone()]).collect();
        assert!(all.iter().any(|t| t == "Suction cup 313 mm² → none"), "{all:?}");
        assert!(all.iter().any(|t| t.contains("1,234,567")), "{all:?}");
        assert!(all.iter().any(|t| t.ends_with("– Hole too small?")), "{all:?}");
        assert!(all.iter().any(|t| t == "Suction cup fixed – 1 hole Ø 3 mm"), "{all:?}");
        let two = holes::ZoneEffect { holes: vec![1, 2], diameter_mm: 2.5, ..de[0].clone() };
        assert_eq!(two.texts(Lang::En).1, "Suction cup fixed – 2 holes Ø 2.5 mm");
        assert_eq!(two.texts(Lang::De).1, "Saugnapf behoben – 2 Löcher Ø 2,5 mm");
    }
}
