# Packaging

How aircurtain reaches users. Every channel ships the same two binaries: `aircurtain` and
its short alias `ac`. The UI is embedded, so there is nothing else to install.

| Channel | Source | Built by |
|---|---|---|
| GitHub Releases (zip / tar.xz, PowerShell and shell installers) | `dist-workspace.toml` | `git-hub/workflows/release.yml` (dist) |
| Windows preview zip (unsigned) | — | `git-hub/workflows/release-preview.yml` |
| winget | `winget/*.yaml` | a pull request to `microsoft/winget-pkgs` (by a person) |
| Scoop | `scoop/aircurtain.json` | `checkver` / `autoupdate` from the release |
| npm (`npx aircurtain`) | `npm/aircurtain`, `npm/platforms/*` | `git-hub/workflows/npm-publish.yml` |
| Homebrew tap | `homebrew/aircurtain.rb` | copied into the tap repository |
| Docker (proxy mode) | `docker/Dockerfile` | `docker build` from a release |
| GitHub Action | `github-action/` | see its README |

The URLs point at `igal-abachi-dev/aircurtain` (the repository's `origin`). Settle the
package names in ADR-0009 before publishing to npm, winget, Scoop or Homebrew.
Install from a persistent location (winget, Scoop, cargo, Homebrew) when configuring a
host: host configs store the absolute path of the executable.

## Manual Windows x64 release

On Windows, install the pinned Rust toolchain, the MSVC C++ build tools, Node.js 22,
pnpm 12, and the `dist` version in `dist-workspace.toml`. From the repository root, run:

```powershell
.\Build-Release.cmd
```

The command builds the UI and creates an unsigned Windows x64 ZIP, its SHA-256 checksum,
and `aircurtain-installer.ps1` under `target/release-assets/v<version>/` in a folder for
that build. Upload all three from that folder as separate assets under the printed tag.
The installer downloads the ZIP from that
version's release. For each new version, update `Cargo.toml` and `Cargo.lock` and run the
command again. `-Tag vX.Y.Z` checks that an explicit tag matches the Cargo version.

After publishing as the latest release, users can run the PowerShell command in the
[quickstart](../docs/quickstart.md#1-install). To share a prerelease installer, use
`/releases/download/<tag>/aircurtain-installer.ps1` in the command. The ZIP also supports
direct use after extraction. The `.cmd` file is a launcher for building releases locally.

## Unsigned preview builds

Until Authenticode signing is in place ([docs/releasing.md](../docs/releasing.md)), the
Windows binaries are unsigned, and the first run may show **"Windows protected your PC"**
(SmartScreen):

1. Check the download first: `Get-FileHash aircurtain-*.zip` must match the line in
   `SHA256SUMS` on the release page.
2. Run `aircurtain.exe`; when SmartScreen appears, choose **More info**, then
   **Run anyway**. Windows remembers the choice for that file.
3. If the zip was downloaded by a browser, you can instead clear the mark of the web
   before extracting: `Unblock-File aircurtain-*.zip`.

Scoop and winget downloads don't carry the mark of the web, so they don't show the
prompt.

## Scoop

```powershell
scoop install https://raw.githubusercontent.com/igal-abachi-dev/aircurtain/main/packaging/scoop/aircurtain.json
```

`checkver` finds the newest release tag; `autoupdate` rewrites the URL and takes the hash
from the `.sha256` file next to the zip.

## winget

```powershell
winget validate --manifest packaging/winget
winget install --manifest packaging/winget     # local test (needs LocalManifestFiles enabled)
```

For each release, update `PackageVersion`, `InstallerUrl` and `InstallerSha256` in the three
files (or use `wingetcreate update`), validate, and open the pull request to
`microsoft/winget-pkgs`.

## npm

`aircurtain` is a small JavaScript shim. The binary comes from one of six platform
packages (`@aircurtain/cli-<os>-<cpu>`), which npm picks by their `os` and `cpu` fields as
optional dependencies. There are no install scripts. The shim runs the binary with
inherited stdio, so `npx aircurtain wrap -- <server>` works as a host's stdio server, and
forwards the exit code.

The publish workflow fills each platform package from the release artifacts and publishes
with provenance; prereleases go to the `next` dist-tag.

## Homebrew

`homebrew/aircurtain.rb` goes into the tap repository as `Formula/aircurtain.rb`. It
installs `aircurtain` and links `ac` to it; its caveat explains the clash with macOS's
`/usr/sbin/ac`. macOS notarization needs an Apple developer account (a human step).

## Docker

`docker/Dockerfile` builds a `FROM scratch` image with the static musl binary, running
`aircurtain proxy`. Its header shows the run command; a non-loopback listen needs a client
token and `--allowed-host`.
