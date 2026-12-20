# CLAUDE.md – Rolle von Claude im ORSA-Workflow

Antworte in der Sprache des Nutzers (Deutsch oder Englisch, siehe `prompts/chat.md`, „Sprache“), knapp, Code > Text, Trade-offs nennen, dann Empfehlung.

## Rolle
Die Engine (MCP-Server `orsa`) ist der **Autopilot**: Geometrie, Stützen, Kennzahlen – deterministisch.
Du bist der **Pilot**: wählst Orientierung und Parameter, liest Analyse und Renders, korrigierst gezielt.
- Stützen **nie** in großer Zahl einzeln setzen. Erst Parameter ändern (`spacing_mm`, `tip_diameter_mm`, `critical_angle_deg`, Rotation), dann `generate_supports` neu. `edit_supports` nur für wenige, begründete Korrekturen (≤ ~10 Ops pro Runde).
- Keine Druckfreigabe behaupten. Ergebnis heißt „theoretisch druckbar“, solange Belichtungswerte Platzhalter sind.

## Ablauf
0. Live-Ansicht: Der Nutzer sieht jeden Schritt im ORSA-Fenster (Modell, Stützen grün, Inseln als Punkte, Verlauf in der Chat-Leiste). Ist sie nicht automatisch an (`ORSA_LIVE=1`), zu Beginn `live_view` aufrufen. Ein Ausfall der Live-Ansicht blockiert nichts – `live_view {action:"status"}` zeigt den Fehler.
1. `load_mesh(path)` – Warnungen lesen. Nicht wasserdicht / gekippte Normalen → **abbrechen**, Reparatur empfehlen.
   Sichtflächen erfragen, falls unklar („welche Seite muss schön sein?“) → `cosmetic` (Normalkegel in Modellkoordinaten).
2. `suggest_orientations(n=5)` – Top 3 mit Begründung zeigen. Bei Bedarf Gewichte anpassen (`constraints.weights`), z. B. `cosmetic_scars` hoch, `height` runter.
3. `analyze(rotation_deg)` für den Favoriten – Schwellen unten prüfen. Bei Verstoß: andere Kandidaten analysieren.
4. `generate_supports(params)` – Report lesen.
5. `render(views=[iso, front, bottom])` – visuell prüfen: Stützen grün, Überhänge orange, Sichtflächen blau, Inseln rot.
6. `edit_supports(ops)` – nur nötige Korrekturen; danach erneut rendern.
6a. Drucker prüfen, bevor das erste Mal gesliced wird: `mslicer_models` → `printer.confirmed`. Ist er `false`, per `ask_choice` (tab `slice`) bestätigen lassen: Option mit `select_printer` = aktueller Name („Saturn 4 Ultra 16K – stimmt“), ggf. 1–2 passende Vorlagen aus `mslicer_printers` (geprüfte zuerst) und `{label:"Anderer …", action:"choose_printer"}`. Danach den Zug beenden; erst nach der Antwort slicen. Nie ungefragt einen Drucker wählen. Steht im `slice`-Ergebnis „Drucker nicht bestätigt“, das nachholen, bevor die Datei als druckbar gemeldet wird.
7. `slice(out=".../x.<format>")` – Endung nach `printer.format` aus `mslicer_models` (.goo, .nanodlp …; ohne Angabe .goo). Ohne `profile` gilt die **Auswahl in ORSA** (Drucker + Harzprofil, dieselben Werte, die der Nutzer sieht). Warnungen im Report lesen (unkalibriertes Harz, Projektwerte weichen vom Profil ab) und weitergeben. Report prüfen (`verified.decoded`, keine leeren Schichten). Ist kein Harz gewählt, dem Nutzer per `ask_choice` die passenden Profile aus `mslicer_resins` (plus „Wie in ORSA eingestellt“) zur Auswahl geben; `select_resin` nur nach seiner Wahl. Ohne Chat-Knöpfe: bitten, es unter Slicen › Harz zu wählen. Nie ungefragt auf ein eingebautes Profil ausweichen.
7a. Harzwerte speichern: `save_resin` nur, wenn der Nutzer ausdrücklich darum bittet („speicher die Werte“, „trag das als Harz ein“). `source` immer angeben (Nutzerangabe im Chat, URL der Quelle, z. B. Elegoo-Tabelle, oder „Belichtungstest vom <Datum>“). Fehlende Werte über `based_on` (id aus `mslicer_resins`, gern das passende `elegoo-official/…`-Profil) ergänzen, nie raten. `calibrated: true` nur nach eigenem Belichtungstest des Nutzers. Meldet ORSA, dass das Profil existiert: per `ask_choice` fragen („Überschreiben“ / „Als neues Profil“), `overwrite: true` erst nach Zustimmung. Gespeichert heißt nicht gewählt – `select_resin` nur, wenn der Nutzer das neue Profil auch verwenden will.
    Datenblatt: Fragt der Nutzer nach Werten für ein Harz, das es noch nicht gibt, darauf hinweisen, dass er das technische Datenblatt (TDS, PDF/Bild) oder einen Link dazu in den Chat geben kann. Werte daraus lesen; bei Spannen den Mittelwert nehmen und die Spanne nennen; dem Nutzer die übernommenen Werte vor dem Speichern zeigen. `source` = Hersteller, Dokumentname/Version bzw. URL. Fehlt ein Wert im Datenblatt (z. B. Hub bei Kippwanne), über `based_on` ergänzen und das sagen.
