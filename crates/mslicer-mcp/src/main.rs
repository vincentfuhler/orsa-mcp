//! Lokaler MCP-Server (stdio) für den mslicer-ai-Workflow.
//! stdout gehört dem Protokoll – Logs nur nach stderr.

mod cards;
mod live;
mod session;

use analyze::{AnalysisParams, Cosmetic};
use base64::Engine;
use orient::Constraints;
use render::View;
use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use live::LiveLink;
use session::{Overlay, Session};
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
    /// "open" (Standard): Live-Ansicht in mslicer öffnen (GUI wird bei Bedarf gestartet);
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
struct AnalyzeArgs {
    /// Euler-Grad [x, y, z]; ohne Angabe: aktuelle Rotation.
    rotation_deg: Option<[f32; 3]>,
    params: Option<AnalysisParams>,
    cosmetic: Option<Cosmetic>,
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
    params: Option<SupportParams>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EditArgs {
    /// Operationen in Reihenfolge; schlägt eine fehl, bleibt der alte Stand erhalten.
    ops: Vec<EditOp>,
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
    /// "mslicer" (Standard): aktuelle Auswahl in der mslicer-GUI (Drucker + Harzprofil) – dieselben
    /// Werte, die der Nutzer sieht. Alternativ eingebauter Name (elegoo-saturn-4-ultra-16k) oder Pfad.
    profile: Option<String>,
    /// Ausgabedatei, Endung muss zum Profilformat passen (.goo).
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
        let st = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let mut g = st.lock().map_err(|_| anyhow::anyhow!("Sitzung blockiert (Panic in vorherigem Aufruf)"))?;
            let State { s, live } = &mut *g;
            match f(s) {
                Ok(v) => {
                    let p = push(s, &v);
                    live.status_line(&format!("{name}: {}", p.status));
                    if p.scene {
                        if let Some((title, objs)) = s.live_scene() {
                            live.scene(&title, &objs);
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
                    live.status_line(&format!("{name}: Fehler – {e}"));
                    Err(e)
                }
            }
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(err)
    }
}

#[tool_router]
impl Server {
    #[tool(description = "STL laden (setzt Sitzung zurück). Liefert Maße, Volumen, Wasserdichtheit, Warnungen.")]
    async fn load_mesh(&self, Parameters(a): Parameters<LoadMeshArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with("load_mesh", move |s| s.load_mesh(&a.path, a.scale, a.cosmetic), |_, i| {
                let s = i.size_mm;
                Push::scene(format!("{} Dreiecke, {:.1} × {:.1} × {:.1} mm{}", i.triangles, s[0], s[1], s[2],
                    if i.warnings.is_empty() { String::new() } else { format!(" – {} Warnung(en)", i.warnings.len()) }))
            })
            .await,
        )
    }

    #[tool(description = "Druckbarkeitsanalyse für eine Rotation: Inseln, Überhangfläche, Saugnäpfe, Harzfallen, \
geschlossene Hohlräume, Querschnitt/Abzugsfläche je Schicht, Narben auf Sichtflächen. Setzt die aktuelle Rotation.")]
    async fn analyze(&self, Parameters(a): Parameters<AnalyzeArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with("analyze", move |s| s.analyze(a.rotation_deg, a.params, a.cosmetic), |_, a| {
                let r = a.rotation_deg;
                Push::scene(format!(
                    "[{:.0}, {:.0}, {:.0}]° → Inseln {}, Überhang {:.0} mm², Saugnäpfe {}, Harzfallen {}, Hohlräume {}, max. Abzug {:.0} mm²",
                    r[0], r[1], r[2], a.islands.count, a.overhang.area_mm2, a.suction_cups.len(), a.resin_traps.len(),
                    a.closed_cavities.len(), a.cross_section.max_peel_area_mm2
                ))
            })
            .await,
        )
    }

    #[tool(description = "Orientierungsvorschläge mit Score (kleiner = besser), Einzeltermen, Kennzahlen und Begründung. \
Ändert die aktuelle Rotation nicht – gewählte Rotation danach an analyze übergeben.")]
    async fn suggest_orientations(&self, Parameters(a): Parameters<SuggestArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with("suggest_orientations", move |s| s.suggest(a.n.unwrap_or(5), a.constraints), |_, v| {
                let top: Vec<String> = v
                    .iter()
                    .take(3)
                    .map(|o| format!("#{} [{:.0}, {:.0}, {:.0}]° Score {:.2}", o.rank, o.rotation_deg[0], o.rotation_deg[1], o.rotation_deg[2], o.score))
                    .collect();
                Push::status(format!("{} Vorschläge – {}", v.len(), top.join(" · "))).with_cards()
            })
            .await,
        )
    }

    #[tool(description = "Deterministische Punktstützen + Raft für die aktuelle (oder angegebene) Rotation erzeugen \
