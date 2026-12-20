//! Live-Ansicht: schiebt nach jedem Schritt Szene + Statuszeile an die ORSA-GUI
//! (App ORSA, Start mit `--live`). Protokoll siehe ORSA `system/live.rs`.
//!
//! Umgebungsvariablen:
//! (jeweils `ORSA_…` oder das frühere `MSLICER_…`; `ORSA_…` hat Vorrang)
//! - `ORSA_LIVE=1`        Live-Ansicht automatisch beim ersten Schritt öffnen (GUI ggf. starten)
//! - `ORSA_LIVE_PORT`     Port (Standard 47830)
//! - `ORSA_GUI`           Pfad zur ORSA-GUI (Standard: ../upstream/target/release/ORSA.app neben
//!   diesem Repo, sonst das frühere mslicer-ai.app bzw. das nackte Binary)
//! - `ORSA_LIVE_CLIENT`   Kennung gegenüber ORSA (Standard „orsa-mcp (PID n)“)
//!
//! Nach jedem (Neu-)Verbinden geht `{"cmd":"hello","client":…,"pid":…}` an die GUI. Sie lässt nur
//! eine Sitzung schreiben; ist eine andere verbunden, antwortet sie
//! `err ORSA ist mit einer anderen Sitzung verbunden: <Besitzer>`. Dann pausiert die
//! Live-Ansicht dieser Sitzung (keine Wiederholungen), bis `live_view open` erneut versucht wird
//! oder `BLOCKED_RETRY` verstrichen ist.
//!
//! Fehler der Live-Ansicht brechen nie ein Tool ab – sie landen in `last_error`.
//!
//! Anfragen ([`LiveLink::request`]: `list_models`, `export_model`, `supports`, `list_resins`,
//! `select_resin`, `save_resin`, `visible_faces`, `pick_visible_faces`, `set_holes`, `tank_cleaning`,
//! `insert_tank_grip`, Rückfragen per `tip`) gehen auch ohne eingeschaltete Live-Ansicht an eine laufende GUI; die
//! Antwort `ok <json>` liefert die Nutzlast. Sie starten die GUI nicht.

use anyhow::{Context, Result, anyhow, bail};
use meshkit::Mesh;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub const DEFAULT_PORT: u16 = 47830;

/// Erkennungsmerkmal der Ablehnung durch ORSA (eine andere Sitzung schreibt).
const BUSY_MARKER: &str = "anderen Sitzung";
/// Wie lange eine abgelehnte Sitzung keine Befehle mehr schickt.
const BLOCKED_RETRY: Duration = Duration::from_secs(60);

pub struct SceneObject {
    pub name: String,
    pub mesh: Mesh,
    pub color: [f32; 3],
    /// `"model"` | `"supports"` | `"marker"` (optional, für die Anzeige in der GUI; Marker sind
    /// Hinweise, keine Druckobjekte)
    pub role: Option<&'static str>,
    /// Modell-ID in ORSA (aus `export_model`): ORSA dreht dann das Original statt eine
    /// Kopie anzuzeigen
    pub replaces: Option<u32>,
    /// Markierungspunkte (Rolle `marker`, Druck-Rahmen); ORSA zeigt sie als Punkte
    pub points: Option<Vec<[f32; 3]>>,
}

/// Szene für die Live-Ansicht: Objekte plus optionale Angaben aus der Session
/// (Drehung bereits in die Meshes eingerechnet, nur zur Anzeige).
#[derive(Default)]
pub struct LiveScene {
    pub objects: Vec<SceneObject>,
    pub rotation_deg: Option<[f32; 3]>,
    pub supports: Option<usize>,
    /// Nur Vorschau einer vorgeschlagenen Lage: ORSA lässt das Original unverändert, bis der
    /// Nutzer „Übernehmen“ klickt (bzw. `apply_preview`)
    pub preview: bool,
    /// Stützen als Daten (Konzept Stützen v2, A2): ORSA übernimmt sie als `SupportSet` am
    /// Original (`replaces`) statt des Stützen-Netzes; ältere GUIs ignorieren das Feld und zeigen
    /// weiter das Netz mit Rolle `supports`.
    pub support_set: Option<supportgen::SupportSet>,
}

