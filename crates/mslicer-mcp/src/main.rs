//! Lokaler MCP-Server (stdio) für den ORSA-Workflow.
//! stdout gehört dem Protokoll – Logs nur nach stderr.

mod cards;
mod live;
mod resin;
mod session;

use analyze::{AnalysisParams, Cosmetic};
use base64::Engine;
use meshkit::Lang;
use orient::Constraints;
use render::View;
use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::{Value, json};
use live::LiveLink;
use session::{HoleInput, MeshInfo, Overlay, Session};
use std::sync::{Arc, Mutex};
use supportgen::{EditOp, SupportParams};

struct State {
    s: Session,
    live: LiveLink,
}

#[derive(Clone)]
struct Server {
    state: Arc<Mutex<State>>,
    tool_router: ToolRouter<Self>,
}

/// Was nach einem erfolgreichen Schritt in der Live-Ansicht passieren soll.
struct Push {
    status: String,
    scene: bool,
    sliced: Option<std::path::PathBuf>,
    /// Ergebnis-Karten (Netz, Lagevorschläge, Halt) neu senden.
    cards: bool,
}

impl Push {
    fn status(text: impl Into<String>) -> Self {
        Self { status: text.into(), scene: false, sliced: None, cards: false }
    }
    fn scene(text: impl Into<String>) -> Self {
        Self { status: text.into(), scene: true, sliced: None, cards: true }
    }
    fn with_cards(mut self) -> Self {
        self.cards = true;
        self
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LiveArgs {
    /// "open" (Standard): Live-Ansicht in ORSA öffnen (GUI wird bei Bedarf gestartet);
    /// "close": nicht mehr senden; "status": Zustand abfragen.
    action: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LoadMeshArgs {
    /// Absoluter Pfad zu .stl (binär oder ASCII).
    path: String,
    /// Skalierung (z. B. 25.4 für Zoll-Modelle).
    scale: Option<f32>,
    /// Sichtflächen (Modellkoordinaten) – dort möglichst keine Stützennarben.
    cosmetic: Option<Cosmetic>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LoadFromMslicerArgs {
    /// Name des Modells in ORSA (aus `mslicer_models`). Weglassen: das ausgewählte bzw. einzige
    /// Modell.
    name: Option<String>,
    /// Sichtflächen (Modellkoordinaten) – dort möglichst keine Stützennarben.
    cosmetic: Option<Cosmetic>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PickFacesArgs {
    /// Optional: kurze Frage über dem Knopf (Standard: „Klicke auf die Flächen, die schön werden
    /// sollen …“).
    question: Option<String>,
    /// Modellname in ORSA; Standard: das mit load_from_mslicer geladene bzw. ausgewählte Modell.
    name: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct VisibleFacesArgs {
    /// Modellname in ORSA; Standard: das mit load_from_mslicer geladene bzw. ausgewählte Modell.
    name: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SelectResinArgs {
    /// Kennung (`id` aus `mslicer_resins`) oder Anzeigename des Harzprofils.
    name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct TankCleaningArgs {
    /// Reiter des Dialogs: 1 = Griff drucken (noch keiner da), 2 = Tank reinigen (Griff liegt
    /// schon auf der Platte oder ist gedruckt). Ohne Angabe wählt ORSA.
    tab: Option<u8>,
}

/// Griff zur Tankreinigung (für `insert_tank_grip` und als Aktion einer `ask_choice`-Option).
#[derive(Clone, Debug, Default, Deserialize, serde::Serialize, schemars::JsonSchema)]
struct TankGripArgs {
    /// Breite in mm (ab 40; höchstens Bildschirmbreite − 20). Ohne Angabe: passend zum Drucker
    /// in ORSA (ohne Drucker 80).
    #[serde(skip_serializing_if = "Option::is_none")]
    width_mm: Option<f32>,
    /// Anzahl Griffe 1–4 (Standard 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<u8>,
}

impl TankGripArgs {
    /// Grobe Prüfung vor dem Senden (die Höchstbreite kennt nur ORSA).
    fn check(&self) -> anyhow::Result<()> {
        if let Some(c) = self.count {
            anyhow::ensure!((1..=4).contains(&c), "count muss 1–4 sein, nicht {c}");
        }
        if let Some(w) = self.width_mm {
            anyhow::ensure!(w.is_finite() && w >= 40.0, "width_mm muss mindestens 40 mm sein, nicht {w}");
        }
        Ok(())
    }
}

/// Aktion einer Antwortoption: Name ohne Wert oder Griff einfügen.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
enum ChoiceAction {
    /// "apply_hole_preview", "discard_hole_preview", "choose_printer" oder "open_tank_cleaning"
    Named(String),
    /// {"insert_tank_grip": {width_mm?, count?}} – Klick = Zustimmung, ORSA fügt den Griff selbst ein
    Grip { insert_tank_grip: TankGripArgs },
}

/// Antwortoption: Text oder Objekt mit Aktion.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
enum ChoiceOption {
    /// Knopftext, z. B. "Ja" oder "Oben"
    Text(String),
    /// Knopf mit Aktion (höchstens eine je Knopf): `select_resin` = Harz-`id` aus
    /// `mslicer_resins`, `select_printer` = Druckername aus `mslicer_printers` – ORSA setzt Harz
    /// bzw. Drucker beim Klick selbst. `action`: "apply_hole_preview" (ORSA bohrt die
    /// Loch-Vorschau), "discard_hole_preview" (verwirft sie), "choose_printer" (öffnet ORSAs
    /// Druckerauswahl, z. B. für „Anderer …“), "open_tank_cleaning" (öffnet den Dialog
    /// Tankreinigung) oder {"insert_tank_grip": {width_mm?, count?}} (Klick = Zustimmung, ORSA
    /// fügt den Griff zur Tankreinigung selbst ein; gleichwertig: Feld `insert_tank_grip`).
    Detailed {
        label: String,
        select_resin: Option<String>,
        select_printer: Option<String>,
        action: Option<ChoiceAction>,
        insert_tank_grip: Option<TankGripArgs>,
    },
}

#[derive(Deserialize, schemars::JsonSchema)]
struct AskChoiceArgs {
    /// Die Frage, kurz (erscheint fett über den Knöpfen).
    question: String,
    /// Optional: ein Satz Erläuterung unter der Frage.
    details: Option<String>,
    /// 2–6 Antwortknöpfe, kurze Alltagsbegriffe.
    options: Vec<ChoiceOption>,
    /// true: Hinweis, dass der Nutzer auch frei im Chat antworten kann.
    allow_free_text: Option<bool>,
    /// Reiter, zu dem die Frage gehört: model, orient, supports, slice (Standard model).
    tab: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct AnalyzeArgs {
    /// Euler-Grad [x, y, z]; ohne Angabe: aktuelle Rotation.
    rotation_deg: Option<[f32; 3]>,
    params: Option<AnalysisParams>,
    cosmetic: Option<Cosmetic>,
    /// Lage in ORSA nur als Vorschau zeigen (Original bleibt, bis der Nutzer „Übernehmen“
    /// klickt). Standard: an, wenn das Modell aus ORSA stammt, die Live-Ansicht läuft und die
    /// Rotation von der übernommenen abweicht. false = sofort übernehmen (nur auf ausdrücklichen
    /// Wunsch).
    preview: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ApplyOrientationArgs {
    /// true: Vorschau verwerfen (Lage bleibt wie vorher) statt übernehmen.
    discard: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SuggestArgs {
    /// Anzahl Vorschläge (1–20, Standard 5).
    n: Option<usize>,
    constraints: Option<Constraints>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct GenerateArgs {
    rotation_deg: Option<[f32; 3]>,
    /// Voreinstellung fine | normal (Standard) | heavy – dieselbe wie im ORSA-Menüband
    /// (Stützen › Fein/Normal/Schwer). `params` ändert nur die angegebenen Werte daran.
    preset: Option<supportgen::Preset>,
    /// Einzelwerte, die vom Preset abweichen (nur angegebene Felder zählen).
    #[schemars(with = "Option<SupportParams>")]
    params: Option<serde_json::Map<String, Value>>,
}

impl GenerateArgs {
    /// Preset-Werte, darüber die angegebenen Einzelwerte (wie ORSA: Preset + eigene Änderungen).
    fn support_params(&self) -> anyhow::Result<SupportParams> {
        let base = self.preset.unwrap_or_default().params();
        let Some(over) = &self.params else { return Ok(base) };
        let mut v = serde_json::to_value(base)?;
        if let Value::Object(m) = &mut v {
            m.extend(over.iter().map(|(k, x)| (k.clone(), x.clone())));
        }
        Ok(serde_json::from_value(v)?)
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EditArgs {
    /// Operationen in Reihenfolge; schlägt eine fehl, bleibt der alte Stand erhalten.
    ops: Vec<EditOp>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RisksArgs {
    /// Anzahl Zonen (schwerste zuerst, Standard 5, max. 20).
    top: Option<usize>,
}

/// Kompakte Antwort von `support_risks`.
fn risks_json(m: &supportgen::RiskMap, top: usize) -> Value {
    let zones: Vec<Value> = m
        .top(top)
        .iter()
        .map(|z| {
            json!({
                "id": z.id, "kind": z.kind, "level": z.level, "text": z.text, "value_text": z.value_text,
                // Anker (Ort + Radius) statt Dreiecks-/Hüllenlisten – die braucht nur das Overlay in ORSA
                "value": z.value, "limit": z.limit, "at_mm": z.at_mm, "radius_mm": z.radius_mm, "z_mm": z.z_mm,
                "supports": z.supports.iter().take(10).collect::<Vec<_>>(), "fix": z.fix, "ops": z.ops,
            })
        })
        .collect();
    json!({
        "level": m.level, "tag": m.tag(), "calibrated": m.calibrated, "rev": m.rev,
        "red": m.count(supportgen::Level::Red), "yellow": m.count(supportgen::Level::Yellow),
        "min_hold_pct": m.min_hold_pct, "q_min_pct": m.q_min_pct,
        "zones": zones, "thresholds": m.thresholds,
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
struct AddHolesArgs {
    /// Indizes aus dem letzten suggest_holes (bevorzugt)
    suggestions: Option<Vec<usize>>,
    /// Oder eigene Löcher im Analyse-Rahmen (Felder wie in suggest_holes)
    holes: Option<Vec<HoleInput>>,
    /// Vorhandene Stützen danach neu erzeugen (Standard true; ein ⌘Z-Schritt mit den Löchern).
    /// false: nur Stützen mit Kontakt im Loch verwerfen.
    regenerate_supports: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SuggestHolesArgs {
    /// Vorschläge in ORSA als Vorschau zeigen (Zylinder, Karte mit Vorher/Nachher, „Bohren“ /
    /// „Verwerfen“). Standard true bei einem Modell aus ORSA; das Netz bleibt unverändert.
    preview: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RemoveHolesArgs {
    /// IDs der Löcher (aus suggest_holes `existing` bzw. add_holes `holes`)
    ids: Option<Vec<u32>>,
    /// true: alle Löcher entfernen
    all: Option<bool>,
    /// Vorhandene Stützen danach neu erzeugen (Standard true)
    regenerate_supports: Option<bool>,
}

/// Statuszeile nach add_holes/remove_holes.
fn holes_status(c: &session::HoleChange, l: Lang) -> Push {
    let mut t = format!("{} {}", c.holes.len(), l.pick("Loch/Löcher", "hole(s)"));
    if c.removed_supports > 0 {
        t.push_str(&format!(", {} {}", c.removed_supports, l.pick("Stütze(n) im Loch verworfen", "support(s) in the hole removed")));
    }
    let (cups, traps, cavities) = (c.pockets.suction_cups_mm2.len(), c.pockets.resin_traps_mm3.len(), c.pockets.closed_cavities_mm3.len());
    t.push_str(&match l {
        Lang::De => format!(" – Saugnäpfe {cups}, Harzfallen {traps}, Hohlräume {cavities}"),
        Lang::En => format!(" – suction cups {cups}, resin traps {traps}, cavities {cavities}"),
    });
    Push::scene(t)
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RenderArgs {
    /// Ansichten: iso, iso_back, front, back, left, right, top, bottom. Standard: [iso, front].
    views: Option<Vec<View>>,
    /// Overlays (Standard alle an): Überhänge orange, Sichtflächen blau, Stützen grün, Inseln rot.
    overlay: Option<Overlay>,
    /// Kantenlänge in px (128–2048, Standard 768).
    size: Option<u32>,
    /// Optional: PNGs zusätzlich in dieses Verzeichnis schreiben.
    save_dir: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SliceArgs {
    /// "orsa" bzw. "mslicer" (Standard): aktuelle Auswahl in der ORSA-GUI (Drucker + Harzprofil) – dieselben
    /// Werte, die der Nutzer sieht. Alternativ eingebauter Name (elegoo-saturn-4-ultra-16k) oder Pfad.
    profile: Option<String>,
    /// Ausgabedatei; Endung muss zum Format des Druckers passen (printer.format aus mslicer_models,
    /// z. B. .goo, .nanodlp; ohne Angabe .goo).
    out: String,
    /// Verschiebung auf der Plattform in mm [x, y] (Standard: Mitte).
    offset_mm: Option<[f32; 2]>,
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(e.to_string(), None)
}

/// Fachliche Fehler als Tool-Ergebnis mit `isError: true` (das Modell sieht und korrigiert sie);
/// nur Protokoll-/Interne Fehler als JSON-RPC-Fehler.
fn json<T: serde::Serialize>(r: Result<T, McpError>) -> Result<CallToolResult, McpError> {
    match r {
        Ok(v) => Ok(CallToolResult::success(vec![ContentBlock::json(&v)?])),
        Err(e) if e.code == rmcp::model::ErrorCode::INVALID_PARAMS => {
            Ok(CallToolResult::error(vec![ContentBlock::text(format!("Fehler: {}", e.message))]))
        }
        Err(e) => Err(e),
    }
}

/// Wie [`json`]; ein Hinweis aus dem Abgleich mit ORSA steht als Text davor.
fn json_noted<T: serde::Serialize>(r: Result<(T, Option<String>), McpError>) -> Result<CallToolResult, McpError> {
    match r {
        Ok((v, note)) => noted(json(Ok(v)), note),
        Err(e) => json::<()>(Err(e)),
    }
}

/// Hinweis (z. B. „Stützen aus ORSA übernommen: 2179“) vor den Inhalt eines Ergebnisses setzen.
fn noted(r: Result<CallToolResult, McpError>, note: Option<String>) -> Result<CallToolResult, McpError> {
    let mut r = r?;
    if let Some(n) = note
        && r.is_error != Some(true)
    {
        r.content.insert(0, ContentBlock::text(n));
    }
    Ok(r)
}

impl Server {
    fn new() -> Self {
        // Drucker kommt ausschließlich aus der Auswahl in mslicer – der Live-Kanal setzt ihn nicht.
        let live = LiveLink::from_env();
        Self { state: Arc::new(Mutex::new(State { s: Session::default(), live })), tool_router: Self::tool_router() }
    }

    /// Rechenintensives aus dem async-Kontext heraus; danach Live-Ansicht aktualisieren.
    async fn with<T: Send + 'static>(
        &self,
        name: &'static str,
        f: impl FnOnce(&mut Session) -> anyhow::Result<T> + Send + 'static,
        push: impl FnOnce(&Session, &T) -> Push + Send + 'static,
    ) -> Result<T, McpError> {
        self.with_live(name, move |s, _| f(s), push).await
    }

    /// Wie [`Self::with`], `f` darf zusätzlich mit ORSA sprechen (Anfragen über den Live-Kanal).
    async fn with_live<T: Send + 'static>(
        &self,
        name: &'static str,
        f: impl FnOnce(&mut Session, &mut LiveLink) -> anyhow::Result<T> + Send + 'static,
        push: impl FnOnce(&Session, &T) -> Push + Send + 'static,
    ) -> Result<T, McpError> {
        let st = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let mut g = st.lock().map_err(|_| anyhow::anyhow!("Sitzung blockiert (Panic in vorherigem Aufruf)"))?;
            let State { s, live } = &mut *g;
            // Oberflächensprache von ORSA (Wechsel gilt ab dem nächsten Aufruf)
            s.lang = session::ui_language();
            match f(s, live) {
                Ok(v) => {
                    let p = push(s, &v);
                    live.status_line(&format!("{name}: {}", p.status));
                    if p.scene {
                        if let Some((title, objs)) = s.live_scene() {
                            live.scene(&title, &objs);
                            // Stand der Stützen in ORSA danach: eigene Änderung ist der neueste
                            if live.status().enabled {
                                s.remember_orsa(live);
                            }
                        }
                    }
                    if p.cards {
                        live.card("model", cards::model(s));
                        live.card("orient", cards::orient(s));
                        live.card("supports", cards::supports(s));
                    }
                    if let Some(path) = &p.sliced {
                        live.sliced(path);
                    }
                    Ok(v)
                }
                Err(e) => {
                    live.status_line(&format!("{name}: {} – {e}", s.lang.pick("Fehler", "Error")));
                    Err(e)
                }
            }
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(err)
    }

    /// Wie [`Self::with`], gleicht vorher die Stützen mit ORSA ab ([`Session::sync_from_orsa`]):
    /// im Menüband erzeugte oder bearbeitete Stützen gelten dann auch hier. Liefert zusätzlich
    /// den Hinweis dazu (auch einem Fehler vorangestellt).
    async fn with_sync<T: Send + 'static>(
        &self,
        name: &'static str,
        f: impl FnOnce(&mut Session) -> anyhow::Result<T> + Send + 'static,
        push: impl FnOnce(&Session, &T) -> Push + Send + 'static,
    ) -> Result<(T, Option<String>), McpError> {
        self.with_sync_opt(name, false, f, push).await
    }

    /// Wie [`Self::with_sync`], lehnt aber Werkzeugteile aus ORSA ab (Kalibrierkörper, Griff zur
    /// Tankreinigung: ohne Stützen, Risikoprüfung und Löcher).
    async fn with_sync_model<T: Send + 'static>(
        &self,
        name: &'static str,
        f: impl FnOnce(&mut Session) -> anyhow::Result<T> + Send + 'static,
        push: impl FnOnce(&Session, &T) -> Push + Send + 'static,
    ) -> Result<(T, Option<String>), McpError> {
        self.with_sync_opt(name, true, f, push).await
    }

    async fn with_sync_opt<T: Send + 'static>(
        &self,
        name: &'static str,
        refuse_tool_parts: bool,
        f: impl FnOnce(&mut Session) -> anyhow::Result<T> + Send + 'static,
        push: impl FnOnce(&Session, &T) -> Push + Send + 'static,
    ) -> Result<(T, Option<String>), McpError> {
        self.with_live(
            name,
            move |s, live| {
                let note = s.sync_from_orsa(live);
                let r = if refuse_tool_parts { s.refuse_tool_part(live) } else { Ok(()) };
                match r.and_then(|_| f(s)) {
                    Ok(v) => Ok((v, note)),
                    Err(e) => Err(match note {
                        Some(n) => anyhow::anyhow!("{n} – {e:#}"),
                        None => e,
                    }),
                }
            },
            move |s, (v, _)| push(s, v),
        )
        .await
    }

    /// Reine Anfrage an ORSA (ohne Sitzung und Statuszeile).
    async fn ask_mslicer(&self, cmd: Value) -> Result<Value, McpError> {
        let st = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let mut g = st.lock().map_err(|_| anyhow::anyhow!("Sitzung blockiert"))?;
            let v = g.live.request(cmd)?;
            // `list_models` nennt die Oberflächensprache von ORSA
            if let Some(code) = v.get("ui_language").and_then(Value::as_str) {
                g.s.lang = Lang::from_code(code);
            }
            anyhow::Ok(v)
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(err)
    }
}

/// Statuszeile nach dem Laden eines Modells.
fn loaded(i: &MeshInfo, l: Lang) -> Push {
    let s = i.size_mm;
    let warnings = match i.warnings.len() {
        0 => String::new(),
        n => format!(" – {n} {}", l.pick("Warnung(en)", "warning(s)")),
    };
    Push::scene(match l {
        Lang::De => format!("{} Dreiecke, {:.1} × {:.1} × {:.1} mm{warnings}", l.int(i.triangles), s[0], s[1], s[2]),
        Lang::En => format!("{} triangles, {} × {} × {} mm{warnings}", l.int(i.triangles), l.num(s[0], 1), l.num(s[1], 1), l.num(s[2], 1)),
    })
}

/// Modellname für Anfragen an ORSA: angegeben, sonst das mit load_from_mslicer geladene.
fn mslicer_name(name: Option<String>, s: &Session) -> Option<String> {
    name.map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .or_else(|| s.mslicer.as_ref().map(|m| m.name.clone()))
}

/// Aktionen ohne Wert, die ORSA beim Klick auf eine Antwortoption selbst ausführt.
const CHOICE_ACTIONS: [&str; 4] = ["apply_hole_preview", "discard_hole_preview", "choose_printer", "open_tank_cleaning"];

/// Hinweis im slice-Ergebnis, wenn der Drucker in ORSA nicht bestätigt ist (blockiert nicht).
const PRINTER_UNCONFIRMED_HINT: &str =
    "Drucker nicht bestätigt – vor dem Slicen per ask_choice bestätigen lassen (select_printer / choose_printer)";

/// `tip`-Befehl für `ask_choice` (deutsch).
#[cfg(test)]
fn choice_tip(a: AskChoiceArgs) -> anyhow::Result<Value> {
    choice_tip_in(a, Lang::De)
}

/// `tip`-Befehl für `ask_choice`; Art („Frage“) und Zusatz zum Freitext in `lang`, Frage und
/// Optionen wie von Claude formuliert.
fn choice_tip_in(a: AskChoiceArgs, lang: Lang) -> anyhow::Result<Value> {
    let question = a.question.trim();
    anyhow::ensure!(!question.is_empty(), "question fehlt");
    anyhow::ensure!((2..=6).contains(&a.options.len()), "2–6 Optionen angeben");
    let mut options = Vec::new();
    for o in a.options {
        let (label, resin, printer, action, grip) = match o {
            ChoiceOption::Text(t) => (t, None, None, None, None),
            ChoiceOption::Detailed { label, select_resin, select_printer, action, insert_tank_grip } => {
                (label, select_resin, select_printer, action, insert_tank_grip)
            }
        };
        let label = label.trim().to_owned();
        anyhow::ensure!(!label.is_empty(), "leere Option");
        let given = |v: Option<String>| v.map(|x| x.trim().to_owned()).filter(|x| !x.is_empty());
        let mut actions = Vec::new();
        if let Some(r) = given(resin) {
            actions.push(json!({"select_resin": r}));
        }
        if let Some(p) = given(printer) {
            actions.push(json!({"select_printer": p}));
        }
        let (action, grip) = match action {
            Some(ChoiceAction::Named(a)) => (Some(a), grip),
            Some(ChoiceAction::Grip { insert_tank_grip }) => {
                anyhow::ensure!(grip.is_none(), "Option „{label}“: insert_tank_grip nur einmal angeben");
                (None, Some(insert_tank_grip))
            }
            None => (None, grip),
        };
        if let Some(a) = given(action) {
            anyhow::ensure!(
                CHOICE_ACTIONS.contains(&a.as_str()),
                "unbekannte action „{a}“ ({}, {{\"insert_tank_grip\":{{…}}}})",
                CHOICE_ACTIONS.join(", ")
            );
            actions.push(json!(a));
        }
        if let Some(g) = grip {
            g.check()?;
            actions.push(json!({"insert_tank_grip": g}));
        }
        anyhow::ensure!(
            actions.len() <= 1,
            "Option „{label}“: höchstens eine Aktion (select_resin, select_printer, insert_tank_grip oder action)"
        );
        options.push(match actions.pop() {
            Some(action) => json!({"label": label, "action": action}),
            None => json!(label),
        });
    }
    let mut text = a.details.unwrap_or_default().trim().to_owned();
    if a.allow_free_text.unwrap_or(false) {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(lang.pick("Oder einfach im Chat antworten.", "Or just reply in the chat."));
    }
    let tab = a.tab.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "model".into());
    Ok(json!({"cmd": "tip", "tab": tab, "title": question, "kind": lang.pick("Frage", "Question"), "text": text, "options": options}))
}

#[tool_router]
impl Server {
    #[tool(description = "STL laden (setzt Sitzung zurück). Liefert Maße, Volumen, Wasserdichtheit, Warnungen.")]
    async fn load_mesh(&self, Parameters(a): Parameters<LoadMeshArgs>) -> Result<CallToolResult, McpError> {
        json(self.with("load_mesh", move |s| s.load_mesh(&a.path, a.scale, a.cosmetic), |s, i| loaded(i, s.lang)).await)
    }

    #[tool(description = "Das in ORSA geöffnete Modell laden – ERSTER Schritt, wenn der Nutzer von „dem Modell“, \
„diesem Teil“ o. Ä. spricht. Nie nach Dateipfaden fragen. Holt das ausgewählte bzw. einzige Modell (sonst `name` \
aus mslicer_models) mit Lage, Drehung und Skalierung wie in ORSA und lädt es wie load_mesh (setzt die Sitzung \
zurück). Ergebnis wie load_mesh.")]
    async fn load_from_mslicer(&self, Parameters(a): Parameters<LoadFromMslicerArgs>) -> Result<CallToolResult, McpError> {
        json_noted(
            self.with_live(
                "load_from_mslicer",
                move |s, live| {
                    let mut cmd = json!({"cmd": "export_model"});
                    if let Some(name) = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                        cmd["name"] = json!(name);
                    }
                    let v = live.request(cmd)?;
                    // Werkzeugteile (Kalibrierkörper, Griff zur Tankreinigung) nicht laden: ohne
                    // Stützen, Risikoprüfung und Löcher; die Sitzung bleibt unverändert
                    if let Some(name) = v["name"].as_str()
                        && let Some(kind) = session::orsa_tool_part(live, name)
                    {
                        anyhow::bail!("{}", session::tool_part_refusal(name, &kind, s.lang));
                    }
                    let info = s.load_from_mslicer(&v, a.cosmetic)?;
                    // dort schon vorhandene Stützen (Menüband) gleich mit übernehmen
                    Ok((info, s.sync_from_orsa(live)))
                },
                |s, (i, _)| loaded(i, s.lang),
            )
            .await,
        )
    }

    #[tool(description = "Sichtflächen vom Nutzer per Klick wählen lassen – IMMER statt in Worten nach „schönen \
Seiten“ zu fragen. Zeigt in ORSA den Block „Sichtflächen wählen“ mit Knopf „In der 3D-Ansicht wählen“; der \
Nutzer klickt die Flächen an und bestätigt mit „Fertig“. Kehrt sofort zurück: danach den Zug OHNE weiteren Text \
beenden. Die Antwort kommt als Chat-Nachricht („2 Sichtflächen gewählt (vorne, oben)“); dann \
mslicer_visible_faces aufrufen (übernimmt sie in die Sitzung).")]
    async fn pick_visible_faces(&self, Parameters(a): Parameters<PickFacesArgs>) -> Result<CallToolResult, McpError> {
        let r = self
            .with_live(
                "pick_visible_faces",
                move |s, live| {
                    let mut cmd = json!({"cmd": "pick_visible_faces"});
                    if let Some(q) = a.question.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                        cmd["question"] = json!(q);
                    }
                    if let Some(name) = mslicer_name(a.name, s) {
                        cmd["name"] = json!(name);
                    }
                    live.request(cmd)
                },
                |s, v| {
                    let l = s.lang;
                    let model = v["model"].as_str().unwrap_or(l.pick("Modell", "model"));
                    Push::status(match l {
                        Lang::De => format!("Sichtflächen-Wahl für „{model}“ angefragt"),
                        Lang::En => format!("Visible-face selection requested for “{model}”"),
                    })
                },
            )
            .await;
        match r {
            Ok(_) => Ok(CallToolResult::success(vec![ContentBlock::text(
                "Wahl gestartet – der Nutzer klickt die Flächen in ORSA an. Zug jetzt ohne weiteren Text beenden; \
danach mslicer_visible_faces aufrufen.",
            )])),
            Err(e) => json::<()>(Err(e)),
        }
    }

    #[tool(description = "In ORSA gewählte Sichtflächen lesen und in die Sitzung übernehmen (dann meiden \
analyze, suggest_orientations und generate_supports sie: keine Kontakte, Narben hoch gewichtet). Je Fläche: \
Richtung (oben, vorne, …), mittlere Normale im Modell- und Analyse-Rahmen, Fläche, Dreiecks-Indizes. \
load_from_mslicer übernimmt vorhandene Sichtflächen automatisch.")]
    async fn mslicer_visible_faces(&self, Parameters(a): Parameters<VisibleFacesArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with_live(
                "mslicer_visible_faces",
                move |s, live| {
                    let mut cmd = json!({"cmd": "visible_faces"});
                    if let Some(name) = mslicer_name(a.name, s) {
                        cmd["name"] = json!(name);
                    }
                    let v = live.request(cmd)?;
                    Ok(s.apply_visible_faces(&v))
                },
                |s, r| {
                    let n = r.regions.len();
                    Push::status(match (s.lang, r.applied) {
                        (Lang::De, true) => format!("{n} Sichtfläche(n) aus ORSA übernommen"),
                        (Lang::De, false) => format!("{n} Sichtfläche(n) aus ORSA nicht übernommen"),
                        (Lang::En, true) => format!("{n} visible face(s) taken over from ORSA"),
                        (Lang::En, false) => format!("{n} visible face(s) from ORSA not taken over"),
                    })
                    .with_cards()
                },
            )
            .await,
        )
    }

    #[tool(description = "Welche Modelle in ORSA geöffnet sind: Name, Dreiecke, ausgewählt, Größe (mm), Herkunft \
(file, project, unsaved, assistant = eigene Live-Ansicht), `tool_part` bei Werkzeugteilen (calibration_body, tank_grip: \
flach ohne Stützen gedruckt – keine Stützen, Risikoprüfung oder Löcher). Für load_from_mslicer(name), wenn mehrere offen sind. \
Dazu der gewählte Drucker (`printer`: name, confirmed, validated, resolution_px, size_mm, pixel_um, format); \
confirmed:false = Nutzer hat ihn nicht bewusst gewählt.")]
    async fn mslicer_models(&self) -> Result<CallToolResult, McpError> {
        json(self.ask_mslicer(json!({"cmd": "list_models"})).await)
    }

    #[tool(description = "Drucker in ORSA (nur lesen): der gewählte (`printer`: name, confirmed, validated, \
resolution_px, size_mm, pixel_um, format), eigene (`own`) und Vorlagen (`presets`, geprüfte zuerst, mit format). \
Vor einer Drucker-Rückfrage per ask_choice (Optionen mit select_printer = name, dazu \"Anderer …\" mit \
action:\"choose_printer\").")]
    async fn mslicer_printers(&self) -> Result<CallToolResult, McpError> {
        json(self.ask_mslicer(json!({"cmd": "list_printers"})).await)
    }

    #[tool(description = "Harzprofile in ORSA (id, Name, Kalibrierstatus, Schichthöhe, Belichtung) und das \
aktuell gewählte (`selected`, `modified` = Werte weichen vom Profil ab). Vor einer Harz-Rückfrage per ask_choice.")]
    async fn mslicer_resins(&self) -> Result<CallToolResult, McpError> {
        json(self.ask_mslicer(json!({"cmd": "list_resins"})).await)
    }

    #[tool(description = "Harzprofil in ORSA wählen (wie die Auswahl unter Slicen › Harz). NUR nach ausdrücklicher \
Wahl des Nutzers – sonst ask_choice mit passenden Profilen. Optionen mit select_resin setzt ORSA beim Klick schon \
selbst; dann nicht erneut aufrufen.")]
    async fn select_resin(&self, Parameters(a): Parameters<SelectResinArgs>) -> Result<CallToolResult, McpError> {
        json(self.ask_mslicer(json!({"cmd": "select_resin", "name": a.name})).await)
    }

    #[tool(description = "Tank reinigen / clean the resin tank: öffnet in ORSA den Dialog „Tankreinigung“ und \
liefert die Schritte in der Oberflächensprache (`steps`), die Warnung (`warning`), den Hinweis (`hint`), den Menüpfad \
am Drucker (`printer_menu_path`) sowie `grip_on_plate` / `grip_pending` (Griff liegt auf der Platte bzw. wurde \
eingefügt und wohl gedruckt). `tab` 2 (reinigen), wenn ein Griff schon da ist oder gedruckt wurde, sonst 1 (Griff \
drucken). Den Nutzer mit genau diesen `steps` durchführen; keine Belichtungs- oder Reinigungszeiten nennen, nur `hint` \
weitergeben. Ändert nichts am Projekt.")]
    async fn tank_cleaning(&self, Parameters(a): Parameters<TankCleaningArgs>) -> Result<CallToolResult, McpError> {
        if let Some(t) = a.tab
            && !(1..=2).contains(&t)
        {
            return json::<()>(Err(err(format!("tab muss 1 oder 2 sein, nicht {t}"))));
        }
        let mut cmd = json!({"cmd": "tank_cleaning"});
        if let Some(t) = a.tab {
            cmd["tab"] = json!(t);
        }
        json(self.ask_mslicer(cmd).await)
    }

    #[tool(description = "Griff zur Tankreinigung als Werkzeugteil auf freie Plätze der Platte legen (ein ⌘Z-Schritt; \
wird flach ohne Stützen gedruckt). NUR nach ausdrücklicher Zustimmung des Nutzers – besser per ask_choice mit einer \
Option {label:\"Griff hinzufügen\", insert_tank_grip:{count:1}}: dann fügt ORSA beim Klick selbst ein und dieses \
Werkzeug NICHT erneut aufrufen. `width_mm` (ab 40, ohne Angabe passend zum Drucker), `count` 1–4 (Standard 1). \
Liefert ids, names, width_mm, count, foot_mm, tab_height_mm, resin_ml, printer_known.")]
    async fn insert_tank_grip(&self, Parameters(a): Parameters<TankGripArgs>) -> Result<CallToolResult, McpError> {
        if let Err(e) = a.check() {
            return json::<()>(Err(err(e)));
        }
        let mut cmd = json!({"cmd": "insert_tank_grip"});
        if let Some(w) = a.width_mm {
            cmd["width_mm"] = json!(w);
        }
        if let Some(c) = a.count {
            cmd["count"] = json!(c);
        }
        json(self.ask_mslicer(cmd).await)
    }

    #[tool(description = "Harzwerte als eigenes Profil in ORSA speichern (Datei resins/<id>.toml, wie Slicen › Harz). \
NUR, wenn der Nutzer ausdrücklich bittet, Harzwerte zu speichern oder zu ändern. `source` = Herkunft der Werte \
(\"Vom Nutzer im Chat angegeben\", URL, \"Belichtungstest vom …\"). Fehlende Werte kommen aus `based_on` (id aus \
mslicer_resins, auch elegoo-official/…); ohne Basis müssen alle Pflichtwerte angegeben sein. `calibrated` nur bei \
eigenem Belichtungstest (wird nie geerbt). Bereiche: exposure_s 0,1–60, bottom_exposure_s 1–300, layer_height_mm \
0,01–0,3. Nie ungefragt überschreiben: existiert das Profil, den Nutzer fragen und erst nach seiner Zustimmung \
overwrite:true. Das Profil wird gespeichert, aber NICHT gewählt – select_resin nur, wenn der Nutzer es möchte.")]
    async fn save_resin(&self, Parameters(a): Parameters<resin::SaveResinArgs>) -> Result<CallToolResult, McpError> {
        let r = self
            .with_live(
                "save_resin",
                move |s, live| {
                    let base = match a.base_id() {
                        Some(b) => {
                            let list = live.request(json!({"cmd": "list_resins"}))?;
                            let entry = resin::base_entry(&list, b)?;
                            // volle Werte aus der Profildatei, falls ORSA sie in list_resins nicht nennt
                            let file = entry["id"]
                                .as_str()
                                .and_then(resin::safe_rel_path)
                                .and_then(|p| Some(profile::config_dir()?.join("resins").join(p)))
                                .and_then(|p| profile::Resin::load(p).ok())
                                .and_then(|r| serde_json::to_value(r).ok());
                            Some(resin::base_values(entry, file))
                        }
                        None => None,
                    };
                    let r = resin::merge(&a, base.as_ref())?;
                    resin::validate(&r)?;
                    let reply = live.request(resin::command(&a, &r)).map_err(|e| {
                        let msg = format!("{e:#}");
                        match resin::exists_hint(&msg).filter(|_| a.overwrite != Some(true)) {
                            Some(h) => anyhow::anyhow!("{msg} – {h}"),
                            None => e,
                        }
                    })?;
                    let status = resin::status(&r.name, &reply, s.lang);
                    let path = reply["path"].as_str().map(str::to_owned);
                    Ok((status, path))
                },
                |_, (status, _)| Push::status(status.clone()),
            )
            .await;
        match r {
            Ok((status, path)) => {
                let text = match path {
                    Some(p) => format!("{status} ({p})"),
                    None => status,
                };
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
            }
            Err(e) => json::<()>(Err(e)),
        }
    }

    #[tool(description = "Rückfrage mit festen Antworten als Knöpfe in ORSA stellen (statt Text wie „wähle unter …“). \
Für Harz: Optionen mit select_resin (id aus mslicer_resins) plus \"Wie in ORSA eingestellt\". Für den Drucker: \
Optionen mit select_printer (name aus mslicer_printers) plus {label:\"Anderer …\", action:\"choose_printer\"} \
(öffnet ORSAs Druckerauswahl) – ORSA setzt Harz bzw. Drucker beim Klick selbst. Griff zur Tankreinigung: Option \
{label:\"Griff hinzufügen\", insert_tank_grip:{count:1}} (Klick = Zustimmung, ORSA fügt selbst ein), Dialog öffnen: \
action:\"open_tank_cleaning\". Höchstens eine Aktion je Option. Richtungen in \
Alltagsbegriffen (oben, unten, vorne, …). Kehrt sofort zurück: danach den Zug OHNE weiteren Text beenden – die Antwort \
kommt als nächste Chat-Nachricht. Im Text nicht auf die Position der Frage verweisen (kein „oben“/„unten“).")]
    async fn ask_choice(&self, Parameters(a): Parameters<AskChoiceArgs>) -> Result<CallToolResult, McpError> {
        let cmd = match choice_tip_in(a, session::ui_language()) {
            Ok(c) => c,
            Err(e) => return json::<()>(Err(err(e))),
        };
        match self.ask_mslicer(cmd).await {
            Ok(_) => Ok(CallToolResult::success(vec![ContentBlock::text(
                "Frage gestellt – warte auf die Antwort des Nutzers im Chat. Zug jetzt ohne weiteren Text beenden.",
            )])),
            Err(e) => json::<()>(Err(McpError::invalid_params(
                format!("{} – Frage stattdessen knapp als Text stellen.", e.message),
                None,
            ))),
        }
    }

    #[tool(description = "Druckbarkeitsanalyse für eine Rotation: Inseln, Überhangfläche, Saugnäpfe, Harzfallen, \
geschlossene Hohlräume, Querschnitt/Abzugsfläche je Schicht, Narben auf Sichtflächen. Setzt die aktuelle Rotation. \
Bei einem Modell aus ORSA erscheint eine neue Rotation dort nur als VORSCHAU (Original unverändert, Leiste \
„Übernehmen“/„Verwerfen“); Stützen erst nach der Übernahme. Ergebnis `preview` sagt, ob es eine Vorschau ist.")]
    async fn analyze(&self, Parameters(a): Parameters<AnalyzeArgs>) -> Result<CallToolResult, McpError> {
        let r = self
            .with_live(
                "analyze",
                move |s, live| {
                    // Stützen aus ORSA kennen, bevor die Szene sie wieder an ORSA schickt
                    let note = s.sync_from_orsa(live);
                    let preview = a.preview.unwrap_or_else(|| s.default_preview(a.rotation_deg, live.status().enabled));
                    s.analyze_with_preview(a.rotation_deg, a.params, a.cosmetic, preview).map(|a| (a, note))
                },
                |s, (a, _)| {
                    let l = s.lang;
                    let prefix = if s.preview { l.pick("Vorschau ", "Preview ") } else { "" };
                    let rot = cards::rot_in(a.rotation_deg, l);
                    let (islands, cups, traps, cavities) =
                        (a.islands.count, a.suction_cups.len(), a.resin_traps.len(), a.closed_cavities.len());
                    let (overhang, peel) = (a.overhang.area_mm2, a.cross_section.max_peel_area_mm2);
                    Push::scene(match l {
                        Lang::De => format!(
                            "{prefix}{rot} → Inseln {islands}, Überhang {overhang:.0} mm², Saugnäpfe {cups}, Harzfallen {traps}, Hohlräume {cavities}, max. Abzug {peel:.0} mm²"
                        ),
                        Lang::En => format!(
                            "{prefix}{rot} → islands {islands}, overhang {} mm², suction cups {cups}, resin traps {traps}, cavities {cavities}, max. peel {} mm²",
                            l.num(overhang, 0),
                            l.num(peel, 0)
                        ),
                    })
                },
            )
            .await;
        // Vorschau-Kennzeichen ins Ergebnis, damit Claude weiß, dass noch nichts übernommen ist
        let preview = self.state.lock().map(|g| g.s.preview).unwrap_or(false);
        json_noted(r.map(|(a, note)| {
            let mut v = serde_json::to_value(a).unwrap_or(Value::Null);
            if preview {
                v["preview"] = json!(true);
                v["next"] = json!("Vorschau in ORSA – Zug beenden; der Nutzer klickt „Übernehmen“ oder „Verwerfen“ (kommt als Chat-Nachricht), dann apply_orientation");
            }
            (v, note)
        }))
    }

    #[tool(description = "Lage-Vorschau aus analyze übernehmen (ORSA dreht das Original, legt es auf die Platte, \
⌘Z-Eintrag) bzw. mit discard:true verwerfen. Aufrufen, wenn der Nutzer zugestimmt hat (Nachricht „Lage A übernommen“ bzw. „Lage übernommen“, mit discard:true bei „… verworfen“, \
oder ausdrücklich im Text); hat er schon in ORSA geklickt, gleicht es nur die Sitzung an. Danach generate_supports.")]
    async fn apply_orientation(&self, Parameters(a): Parameters<ApplyOrientationArgs>) -> Result<CallToolResult, McpError> {
        let discard = a.discard.unwrap_or(false);
        json(
            self.with_live("apply_orientation", move |s, live| s.resolve_preview(live, discard), |s, o| {
                let (l, r) = (s.lang, cards::rot_in(o.rotation_deg, s.lang));
                if o.discarded {
                    Push::status(format!("{} {r}", l.pick("Vorschau verworfen – Lage", "Preview discarded – placement"))).with_cards()
                } else {
                    Push::scene(format!("{} {r}", l.pick("Lage übernommen", "Placement applied")))
                }
            })
            .await,
        )
    }

    #[tool(description = "Orientierungsvorschläge mit Score (kleiner = besser), Einzeltermen, Kennzahlen und Begründung. \
Ändert die aktuelle Rotation nicht – gewählte Rotation danach an analyze übergeben.")]
    async fn suggest_orientations(&self, Parameters(a): Parameters<SuggestArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with("suggest_orientations", move |s| s.suggest(a.n.unwrap_or(5), a.constraints), |s, v| {
                let l = s.lang;
                let top: Vec<String> = v
                    .iter()
                    .take(3)
                    .map(|o| match l {
                        Lang::De => format!("#{} {} Score {:.2}", o.rank, cards::rot(o.rotation_deg), o.score),
                        Lang::En => format!("#{} {} score {}", o.rank, cards::rot_in(o.rotation_deg, l), l.num(o.score, 2)),
                    })
                    .collect();
                Push::status(format!("{} {} – {}", v.len(), l.pick("Vorschläge", "suggestions"), top.join(" · "))).with_cards()
            })
            .await,
        )
    }

    #[tool(description = "Deterministische Punktstützen + Raft für die aktuelle (oder angegebene) Rotation erzeugen \
und per Raster verifizieren. `preset` fine/normal/heavy wie im ORSA-Menüband (gleiches Preset → gleiche Stützen), \
`params` nur für abweichende Einzelwerte. Lange Stützen bekommen automatisch Querstreben bzw. einen dickeren Schaft, \
Fuß und Raft (je Gruppe) folgen. Report listet Stützen (IDs, Kontakt im Analyse-Rahmen), Streben und ungestützte Inseln.")]
    async fn generate_supports(&self, Parameters(a): Parameters<GenerateArgs>) -> Result<CallToolResult, McpError> {
        // vorher abgleichen: im Menüband gesperrte Stützen bleiben erhalten
        json_noted(
            self.with_sync_model("generate_supports", move |s| s.generate_supports(a.rotation_deg, Some(a.support_params()?)), |s, r| {
                let (open, longest) = (r.unsupported_islands.len(), r.max_support_length_mm);
                Push::scene(match s.lang {
                    Lang::De => format!("{} Stützen ({} auf Modell), offene Inseln {open}, längste {longest:.0} mm", r.count, r.on_model),
                    Lang::En => format!(
                        "{} supports ({} on the model), open islands {open}, longest {} mm",
                        s.lang.int(r.count),
                        s.lang.int(r.on_model),
                        s.lang.num(longest, 0)
                    ),
                })
            })
            .await,
        )
    }

    #[tool(description = "Stützen gezielt ändern: add {x,y,z?}, remove {id}, remove_in_radius {x,y,z?,radius_mm}, \
move {id,x,y,z?}, set_size {ids,tip_diameter_mm?,shaft_diameter_mm?}, support_islands, set_locked {ids,locked} \
(gesperrte bleiben bei generate_supports erhalten). Koordinaten im Analyse-Rahmen. \
Schaft nie zum Ausgleich von Länge verdicken – Schaft nach Länge und Querstreben regelt die Engine (nach jeder Änderung neu). \
Danach automatische Verifikation.")]
    async fn edit_supports(&self, Parameters(a): Parameters<EditArgs>) -> Result<CallToolResult, McpError> {
        let n_ops = a.ops.len();
        json_noted(
            self.with_sync("edit_supports", move |s| s.edit_supports(&a.ops), move |s, r| {
                let (l, open) = (s.lang, r.unsupported_islands.len());
                Push::scene(match l {
                    Lang::De => format!("{n_ops} Änderung(en) → {} Stützen, offene Inseln {open}", l.int(r.count)),
                    Lang::En => format!("{n_ops} change(s) → {} supports, open islands {open}", l.int(r.count)),
                })
            })
            .await,
        )
    }

    #[tool(description = "Risikokarte der aktuellen Stützen: Zonen mit Ampel (green/yellow/red), Alltagstext \
(z. B. „Lange, dünne Stütze hinten links“), Kennzahl, Ort (at_mm + radius_mm, Analyse-Rahmen), Vorschlag `fix` und fertige \
`ops` für edit_supports. Kennzahlen: Spannweite, Fläche je Spitze, Schlankheit, Halt-Quote q(z), Sichtflächen, \
Inseln, flache Unterseite, dazu aus der Analyse (gleiche Lage, Schwellen wie CLAUDE.md): Saugnapf, geschlossener \
Hohlraum, Harzfalle, Abzugsfläche (fix tilt bzw. cad_hole, keine ops). Dieselbe Karte wie die Halt-Karte in ORSA. Schwellen sind Startwerte (unkalibriert) – Ergebnis nie „druckfertig“ nennen. Rot: zuerst Preset/Parameter \
neu generieren, sonst ≤ 10 Ops aus `ops`; Gelb nur nennen. Im ORSA-Menüband erzeugte oder bearbeitete Stützen \
übernimmt es vorher selbst (Hinweis „Stützen aus ORSA übernommen: N“), auch ohne geladenes Modell.")]
    async fn support_risks(&self, Parameters(a): Parameters<RisksArgs>) -> Result<CallToolResult, McpError> {
        let top = a.top.unwrap_or(5).clamp(1, 20);
        json_noted(
            self.with_sync_model("support_risks", |s| s.support_risks(), |s, m| {
                let (n, tag) = (m.zones.len(), m.tag_in(s.lang));
                Push::status(if n == 0 { tag } else { format!("{tag} – {n} {}", s.lang.pick("Zone(n)", "zone(s)")) })
            })
            .await
            .map(|(m, note)| (risks_json(&m, top), note)),
        )
    }

    #[tool(description = "Ablauf- und Belüftungslöcher für die aktuelle Lage vorschlagen (ändert nichts): je \
Saugnapf ein Belüftungsloch am Muldenboden, je Harzfalle ein Ablaufloch an der in Drucklage tiefsten Stelle, je \
geschlossenem Hohlraum zwei (Belüftung nahe der Platte, Ablauf). Ø 2–3 mm, kürzester Weg durch die Wand, \
Sichtflächen gemieden. Je Vorschlag: at_mm (Öffnung), dir (Bohrrichtung ins Modell), diameter_mm, depth_mm, \
purpose (drain/vent), zone (Mulde der Analyse, Kennzahl), side, reason. Dazu vorhandene Löcher (`existing`) und \
Mulden ohne Vorschlag (`notes`), `effects` = Vorher/Nachher je Mulde, wenn alle gebohrt würden (auf einer Kopie \
gerechnet). Bei einem Modell aus ORSA liegen die Vorschläge danach dort als VORSCHAU (`preview_in_orsa`, Netz \
unverändert, Knöpfe „Bohren“/„Verwerfen“). Dann den Zug beenden oder per ask_choice fragen mit Optionen \
{label:\"Bohren\", action:\"apply_hole_preview\"} und {label:\"Verwerfen\", action:\"discard_hole_preview\"} – \
ORSA bohrt beim Klick selbst. Nie ungefragt add_holes.")]
    async fn suggest_holes(&self, Parameters(a): Parameters<SuggestHolesArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with_live(
                "suggest_holes",
                move |s, live| {
                    s.sync_from_orsa(live);
                    s.refuse_tool_part(live)?;
                    s.suggest_holes(live, a.preview)
                },
                |s, r| {
                    let l = s.lang;
                    let mut t = format!("{} {}", r.suggestions.len(), l.pick("Lochvorschlag/-vorschläge", "hole suggestion(s)"));
                    if r.preview_in_orsa {
                        t.push_str(l.pick(" als Vorschau", " as preview"));
                    }
                    Push::status(t)
                },
            )
            .await,
        )
    }

    #[tool(description = "Löcher ins Modell bohren (echtes Loch im Netz, Mesh-Boolean): höchstens 4 je Aufruf. \
NUR nach ausdrücklicher Zustimmung des Nutzers per ask_choice (z. B. „Löcher bohren“ / „Kippen“ / „So lassen“) – \
nie ungefragt. Hat der Nutzer in ORSA schon „Bohren“ geklickt (Vorschau), nicht erneut aufrufen. Vorhandene Stützen werden \
standardmäßig neu erzeugt (`regenerate_supports`), im selben ⌘Z-Schritt. Ergebnis `effects`: Vorher/Nachher je Mulde \
(„Harzfalle behoben – 1 Loch Ø 3 mm“). `suggestions`: Indizes aus dem letzten suggest_holes (gleiche Lage), oder `holes` im Analyse-Rahmen. \
In ORSA ein ⌘Z-Schritt; das gebohrte Netz gilt für Anzeige, Stützen, Slicen und STL-Export. Stützen mit Kontakt im \
Loch werden verworfen, Analyse und Risikokarte neu berechnet (Ergebnis: Mulden danach). Bei einem Modell aus ORSA \
wird es danach neu geladen: die aktuelle Lage gilt dann als [0, 0, 0].")]
    async fn add_holes(&self, Parameters(a): Parameters<AddHolesArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with_live(
                "add_holes",
                move |s, live| {
                    s.sync_from_orsa(live);
                    s.refuse_tool_part(live)?;
                    let regenerate = a.regenerate_supports.unwrap_or(true);
                    s.add_holes(live, a.holes.as_deref().unwrap_or_default(), a.suggestions.as_deref().unwrap_or_default(), regenerate)
                },
                |s, c| holes_status(c, s.lang),
            )
            .await,
        )
    }

