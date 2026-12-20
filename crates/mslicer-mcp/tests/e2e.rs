//! End-to-End über das echte MCP-Protokoll (stdio, JSON-RPC, zeilengetrennt) –
//! genau so, wie Claude Code den Server startet.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    fn start() -> Self {
        Self::start_with(Command::new(env!("CARGO_BIN_EXE_orsa-mcp")))
    }

    /// Mit eigenem ORSA-Konfigurationsordner (Auswahl `mslicer-ai/current.toml`), ohne Live-Kanal.
    fn start_with_config(dir: &std::path::Path) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orsa-mcp"));
        cmd.env("ORSA_CONFIG_DIR", dir).env_remove("MSLICER_CONFIG_DIR");
        for v in ["ORSA_LIVE", "MSLICER_LIVE"] {
            cmd.env_remove(v);
        }
        Self::start_with(cmd)
    }

    fn start_with(mut cmd: Command) -> Self {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("Server starten");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut c = Self { child, stdin, stdout, id: 0 };
        let init = c.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}}),
        );
        assert_eq!(init["serverInfo"]["name"], "orsa");
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        c
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "Server hat stdout geschlossen");
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("kein JSON auf stdout: {e}: {line}"));
            if v.get("id") == Some(&json!(id)) {
                if let Some(e) = v.get("error") {
                    panic!("{method}: {e}");
                }
                return v["result"].clone();
            }
        }
    }

    /// Tool aufrufen; liefert (is_error, content[]).
    fn call(&mut self, name: &str, args: Value) -> (bool, Vec<Value>) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        (r["isError"].as_bool().unwrap_or(false), r["content"].as_array().cloned().unwrap_or_default())
    }

    fn call_json(&mut self, name: &str, args: Value) -> Value {
        let (err, c) = self.call(name, args.clone());
        assert!(!err, "{name}({args}) → Fehler: {c:?}");
        serde_json::from_str(c[0]["text"].as_str().unwrap()).unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Testmodelle einmal je Testlauf schreiben: parallele Tests lesen sonst Dateien, die ein anderer
/// Test gerade neu schreibt.
fn testdata() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("mslicer_mcp_e2e");
        std::fs::create_dir_all(&dir).unwrap();
        for (n, m) in testmodels::all() {
            meshkit::stl::write_binary(dir.join(format!("{n}.stl")), &m).unwrap();
        }
        dir
    })
    .clone()
}

#[test]
fn tools_listed() {
    let mut c = Client::start();
    let r = c.request("tools/list", json!({}));
    let mut names: Vec<&str> = r["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add_holes",
            "analyze",
            "apply_orientation",
            "ask_choice",
            "edit_supports",
            "generate_supports",
            "insert_tank_grip",
            "live_view",
            "load_from_mslicer",
            "load_mesh",
            "mslicer_models",
            "mslicer_printers",
            "mslicer_resins",
            "mslicer_visible_faces",
            "pick_visible_faces",
            "remove_holes",
            "render",
            "save_resin",
            "select_resin",
            "slice",
            "suggest_holes",
            "suggest_orientations",
            "support_risks",
            "tank_cleaning"
        ]
    );
}

#[test]
fn load_analyze_suggest() {
    let dir = testdata();
    let mut c = Client::start();

    let info = c.call_json("load_mesh", json!({"path": dir.join("hollow_sphere.stl")}));
    assert_eq!(info["topology"]["watertight"], true);

    let a = c.call_json("analyze", json!({"rotation_deg": [0, 0, 0], "params": {"voxel_mm": 0.3}}));
    assert_eq!(a["closed_cavities"].as_array().unwrap().len(), 1, "{a:#}");
    assert!(!a["warnings"].as_array().unwrap().is_empty());

    c.call_json("load_mesh", json!({"path": dir.join("island_hook.stl")}));
    let a = c.call_json("analyze", json!({"params": {"on_plate": true, "voxel_mm": 0.25}}));
    assert_eq!(a["islands"]["count"], 1);

    c.call_json("load_mesh", json!({"path": dir.join("cup.stl")}));
    let s = c.call_json("suggest_orientations", json!({"n": 3}));
    let s = s.as_array().unwrap();
    assert_eq!(s.len(), 3);
    assert!(s[0]["score"].as_f64().unwrap() <= s[1]["score"].as_f64().unwrap());
    assert!(s[0]["metrics"]["suction_mm2"].as_f64().unwrap() < 50.0, "{:#}", s[0]);

    // Fehlerfälle kommen als Tool-Fehler zurück, nicht als Absturz
    let (err, _) = c.call("load_mesh", json!({"path": "/gibt/es/nicht.stl"}));
    assert!(err);
}

