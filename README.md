# VJ Studio

Live-Videomixer für Windows: Clips, Ebenen, Effekte und Übergänge in der Vorschau bauen und mit **Take** live schalten.
Eine einzelne EXE, keine Installation. Video, Effekte, Audioanalyse, MIDI und Ableton Link laufen nativ in Rust auf der Grafikkarte.

## Starten

`VJ-Studio.exe` doppelklicken. Fertig.

- Die EXE ist nicht signiert. Zeigt Windows „Der Computer wurde durch Windows geschützt“: **Weitere Informationen → Trotzdem ausführen**.
- Das Fenster braucht WebView2 (bei Windows 10/11 dabei). Fehlt es, öffnet sich die Oberfläche im Standardbrowser.
- Projekt, Uploads und Einstellungen liegen in `%APPDATA%\VJ Studio`. Importierte Dateien bleiben an ihrem Ort.

## Ausgabe auf Beamer oder zweitem Bildschirm

**Ausgabe** öffnen und den Bildschirm antippen: Das Live-Bild füllt ihn im Vollbild, ohne Rahmen und Mauszeiger. Mehrere Bildschirme gleichzeitig sind möglich. Nochmal antippen oder dort `Esc` drücken schließt die Ausgabe.

## iPad, Handy und weitere PCs

1. **Geräte → Im Netzwerk freigeben** einschalten (Windows-Firewall: „Private Netzwerke“ zulassen).
2. QR-Code scannen oder Adresse eintippen. Alle Geräte steuern dasselbe Projekt gleichzeitig.
3. Weiterer Ausgang: die Adresse aus **Ausgabe → Weiterer PC** dort im Browser öffnen und ins Bild tippen.

Die Freigabe ist anfangs aus und bleibt so, wie du sie zuletzt eingestellt hast. Ohne den Zugangscode kommt niemand hinein; wer ihn hat, kann alles steuern. Die Verbindung ist nicht verschlüsselt, also nur im eigenen Netzwerk nutzen. Der Browser-Ausgang zeigt 720p als Einzelbilder und hängt vom WLAN ab; für die beste Qualität den Bildschirm direkt anschließen.

## Bedienung

| | |
|---|---|
| Clip antippen | startet ihn in der Vorschau |
| `1`–`9` | startet eine ganze Spalte |
| Leertaste | pausiert den ausgewählten Clip |
| Take / T-Bar | schaltet die Vorschau live, automatisch oder von Hand |
| Clip ziehen | verschiebt oder tauscht ihn; auf Touch kurz halten |
| In der Vorschau ziehen | Position; Ecken und Mausrad oder zwei Finger: Größe |

Weitere Tasten und MIDI-Regler lassen sich unter **Einstellungen** frei belegen. Crossfader und Strobe wirken sofort live.

> Strobe kann bei lichtempfindlichen Menschen Anfälle auslösen. Vorher ankündigen.

## Formate

Alles, was Windows Media Foundation abspielt (MP4/H.264, MOV, WMV, HEVC mit Windows-Erweiterung), dazu Bilder, GIF und WebP. Für weitere Formate `ffmpeg.exe` neben die EXE legen. Ton aus Videos wird nicht ausgegeben.

## Entwickeln

```bash
cargo run --release
```

```bash
cargo test
```

```bash
node tests/e2e.mjs target/release/vj-studio e2e-ergebnis
```

Linux dient nur zum Entwickeln: Dort öffnet man die ausgegebene Adresse im Browser, Videos laufen über `ffmpeg`.

| Datei | Aufgabe |
|---|---|
| `src/state.rs` | Projekt und Mixer-Logik |
| `src/engine.rs` | Echtzeit-Schleife |
| `src/gpu.rs`, `src/shader.wgsl` | Bildmischung |
| `src/media.rs`, `src/mf.rs` | Videos, Bilder, Kameras |
| `src/audio.rs`, `src/midi.rs`, `src/link.rs` | Beat, MIDI, Ableton Link |
| `src/server.rs` | Webserver, Zugangscode, Streams |
| `src/main.rs` | Fenster und Vollbildausgaben |
| `ui/` | Oberfläche (in die EXE eingebettet) |

GitHub Actions baut und testet jede Änderung auf Windows; die EXE liegt dort als Artefakt `VJ-Studio-Windows`.