pub struct LiveLink {
    enabled: bool,
    port: u16,
    gui: Option<PathBuf>,
    conn: Option<(TcpStream, BufReader<TcpStream>)>,
    dir: PathBuf,
    seq: u64,
    last_files: Vec<PathBuf>,
    child: Option<Child>,
    last_error: Option<String>,
    platform: Option<([u32; 2], [f32; 3])>,
    /// Kennung für `hello`
    client: String,
    /// Von ORSA abgelehnt (andere Sitzung verbunden): Meldung und Zeitpunkt
    blocked: Option<(String, Instant)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LiveStatus {
    pub enabled: bool,
    pub connected: bool,
    pub port: u16,
    pub gui: Option<String>,
    pub gui_started_by_server: bool,
    pub last_error: Option<String>,
}

impl LiveLink {
    pub fn new(enabled: bool, port: u16, gui: Option<PathBuf>) -> Self {
        // je Instanz eigenes Verzeichnis (Drop räumt es ab; Tests laufen parallel)
        static INSTANCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("orsa-live-{}-{n}", std::process::id()));
        Self {
            enabled,
            port,
            gui,
            conn: None,
            dir,
            seq: 0,
            last_files: Vec::new(),
            child: None,
            last_error: None,
            platform: None,
            client: client_id(),
            blocked: None,
        }
    }

    pub fn from_env() -> Self {
        let enabled = env_var("LIVE").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let port = env_var("LIVE_PORT").and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
        let gui = env_var("GUI").map(PathBuf::from).or_else(default_gui).filter(|p| p.exists());
        Self::new(enabled, port, gui)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_platform(&mut self, resolution_px: [u32; 2], size_mm: [f32; 3]) {
        self.platform = Some((resolution_px, size_mm));
    }

    pub fn status(&self) -> LiveStatus {
        LiveStatus {
            enabled: self.enabled,
            connected: self.conn.is_some(),
            port: self.port,
            gui: self.gui.as_ref().map(|p| p.display().to_string()),
            gui_started_by_server: self.child.is_some(),
            last_error: self.last_error.clone(),
        }
    }

    /// Aktivieren und verbinden (startet die GUI, falls nötig und möglich).
    pub fn open(&mut self) -> Result<()> {
        self.enabled = true;
        if self.blocked.take().is_some() {
            self.conn = None; // ausdrücklicher Versuch: neu verbinden und per hello erneut fragen
        }
        let r = self.ensure();
        if let Err(e) = &r {
            self.last_error = Some(format!("{e:#}"));
        }
        r
    }

    pub fn close(&mut self) {
        self.enabled = false;
        self.conn = None;
    }

    fn try_connect(&mut self) -> bool {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        match TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
            Ok(s) => {
                let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = s.set_nodelay(true);
                match s.try_clone() {
                    Ok(r) => {
                        self.conn = Some((s, BufReader::new(r)));
                        true
                    }
                    Err(_) => false,
                }
            }
            Err(_) => false,
        }
    }

    /// Verbinden und `hello` schicken. Ältere GUIs ohne `hello` antworten mit einem Fehler –
    /// der wird ignoriert; nur die Ablehnung (andere Sitzung) zählt.
    fn connect_hello(&mut self) -> Result<bool> {
        if !self.try_connect() {
            return Ok(false);
        }
        let hello = json!({"cmd": "hello", "client": self.client, "pid": std::process::id()});
        match self.exchange(&hello) {
            Ok(()) => Ok(true),
            Err(e) if is_busy(&e) => Err(e),
            Err(e) if e.downcast_ref::<Rejected>().is_some() => Ok(true), // alte GUI
            Err(e) => {
                self.conn = None;
                Err(e)
            }
        }
    }