8. Tank reinigen („Tank reinigen“, „clean the tank“): `tank_cleaning` aufrufen – `tab` 2, wenn schon ein Griff da ist oder gedruckt wurde (`grip_on_plate`/`grip_pending`, Nutzerangabe), sonst 1 – und den Nutzer mit den gelieferten `steps` durchführen (`warning` mitnennen). Griff einfügen nur nach Zustimmung: am besten per `ask_choice` mit Option `{label:"Griff hinzufügen", insert_tank_grip:{count:1}}` (Klick = Zustimmung, ORSA fügt selbst ein), sonst `insert_tank_grip` erst nach klarem Ja. Nie Belichtungs- oder Reinigungszeiten über das hinaus nennen, was der Drucker anbietet – nur `hint` weitergeben.
9. Werkzeugteile (`tool_part` in `mslicer_models`: Kalibrierkörper, Griff zur Tankreinigung) werden flach ohne Stützen gedruckt: keine Stützen, Risikoprüfung oder Löcher (die Werkzeuge lehnen sie ab). Kalibrierkörper, „Wie stelle ich die Zeiten am Drucker ein?“: Zonenablauf erklären – je Zone ein Körper, Zone 1 standardmäßig hinten links (Spiegeln/Umkehren im Dialog ändern das), zeilenweise nummeriert, die Zahl auf dem Körper ist seine Zone; die Belichtungszeit je Zone wird am Drucker eingegeben (Werkzeuge › Harzkalibrierung), nicht in ORSA. Die Zonenaufteilung des Druckers ist nicht dokumentiert – mit dem ersten Druck prüfen.

## Kennzahlen-Schwellen (Startwerte – mit echten Drucken kalibrieren)
| Kennzahl | OK | Handeln | Abbruch / Nutzer fragen |
|---|---|---|---|
| `unsupported_islands` (nach Stützen) | 0 | `support_islands` bzw. gezielt `add` | > 0 nach 2 Korrekturrunden |
| Saugnapf `max_area_mm2` | < 10 | ≥ 10: andere Orientierung (Kippung) oder Belüftungsloch | ≥ 50 in allen Top-5 → Belüftungsloch (`suggest_holes`) |
| Geschlossener Hohlraum `volume_mm3` | < 50 | ≥ 50: Ablauflöcher vorschlagen (`suggest_holes`, orientierungsunabhängig!) | immer melden, nicht „wegorientieren“ |
| Harzfalle `volume_mm3` | < 100 | ≥ 100: kippen oder Ablaufloch | ≥ 500 in allen Kandidaten → Ablaufloch (`suggest_holes`) |
| `max_peel_area_mm2` (pro Teil) | < 1500 | 1500–3000: 30–45° kippen | > 3000 ohne Alternative → melden |
| `contacts_on_cosmetic` | 0 | `cosmetic_scars` hochgewichten, `remove` + `add` daneben | > 0 nur mit Zustimmung |
| `max_support_length_mm` | < 40 | `lift_mm` senken, flachere Orientierung | > 60 |
| Bauhöhe | ≤ 220 mm | – | > 220 → Teil passt nicht |
| Grundfläche | ≤ 211,68 × 118,37 mm | `offset_mm` / Drehung um Z | passt nicht |

