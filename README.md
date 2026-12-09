# Declutter

A local-first desktop duplicate-file finder built with a Rust scanning core and
a Tauri UI. The initial target is Windows and macOS. Select any mounted folder
to scan it, including folders on external SSDs and SD cards.

## What it considers a duplicate

Files are grouped by their contents, not their names or timestamps. File size is
used to avoid hashing files that cannot have a match, and BLAKE3 hashes identify
candidate matches. Name, size, modified time, and location are displayed as
supporting metadata. Names and copy times do not affect matching.

The scanner does not follow directory symlinks. Unreadable files and folders are
reported in scan results instead of being silently ignored.
Long duplicate scans can be paused, resumed, or cancelled. The scan reports
progress in batches of 128 files, checks for pause/cancel between entries, and
checks during streamed file hashing so large files remain interruptible.
Cancelling keeps and labels any matches found so far as partial results.

## Run locally

Prerequisites: Rust, Node.js/npm, and the platform prerequisites for Tauri 2.
See the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for
Windows and macOS setup.

```sh
npm install
npm run tauri dev
```

To package the desktop app:

```sh
npm run tauri build
```

## GitHub Releases

Pushing to `main` or `master` builds macOS and Windows installers in GitHub
Actions and stores them as workflow artifacts for seven days. Pushing a version
tag such as `v0.1.2` also publishes those installers as a GitHub Release:

```sh
git tag v0.1.2
git push origin v0.1.2
```

Keep the versions in `package.json`, `package-lock.json`,
`src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json` synchronized before
releasing. A tagged macOS release requires these GitHub Actions secrets:
`APPLE_CERTIFICATE` (base64-encoded Developer ID Application `.p12`),
`APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD` (an app-specific
password), `APPLE_TEAM_ID`, and `KEYCHAIN_PASSWORD`. The workflow signs and
notarizes macOS releases when the repository variable
`APPLE_SIGNING_ENABLED` is set to `true`; it fails the tagged build if that
variable is enabled but any required secret is missing. Without that variable,
tagged releases contain Windows installers only. Branch builds include unsigned
artifacts for both platforms. Windows code signing is not configured.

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

The space-cleanup review checks standard Antigravity cache and backup
directories, the default npm content cache (and a cache path set through
`npm_config_cache`), plus installer/archive file types in folders you select.
All candidates start unchecked. Cache folders may be recreated, npm cache
removal can affect offline installs, and Antigravity backups may contain
recoverable work; review the path, reason, and size before choosing anything.
Installers are only identified as candidates, not as known-unused files.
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