und per Raster verifizieren. Report listet Stützen (IDs, Kontakt im Analyse-Rahmen) und ungestützte Inseln.")]
    async fn generate_supports(&self, Parameters(a): Parameters<GenerateArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with("generate_supports", move |s| s.generate_supports(a.rotation_deg, a.params), |_, r| {
                Push::scene(format!(
                    "{} Stützen ({} auf Modell), offene Inseln {}, längste {:.0} mm",
                    r.count, r.on_model, r.unsupported_islands.len(), r.max_support_length_mm
                ))
            })
            .await,
        )
    }

    #[tool(description = "Stützen gezielt ändern: add {x,y,z?}, remove {id}, remove_in_radius {x,y,z?,radius_mm}, \
move {id,x,y,z?}, set_size {ids,tip_diameter_mm?,shaft_diameter_mm?}, support_islands. Koordinaten im Analyse-Rahmen. \
Danach automatische Verifikation.")]
    async fn edit_supports(&self, Parameters(a): Parameters<EditArgs>) -> Result<CallToolResult, McpError> {
        let n_ops = a.ops.len();
        json(
            self.with("edit_supports", move |s| s.edit_supports(&a.ops), move |_, r| {
                Push::scene(format!("{n_ops} Änderung(en) → {} Stützen, offene Inseln {}", r.count, r.unsupported_islands.len()))
            })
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
        let imgs = match self
            .with("render", move |s| s.render(&views, &overlay, size), |_, imgs| {
                let names: Vec<String> = imgs.iter().map(|(v, _)| format!("{v:?}").to_lowercase()).collect();
                Push::status(format!("Ansichten geprüft: {}", names.join(", ")))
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
        Ok(CallToolResult::success(content))
    }

    #[tool(description = "Modell (+ Stützen/Raft, falls vorhanden) mit mslicer zu .goo slicen, Datei zurücklesen und prüfen. \
Verweigert, solange ungestützte Inseln existieren.")]
    async fn slice(&self, Parameters(a): Parameters<SliceArgs>) -> Result<CallToolResult, McpError> {
        json(
            self.with("slice", move |s| s.slice(a.profile.as_deref().unwrap_or("mslicer"), &a.out, a.offset_mm), |_, r| Push {
                status: format!("{} Schichten, {:.0} min, {:.1} ml → {}", r.layers, r.print_time_min, r.resin_ml, r.output),
                scene: false,
                sliced: Some(r.output.clone().into()),
                cards: false,
            })
            .await,
        )
    }

    #[tool(description = "Live-Ansicht in der mslicer-GUI steuern: action \"open\" (Standard; startet mslicer mit --live, \
falls nötig), \"close\" oder \"status\". Danach erscheint jeder Schritt (Modell, Rotation, Stützen, Inseln, Slice-Ergebnis) \
live im mslicer-Fenster, inkl. Protokoll unten rechts.")]
    async fn live_view(&self, Parameters(a): Parameters<LiveArgs>) -> Result<CallToolResult, McpError> {
        let action = a.action.unwrap_or_else(|| "open".into());
        let st = self.state.clone();
        let r = tokio::task::spawn_blocking(move || -> anyhow::Result<live::LiveStatus> {
            let mut g = st.lock().map_err(|_| anyhow::anyhow!("Sitzung blockiert"))?;
            let State { s, live } = &mut *g;
            match action.as_str() {
                "open" => {
                    live.open()?;
                    live.status_line("Live-Ansicht geöffnet");
                    if let Some((title, objs)) = s.live_scene() {
                        live.scene(&title, &objs);
                    }
                    live.card("model", cards::model(s));
                    live.card("orient", cards::orient(s));
                    live.card("supports", cards::supports(s));
                }
                "close" => {
                    live.status_line("Live-Ansicht beendet");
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
        json(r)
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "mslicer-ai",
    version = "0.1.0",
    instructions = "Resin-Slicer-Werkzeuge (mslicer-ai). Ablauf: load_mesh -> suggest_orientations -> analyze(rotation) -> generate_supports -> render (Overlays pruefen) -> edit_supports -> slice. Koordinaten in mm im Analyse-Rahmen: rotiertes Modell, XY zentriert, tiefster Punkt z=0. Rotation = Euler-Grad [x,y,z], R = Rz*Ry*Rx (wie mslicer). Schwellen und Abbruchkriterien: CLAUDE.md im Repo."
)]
impl ServerHandler for Server {}

fn satellite_version() -> Option<String> {
    let out = std::process::Command::new("defaults")
        .args(["read", "/Applications/ELEGOO SatelLite.app/Contents/Info.plist", "CFBundleShortVersionString"])
        .output()
        .ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!v.is_empty()).then_some(v)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--import-elegoo-resins") {
        let printer = args.get(i + 1).cloned().unwrap_or_else(|| "ELEGOO Saturn 4 Ultra 16K".into());
        let dir = profile::mslicer_config_dir().ok_or_else(|| anyhow::anyhow!("mslicer-Konfigurationsordner unbekannt"))?;
        let report = profile::elegoo::import(
            std::path::Path::new(profile::elegoo::DEFAULT_SATELLITE),
            &printer,
            &dir.join("resins"),
            satellite_version().as_deref(),
        )?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if std::env::args().any(|a| a == "--version") {
        println!("mslicer-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    eprintln!("mslicer-mcp {} – MCP über stdio", env!("CARGO_PKG_VERSION"));
    let service = Server::new().serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
