# Lokales Setup (macOS)

## 1. Toolchain
```bash
xcode-select --install
```
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy,rustfmt
```
```bash
source "$HOME/.cargo/env"
```

> **Gatekeeper:** Die Release-Downloads von mslicer auf GitHub sind nicht signiert/notarisiert und werden von macOS blockiert.
> Lokal mit `cargo` gebaute Binaries tragen kein Quarantäne-Attribut und starten ohne Rückfrage – deshalb selbst bauen.
> Nur falls ein kopiertes Binary doch blockiert wird: `xattr -d com.apple.quarantine <datei>`.

## 2. Bauen & testen
```bash
cd ~/code/mslicer/mslicer-ai
```
```bash
cargo test --workspace
```
```bash
cargo build -r -p mslicer-mcp
```
Das Binary liegt danach unter `target/release/orsa-mcp` (Paket heißt weiter `mslicer-mcp`). Der erste Build lädt mslicer (git, fester Commit) und braucht ~1–2 min.

Testmodelle als STL erzeugen (optional, z. B. zum Ausprobieren in Claude Code):
```bash
cargo run -r -p testmodels -- testdata
```

Original-mslicer (GUI/CLI) separat, falls gewünscht:
```bash
cd ~/code/mslicer/upstream && cargo build -r -p mslicer -p slicer -p goo_format
```

## 3. ORSA (GUI mit Live-Ansicht, Fork von mslicer) bauen
Fork (privat): `<privates-Remote>/mslicer.git`, Branch `mslicer-ai-live`. Auf einem neuen Rechner:
```bash
git clone -b mslicer-ai-live <privates-Remote>/mslicer.git ~/code/mslicer/upstream
```
Bauen als macOS-App (`target/release/ORSA.app`, Bundle-ID `de.heptacom.orsa`, Binary im Bundle `orsa`, Oberfläche auf Deutsch):
```bash
cd ~/code/mslicer/upstream && git checkout mslicer-ai-live && ./scripts/bundle_macos_ai.sh
```
Sprache umstellen: Arbeitsbereich › Oberfläche › Sprache (Deutsch/English).
Upstream-Updates übernehmen: `git fetch origin && git rebase origin/main` auf `mslicer-ai-live`, danach `git push --force-with-lease fork mslicer-ai-live`.
Der MCP-Server findet die GUI automatisch unter `../upstream/target/release/ORSA.app` (sonst
`mslicer-ai.app` bzw. das nackte Binary `mslicer`; abweichend `ORSA_GUI` setzen) und startet sie mit `--live`.
Manuell: `~/code/mslicer/upstream/target/release/ORSA.app/Contents/MacOS/orsa --live`.

Konfiguration und Harzprofile liegen in `~/Library/Application Support/ORSA/` (gemeinsam für App und MCP-Server).
Beim ersten Start kopiert ORSA den Inhalt von `~/Library/Application Support/mslicer/` dorthin (nur, wenn `ORSA/`
noch fehlt). Der MCP-Server nutzt `ORSA/`, solange es den nicht gibt den alten `mslicer/`-Ordner
(abweichend: `ORSA_CONFIG_DIR`).

Der eingebaute Chat startet Claude Code im Ordner dieses Repos (CLAUDE.md, `prompts/chat.md`): Einstellung
`assistant_cwd`, sonst `ORSA_MCP_DIR`, sonst ein Ordner `orsa-mcp/`, `orsa-ai/` oder `mslicer-ai/` neben der App.
Den Server nimmt er aus `~/.claude.json` (Eintrag `orsa`, ersatzweise `mslicer-ai`), sonst `target/release/orsa-mcp`.

## 4. MCP-Server in Claude Code registrieren
Für alle Projekte (User-Scope), Live-Ansicht automatisch an:
```bash
claude mcp add --scope user orsa -e ORSA_LIVE=1 -- "$HOME/code/mslicer/mslicer-ai/target/release/orsa-mcp"
```
Claude Desktop (Chat): in `~/Library/Application Support/Claude/claude_desktop_config.json` unter `mcpServers`
denselben Befehl unter dem Namen `orsa` mit `"env": {"ORSA_LIVE": "1"}` eintragen, danach Claude Desktop neu starten.

| Variable | Wirkung |
|---|---|
| `ORSA_LIVE=1` | Live-Ansicht beim ersten Schritt öffnen (GUI wird bei Bedarf gestartet) |
| `ORSA_LIVE_PORT` | Port (Standard 47830) |
| `ORSA_GUI` | Pfad zur ORSA-GUI |
| `ORSA_CONFIG_DIR` | Konfigurationsordner (Harzprofile) |

Die früheren Namen `MSLICER_LIVE`, `MSLICER_LIVE_PORT`, `MSLICER_GUI`, `MSLICER_CONFIG_DIR` gelten weiter.
Ohne `ORSA_LIVE` lässt sich die Ansicht per Tool `live_view` öffnen.
Prüfen:
```bash
claude mcp list
```
In Claude Code danach `/mcp` → `orsa` sollte „connected“ mit 8 Tools zeigen.

Nach jedem `cargo build -r` ist die neue Version aktiv, sobald Claude Code den Server neu startet (`/mcp` → reconnect oder neue Sitzung).

## Harzprofile von Elegoo importieren
Liest die Herstellerwerte aus deiner lokal installierten **ELEGOO SatelLite** und legt sie als Harzprofile
in `~/Library/Application Support/ORSA/resins/` an (keine Elegoo-Daten im Repo):
```bash
~/code/mslicer/mslicer-ai/target/release/orsa-mcp --import-elegoo-resins
```
Optional mit anderem Drucker, z. B. `--import-elegoo-resins "ELEGOO Saturn 4 Ultra"`. Danach in ORSA
unter Slicen › Harz „Neu laden“. Die Profile gelten als *nicht kalibriert*; Hubwerte siehe Herkunft im Profil.

## 5. Erster Lauf
In Claude Code, im Verzeichnis `mslicer-ai` (damit `CLAUDE.md` greift):

> Lade testdata/island_hook.stl, schlag 3 Orientierungen vor, nimm die beste, generiere Stützen, zeig mir iso + front und slice nach out/hook.goo.

## 6. Fehlersuche
- Server startet nicht: Binary direkt aufrufen – `target/release/orsa-mcp --version`.
- stdout ist das MCP-Protokoll; Logs gehen nach stderr.
- Belichtungswerte im Profil sind **Platzhalter** → vor dem ersten echten Druck kalibrieren (`profiles/elegoo-saturn-4-ultra-16k.toml`, Sektion `[exposure]`).