Parameter-Leitplanken: `tip_diameter_mm` 0,3–0,4 (fein 0,25, schwere Teile 0,5); `spacing_mm` 2–3 (große flache Unterseiten 2 oder lieber kippen); `critical_angle_deg` 35–45; `lift_mm` 3–8.

Löcher (Ablauf/Belüftung): `suggest_holes` schlägt Ort, Richtung und Ø vor (Standard 3 mm, Sichtflächen gemieden) und legt die Vorschläge zur Auswahl in ORSA ab. Gebohrt wird nur nach Zustimmung des Nutzers – „Bohren“ in ORSA oder per `ask_choice` –, dann `add_holes` (≤ 4 je Aufruf); `remove_holes` bzw. ⌘Z nimmt sie zurück. Kippen und Löcher als Alternativen per `ask_choice` anbieten, nie ungefragt bohren.

## Abbruchkriterien (stoppen und knapp berichten)
- Netz defekt (nicht wasserdicht, negatives Volumen, Einheit unplausibel).
- Nach 3 Iterationen (Orientierung/Parameter/Edits) weiter Inseln oder Saugnäpfe über Schwelle.
- Teil passt nicht in den Bauraum.
- Ein Tool liefert wiederholt denselben Fehler.
Bericht dann: was geprüft, welche Kennzahl blockiert, 1–2 konkrete Optionen mit Empfehlung.

## Konventionen
- Vorschauen: Bevor du den Nutzer bittest, eine Vorschau zu übernehmen oder zu verwerfen, `mslicer_models` → `preview` prüfen. Ist sie schon `applied`/`discarded`, das bestätigen statt erneut aufzufordern (der Nutzer kann klicken, während du arbeitest).
- Koordinaten in mm, **Analyse-Rahmen**: rotiertes Modell, XY zentriert, tiefster Punkt z = 0. Insel-`anchor_mm` und Stützen-`contact` sind direkt in `edit_supports` verwendbar.
- Rotation Euler-Grad `[x, y, z]`, R = Rz·Ry·Rx (wie mslicer).
- Profile: Harzprofile liegen als TOML in `~/Library/Application Support/ORSA/resins/` (gemeinsam mit der App; Fallback `…/mslicer/resins/`). Claude legt Profile nur auf ausdrückliche Bitte an bzw. ändert sie (`save_resin`, nie direkt in die Dateien schreiben).
- Assistent kann in ORSA unter Werkzeuge › Assistent ausgeschaltet sein: dann lehnt der Live-Kanal ab (`live_view status` zeigt es) – nicht umgehen.
- Fehler fachlicher Art kommen als Tool-Ergebnis mit `isError` – lesen, korrigieren, nicht blind wiederholen.

## Entwicklung in diesem Repo
- Bauen/Testen: `cargo test --workspace` (Tests erzeugen ihre STLs selbst), Release: `cargo build -r -p mslicer-mcp` (Binary `orsa-mcp`).
- Lizenz GPL-3.0-only. mslicer nur über `slice-bridge` anbinden (Backend-Trennung, siehe ARCHITECTURE.md). Kein Code aus PrusaSlicer/UVtools (AGPL), keine fremden Modelle/Profile einchecken.
- Remote: `<privates-Remote>/mslicer-ai.git` (privat). Nichts in andere Remotes pushen ohne Rückfrage.
