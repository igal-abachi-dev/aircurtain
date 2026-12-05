# Releasing

## Cutting a release

1. Update `version` in the root `Cargo.toml`, `CHANGELOG`, and the docs that name it.
2. `cargo xtask ci`, `cargo xtask perf gate` and `cargo xtask threat-check` pass.
3. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
   - `v0.1.0-preview.*` tags run the unsigned Windows preview pipeline
     (`release-preview.yml`).
   - Other `v*` tags run dist (`release.yml`): every target, the installers, checksums,
     the SBOM and the build attestations.
4. Publishing the GitHub release triggers `npm-publish.yml`.
5. By hand: the winget pull request, the Scoop and Homebrew updates
   ([packaging/README.md](../packaging/README.md)).

## Authenticode signing

Windows binaries (`aircurtain.exe`, `ac.exe`) and the PowerShell installer are signed
after the build and before packaging, with a timestamp, so SmartScreen shows a known
publisher. The signing route (Azure Trusted Signing, or an OV/EV certificate used with
`signtool`) is decided in ADR-0010, together with the account and its identity
verification.

Until signing is set up:

- the release notes carry the SmartScreen step and the SHA-256 checksums
  ([packaging/README.md](../packaging/README.md#unsigned-preview-builds));
- every artifact still has a build attestation (below), which proves where it was built.

When it is set up, the signing step runs `signtool sign /fd sha256 /tr
http://timestamp.acs.microsoft.com /td sha256` (or the Trusted Signing action) on each
`.exe`, and the release job verifies with:

```powershell
signtool verify /pa /v aircurtain.exe
```

## SBOM

Each release has a CycloneDX SBOM of the Rust workspace (`aircurtain.cdx.xml`, generated
by `cargo cyclonedx`) as a release asset. The UI's npm dependencies are listed in
`THIRD-PARTY-NOTICES-UI.txt` inside the binary (`aircurtain licenses`).

## Verifying a download

Every release artifact has a GitHub build attestation (SLSA provenance) that ties it to
the workflow run and commit that built it:

```powershell
gh attestation verify aircurtain-x86_64-pc-windows-msvc.zip --repo igal-abachi-dev/aircurtain
```

The checksums are in `sha256.sum` (and a `.sha256` next to each archive):

```powershell
(Get-FileHash aircurtain-x86_64-pc-windows-msvc.zip -Algorithm SHA256).Hash
```