    fn ensure(&mut self) -> Result<()> {
        if !self.enabled {
            bail!("Live-Ansicht ist aus");
        }
        if let Some((msg, since)) = &self.blocked {
            if since.elapsed() < BLOCKED_RETRY {
                bail!("{msg}");
            }
        }
        if self.conn.is_some() || self.connect_hello()? {
            return Ok(());
        }
        let gui = self.gui.clone().ok_or_else(|| {
            anyhow!("ORSA-GUI läuft nicht mit --live auf Port {} und kein Pfad bekannt (ORSA_GUI setzen)", self.port)
        })?;
        let running = self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !running {
            let child = Command::new(&gui)
                .arg("--live")
                .env("MSLICER_LIVE_PORT", self.port.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("ORSA starten: {}", gui.display()))?;
            self.child = Some(child);
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if self.connect_hello()? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        bail!("ORSA gestartet, aber Port {} antwortet nicht", self.port)
    }

    fn send(&mut self, cmd: Value) -> Result<()> {
        self.ensure()?;
        let res = self.exchange(&cmd);
        match &res {
            Ok(()) => self.blocked = None,
            // abgelehnt: Verbindung behalten (status geht weiter durch), aber pausieren
            Err(e) if is_busy(e) => {}
            Err(_) => self.conn = None, // nächster Aufruf verbindet neu
        }
        res
    }

    /// Anfrage an die laufende GUI (auch bei ausgeschalteter Live-Ansicht, ohne sie zu starten):
    /// Nutzlast von `ok <json>`, `Null` bei bloßem `ok`. Lesen darf auch eine Sitzung, die
    /// gerade nicht schreiben darf.
    pub fn request(&mut self, cmd: Value) -> Result<Value> {
        if self.conn.is_none() {
            match self.connect_hello() {
                Ok(true) => {}
                Ok(false) => bail!(
                    "ORSA ist nicht erreichbar (Live-Kanal 127.0.0.1:{} antwortet nicht) – läuft ORSA mit eingeschaltetem Assistenten?",
                    self.port
                ),
                Err(e) if is_busy(&e) && self.conn.is_some() => {}
                Err(e) => return Err(e),
            }
        }
        let r = self.exchange_value(&cmd);
        if let Err(e) = &r
            && e.downcast_ref::<Rejected>().is_none()
        {
            self.conn = None; // Verbindungsfehler: nächster Aufruf verbindet neu
        }
        r.map(|v| v.unwrap_or(Value::Null))
    }

    /// Einen Befehl schicken und die Antwort lesen. Eine Ablehnung durch eine andere Sitzung
    /// setzt `blocked`.
    fn exchange(&mut self, cmd: &Value) -> Result<()> {
        self.exchange_value(cmd).map(|_| ())
    }

    /// Wie [`Self::exchange`], liefert die Nutzlast von `ok <json>`.
    fn exchange_value(&mut self, cmd: &Value) -> Result<Option<Value>> {
        let (w, r) = self.conn.as_mut().context("nicht verbunden")?;
        writeln!(w, "{cmd}")?;
        w.flush()?;
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            self.conn = None;
            bail!("Verbindung geschlossen");
        }
        let line = line.trim();
        if line == "ok" {
            return Ok(None);
        }
        if let Some(payload) = line.strip_prefix("ok ") {
            let v = serde_json::from_str(payload).with_context(|| format!("Antwort von ORSA unlesbar: {payload}"))?;
            return Ok(Some(v));
        }
        let text = line.strip_prefix("err ").unwrap_or(line);
        if text.contains(BUSY_MARKER) {
            let msg = format!(
                "{text}. Live-Ansicht dieser Sitzung pausiert – in ORSA übernehmen oder die andere \
Sitzung beenden, dann live_view open."
            );
            self.blocked = Some((msg.clone(), Instant::now()));
            return Err(Rejected { msg, busy: true }.into());
        }
        Err(Rejected { msg: format!("ORSA: {text}"), busy: false }.into())
    }

    /// Fehlertolerant: protokolliert nur (gleiche Meldung nicht wiederholt).
    fn soft(&mut self, r: Result<()>) {
        match r {
            Ok(()) => self.last_error = None,
            Err(e) => {
                let msg = format!("{e:#}");
                if self.last_error.as_deref() != Some(msg.as_str()) {
                    eprintln!("live: {msg}");
                }
                self.last_error = Some(msg);
            }
        }
    }

