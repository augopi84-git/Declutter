# Declutter

Declutter is a local-first desktop app for finding duplicate files and
reviewing cleanup candidates. It uses a Rust scanning core with a Tauri
interface. Scans run on your device; Declutter does not upload your files.

## Application details

| Detail | Information |
| --- | --- |
| Current version | 0.1.4 |
| Supported desktop systems | Windows x64 and macOS (Apple Silicon build) |
| Current public installers | Windows x64 `.exe` and `.msi` |
| macOS release status | No signed macOS installer is currently published |
| Linux and mobile | Installers are not currently provided |
| File safety | Cleanup actions require review and confirmation; files are not silently deleted |

## Features

| Feature | What it does |
| --- | --- |
| Exact duplicate finder | Compares file contents with BLAKE3 hashes, rather than relying on names or timestamps. |
| Folder and drive scans | Scans folders you choose, including mounted external drives and SD cards. |
| Scan controls | Shows progress and lets you pause, resume, or cancel long scans; cancelled scans retain labeled partial results. |
| Review before cleanup | Lets you choose which copy to keep and which duplicates to move to the system Trash or Recycle Bin. |
| AI and app storage review | Finds recognized Antigravity, Hugging Face, PyTorch Hub, Whisper, and npm caches, Antigravity backups, and installer/archive candidates. Candidates start unchecked and require your review. |
| Ollama model cleanup | Lists models from the local Ollama service. Deleting a model is permanent, not a Trash operation. |
| Space history | Summarizes successful moves by day, month, and year. History is stored locally and does not include file paths. |
| Permission guidance | Explains access problems and provides operating-system guidance without relaunching as administrator or bypassing protections. |

Duplicate groups are based on file contents. File size is used to avoid hashing
files that cannot match; names, modified times, and locations are supporting
metadata only. The scanner does not follow directory symlinks and reports
unreadable files or folders in the results.

## Install Declutter

### Windows 10/11 (64-bit)

The [latest GitHub release](https://github.com/augopi84-git/Declutter/releases/latest)
contains two Windows installers:

1. Download `Declutter_0.1.4_x64-setup.exe` for the standard setup installer,
   or `Declutter_0.1.4_x64_en-US.msi` for an MSI-based install.
2. Open the downloaded installer and follow its prompts.
3. Launch **Declutter** from the Start menu.
4. Add the folders you want to scan. Mount external drives before selecting
   them.

Windows code signing is not configured, so Windows may display a publisher
warning for the installer.

### macOS

A macOS installer is **not included** in release v0.1.4. The older v0.1.2 DMG
was not signed or notarized and may be reported by macOS as damaged; it is not
recommended for installation. A macOS release will be added after Apple
Developer ID signing and notarization are configured.

## Developer setup by device

### Windows development setup

1. Install Git, Node.js with npm, and Rust stable.
2. Install the [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/#windows),
   including Visual Studio C++ Build Tools and WebView2.
3. Clone the repository and enter its folder:

   ```sh
   git clone https://github.com/augopi84-git/Declutter.git
   cd Declutter
   ```

4. Install JavaScript dependencies and start the desktop app:

   ```sh
   npm ci
   npm run tauri dev
   ```

5. To build Windows installers, run `npm run tauri build`. The installers are
   written under `src-tauri/target/release/bundle/`.

### macOS development setup

1. Install Xcode Command Line Tools with `xcode-select --install`, plus Git,
   Node.js with npm, and Rust stable.
2. Check any additional requirements in the
   [Tauri macOS prerequisites](https://v2.tauri.app/start/prerequisites/#macos).
3. Clone the repository and enter its folder:

   ```sh
   git clone https://github.com/augopi84-git/Declutter.git
   cd Declutter
   ```

4. Install JavaScript dependencies and start the desktop app:

   ```sh
   npm ci
   npm run tauri dev
   ```

5. To build a local `.app` and DMG, run `npm run tauri build`. They are written
   under `src-tauri/target/release/bundle/macos/` and `dmg/`. Without a
   Developer ID certificate and notarization, the bundle remains
   unsigned/unnotarized and may be rejected by Gatekeeper.

## GitHub Releases

Pushing to `main` or `master` builds platform artifacts in GitHub Actions.
Pushing a version tag publishes a GitHub Release:

```sh
git tag v0.1.5
git push origin v0.1.5
```

Before tagging, synchronize the versions in `package.json`,
`package-lock.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json`.
Tagged releases contain Windows installers by default. To include a macOS
installer, set the repository variable `APPLE_SIGNING_ENABLED` to `true` and
configure the following GitHub Actions secrets:
`APPLE_CERTIFICATE` (base64-encoded Developer ID Application `.p12`),
`APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD` (an app-specific
password), `APPLE_TEAM_ID`, and `KEYCHAIN_PASSWORD`. The workflow signs and
notarizes the macOS release and fails if signing is enabled but a required
secret is missing. Windows code signing is not configured.

## Website and search indexing

The public landing page is built from `site/` and deployed to GitHub Pages by
`.github/workflows/pages.yml` when changes are pushed to `main` or `master`.
Enable GitHub Pages with **GitHub Actions** as the source in the repository's
Pages settings. After deployment, the sitemap is available at
`https://augopi84-git.github.io/Declutter/sitemap.xml`, and `robots.txt` points
crawlers to it. Search engines may take time to discover and index the site;
submitting the sitemap in Google Search Console or Bing Webmaster Tools can
help.

## Safe cleanup

The app never removes files automatically. For each duplicate group, choose the
folder and copy to keep, review which copies are selected, then confirm moving
the selected copies to the operating system's Trash/Recycle Bin. Check the
result before emptying the system trash.

The AI and app storage review checks standard Antigravity cache and backup
directories; Hugging Face Hub, PyTorch Hub, and Whisper model caches; the
default npm content cache (and a cache path set through `npm_config_cache`);
and installer/archive file types in folders you select. Hugging Face and
PyTorch cache locations respect their supported environment overrides, such as
`HF_HUB_CACHE`, `HF_HOME`, and `TORCH_HOME`. The Hugging Face scan targets its
Hub cache, not the broader `HF_HOME` directory that may contain credentials.
All candidates start unchecked and selected folders move to Trash only after
review and confirmation. Cached models may need to be downloaded again and may
not be available offline after removal. npm cache removal can affect offline
installs, and Antigravity backups may contain recoverable work; review each
path, reason, and size before choosing anything. Installers are only identified
as candidates, not as known-unused files. This is separate from Ollama model
management, which permanently deletes models through Ollama.
Ollama model cleanup lists models from the local Ollama service. Deleting a
selected model is permanent and uses Ollama's local API; it does not move the
model to Trash. Ollama must be running on the same device.

The Space history page records the date/time, item count, and size of successful
moves to Trash for duplicate and space cleanup. Records are stored locally in
Declutter's app-data folder and do not include file paths. The page summarizes
activity by day, month, and year. Reported sizes are moved-to-Trash totals, not
guaranteed free space; empty the system Trash/Recycle Bin to reclaim disk space.

When a move is denied, the app offers access guidance and a way to reveal the
path. On macOS, access settings can be opened for you; on Windows and Linux,
follow the displayed file-permission guidance and retry. Declutter never
relaunches itself as administrator or bypasses OS protections. System and
application locations are marked, require a separate confirmation, and include
a Show path action.

## Future mobile support

The scanner is implemented in a standalone Rust library module so it can be
reused behind another app interface later. Mobile storage access and platform
permissions will need a separate integration; this desktop version scans paths
that the operating system makes available to the app.
