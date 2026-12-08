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
Das Binary liegt danach unter `target/release/mslicer-mcp`. Der erste Build lädt mslicer (git, fester Commit) und braucht ~1–2 min.

Testmodelle als STL erzeugen (optional, z. B. zum Ausprobieren in Claude Code):
```bash
cargo run -r -p testmodels -- testdata
```

Original-mslicer (GUI/CLI) separat, falls gewünscht:
```bash
cd ~/code/mslicer/upstream && cargo build -r -p mslicer -p slicer -p goo_format
```

## 3. mslicer-GUI mit Live-Ansicht (Fork) bauen
Fork (privat): `<privates-Remote>/mslicer.git`, Branch `mslicer-ai-live`. Auf einem neuen Rechner:
```bash
git clone -b mslicer-ai-live <privates-Remote>/mslicer.git ~/code/mslicer/upstream
```
Bauen als macOS-App (`target/release/mslicer-ai.app`, eigene Bundle-ID `de.heptacom.mslicer-ai`, Oberfläche auf Deutsch):
```bash
cd ~/code/mslicer/upstream && git checkout mslicer-ai-live && ./scripts/bundle_macos_ai.sh
```
Sprache umstellen: Arbeitsbereich › Oberfläche › Sprache (Deutsch/English).
Upstream-Updates übernehmen: `git fetch origin && git rebase origin/main` auf `mslicer-ai-live`, danach `git push --force-with-lease fork mslicer-ai-live`.
Der MCP-Server findet die GUI automatisch unter `../upstream/target/release/mslicer` (sonst `MSLICER_GUI` setzen)
und startet sie mit `--live`. Manuell: `~/code/mslicer/upstream/target/release/mslicer --live`.

## 4. MCP-Server in Claude Code registrieren
Für alle Projekte (User-Scope), Live-Ansicht automatisch an:
```bash
claude mcp add --scope user mslicer-ai -e MSLICER_LIVE=1 -- "$HOME/code/mslicer/mslicer-ai/target/release/mslicer-mcp"
```
Claude Desktop (Chat): in `~/Library/Application Support/Claude/claude_desktop_config.json` unter `mcpServers`
denselben Befehl mit `"env": {"MSLICER_LIVE": "1"}` eintragen, danach Claude Desktop neu starten.

| Variable | Wirkung |
|---|---|
| `MSLICER_LIVE=1` | Live-Ansicht beim ersten Schritt öffnen (GUI wird bei Bedarf gestartet) |
| `MSLICER_LIVE_PORT` | Port (Standard 47830) |
| `MSLICER_GUI` | Pfad zur mslicer-GUI |

Ohne `MSLICER_LIVE` lässt sich die Ansicht per Tool `live_view` öffnen.
Prüfen:
```bash
claude mcp list
```
In Claude Code danach `/mcp` → `mslicer-ai` sollte „connected“ mit 8 Tools zeigen.

Nach jedem `cargo build -r` ist die neue Version aktiv, sobald Claude Code den Server neu startet (`/mcp` → reconnect oder neue Sitzung).

## Harzprofile von Elegoo importieren
Liest die Herstellerwerte aus deiner lokal installierten **ELEGOO SatelLite** und legt sie als Harzprofile
in `~/Library/Application Support/mslicer/resins/` an (keine Elegoo-Daten im Repo):
```bash
~/code/mslicer/mslicer-ai/target/release/mslicer-mcp --import-elegoo-resins
```
Optional mit anderem Drucker, z. B. `--import-elegoo-resins "ELEGOO Saturn 4 Ultra"`. Danach in mslicer
unter Slicen › Harz „Neu laden“. Die Profile gelten als *nicht kalibriert*; Hubwerte siehe Herkunft im Profil.

## 5. Erster Lauf
In Claude Code, im Verzeichnis `mslicer-ai` (damit `CLAUDE.md` greift):

> Lade testdata/island_hook.stl, schlag 3 Orientierungen vor, nimm die beste, generiere Stützen, zeig mir iso + front und slice nach out/hook.goo.

## 6. Fehlersuche
- Server startet nicht: Binary direkt aufrufen – `target/release/mslicer-mcp --version`.
- stdout ist das MCP-Protokoll; Logs gehen nach stderr.
- Belichtungswerte im Profil sind **Platzhalter** → vor dem ersten echten Druck kalibrieren (`profiles/elegoo-saturn-4-ultra-16k.toml`, Sektion `[exposure]`).