    pub fn status_line(&mut self, text: &str) {
        if !self.enabled {
            return;
        }
        let r = self.send(json!({"cmd": "status", "text": text}));
        self.soft(r);
    }

    pub fn scene(&mut self, title: &str, scene: &LiveScene) {
        if !self.enabled {
            return;
        }
        let r = self.scene_inner(title, scene);
        self.soft(r);
    }

    fn scene_inner(&mut self, title: &str, scene: &LiveScene) -> Result<()> {
        let objects = &scene.objects;
        std::fs::create_dir_all(&self.dir)?;
        self.seq += 1;
        let mut files = Vec::new();
        let mut models = Vec::new();
        for (i, o) in objects.iter().enumerate().filter(|(_, o)| !o.mesh.faces.is_empty()) {
            let p = self.dir.join(format!("scene-{:04}-{i}.stl", self.seq));
            meshkit::stl::write_binary(&p, &o.mesh)?;
            let mut m = json!({"name": o.name, "path": p, "color": o.color});
            if let Some(role) = o.role {
                m["role"] = json!(role);
            }
            if let Some(id) = o.replaces {
                m["replaces"] = json!(id);
            }
            if let Some(points) = &o.points {
                m["points"] = json!(points);
            }
            models.push(m);
            files.push(p);
        }
        let mut cmd = json!({"cmd": "scene", "title": title, "models": models});
        if let Some(r) = scene.rotation_deg {
            cmd["rotation_deg"] = json!(r);
        }
        if let Some(n) = scene.supports {
            cmd["supports"] = json!(n);
        }
        if scene.preview {
            cmd["preview"] = json!(true);
        }
        if let Some(set) = &scene.support_set {
            cmd["support_set"] = json!({"geometry": supportgen::GEOMETRY_VERSION, "set": set});
        }
        if let Some((res, size)) = self.platform {
            cmd["platform"] = json!({"resolution_px": res, "size_mm": size});
        }
        let r = self.send(cmd);
        // alte Szene-Dateien erst nach Bestätigung löschen (GUI hat sie dann geladen)
        if r.is_ok() {
            for f in std::mem::replace(&mut self.last_files, files) {
                let _ = std::fs::remove_file(f);
            }
        }
        r
    }

    /// Ergebnis-Karte für einen Reiter (`None` leert sie). Ältere GUIs ohne `card` antworten mit
    /// einem Fehler – der landet nur in `last_error`.
    pub fn card(&mut self, tab: &str, card: Option<Value>) {
        if !self.enabled {
            return;
        }
        let mut cmd = card.unwrap_or_else(|| json!({"tab": tab, "title": "", "blocks": []}));
        cmd["cmd"] = json!("card");
        let r = self.send(cmd);
        self.soft(r);
    }

    pub fn sliced(&mut self, path: &Path) {
        if !self.enabled {
            return;
        }
        let r = self.send(json!({"cmd": "sliced", "path": path}));
        self.soft(r);
    }
}

impl Drop for LiveLink {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Hat ORSA selbst mit `err …` geantwortet (nicht: nicht erreichbar, andere Sitzung)?
pub fn rejected_by_gui(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Rejected>().is_some_and(|r| !r.busy)
}

/// Fehlerantwort der GUI (`err …`), im Gegensatz zu Verbindungsfehlern. `busy`: abgelehnt, weil
/// eine andere Sitzung mit ORSA verbunden ist.
#[derive(Debug)]
struct Rejected {
    msg: String,
    busy: bool,
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Rejected {}

fn is_busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Rejected>().is_some_and(|r| r.busy)
}

/// Kennung gegenüber ORSA: `ORSA_LIVE_CLIENT` bzw. `MSLICER_LIVE_CLIENT` oder „orsa-mcp (PID n)“.
fn client_id() -> String {
    env_var("LIVE_CLIENT")
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| format!("orsa-mcp (PID {})", std::process::id()))
}

/// Umgebungsvariable `ORSA_<name>`, sonst die frühere `MSLICER_<name>` (leer = nicht gesetzt).
fn env_var(name: &str) -> Option<String> {
    ["ORSA_", "MSLICER_"]
        .iter()
        .find_map(|prefix| std::env::var(format!("{prefix}{name}")).ok().filter(|v| !v.trim().is_empty()))
}

