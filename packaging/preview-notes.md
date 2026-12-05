**Unsigned preview.** This build is not code-signed yet, so Windows SmartScreen may show
"Windows protected your PC" the first time you run it. Check the SHA-256 checksum against
`SHA256SUMS`, then choose **More info → Run anyway**. Details:
[packaging/README.md](https://github.com/igal-abachi-dev/aircurtain/blob/main/packaging/README.md#unsigned-preview-builds).

Install with Scoop:

```powershell
scoop install https://raw.githubusercontent.com/igal-abachi-dev/aircurtain/main/packaging/scoop/aircurtain.json
```

Or unzip anywhere on `PATH`. Then follow the [quickstart](https://github.com/igal-abachi-dev/aircurtain/blob/main/docs/quickstart.md).