    #[tool(description = "Gebohrte Löcher wieder entfernen (`ids` oder `all: true`); das Netz wird aus dem Original \
neu abgeleitet. In ORSA ein ⌘Z-Schritt. Danach Analyse und Risikokarte neu.")]
    async fn remove_holes(&self, Parameters(a): Parameters<RemoveHolesArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with_live(
                "remove_holes",
                move |s, live| {
                    s.sync_from_orsa(live);
                    s.remove_holes(live, a.ids.as_deref().unwrap_or_default(), a.all.unwrap_or(false), a.regenerate_supports.unwrap_or(true))
                },
                |s, c| holes_status(c, s.lang),
            )
            .await,
        )
    }

    #[tool(description = "PNG-Ansichten mit Overlays rendern (Überhänge orange, Sichtflächen blau, Überhang auf Sichtfläche \
magenta, Stützen/Raft grün, Inseln rote Punkte, Plattformgitter 5 mm).")]
    async fn render(&self, Parameters(a): Parameters<RenderArgs>) -> Result<CallToolResult, McpError> {
        let views = a.views.unwrap_or_else(|| vec![View::Iso, View::Front]);
        let overlay = a.overlay.unwrap_or_default();
        let size = a.size.unwrap_or(768);
        let save_dir = a.save_dir.clone();
        let (imgs, note) = match self
            .with_sync("render", move |s| s.render(&views, &overlay, size), |s, imgs| {
                let names: Vec<String> = imgs.iter().map(|(v, _)| format!("{v:?}").to_lowercase()).collect();
                Push::status(format!("{}: {}", s.lang.pick("Ansichten geprüft", "Views checked"), names.join(", ")))
            })
            .await
        {
            Ok(i) => i,
            Err(e) => return json::<()>(Err(e)),
        };
        let mut content = Vec::new();
        let mut saved = Vec::new();
        for (v, png) in &imgs {
            if let Some(dir) = &save_dir {
                std::fs::create_dir_all(dir).map_err(err)?;
                let p = std::path::Path::new(dir).join(format!("{v:?}.png").to_lowercase());
                std::fs::write(&p, png).map_err(err)?;
                saved.push(p.display().to_string());
            }
            content.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(png), "image/png"));
        }
        let names: Vec<String> = imgs.iter().map(|(v, _)| format!("{v:?}").to_lowercase()).collect();
        content.insert(0, ContentBlock::text(format!("Ansichten: {} {}", names.join(", "), if saved.is_empty() { String::new() } else { format!("(gespeichert: {})", saved.join(", ")) })));
        noted(Ok(CallToolResult::success(content)), note)
    }

    #[tool(description = "Modell (+ Stützen/Raft, falls vorhanden) mit ORSA slicen – im Format des in ORSA gewählten \