#[test]
fn supports_edit_render_slice() {
    let dir = testdata();
    let mut c = Client::start();
    c.call_json("load_mesh", json!({"path": dir.join("overhang.stl")}));
    c.call_json("analyze", json!({"rotation_deg": [0, 0, 0]}));
    let r = c.call_json("generate_supports", json!({"params": {"spacing_mm": 3.0}}));
    assert!(r["unsupported_islands"].as_array().unwrap().is_empty(), "{r:#}");
    let n = r["count"].as_u64().unwrap();
    let id = r["supports"][0]["id"].as_u64().unwrap();

    let r = c.call_json("edit_supports", json!({"ops": [{"op": "remove", "id": id}, {"op": "add", "x": 0.0, "y": 0.0}]}));
    assert_eq!(r["count"].as_u64().unwrap(), n);

    let k = c.call_json("support_risks", json!({"top": 3}));
    assert!(k["tag"].as_str().unwrap().ends_with(" · unkalibriert"), "{k:#}");
    assert!(k["zones"].as_array().unwrap().len() <= 3);
    assert!(k["min_hold_pct"].as_f64().unwrap() > 0.0);

    let (err, content) = c.call("render", json!({"views": ["iso", "bottom"], "size": 256}));
    assert!(!err);
    let imgs: Vec<&Value> = content.iter().filter(|c| c["type"] == "image").collect();
    assert_eq!(imgs.len(), 2);
    assert_eq!(imgs[0]["mimeType"], "image/png");

    let out = dir.join("overhang.goo");
    let rep = c.call_json("slice", json!({"profile": "elegoo-saturn-4-ultra-16k", "out": out}));
    assert_eq!(rep["verified"]["decoded"], true);
    assert_eq!(rep["verified"]["resolution"], json!([15120, 6230]));
    assert!(rep["verified"]["first_empty_layer"].is_null(), "{rep:#}");
    assert!(out.exists());

    let (err, _) = c.call("slice", json!({"profile": "elegoo-saturn-4-ultra-16k", "out": dir.join("x.ctb")}));
    assert!(err, "falsche Endung");
}

