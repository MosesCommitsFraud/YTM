# Releases und automatische Updates

*English summary at the end.*

Installierte YTM-Kopien aktualisieren sich selbst über GitHub Releases. Beim Start und danach alle sechs Stunden fragt die App still die Datei `latest.json` des neuesten veröffentlichten Releases ab. Gibt es eine neuere Version, erscheint unten in der Seitenleiste ein Hinweis, und **Einstellungen → Version** zeigt Version und Änderungen mit **Herunterladen und installieren**. Die App lädt das Update (mit Fortschritt), prüft seine Signatur und installiert es beim Neustart. Dort gibt es auch **Nach Updates suchen**.

Dahinter steckt der Updater von [cargo-packager](https://github.com/crabnebula-dev/cargo-packager), eine Portierung des Tauri-Updaters (wie in DevBench). Jedes Update ist mit einem privaten Schlüssel signiert; die App enthält den passenden öffentlichen Schlüssel ([`resources/update-key.pub`](../resources/update-key.pub)) und lehnt alles ab, was nicht damit signiert ist.

## Einmalig einrichten

1. **Signaturschlüssel** (schon erledigt, liegt unter `~/.ytm/ytm-update.key`, der öffentliche Teil in `resources/update-key.pub`). Neu erzeugen nur, wenn er verloren ist:

   ```sh
   cargo install cargo-packager --version 0.11.8 --locked
   cargo packager signer generate --ci --path ~/.ytm/ytm-update.key
   ```

   Den privaten Schlüssel **nie** committen und sicher aufbewahren (z. B. im Passwort-Manager). Geht er verloren, können installierte Kopien keine Updates mehr annehmen und müssen einmal von Hand neu installiert werden. Nach einem neuen Schlüssel den Inhalt von `ytm-update.key.pub` nach `resources/update-key.pub` kopieren.

2. **Secret im GitHub-Repository** (schon erledigt): Name `YTM_UPDATE_KEY`, Wert: der Inhalt von `~/.ytm/ytm-update.key`.

   ```sh
   gh secret set YTM_UPDATE_KEY -R MosesCommitsFraud/YTM < ~/.ytm/ytm-update.key
   ```

## Eine neue Version veröffentlichen

1. Optional die Release-Notizen schreiben: `.github/release-notes/v2.1.0.md`. Ohne diese Datei nimmt der Workflow die Commits seit dem letzten Release als Änderungsliste.
2. GitHub → *Actions* → **Release** → **Run workflow**, Version ohne `v` eintragen (z. B. `2.1.0`).
3. Der Workflow ([`.github/workflows/release.yml`](../.github/workflows/release.yml)) setzt die Version in `Cargo.toml` und `Cargo.lock`, committet sie auf `main`, legt den Tag `v2.1.0` und einen **Entwurf** (Draft) an und baut für Windows, macOS (Apple Silicon und Intel) und Linux. Jede Plattform hängt ihre Installer und signierten Update-Dateien an; zum Schluss kommt `latest.json` mit allen Plattformen dazu, die gebaut haben. Das dauert etwa 20–30 Minuten.
4. Unter *Releases* den Entwurf prüfen und **Publish release** klicken. Erst dann sehen installierte Apps das Update: `releases/latest/download/…` zeigt nur auf veröffentlichte Releases.

Alternativ: Version von Hand setzen (`python .github/scripts/set_version.py 2.1.0`), committen und einen Tag `v2.1.0` pushen.

Versionen mit Bindestrich (z. B. `2.1.0-beta.1`) werden als Pre-Release markiert. Installierte Apps bekommen sie nicht, solange ein normales Release das neueste ist.

## Was Nutzer bekommen

| System | Erstinstallation | Update |
|--------|------------------|--------|
| Windows | `YTM_x.y.z_x64-setup.exe` (NSIS, pro Benutzer, ohne Admin) oder `ytm-windows-x64.zip` | in der App: der neue Installer läuft mit Fortschrittsbalken und startet YTM neu |
| macOS | `.dmg` (Apple Silicon oder Intel) | in der App: das `.app`-Paket wird ausgetauscht |
| Linux | `.AppImage` | in der App: das AppImage wird ersetzt |

macOS und Linux sind ungetestet und gelten als experimentell.

### Code-Signierung des Betriebssystems

Die Update-Signatur oben ist etwas anderes als die Code-Signierung durch Microsoft bzw. Apple. Ohne Zertifikat:

- **Windows** zeigt beim ersten Installieren eine SmartScreen-Warnung („Unbekannter Herausgeber“) → *Weitere Informationen* → *Trotzdem ausführen*.
- **macOS** blockiert die App zunächst → im Finder Rechtsklick → *Öffnen*, oder *Systemeinstellungen* → *Datenschutz & Sicherheit* → *Trotzdem öffnen*.

---

## English summary

Installed copies update themselves from GitHub Releases through cargo-packager's updater (a port of Tauri's). The app checks `releases/latest/download/latest.json` at start and every six hours; Settings → Version shows the notes, downloads the update with progress, verifies it against `resources/update-key.pub` and installs it on restart.

**One-time setup:** the private signing key lives in `~/.ytm/ytm-update.key` (never commit it; losing it means installed copies cannot update). Its content is the repository secret `YTM_UPDATE_KEY`.

**Each release:** optionally write `.github/release-notes/vX.Y.Z.md`, then Actions → Release → Run workflow with a version. The workflow bumps the version on main, tags it, opens a draft release and builds Windows (NSIS + zip), macOS (arm64 + x64, dmg + update bundle) and Linux (AppImage), then attaches `latest.json`. Publish the draft to roll it out. macOS and Linux are untested and experimental.
