# `mcp.lock.json` specification (lockfile version 1)

The lockfile pins what each MCP server offers, so a later change (a "rug-pull") is caught
before it reaches the model. It is trust on first use: `aircurtain lock` records what the
servers serve now, and review of the lockfile diff in a pull request is the trust anchor.

## Location

`<workspace>/mcp.lock.json`, where the workspace is `--workspace` or the current
directory. `wrap` and `proxy` read it when present (`--lock` requires it; `--locked`
requires it and a policy).

## Format

```json
{
  "lockfileVersion": 1,
  "generatedBy": "aircurtain 0.1.0",
  "hashing": { "algorithm": "sha256", "canonicalization": "RFC8785", "exclude": ["_meta"] },
  "servers": {
    "postgres": {
      "source": { "command": ["npx", "-y", "@modelcontextprotocol/server-postgres@0.6.2"] },
      "serverInfo": { "name": "example-servers/postgres", "version": "0.6.2" },
      "instructions": "9f2c…",
      "tools": {
        "query": {
          "sha256": "3b1e…",
          "fields": {
            "annotations": "0c9a…", "description": "a41d…", "icons": null,
            "inputSchema": "77c0…", "outputSchema": null, "title": null
          }
        }
      },
      "prompts": {},
      "resources": {},
      "resourceTemplates": {}
    }
  }
}
```

| Key | Meaning |
|---|---|
| `lockfileVersion` | `1`. A newer version is refused with a message to upgrade aircurtain. |
| `generatedBy` | `aircurtain <version>`; informational. |
| `hashing` | How the hashes were computed. `exclude` lists top-level item keys left out of `sha256`. |
| `servers.<name>` | Keyed by the server name (`--name`, or the host-config key). |
| `source` | `command` (stdio argv) or `url` (Streamable HTTP). |
| `serverInfo` | The server's `name` and `version`. A changed version is a warning, not a mismatch. |
| `instructions` | The hash of the server's `instructions` (from `initialize` or `server/discover`), when it sends any. |
| `tools`, `prompts` | Keyed by name. |
| `resources` | Static resources keyed by URI. |
| `resourceTemplates` | Keyed by URI template. |

### Item hashes

- `sha256` = lowercase hex SHA-256 of the RFC 8785 (JCS) serialization of the item with
  the `exclude`d top-level keys removed.
- `fields` = the same hash of each significant field, `null` when the field is absent.
  They make a mismatch precise ("description changed") without storing the definition.

| Kind | Significant fields |
|---|---|
| tool | `title`, `description`, `inputSchema`, `outputSchema`, `annotations`, `icons` |
| prompt | `title`, `description`, `arguments`, `icons` |
| resource | `name`, `title`, `description`, `mimeType` |
| resource template | `name`, `title`, `description`, `uriTemplate`, `mimeType` |

### Writing

The file is deterministic: keys sorted, 2-space indentation, a trailing newline. The same
catalog always produces the same bytes, so diffs show only real changes.

## Verification

Every listing is verified: each page of `tools/list`, `prompts/list`, `resources/list`,
`resources/templates/list`, `server/discover`, every re-list after `list_changed`, and the
cold-start refresh. A proactive re-list runs on `list_changed`, so the alert does not wait
for the host.

| Result | What happens |
|---|---|
| `match` | Passed through. |
| `mismatch` | The item is hidden from the host, calls to it are denied with `-32011`, and a critical `lock_mismatch` finding names the changed fields. With `floor.lock_on_mismatch: block_all` the whole list is denied instead. |
| `new` | Shown in the UI as pending pin. Visible in dev mode; in policy mode it is hidden until allowed; under `--locked` until pinned and allowed. |
| `removed` | An info finding. |

Turning verification off takes `--unsafe-ignore-lock` on the command line; a policy can
only tighten it.

## Commands

| Command | Does |
|---|---|
| `aircurtain lock --server NAME -- CMD...` | Fetch one stdio server's catalog and pin it. |
| `aircurtain lock --server NAME --url URL` | The same for a Streamable HTTP server. |
| `aircurtain lock --from-config FILE` | Every stdio server of a host config. |
| `aircurtain lock --check` | Exit 1 when any server drifted (the CI gate). |
| `aircurtain lock diff` | A human-readable diff against the servers now. |
| `aircurtain lock --update SERVER[/TOOL]` | Re-pin one server or one tool. |

Unversioned package sources (`npx -y pkg` without `@version`) are flagged by the linter:
pin the package version so the source in the lockfile means something.