/// ORSA-Konfiguration mit Platzhalter-Harz und `current.toml` (kleines Panel: schnell).
fn orsa_config(name: &str, extra: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("mslicer_mcp_e2e_cfg_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("resins")).unwrap();
    std::fs::create_dir_all(dir.join("mslicer-ai")).unwrap();
    std::fs::write(dir.join("resins/test.toml"), include_str!("../../../profiles/resin-placeholder.toml")).unwrap();
    std::fs::write(
        dir.join("mslicer-ai/current.toml"),
        format!(
            "printer_name = \"Testdrucker\"\nresolution_px = [1620, 2560]\nbuild_volume_mm = [82.62, 130.56, 160.0]\nresin = \"test\"\n{extra}"
        ),
    )
    .unwrap();
    dir
}

fn text(c: &Value) -> &str {
    c["text"].as_str().unwrap_or_default()
}

/// Ausgabeformat aus der ORSA-Auswahl: ohne `output_format` (ältere ORSA) wie bisher .goo, ohne
/// Hinweis; live_view status zeigt den Drucker.
#[test]
fn slice_format_fallback_goo() {
    let dir = testdata();
    let cfg = orsa_config("fallback", "");
    let mut c = Client::start_with_config(&cfg);
    let st = c.call_json("live_view", json!({"action": "status"}));
    assert_eq!(st["printer"], json!({"name": "Testdrucker", "confirmed": null, "format": "goo"}));
    c.call_json("load_mesh", json!({"path": dir.join("overhang.stl")}));
    let (err, content) = c.call("slice", json!({"out": cfg.join("a.goo")}));
    assert!(!err, "{content:?}");
    assert_eq!(content.len(), 1, "kein Hinweis: {content:?}");
    let rep: Value = serde_json::from_str(text(&content[0])).unwrap();
    assert_eq!((rep["format"].as_str(), rep["verified"]["decoded"].as_bool()), (Some("goo"), Some(true)));
    assert!(rep.get("printer_confirmed").is_none(), "{rep:#}");
    let _ = std::fs::remove_dir_all(&cfg);
}

/// Drucker mit .nanodlp, nicht bestätigt: falsche Endung → klarer Fehler; passende Endung →
/// Datei im Druckerformat, Hinweis „Drucker nicht bestätigt“ vor dem Report (blockiert nicht).
#[test]
fn slice_printer_format_and_unconfirmed_hint() {
    let dir = testdata();
    let cfg = orsa_config("nanodlp", "printer_confirmed = false\noutput_format = \"nanodlp\"\n");
    let mut c = Client::start_with_config(&cfg);
    let st = c.call_json("live_view", json!({"action": "status"}));
    assert_eq!(st["printer"], json!({"name": "Testdrucker", "confirmed": false, "format": "nanodlp"}));
    c.call_json("load_mesh", json!({"path": dir.join("overhang.stl")}));
    let (err, content) = c.call("slice", json!({"out": cfg.join("a.goo")}));
    assert!(err && text(&content[0]).contains(".nanodlp"), "{content:?}");
    let out = cfg.join("a.nanodlp");
    let (err, content) = c.call("slice", json!({"out": out}));
    assert!(!err, "{content:?}");
    assert!(text(&content[0]).starts_with("Drucker nicht bestätigt"), "{content:?}");
    let rep: Value = serde_json::from_str(text(&content[1])).unwrap();
    assert_eq!(rep["format"], "nanodlp");
    assert_eq!(rep["printer"], "Testdrucker");
    assert_eq!(rep["printer_confirmed"], false);
    assert!(out.exists());
    let _ = std::fs::remove_dir_all(&cfg);
}

/// Bestätigter Drucker: kein Hinweis; nicht unterstütztes bzw. mehrdeutiges Format → Fehler
/// statt still .goo.
#[test]
fn slice_unsupported_format_errors() {
    let dir = testdata();
    for (fmt, want) in [("svg", ".svg"), ("ctb", "v4 oder v5")] {
        let cfg = orsa_config(fmt, &format!("printer_confirmed = true\noutput_format = \"{fmt}\"\n"));
        let mut c = Client::start_with_config(&cfg);
        c.call_json("load_mesh", json!({"path": dir.join("overhang.stl")}));
        for out in ["a.goo", &format!("a.{fmt}")] {
            let (err, content) = c.call("slice", json!({"out": cfg.join(out)}));
            assert!(err && text(&content[0]).contains(want), "{fmt}/{out}: {content:?}");
            assert!(!cfg.join(out).exists());
        }
        let _ = std::fs::remove_dir_all(&cfg);
    }
    let cfg = orsa_config("confirmed", "printer_confirmed = true\noutput_format = \"goo\"\n");
    let mut c = Client::start_with_config(&cfg);
    c.call_json("load_mesh", json!({"path": dir.join("overhang.stl")}));
    let (err, content) = c.call("slice", json!({"out": cfg.join("a.goo")}));
    assert!(!err && content.len() == 1, "{content:?}");
    let rep: Value = serde_json::from_str(text(&content[0])).unwrap();
    assert_eq!(rep["printer_confirmed"], true);
    let _ = std::fs::remove_dir_all(&cfg);
}

/// Oberflächensprache aus `current.toml` (`ui_language`): Statuszeilen, Szenentitel, Karten und
/// Rückfragen an ORSA englisch, ohne deutsche Wörter und Zahlen; ein Wechsel auf Deutsch gilt ab
/// dem nächsten Werkzeugaufruf (ohne Neustart).
#[test]
fn live_texts_follow_ui_language() {
    use std::io::BufRead;
    let dir = testdata();
    let cfg = orsa_config("lang", "ui_language = \"en\"\n");
    // Fake-ORSA: nimmt jeden Befehl an und merkt ihn sich
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut w = s.try_clone().unwrap();
            for line in BufReader::new(s).lines() {
                let Ok(line) = line else { break };
                let v: Value = serde_json::from_str(&line).unwrap();
                if writeln!(w, "ok").is_err() || tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orsa-mcp"));
    cmd.env("ORSA_CONFIG_DIR", &cfg).env_remove("MSLICER_CONFIG_DIR");
    cmd.env("ORSA_LIVE", "1").env("ORSA_LIVE_PORT", port.to_string()).env("ORSA_GUI", cfg.join("keine-gui"));
    for v in ["MSLICER_LIVE", "MSLICER_LIVE_PORT", "MSLICER_GUI"] {
        cmd.env_remove(v);
    }
    let mut c = Client::start_with(cmd);
    c.call_json("load_mesh", json!({"path": dir.join("cup.stl")}));
    c.call_json("suggest_orientations", json!({"n": 3}));
    c.call_json("analyze", json!({"rotation_deg": [180, -45, 180]}));
    c.call_json("generate_supports", json!({}));
    c.call_json("edit_supports", json!({"ops": [{"op": "add", "x": 0.0, "y": 0.0}]}));
    c.call_json("support_risks", json!({}));
    c.call_json("suggest_holes", json!({}));
    let (err, _) = c.call("render", json!({"views": ["iso"], "size": 128}));
    assert!(!err);
    let (err, _) = c.call("ask_choice", json!({"question": "Tilt or drill?", "options": ["Tilt", "Drill"], "allow_free_text": true}));
    assert!(!err);

    // gesehene Texte je Befehl
    let texts = |rx: &std::sync::mpsc::Receiver<Value>| -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Ok(v) = rx.recv_timeout(std::time::Duration::from_millis(500)) {
            let cmd = v["cmd"].as_str().unwrap_or_default().to_owned();
            match cmd.as_str() {
                "status" => out.push((cmd, v["text"].as_str().unwrap().to_owned())),
                "scene" => {
                    out.push((cmd.clone(), v["title"].as_str().unwrap().to_owned()));
                    for m in v["models"].as_array().into_iter().flatten() {
                        out.push((cmd.clone(), m["name"].as_str().unwrap_or_default().to_owned()));
                    }
                }
                "card" => out.push((cmd, json!([v["title"], v["blocks"]]).to_string())),
                "tip" => out.push((cmd, format!("{} {}", v["kind"], v["text"]))),
                _ => {}
            }
        }
        out
    };
    let en = texts(&rx);
    for kind in ["status", "scene", "card", "tip"] {
        assert!(en.iter().any(|(k, _)| k == kind), "kein {kind}: {en:#?}");
    }
    for (kind, t) in &en {
        let traces = meshkit::lang::german_traces(t);
        assert!(traces.is_empty(), "{kind}: {traces:?} in {t}");
    }
    let seen = |list: &[(String, String)], s: &str| list.iter().any(|(_, t)| t.contains(s));
    for s in ["\"Placement suggestions\"", "\"Hold\"", "\"Mesh\"", " · uncalibrated", "supports", "Question", "Or just reply in the chat."] {
        assert!(seen(&en, s), "{s} fehlt: {en:#?}");
    }

    // Wechsel auf Deutsch: gilt ab dem nächsten Aufruf
    let toml = cfg.join("mslicer-ai/current.toml");
    let text = std::fs::read_to_string(&toml).unwrap().replace("ui_language = \"en\"", "ui_language = \"de\"");
    std::fs::write(&toml, text).unwrap();
    c.call_json("support_risks", json!({}));
    c.call_json("edit_supports", json!({"ops": [{"op": "add", "x": 1.0, "y": 1.0}]}));
    let de = texts(&rx);
    assert!(de.iter().any(|(k, t)| k == "status" && t.contains(" · unkalibriert")), "{de:#?}");
    assert!(seen(&de, "\"Halt\"") && seen(&de, "\"Lagevorschläge\"") && seen(&de, "\"Netz\""), "{de:#?}");
    let _ = std::fs::remove_dir_all(&cfg);
}

/// save_resin gegen eine Fake-ORSA: anlegen mit Basis (fehlende Werte aus der Profildatei des
/// Basisprofils), Ablehnung ohne `overwrite` (mit Hinweis auf Rückfrage), Überschreiben mit
/// `overwrite:true`; Statuszeile in der Oberflächensprache. Ohne Basis und unplausible Werte:
/// Fehler, bevor etwas an ORSA geht.
#[test]
fn save_resin_create_refuse_overwrite() {
    use std::collections::HashSet;
    let cfg = orsa_config("save_resin", "");
    let official = cfg.join("resins/elegoo-official");
    std::fs::create_dir_all(&official).unwrap();
    std::fs::write(
        official.join("standard-grau.toml"),
        include_str!("../../../profiles/resin-placeholder.toml").replace("bottom_exposure_s = 30.0", "bottom_exposure_s = 35.0"),
    )
    .unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        let mut saved: HashSet<String> = HashSet::new();
        for s in l.incoming().flatten() {
            let mut w = s.try_clone().unwrap();
            for line in BufReader::new(s).lines() {
                let Ok(line) = line else { break };
                let v: Value = serde_json::from_str(&line).unwrap();
                let reply = match v["cmd"].as_str().unwrap_or_default() {
                    "list_resins" => format!(
                        "ok {}",
                        json!({"selected": "test", "modified": false, "resins": [
                            {"id": "elegoo-official/standard-grau", "name": "Elegoo Standard Grau", "source": "Elegoo",
                             "calibrated": false, "layer_height_mm": 0.05, "exposure_s": 2.5},
                            {"id": "test", "name": "Platzhalter (unkalibriert)", "calibrated": false}]})
                    ),
                    "save_resin" => {
                        let id = v["id"].as_str().map(str::to_owned).unwrap_or_else(|| {
                            v["resin"]["name"].as_str().unwrap().to_lowercase().replace(' ', "-")
                        });
                        let exists = saved.contains(&id);
                        if exists && v["overwrite"] != true {
                            format!("err Harzprofil „{id}“ existiert bereits")
                        } else {
                            saved.insert(id.clone());
                            format!("ok {}", json!({"ok": true, "id": id, "created": !exists, "path": format!("/cfg/resins/{id}.toml")}))
                        }
                    }
                    _ => "ok".into(),
                };
                if writeln!(w, "{reply}").is_err() || tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orsa-mcp"));
    cmd.env("ORSA_CONFIG_DIR", &cfg).env_remove("MSLICER_CONFIG_DIR");
    cmd.env("ORSA_LIVE_PORT", port.to_string()).env("ORSA_GUI", cfg.join("keine-gui"));
    for v in ["ORSA_LIVE", "MSLICER_LIVE", "MSLICER_LIVE_PORT", "MSLICER_GUI"] {
        cmd.env_remove(v);
    }
    let mut c = Client::start_with(cmd);
    let saves = |rx: &std::sync::mpsc::Receiver<Value>| -> Vec<Value> {
        std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_millis(300)).ok())
            .filter(|v| v["cmd"] == "save_resin")
            .collect()
    };

    // anlegen: Basis aus list_resins + Profildatei, eigene Belichtung
    let args = json!({"name": "Grau Eigen", "source": "Vom Nutzer im Chat angegeben",
                      "based_on": "elegoo-official/standard-grau", "exposure_s": 2.1});
    let (err, content) = c.call("save_resin", args.clone());
    assert!(!err, "{content:?}");
    let t = text(&content[0]);
    assert!(t.contains("angelegt") && t.contains("grau-eigen") && t.contains("nicht ausgewählt"), "{t}");
    let sent = saves(&rx);
    assert_eq!(sent.len(), 1);
    let r = &sent[0]["resin"];
    assert_eq!((r["exposure_s"].as_f64(), r["bottom_exposure_s"].as_f64()), (Some(2.1f32 as f64), Some(35.0)));
    assert_eq!((r["name"].as_str(), r["source"].as_str()), (Some("Grau Eigen"), Some("Vom Nutzer im Chat angegeben")));
    assert_eq!((r["calibrated"].as_bool(), sent[0]["overwrite"].as_bool()), (Some(false), Some(false)));
    assert!(sent[0].get("id").is_none());

    // nochmal ohne overwrite: ORSA lehnt ab, Hinweis auf Rückfrage
    let (err, content) = c.call("save_resin", args.clone());
    assert!(err, "{content:?}");
    let t = text(&content[0]);
    assert!(t.contains("existiert bereits") && t.contains("overwrite:true"), "{t}");

    // nach Zustimmung überschreiben – Oberfläche inzwischen englisch
    let toml = cfg.join("mslicer-ai/current.toml");
    std::fs::write(&toml, std::fs::read_to_string(&toml).unwrap() + "ui_language = \"en\"\n").unwrap();
    let mut over = args.clone();
    over["overwrite"] = json!(true);
    over["exposure_s"] = json!(2.3);
    let (err, content) = c.call("save_resin", over);
    assert!(!err, "{content:?}");
    let t = text(&content[0]);
    assert!(t.contains("overwritten") && t.contains("not selected"), "{t}");
    let sent = saves(&rx);
    assert_eq!(sent.len(), 2, "abgelehnter und überschreibender Versuch");
    assert_eq!(sent[1]["overwrite"], true);

    // ohne Basis unvollständig bzw. unplausibel: nichts geht an ORSA
    let (err, content) = c.call("save_resin", json!({"name": "X", "source": "Chat", "exposure_s": 2.0}));
    assert!(err && text(&content[0]).contains("density_g_ml"), "{content:?}");
    let (err, content) = c.call("save_resin", json!({"name": "X", "source": "Chat", "based_on": "test", "exposure_s": 90.0}));
    assert!(err && text(&content[0]).contains("exposure_s"), "{content:?}");
    assert!(saves(&rx).is_empty());
    let _ = std::fs::remove_dir_all(&cfg);
}