Druckers (printer.format aus mslicer_models: .goo, .nanodlp; ohne Angabe .goo) –, .goo zurücklesen und prüfen. \
Endung von `out` muss zum Format passen; ein nicht unterstütztes Format ist ein Fehler. Verweigert, solange \
ungestützte Inseln existieren. Ist der Drucker nicht bestätigt (`printer_confirmed: false`), steht ein Hinweis davor: \
dann per ask_choice bestätigen lassen.")]
    async fn slice(&self, Parameters(a): Parameters<SliceArgs>) -> Result<CallToolResult, McpError> {
        json_noted(
            self.with_sync("slice", move |s| s.slice(a.profile.as_deref().unwrap_or("mslicer"), &a.out, a.offset_mm), |s, r| Push {
                status: match s.lang {
                    Lang::De => format!("{} Schichten, {:.0} min, {:.1} ml → {}", s.lang.int(r.layers), r.print_time_min, r.resin_ml, r.output),
                    Lang::En => format!(
                        "{} layers, {} min, {} ml → {}",
                        s.lang.int(r.layers),
                        s.lang.num(r.print_time_min, 0),
                        s.lang.num(r.resin_ml, 1),
                        r.output
                    ),
                },
                scene: false,
                sliced: Some(r.output.clone().into()),
                cards: false,
            })
            .await
            .map(|(r, note)| {
                // nicht blockieren: Claude soll den Drucker danach bestätigen lassen
                let hint = (r.printer_confirmed == Some(false)).then(|| PRINTER_UNCONFIRMED_HINT.to_owned());
                let note = match (note, hint) {
                    (Some(n), Some(h)) => Some(format!("{h}\n{n}")),
                    (n, h) => h.or(n),
                };
                (r, note)
            }),
        )
    }

    #[tool(description = "Live-Ansicht in der ORSA-GUI steuern: action \"open\" (Standard; startet ORSA mit --live, \