/// `<repo>/target/release/orsa-mcp` → `<repo>/../upstream/target/release/…`;
/// bevorzugt das App-Bundle `ORSA.app` (`scripts/bundle_macos_ai.sh`), dann das frühere
/// `mslicer-ai.app`, sonst das nackte Binary.
#[cfg(not(windows))]
fn default_gui() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let repo = exe.parent()?.parent()?.parent()?;
    let rel = repo.parent()?.join("upstream/target/release");
    let candidates = ["ORSA.app/Contents/MacOS/orsa", "mslicer-ai.app/Contents/MacOS/mslicer"];
    let bundle = candidates.iter().map(|c| rel.join(c)).find(|p| p.exists());
    Some(bundle.unwrap_or_else(|| rel.join("mslicer")))
}

/// Windows: `orsa.exe` bzw. das Cargo-Binary `mslicer.exe` neben `orsa-mcp.exe` (Installation),
/// sonst im Entwickler-Layout `<repo>/../upstream/target/release` (wie oben). Nur vorhandene Pfade.
#[cfg(windows)]
fn default_gui() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent().map(Path::to_path_buf);
    let dev = exe.ancestors().nth(4).map(|p| p.join("upstream").join("target").join("release"));
    beside
        .into_iter()
        .chain(dev)
        .flat_map(|dir| ["orsa.exe", "mslicer.exe"].map(|n| dir.join(n)))
        .find(|p| p.is_file())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// Fake-GUI: nimmt Befehle an, antwortet `ok`, prüft dass STL-Dateien existieren.
    fn fake_gui() -> (u16, mpsc::Receiver<Value>) {
        fake_gui_with(|v| {
            let ok = v["models"].as_array().is_none_or(|ms| {
                ms.iter().all(|m| Path::new(m["path"].as_str().unwrap()).exists())
            });
            if ok { "ok".into() } else { "err missing file".into() }
        })
    }

    pub(crate) fn fake_gui_with(reply: impl Fn(&Value) -> String + Send + 'static) -> (u16, mpsc::Receiver<Value>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut w = s.try_clone().unwrap();
                for line in BufReader::new(s).lines() {
                    let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
                    writeln!(w, "{}", reply(&v)).unwrap();
                    tx.send(v).unwrap();
                }
            }
        });
        (port, rx)
    }

    #[test]
    fn pushes_scene_and_status() {
        let (port, rx) = fake_gui();
        let mut l = LiveLink::new(true, port, None);
        l.set_platform([15120, 6230], [211.68, 118.37, 220.0]);
        l.status_line("Hallo");
        let cube = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::repeat(5.0));
        let scene = LiveScene {
            objects: vec![
                SceneObject { name: "Modell".into(), mesh: cube.clone(), color: [0.7, 0.7, 0.7], role: Some("model"), replaces: Some(7), points: None },
                SceneObject { name: "Inseln".into(), mesh: cube, color: [0.9, 0.1, 0.1], role: Some("marker"), replaces: None, points: Some(vec![[1.0, 2.0, 3.0]]) },
            ],
            rotation_deg: Some([138.0, -33.0, -76.0]),
            supports: Some(44),
            preview: true,
            support_set: Some(supportgen::SupportSet::new([0.0; 3], Default::default())),
        };
        l.scene("Test", &scene);
        assert!(l.status().last_error.is_none(), "{:?}", l.status());
        let h = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(h["cmd"], "hello");
        assert_eq!(h["pid"], std::process::id());
        assert!(h["client"].as_str().is_some_and(|c| !c.is_empty()));
        let a = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(a["cmd"], "status");
        let b = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(b["cmd"], "scene");
        assert_eq!(b["platform"]["resolution_px"], json!([15120, 6230]));
        assert_eq!(b["models"].as_array().unwrap().len(), 2);
        assert_eq!(b["models"][0]["role"], "model");
        assert_eq!(b["models"][0]["replaces"], 7);
        assert_eq!(b["models"][1]["role"], "marker");
        assert_eq!(b["models"][1]["points"], json!([[1.0, 2.0, 3.0]]));
        assert_eq!(b["preview"], true);
        assert_eq!(b["rotation_deg"], json!([138.0, -33.0, -76.0]));
        assert_eq!(b["supports"], 44);
        assert_eq!(b["support_set"]["geometry"], supportgen::GEOMETRY_VERSION);
        assert_eq!(b["support_set"]["set"]["version"], supportgen::SUPPORT_SET_VERSION);
    }

    #[test]
    fn hello_after_reconnect_and_old_gui_tolerated() {
        // alte GUI ohne hello: Fehler auf hello wird ignoriert; Verbindungsabbruch → neues hello
        let (port, rx) = fake_gui_with(|v| {
            if v["cmd"] == "hello" { "err invalid command: unknown variant `hello`".into() } else { "ok".into() }
        });
        let mut l = LiveLink::new(true, port, None);
        l.status_line("a");
        assert!(l.status().last_error.is_none(), "{:?}", l.status());
        l.conn = None; // Verbindung verloren
        l.status_line("b");
        let cmds: Vec<String> = rx.try_iter().map(|v| v["cmd"].as_str().unwrap().to_owned()).collect();
        assert_eq!(cmds, ["hello", "status", "hello", "status"]);
    }

    #[test]
    fn other_session_blocks_without_retry() {
        let (port, rx) = fake_gui_with(|v| {
            if v["cmd"] == "status" {
                "ok".into()
            } else {
                "err ORSA ist mit einer anderen Sitzung verbunden: orsa-chat".into()
            }
        });
        let mut l = LiveLink::new(true, port, None);
        let err = l.open().unwrap_err().to_string();
        assert!(err.contains("anderen Sitzung verbunden: orsa-chat"), "{err}");
        assert_eq!(l.status().last_error.as_deref(), Some(err.as_str()));
        // weitere Schritte schicken nichts mehr, Meldung bleibt dieselbe
        l.status_line("x");
        l.card("model", None);
        assert_eq!(l.status().last_error.as_deref(), Some(err.as_str()));
        let cmds: Vec<String> = rx.try_iter().map(|v| v["cmd"].as_str().unwrap().to_owned()).collect();
        assert_eq!(cmds, ["hello"]);
        // ausdrückliches open fragt erneut (einmal)
        assert!(l.open().is_err());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn request_reads_payload_without_live_view() {
        let (port, rx) = fake_gui_with(|v| match v["cmd"].as_str().unwrap() {
            "list_models" => r#"ok {"models":[{"name":"Hook","triangles":12}]}"#.into(),
            "export_model" => "err Mehrere Modelle geöffnet, keins ausgewählt: „A“, „B“".into(),
            _ => "ok".into(),
        });
        // Live-Ansicht aus: Anfragen gehen trotzdem an die laufende GUI
        let mut l = LiveLink::new(false, port, None);
        let v = l.request(json!({"cmd": "list_models"})).unwrap();
        assert_eq!(v["models"][0]["name"], "Hook");
        let err = l.request(json!({"cmd": "export_model"})).unwrap_err().to_string();
        assert!(err.contains("„A“"), "{err}");
        assert_eq!(l.request(json!({"cmd": "tip", "tab": "slice"})).unwrap(), Value::Null);
        let cmds: Vec<String> = (0..4)
            .map(|_| rx.recv_timeout(Duration::from_secs(2)).unwrap()["cmd"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(cmds, ["hello", "list_models", "export_model", "tip"]);
        // keine GUI: verständlicher Fehler, kein Start
        let mut l = LiveLink::new(false, 1, None);
        assert!(l.request(json!({"cmd": "list_models"})).unwrap_err().to_string().contains("nicht erreichbar"));
    }

    #[test]
    fn disabled_or_unreachable_is_harmless() {
        let mut l = LiveLink::new(false, 1, None);
        l.status_line("x");
        assert!(l.status().last_error.is_none());
        let mut l = LiveLink::new(true, 1, None); // Port 1: niemand lauscht, keine GUI bekannt
        l.status_line("x");
        assert!(l.status().last_error.unwrap().contains("ORSA_GUI"));
    }
}
