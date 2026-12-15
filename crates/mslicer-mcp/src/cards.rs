//! Ergebnis-Karten für die rechte Karte in ORSA (Befehl `card` im Live-Kanal).
//!
//! Eine Karte gehört zu einem Reiter des Menübands (`model`, `orient`, `supports`) und
//! ersetzt dort die lokalen Werte der App, solange die Sitzung zum angezeigten Modell passt.
//! Zeilen sind `[Bezeichnung, Wert]` oder `[Bezeichnung, Wert, Ton]` mit Ton `"bad"` (Rot),
//! `"warn"` (Gelb) oder `"ok"` (unbekannt = normal). Risiko-Zeilen tragen als viertes Element
//! `"dot"`: ORSA zeichnet davor einen Ampelpunkt in der Farbe des Tons. Ein Block mit
//! `"collapsed": true` erscheint in ORSA als zugeklappter Abschnitt (fehlt das Feld: offen).
//! Zahlen deutsch: Dezimalkomma, Tausenderpunkt ab 1.000 („10.360 mm²“, „2.179“).

use serde_json::{Value, json};
use supportgen::risk::{Level, RiskKind, RiskThresholds};

use crate::session::Session;

/// Zahl mit Komma als Dezimaltrenner und Tausenderpunkt („1.234,5“).
fn de(x: f32, decimals: usize) -> String {
    let text = format!("{:.decimals$}", x.abs());
    let (int, frac) = text.split_once('.').map_or((text.as_str(), None), |(i, f)| (i, Some(f)));
    let sign = if x < 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b)) { "-" } else { "" };
    let int = n(int.parse().unwrap_or(0));
    match frac {
        Some(f) => format!("{sign}{int},{f}"),
        None => format!("{sign}{int}"),
    }
}

/// Ganze Zahl mit Tausenderpunkt („2.179“).
fn n(x: impl TryInto<usize>) -> String {
    supportgen::risk::thousands_de(x.try_into().unwrap_or(usize::MAX))
}