falls nötig), \"close\" oder \"status\". Ergebnis enthält den in ORSA gewählten Drucker (`printer`: name, \
confirmed, format; null ohne ORSA-Auswahl). Danach erscheint jeder Schritt (Modell, Rotation, Stützen, Inseln, Slice-Ergebnis) \
live im ORSA-Fenster, inkl. Protokoll unten rechts.")]
    async fn live_view(&self, Parameters(a): Parameters<LiveArgs>) -> Result<CallToolResult, McpError> {
        let action = a.action.unwrap_or_else(|| "open".into());
        let st = self.state.clone();
        let r = tokio::task::spawn_blocking(move || -> anyhow::Result<live::LiveStatus> {
            let mut g = st.lock().map_err(|_| anyhow::anyhow!("Sitzung blockiert"))?;
            let State { s, live } = &mut *g;
            s.lang = session::ui_language();
            match action.as_str() {
                "open" => {
                    live.open()?;
                    live.status_line(s.lang.pick("Live-Ansicht geöffnet", "Live view opened"));
                    // Stützen aus ORSA kennen, bevor die Szene sie überschreibt
                    s.sync_from_orsa(live);
                    if let Some((title, objs)) = s.live_scene() {
                        live.scene(&title, &objs);
                        s.remember_orsa(live);
                    }
                    live.card("model", cards::model(s));
                    live.card("orient", cards::orient(s));
                    live.card("supports", cards::supports(s));
                }
                "close" => {
                    live.status_line(s.lang.pick("Live-Ansicht beendet", "Live view closed"));
                    live.close();
                }
                "status" => {}
                other => anyhow::bail!("Unbekannte action '{other}' (open|close|status)"),
            }
            Ok(live.status())
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(err);
        // Drucker laut ORSA-Auswahl (current.toml) – auch ohne Verbindung
        json(r.map(|st| {
            let mut v = serde_json::to_value(st).unwrap_or(Value::Null);
            v["printer"] = json!(session::orsa_printer());
            v
        }))
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "orsa",
    version = "0.1.0",
    instructions = "Resin-Slicer-Werkzeuge (ORSA). Ablauf: load_from_mslicer (Modell aus ORSA; load_mesh nur fuer ausdruecklich genannte Dateien) -> suggest_orientations -> analyze(rotation) (in ORSA nur Vorschau; Nutzer uebernimmt, dann apply_orientation) -> generate_supports(preset) -> support_risks (Ampel, Top-Zonen mit ops; Saugnapf/Harzfalle/Hohlraum: Kippen oder per ask_choice Loecher anbieten -> suggest_holes -> add_holes nur nach Zustimmung) -> render (Overlays pruefen) -> edit_supports -> slice. Stuetzen aus dem ORSA-Menueband (erzeugt, gesetzt, geloescht) uebernehmen die Stuetzen-Werkzeuge (support_risks, edit_supports, generate_supports, render, slice, analyze) automatisch, samt Modell. Sichtflaechen nie in Worten erfragen: pick_visible_faces, danach mslicer_visible_faces. Koordinaten in mm im Analyse-Rahmen: rotiertes Modell, XY zentriert, tiefster Punkt z=0. Rotation = Euler-Grad [x,y,z], R = Rz*Ry*Rx (wie ORSA). Werkzeugteile (tool_part in mslicer_models: Kalibrierkoerper, Griff zur Tankreinigung) bekommen keine Stuetzen, Risikopruefung oder Loecher. Tank reinigen: tank_cleaning (Schritte weitergeben), Griff nur nach Zustimmung (ask_choice mit insert_tank_grip bzw. insert_tank_grip). Schwellen und Abbruchkriterien: CLAUDE.md im Repo."
)]
impl ServerHandler for Server {}

/// Version der SatelLite-Installation (nur macOS: Info.plist; sonst unbekannt).
#[cfg(target_os = "macos")]
fn satellite_version() -> Option<String> {
    let out = std::process::Command::new("defaults")
        .args(["read", "/Applications/ELEGOO SatelLite.app/Contents/Info.plist", "CFBundleShortVersionString"])
        .output()
        .ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!v.is_empty()).then_some(v)
}

#[cfg(not(target_os = "macos"))]
fn satellite_version() -> Option<String> {
    None
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--import-elegoo-resins") {
        let printer = args.get(i + 1).cloned().unwrap_or_else(|| "ELEGOO Saturn 4 Ultra 16K".into());
        let dir = profile::config_dir().ok_or_else(|| anyhow::anyhow!("ORSA-Konfigurationsordner unbekannt"))?;
        let report = profile::elegoo::import(
            &profile::elegoo::default_satellite_dir(),
            &printer,
            &dir.join("resins"),
            satellite_version().as_deref(),
        )?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if std::env::args().any(|a| a == "--version") {
        println!("orsa-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    eprintln!("orsa-mcp {} – MCP über stdio", env!("CARGO_PKG_VERSION"));
    let service = Server::new().serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> AskChoiceArgs {
        serde_json::from_value(v).unwrap()
    }

    /// Preset + Einzelwerte: nur angegebene Felder weichen vom Preset ab (wie im ORSA-Menüband).
    #[test]
    fn generate_args_preset_with_overrides() {
        let p = |v: Value| serde_json::from_value::<GenerateArgs>(v).unwrap().support_params().unwrap();
        let j = |x: SupportParams| serde_json::to_value(x).unwrap();
        assert_eq!(j(p(json!({}))), j(SupportParams::default()));
        assert_eq!(j(p(json!({"preset": "heavy"}))), j(supportgen::Preset::Heavy.params()));
        let mut want = supportgen::Preset::Fine.params();
        want.spacing_mm = 3.0;
        assert_eq!(j(p(json!({"preset": "fine", "params": {"spacing_mm": 3.0}}))), j(want));
    }

    #[test]
    fn choice_tip_options() {
        let holes = choice_tip(args(json!({
            "question": "Loch bohren?",
            "options": [{"label": "Bohren", "action": "apply_hole_preview"}, {"label": "Verwerfen", "action": "discard_hole_preview"}],
        })))
        .unwrap();
        assert_eq!(holes["options"][0], json!({"label": "Bohren", "action": "apply_hole_preview"}));
        assert!(choice_tip(args(json!({"question": "x", "options": [{"label": "a", "action": "rm -rf"}, "b"]}))).is_err());
        let cmd = choice_tip(args(json!({
            "question": "Welches Harz?",
            "options": ["Wie in ORSA eingestellt", {"label": "Elegoo Grau", "select_resin": "elegoo-grau"}, {"label": "Andere"}],
            "allow_free_text": true,
            "tab": "slice",
        })))
        .unwrap();
        assert_eq!(cmd["cmd"], "tip");
        assert_eq!(cmd["tab"], "slice");
        assert_eq!(cmd["title"], "Welches Harz?");
        assert_eq!(
            cmd["options"],
            json!(["Wie in ORSA eingestellt", {"label": "Elegoo Grau", "action": {"select_resin": "elegoo-grau"}}, "Andere"])
        );
        assert!(cmd["text"].as_str().unwrap().contains("im Chat"));
        // zu wenige Optionen, leere Frage
        assert!(choice_tip(args(json!({"question": "x", "options": ["a"]}))).is_err());
        assert!(choice_tip(args(json!({"question": " ", "options": ["a", "b"]}))).is_err());
        let plain = choice_tip(args(json!({"question": "Oben?", "options": ["Ja", "Nein"]}))).unwrap();
        assert_eq!(plain["tab"], "model");
        assert_eq!(plain["text"], "");
    }

    /// Drucker-Rückfrage: `select_printer` (Name) und `choose_printer` (öffnet ORSAs Auswahl)
    /// gehen wie select_resin als Aktion an ORSA; leerer Name = Text-Option; mehrere Aktionen je
    /// Option bzw. unbekannte Aktionen sind Fehler.
    #[test]
    fn choice_tip_printer_actions() {
        let cmd = choice_tip(args(json!({
            "question": "Welcher Drucker?",
            "options": [
                {"label": "Saturn 4 Ultra 16K", "select_printer": " Elegoo Saturn 4 Ultra 16K "},
                {"label": "Anderer …", "action": "choose_printer"},
                {"label": "Wie eingestellt", "select_printer": " "},
            ],
            "tab": "slice",
        })))
        .unwrap();
        assert_eq!(
            cmd["options"],
            json!([
                {"label": "Saturn 4 Ultra 16K", "action": {"select_printer": "Elegoo Saturn 4 Ultra 16K"}},
                {"label": "Anderer …", "action": "choose_printer"},
                "Wie eingestellt",
            ])
        );
        let two = json!({"question": "x", "options": [{"label": "a", "select_printer": "P", "action": "choose_printer"}, "b"]});
        let e = choice_tip(args(two)).unwrap_err().to_string();
        assert!(e.contains("höchstens eine Aktion"), "{e}");
        let two = json!({"question": "x", "options": [{"label": "a", "select_printer": "P", "select_resin": "r"}, "b"]});
        assert!(choice_tip(args(two)).is_err());
        let e = choice_tip(args(json!({"question": "x", "options": [{"label": "a", "action": "select_printer"}, "b"]})))
            .unwrap_err()
            .to_string();
        assert!(e.contains("choose_printer"), "{e}");
    }

    /// load_from_mslicer: export_model über den Live-Kanal, dann wie load_mesh; ask_choice schickt
    /// einen tip und kehrt sofort zurück.
    #[tokio::test]
    async fn load_from_mslicer_and_ask_choice() {
        let dir = std::env::temp_dir().join(format!("orsa-mcp-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stl = dir.join("Würfel.stl");
        let cube = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::repeat(10.0));
        meshkit::stl::write_binary(&stl, &cube).unwrap();
        let path = stl.display().to_string();
        let (port, rx) = live::tests::fake_gui_with(move |v| match v["cmd"].as_str().unwrap() {
            "export_model" if v["name"] == "Würfel" => {
                format!("ok {}", json!({"path": path, "name": "Würfel", "triangles": 12}))
            }
            "export_model" => "err Mehrere Modelle geöffnet, keins ausgewählt: „Würfel“, „Bracket“".into(),
            _ => "ok".into(),
        });
        let server = Server {
            state: Arc::new(Mutex::new(State { s: Session::default(), live: LiveLink::new(false, port, None) })),
            tool_router: Server::tool_router(),
        };
        let r = server.load_from_mslicer(Parameters(LoadFromMslicerArgs { name: None, cosmetic: None })).await.unwrap();
        assert_eq!(r.is_error, Some(true));
        let r = server
            .load_from_mslicer(Parameters(LoadFromMslicerArgs { name: Some("Würfel".into()), cosmetic: None }))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let info = server.state.lock().unwrap().s.mesh_info.clone().unwrap();
        assert_eq!(info.triangles, 12);
        assert!((info.size_mm[0] - 10.0).abs() < 1e-3, "{:?}", info.size_mm);

        let r = server
            .ask_choice(Parameters(args(json!({"question": "Welche Seite soll schön werden?", "options": ["Oben", "Vorne"]}))))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let tip = std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_secs(2)).ok())
            .find(|c| c["cmd"] == "tip")
            .expect("tip");
        assert_eq!(tip["options"], json!(["Oben", "Vorne"]));

        let r = server
            .ask_choice(Parameters(args(json!({"question": "Drucker?", "options": [
                {"label": "Mars 2 Pro", "select_printer": "Elegoo Mars 2 Pro"}, {"label": "Anderer …", "action": "choose_printer"}]}))))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let tip = std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_secs(2)).ok())
            .find(|c| c["cmd"] == "tip")
            .expect("tip");
        assert_eq!(tip["options"][0]["action"], json!({"select_printer": "Elegoo Mars 2 Pro"}));
        assert_eq!(tip["options"][1]["action"], "choose_printer");
        let r = server.mslicer_printers().await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        assert!(std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_secs(2)).ok()).any(|c| c["cmd"] == "list_printers"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S1 über das Werkzeug: support_risks ohne geladenes Modell kennt die im ORSA-Menüband
    /// erzeugten Stützen (Hinweis im Ergebnis) statt „Keine Stützen“; beim nächsten Aufruf kein
    /// Hinweis mehr. load_from_mslicer übernimmt sie gleich mit.
    #[tokio::test]
    async fn support_risks_uses_ribbon_supports() {
        let (path, exported, triangles) = session::tests::orsa_world_model();
        let (ribbon, _) = supportgen::generate(&exported, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        let state = Arc::new(Mutex::new(session::tests::FakeOrsa { set: Some(ribbon.clone()), rotation: [0.0; 3] }));
        let (port, _rx) = session::tests::fake_orsa(path, triangles, state);
        let server = Server {
            state: Arc::new(Mutex::new(State { s: Session::default(), live: LiveLink::new(false, port, None) })),
            tool_router: Server::tool_router(),
        };
        let text = |r: &CallToolResult, i: usize| -> String {
            serde_json::to_value(&r.content[i]).unwrap()["text"].as_str().unwrap_or_default().to_owned()
        };
        let r = server.support_risks(Parameters(RisksArgs { top: None })).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let note = text(&r, 0);
        assert!(note.contains(&format!("Stützen aus ORSA übernommen: {}", ribbon.supports.len())), "{note}");
        let risks: Value = serde_json::from_str(&text(&r, 1)).unwrap();
        assert!(risks["level"].is_string(), "{risks}");
        // Zonen knapp: Anker (Ort + Radius), keine Dreiecks- oder Hüllenlisten
        for z in risks["zones"].as_array().unwrap() {
            assert!(z["at_mm"].is_array() && z["radius_mm"].as_f64().is_some_and(|r| r >= 1.0), "{z}");
            assert!(z.get("faces").is_none() && z.get("box_mm").is_none(), "{z}");
        }
        let r = server.support_risks(Parameters(RisksArgs { top: None })).await.unwrap();
        assert_eq!(r.content.len(), 1, "unverändert: kein Hinweis");

        let r = server.load_from_mslicer(Parameters(LoadFromMslicerArgs { name: None, cosmetic: None })).await.unwrap();
        assert!(text(&r, 0).contains("übernommen"), "{r:?}");
        assert_eq!(server.state.lock().unwrap().s.supports.as_ref().map(|s| s.supports.len()), Some(ribbon.supports.len()));
    }

    /// Sichtflächen aus ORSA: load_from_mslicer übernimmt gespeicherte, die Live-Szene verweist
    /// per `replaces` auf das Original, pick_visible_faces fragt das geladene Modell an,
    /// mslicer_visible_faces übernimmt die Wahl (analyze sieht sie) – nur, wenn das Modell passt.
    #[tokio::test]
    async fn visible_faces_from_mslicer() {
        let dir = std::env::temp_dir().join(format!("orsa-mcp-faces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stl = dir.join("Würfel.stl");
        let cube = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::repeat(10.0));
        let bottom: Vec<u32> = (0..cube.faces.len() as u32).filter(|&i| cube.normal(i as usize).z < -0.9).collect();
        let top: Vec<u32> = (0..cube.faces.len() as u32).filter(|&i| cube.normal(i as usize).z > 0.9).collect();
        assert_eq!((bottom.len(), top.len()), (2, 2));
        meshkit::stl::write_binary(&stl, &cube).unwrap();
        let path = stl.display().to_string();
        let (bottom2, top2) = (bottom.clone(), top.clone());
        let (port, rx) = live::tests::fake_gui_with(move |v| match v["cmd"].as_str().unwrap() {
            "export_model" => format!(
                "ok {}",
                json!({"path": path, "name": "Würfel", "triangles": 12, "id": 7, "visible_faces": [top2]})
            ),
            "pick_visible_faces" => format!("ok {}", json!({"model": v["name"], "id": 7, "regions": 1})),
            "visible_faces" if v["name"] == "Würfel" => format!(
                "ok {}",
                json!({"name": "Würfel", "id": 7, "triangles": 12, "picking": false,
                       "regions": [{"faces": bottom2, "side": "unten", "normal": [0, 0, -1], "area_mm2": 100}]})
            ),
            "visible_faces" => format!(
                "ok {}",
                json!({"name": "Anderes", "id": 8, "triangles": 12, "picking": true,
                       "regions": [{"faces": [0], "side": "vorne", "normal": [0, -1, 0], "area_mm2": 50}]})
            ),
            _ => "ok".into(),
        });
        let server = Server {
            state: Arc::new(Mutex::new(State { s: Session::default(), live: LiveLink::new(false, port, None) })),
            tool_router: Server::tool_router(),
        };
        let r = server.load_from_mslicer(Parameters(LoadFromMslicerArgs { name: None, cosmetic: None })).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        {
            let g = server.state.lock().unwrap();
            assert_eq!(g.s.picked, vec![top.clone()], "gespeicherte Sichtflächen übernommen");
            assert!(g.s.mesh_info.as_ref().unwrap().visible_faces.is_some());
            let (_, scene) = g.s.live_scene().unwrap();
            assert_eq!(scene.objects[0].replaces, Some(7), "Original statt Kopie");
        }

        let r = server
            .pick_visible_faces(Parameters(PickFacesArgs { question: Some("Welche Seiten?".into()), name: None }))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let pick = std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_secs(2)).ok())
            .find(|c| c["cmd"] == "pick_visible_faces")
            .expect("pick_visible_faces");
        assert_eq!(pick["name"], "Würfel");
        assert_eq!(pick["question"], "Welche Seiten?");

        let r = server.mslicer_visible_faces(Parameters(VisibleFacesArgs { name: None })).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        {
            let mut g = server.state.lock().unwrap();
            assert_eq!(g.s.picked, vec![bottom.clone()]);
            let a = g.s.analyze(Some([0.0; 3]), None, None).unwrap();
            assert!((a.overhang.cosmetic_area_mm2 - 100.0).abs() < 1.0, "{}", a.overhang.cosmetic_area_mm2);
        }
        let v = serde_json::to_value(&r.content[0]).unwrap();
        let text = v["text"].as_str().unwrap_or_default().to_owned();
        let rep: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(rep["applied"], true);
        assert_eq!(rep["regions"][0]["side"], "unten");
        assert_eq!(rep["regions"][0]["normal_analysis"], json!([0.0, 0.0, -1.0]));

        // anderes Modell in mslicer: nur melden, Sitzung bleibt
        let r = server.mslicer_visible_faces(Parameters(VisibleFacesArgs { name: Some("Anderes".into()) })).await.unwrap();
        let v = serde_json::to_value(&r.content[0]).unwrap();
        let rep: Value = serde_json::from_str(v["text"].as_str().unwrap()).unwrap();
        assert_eq!(rep["applied"], false);
        assert_eq!(rep["picking"], true);
        assert_eq!(server.state.lock().unwrap().s.picked, vec![bottom]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tankreinigung als Rückfrage: "open_tank_cleaning" und {"insert_tank_grip": {…}} (als
    /// `action` oder eigenes Feld) gehen als Aktion an ORSA; Werte werden vorher grob geprüft.
    #[test]
    fn choice_tip_tank_actions() {
        let cmd = choice_tip(args(json!({
            "question": "Griff zur Tankreinigung hinzufügen?",
            "options": [
                {"label": "Griff hinzufügen", "insert_tank_grip": {"count": 1}},
                {"label": "Zwei Griffe", "action": {"insert_tank_grip": {"width_mm": 120, "count": 2}}},
                {"label": "Standard", "insert_tank_grip": {}},
                {"label": "Anleitung zeigen", "action": "open_tank_cleaning"},
                "Nein danke",
            ],
        })))
        .unwrap();
        assert_eq!(
            cmd["options"],
            json!([
                {"label": "Griff hinzufügen", "action": {"insert_tank_grip": {"count": 1}}},
                {"label": "Zwei Griffe", "action": {"insert_tank_grip": {"width_mm": 120.0, "count": 2}}},
                {"label": "Standard", "action": {"insert_tank_grip": {}}},
                {"label": "Anleitung zeigen", "action": "open_tank_cleaning"},
                "Nein danke",
            ])
        );
        let bad = |o: Value| choice_tip(args(json!({"question": "x", "options": [o, "b"]}))).is_err();
        assert!(bad(json!({"label": "a", "insert_tank_grip": {"count": 5}})));
        assert!(bad(json!({"label": "a", "insert_tank_grip": {"width_mm": 10}})));
        assert!(bad(json!({"label": "a", "insert_tank_grip": {}, "action": "open_tank_cleaning"})));
        assert!(bad(json!({"label": "a", "insert_tank_grip": {}, "action": {"insert_tank_grip": {}}})));
        assert!(bad(json!({"label": "a", "insert_tank_grip": {}, "select_resin": "r"})));
    }

    fn test_server(port: u16) -> Server {
        Server {
            state: Arc::new(Mutex::new(State { s: Session::default(), live: LiveLink::new(false, port, None) })),
            tool_router: Server::tool_router(),
        }
    }

    fn first_text(r: &CallToolResult) -> String {
        serde_json::to_value(&r.content[0]).unwrap()["text"].as_str().unwrap_or_default().to_owned()
    }

    /// tank_cleaning und insert_tank_grip gehen mit denselben Werten an ORSA; die Antwort kommt
    /// unverändert zurück; ungültige Werte gar nicht erst.
    #[tokio::test]
    async fn tank_tools_forward_to_orsa() {
        let (port, rx) = live::tests::fake_gui_with(|v| match v["cmd"].as_str().unwrap() {
            "tank_cleaning" => format!(
                "ok {}",
                json!({"opened": true, "grip_on_plate": false, "grip_pending": true, "steps": ["Handschuhe anziehen."],
                       "warning": "Kein Metall.", "hint": "Reißt die Folie …", "printer_menu_path": "Werkzeuge › Tankreinigung"})
            ),
            "insert_tank_grip" => format!(
                "ok {}",
                json!({"ids": [3, 4], "names": ["Griff 1", "Griff 2"], "width_mm": v["width_mm"], "count": v["count"],
                       "resin_ml": 4.2, "tool_part": "tank_grip"})
            ),
            _ => "ok".into(),
        });
        let server = test_server(port);
        let next = |name: &str| {
            std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_secs(2)).ok()).find(|c| c["cmd"] == name)
        };

        let r = server.tank_cleaning(Parameters(TankCleaningArgs { tab: Some(2) })).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let v: Value = serde_json::from_str(&first_text(&r)).unwrap();
        assert_eq!(v["steps"][0], "Handschuhe anziehen.");
        assert_eq!(v["hint"], "Reißt die Folie …");
        assert_eq!(next("tank_cleaning").unwrap()["tab"], 2);
        let r = server.tank_cleaning(Parameters(TankCleaningArgs { tab: None })).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        assert!(next("tank_cleaning").unwrap().get("tab").is_none());
        let r = server.tank_cleaning(Parameters(TankCleaningArgs { tab: Some(3) })).await.unwrap();
        assert_eq!(r.is_error, Some(true));

        let r = server
            .insert_tank_grip(Parameters(TankGripArgs { width_mm: Some(120.0), count: Some(2) }))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let v: Value = serde_json::from_str(&first_text(&r)).unwrap();
        assert_eq!(v["ids"], json!([3, 4]));
        let sent = next("insert_tank_grip").unwrap();
        assert_eq!((sent["width_mm"].as_f64(), sent["count"].as_u64()), (Some(120.0), Some(2)));
        let r = server.insert_tank_grip(Parameters(TankGripArgs::default())).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        let sent = next("insert_tank_grip").unwrap();
        assert!(sent.get("width_mm").is_none() && sent.get("count").is_none(), "{sent}");
        for bad in [TankGripArgs { width_mm: None, count: Some(0) }, TankGripArgs { width_mm: Some(20.0), count: None }] {
            let r = server.insert_tank_grip(Parameters(bad)).await.unwrap();
            assert_eq!(r.is_error, Some(true));
        }
        assert!(next("insert_tank_grip").is_none(), "ungültige Werte nicht gesendet");
    }

    /// Werkzeugteile (tool_part in list_models): load_from_mslicer lädt sie nicht, und Stützen,
    /// Risikoprüfung und Löcher lehnen sie mit klarer Meldung ab (statt z. B. eines Saugnapfs in der
    /// „8“ eines Kalibrierkörpers). Gewöhnliche Modelle bleiben unberührt, auch bei gleichem Namen.
    #[tokio::test]
    async fn tool_parts_get_no_supports_risks_or_holes() {
        use std::sync::atomic::{AtomicU8, Ordering};
        let dir = std::env::temp_dir().join(format!("orsa-mcp-toolpart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stl = dir.join("Körper.stl");
        let cube = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::repeat(10.0));
        meshkit::stl::write_binary(&stl, &cube).unwrap();
        let path = stl.display().to_string();
        // 0 = gewöhnlich, 1 = Kalibrierkörper, 2 = gleicher Name auch als gewöhnliches Modell
        let mode = Arc::new(AtomicU8::new(1));
        let m = mode.clone();
        let (port, _rx) = live::tests::fake_gui_with(move |v| match v["cmd"].as_str().unwrap() {
            "export_model" => format!("ok {}", json!({"path": path, "name": "Kalibrierkörper 1", "triangles": 12, "id": 7})),
            "list_models" => {
                let body = json!({"name": "Kalibrierkörper 1", "triangles": 12, "tool_part": "calibration_body"});
                let plain = json!({"name": "Kalibrierkörper 1", "triangles": 12});
                let models = match m.load(Ordering::SeqCst) {
                    0 => json!([plain]),
                    1 => json!([body, {"name": "Griff", "tool_part": "tank_grip"}]),
                    _ => json!([body, plain]),
                };
                format!("ok {}", json!({"models": models}))
            }
            _ => "ok".into(),
        });
        let server = test_server(port);
        let refused = |r: &CallToolResult| {
            let t = first_text(r);
            r.is_error == Some(true) && (t.contains("Werkzeugteil") || t.contains("tool part")) && t.contains("Kalibrierkörper 1")
        };

        let r = server.load_from_mslicer(Parameters(LoadFromMslicerArgs { name: None, cosmetic: None })).await.unwrap();
        assert!(refused(&r), "{r:?}");
        assert!(server.state.lock().unwrap().s.mesh.is_none(), "Sitzung unverändert");

        mode.store(2, Ordering::SeqCst);
        let r = server.load_from_mslicer(Parameters(LoadFromMslicerArgs { name: None, cosmetic: None })).await.unwrap();
        assert_ne!(r.is_error, Some(true), "gleicher Name auch gewöhnlich: laden: {r:?}");
        mode.store(0, Ordering::SeqCst);
        let r = server.generate_supports(Parameters(serde_json::from_value(json!({})).unwrap())).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");

        // in ORSA inzwischen ein Werkzeugteil (z. B. Projekt neu geladen): alles ablehnen
        mode.store(1, Ordering::SeqCst);
        let r = server.generate_supports(Parameters(serde_json::from_value(json!({})).unwrap())).await.unwrap();
        assert!(refused(&r), "{r:?}");
        let r = server.support_risks(Parameters(RisksArgs { top: None })).await.unwrap();
        assert!(refused(&r), "{r:?}");
        let r = server.suggest_holes(Parameters(SuggestHolesArgs { preview: Some(false) })).await.unwrap();
        assert!(refused(&r), "{r:?}");
        let r = server
            .add_holes(Parameters(serde_json::from_value(json!({"suggestions": [0]})).unwrap()))
            .await
            .unwrap();
        assert!(refused(&r), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_part_refusal_texts() {
        let de = session::tool_part_refusal("K", "calibration_body", Lang::De);
        assert!(de.contains("Kalibrierkörper") && de.contains("ohne Stützen"), "{de}");
        let en = session::tool_part_refusal("G", "tank_grip", Lang::En);
        assert!(en.contains("tank-cleaning grip") && en.contains("without supports"), "{en}");
    }
}