/// Drehung „138,5° / −33,0° / −76,0°“ wie in ORSA (eine Nachkommastelle, Komma, echtes
/// Minuszeichen, keine „−0,0°“).
pub(crate) fn rot(r: [f32; 3]) -> String {
    r.map(|x| format!("{}°", de((x * 10.0).round() / 10.0 + 0.0, 1)).replace('-', "−")).join(" / ")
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

/// Reiter Modell: „Netz“ (Topologie und Einheit).
pub fn model(s: &Session) -> Option<Value> {
    let i = s.mesh_info.as_ref()?;
    let t = &i.topology;
    let longest = i.size_mm.iter().cloned().fold(0.0, f32::max);
    let mut blocks = vec![
        block(
            "Topologie",
            if t.watertight { "geschlossen" } else { "offen" },
            vec![
                row_tone("Offene Kanten", n(t.boundary_edges), t.boundary_edges > 0),
                row_tone("Nicht-mannigfaltige Kanten", n(t.non_manifold_edges), t.non_manifold_edges > 0),
                row_tone("Gekippte Normalen", n(t.inconsistent_edges), t.inconsistent_edges > 0),
            ],
        ),
        block(
            "Einheit",
            "",
            vec![row("Angenommen", "Millimeter"), row("Größte Kante", format!("{} mm", de(longest, 1)))],
        ),
    ];
    if !i.warnings.is_empty() {
        blocks.push(block("Warnungen", "", i.warnings.iter().map(|w| row_tone(w, "", true)).collect()));
    }
    Some(card("model", "Netz", blocks))
}

/// Mulden-Zeile der Lagekarte: Wert der größten Mulde (bei mehreren mit Anzahl, „2 · bis
/// 2.510 mm³“) in der Farbe ihrer Stufe – dieselbe Stufe wie die Zone der Halt-Karte
/// (`RiskThresholds`, eine Zone je Mulde, die größte bestimmt die Farbe).
fn pocket_row(label: &str, values: &[f32], unit: &str, level: impl Fn(f32) -> Level) -> Value {
    let max = values.iter().copied().fold(0.0, f32::max);
    let text = match values.len() {
        0 => "keine".to_owned(),
        1 => format!("{} {unit}", de(max, 0)),
        k => format!("{} · bis {} {unit}", n(k), de(max, 0)),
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
    let th = thresholds(s);
    let mut blocks = Vec::new();
    let mut active = None;
    if let Some(a) = &s.analysis {
        active = Some(a.rotation_deg);
        let area = |p: &[analyze::Pocket]| p.iter().map(|p| p.max_area_mm2).collect::<Vec<_>>();
        let volume = |p: &[analyze::Pocket]| p.iter().map(|p| p.volume_mm3).collect::<Vec<_>>();
        let mut b = block(
            format!("Lage A · {}", rot(a.rotation_deg)),
            if s.preview { "Vorschau" } else { "aktiv" },
            vec![
                row("Höhe", format!("{} mm", de(a.size_mm[2], 1))),
                row("Stützfläche", format!("{} mm²", de(a.overhang.area_mm2, 0))),
                row_tone("Inseln", n(a.islands.count), a.islands.count > 0),
                pocket_row("Saugnäpfe", &area(&a.suction_cups), "mm²", |x| th.suction_level(x)),
                pocket_row("Harzfallen", &volume(&a.resin_traps), "mm³", |x| th.resin_trap_level(x)),
                pocket_row("Geschlossene Hohlräume", &volume(&a.closed_cavities), "mm³", |x| th.closed_void_level(x)),
                row_level(
                    "Max. Abzugsfläche",
                    format!("{} mm²", de(a.cross_section.max_peel_area_mm2, 0)),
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
            row("Höhe", format!("{} mm", de(m.height_mm, 0))),
            row("Stützfläche", format!("{} mm²", de(m.overhang_mm2, 0))),
            row("Inseln", n(m.islands)),
            pocket_row("Saugnäpfe", &top(m.max_suction_mm2, m.suction_mm2), "mm²", |x| th.suction_level(x)),
            pocket_row("Harzfallen", &top(m.max_resin_trap_mm3, m.resin_trap_mm3), "mm³", |x| th.resin_trap_level(x)),
        ];
        // Hohlräume hängen nicht von der Lage ab: nur nennen, wenn es welche gibt
        let cavity = top(m.max_closed_cavity_mm3, m.closed_cavity_mm3);
        if !cavity.is_empty() {
            rows.push(pocket_row("Geschlossene Hohlräume", &cavity, "mm³", |x| th.closed_void_level(x)));
        }
        rows.push(row_level("Max. Abzugsfläche", format!("{} mm²", de(m.max_peel_area_mm2, 0)), th.peel_level(m.max_peel_area_mm2)));
        blocks.push(block(format!("Lage {} · {}", letter(blocks.len()), rot(o.rotation_deg)), &format!("Rang {}", o.rank), rows));
    }
    (!blocks.is_empty()).then(|| card("orient", "Lagevorschläge", blocks))
}

/// Reiter Stützen: „Halt“ – immer in dieser Reihenfolge und mit denselben Bezeichnungen wie
/// die Halt-Karte von ORSA (`interface/cards.rs`, `supports_result`):
/// 1. „Stützen“: Anzahl, davon selbst gesetzt, längste Stütze, auf dem Modell, Inseln, Sichtflächen;
/// 2. „Risiken“: Tag + Top-3 in Alltagssprache (Texte und Auswahl der Engine,
///    `RiskMap::summary_de` – Stützen- und Analyse-Risiken wie Saugnapf, Hohlraum, Harzfalle);
/// 3. „Details“ (zugeklappt): Halt-Quote, Gesamthöhe, Raft, Kräfte, übrige Hinweise.
///
/// Jede Kennzahl genau einmal; Hinweise des Reports, die schon als Zeile dastehen, entfallen.
/// Der Tag verspricht keinen Druckerfolg („Keine Risiken erkannt · unkalibriert“).
pub fn supports(s: &Session) -> Option<Value> {
    let r = s.support_report.as_ref()?;
    let open = r.unsupported_islands.len();
    let own = s.supports.as_ref().map_or(0, |set| set.supports.iter().filter(|x| x.locked).count());
    let mut rows = vec![row("Anzahl", n(r.count))];
    if own > 0 {
        rows.push(row("davon selbst gesetzt", n(own)));
    }
    rows.push(row_tone("Längste Stütze", format!("{} mm", de(r.max_support_length_mm, 0)), r.max_support_length_mm >= 40.0));
    if r.on_model > 0 {
        rows.push(row("Landen auf dem Modell", n(r.on_model)));
    }
    rows.push(row_tone("Inseln ohne Halt", n(open), open > 0));
    if r.contacts_on_cosmetic > 0 {
        rows.push(row_tone("Kontakte auf Sichtflächen", n(r.contacts_on_cosmetic), true));
    }
    let mut blocks = vec![block("Stützen", "", rows)];

    let mut hold_shown = false;
    let mut kinds_shown = Vec::new();
    if let Some(m) = &s.risks {
        // Texte und Auswahl zentral aus der Engine (dieselben wie in der Halt-Karte von ORSA)
        let zones = m.shown(3);
        let shown = zones.len();
        kinds_shown = zones.iter().map(|z| z.kind).collect();
        hold_shown = kinds_shown.contains(&RiskKind::Hold);
        // je Risiko-Zeile die Stufe (Rot „bad“, Gelb „warn“) samt Ampelpunkt; „Weitere Risiken“ normal
        let rows: Vec<Value> = (m.summary_levels_de(3).into_iter())
            .map(|(level, [a, b])| match level {
                Some(level) => risk_row(&a, b, level),
                None => row(&a, b),
            })
            .collect();
        debug_assert_eq!(rows.iter().filter(|r| r.get(3).is_some()).count(), shown);
        blocks.push(block("Risiken", &m.tag(), rows));
    }

    let mut details = Vec::new();
    if let (Some(q), Some(m)) = (r.min_hold_pct, &s.risks)
        && !hold_shown
    {
        details.push(row_tone("Halt-Quote (min.)", format!("{} % (Ziel {} %)", de(q, 2), de(m.q_min_pct, 1)), q < m.q_min_pct));
    }
    details.push(row("Gesamthöhe", format!("{} mm", de(r.total_height_mm, 1))));
    if let Some([x, y]) = r.raft_size_mm {
        details.push(row("Raft", format!("{} × {} mm", de(x, 0), de(y, 0))));
    }
    // Werte der Analyse der Risikokarte (gleiche Lage wie die Stützen); steht die Kennzahl schon
    // unter „Risiken“, nicht noch einmal
    if let (Some(a), Some(m)) = (s.risk_analysis(), &s.risks) {
        let th = &m.thresholds;
        if !kinds_shown.contains(&RiskKind::SuctionCup) {
            let suction: f32 = a.suction_cups.iter().map(|p| p.max_area_mm2).fold(0.0, f32::max);
            details.push(row_level(
                "Saugnäpfe",
                if a.suction_cups.is_empty() { "keine".into() } else { format!("{} mm²", de(suction, 0)) },
                th.suction_level(suction),
            ));
        }
        if !kinds_shown.contains(&RiskKind::PeelArea) {
            let peel = a.cross_section.max_peel_area_mm2;
            details.push(row_level("Max. Abzugsfläche", format!("{} mm²", de(peel, 0)), th.peel_level(peel)));
        }
    }
    details.extend(r.warnings.iter().filter_map(|w| plain_warning(w)).map(|w| row_tone(&w, "", true)));
    blocks.push(collapsed("Details", details));
    Some(card("supports", "Halt", blocks))
}

/// Hinweis des Stützen-Reports für die Karte: `None`, wenn die Kennzahl schon als Zeile dasteht
/// (Inseln, Sichtflächen, längste Stütze, auf dem Modell, Halt-Quote); sonst ohne Werkzeugnamen
/// und Entwicklerjargon.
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
        assert_eq!(de(26.61, 1), "26,6");
        assert_eq!(de(10360.2, 0), "10.360");
        assert_eq!(de(1234.56, 2), "1.234,56");
        assert_eq!(n(2179), "2.179");
        assert_eq!(rot([138.45, -33.0, -75.98]), "138,5° / −33,0° / −76,0°");
        assert_eq!(rot([43.46, 13.71, -0.04]), "43,5° / 13,7° / 0,0°");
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
        assert_eq!(pocket_row("Saugnäpfe", &[12.0, 60.0], "mm²", |x| RiskThresholds::default().suction_level(x)), json!(["Saugnäpfe", "2 · bis 60 mm²", "bad"]));
    }

    #[test]
    fn empty_session_has_no_cards() {
        let s = Session::default();
        assert!(model(&s).is_none() && orient(&s).is_none() && supports(&s).is_none());
    }
}
