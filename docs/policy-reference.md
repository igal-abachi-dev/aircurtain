# Policy reference (`mcp-policy.yaml`, version 1)

A policy decides what each MCP server may expose to the host and what calls may do. Every
key below is checked at load time: an unknown key, a CEL rule that doesn't compile, or a
`${...}` that doesn't resolve refuses to start (exit 2), with `file:line:col`. Validate
with `aircurtain policy check`; see how one call is evaluated with
`aircurtain policy explain --server S --tool T --args '{...}'`.

## Modes

| Situation at startup | Mode | Unlisted tools | Server without an entry |
|---|---|---|---|
| No policy found, or `--no-policy` | **dev** | visible | visible |
| `--policy PATH`, `$AIRCURTAIN_POLICY`, or `<workspace>/mcp-policy.yaml` | **policy** | hidden and denied (`-32010`) | all its tools hidden; a startup warning suggests `policy scaffold` |
| `--policy` names a missing or invalid file | refuses to start (exit 2) | | |
| `--locked` | policy, a lockfile required, no hot reload | hidden until pinned **and** allowed | hidden |
| `mode: monitor` | policy, observe only | visible, each call records `would_deny` | visible |

The immutable floor (frame and in-flight limits, response correlation, the lockfile,
Unicode smuggling, unlisted-tool calls, SSRF, egress and path checks) runs in every mode,
including `monitor`. There is no global "allow unlisted tools" switch: allow a whole server
explicitly with `"*": { allow: true }`, which `policy check` flags (AC-P001).

The policy file is watched: a valid edit is swapped in atomically, a broken one keeps the
old policy and reports the error. `--locked` turns this off.

## Top level

```yaml
version: 1                 # required, must be 1
mode: enforce              # enforce (default) | monitor
defaults:
  deny_style: tool_error   # tool_error (default) | rpc_error
context:                   # values for ${ctx:NAME} and ctx.NAME in CEL
  tenant: ${env:TENANT_ID}
env_allow: [TENANT_ID]     # environment variables CEL may read as env.NAME
floor: { ... }             # tighten-only floor settings
servers:
  NAME: { ... }            # per server, keyed by --name / the host-config key
```

| Key | Type | Meaning |
|---|---|---|
| `version` | `1` | The format version. |
| `mode` | `enforce` \| `monitor` | `monitor` records would-deny findings and never blocks; `policy check --ci` rejects it (AC-P003). |
| `defaults.deny_style` | `tool_error` \| `rpc_error` | How a denied `tools/call` reaches the host: a tool result with `isError: true` (the model reads the reason) or a JSON-RPC error. |
| `context` | map of strings | Named values. A missing variable inside a value refuses to start. `--ctx KEY=VALUE` overrides. |
| `env_allow` | list | The only environment variables visible to CEL. |
| `floor` | map | See [floor](#floor). |
| `servers` | map | See [servers](#servers). |

`defaults.unknown_tools` is rejected with a pointer to the per-server `"*"` rule.

### Variables

Strings in `context`, `lock`, `allowed_paths` and `roots.expose` expand at load time:

| Variable | Value |
|---|---|
| `${workspace}` | `--workspace`, else the current directory |
| `${env:NAME}` | an environment variable |
| `${ctx:NAME}` | a `context` value |

A lock never silently becomes an empty string: an unset variable refuses to start.

## Floor

`floor:` may only make the immutable floor stricter. Loosening it is a load error.

| Key | Meaning |
|---|---|
| `max_frame_bytes` | Lower the frame size cap. |
| `max_inflight` | Lower the in-flight request cap. |
| `lock_verification` | May only be `true` (turning it off takes `--unsafe-ignore-lock`). |
| `lock_on_mismatch` | `hide` (default: hide and block the drifted item) or `block_all` (deny the whole list). |
| `allow_hosts` | Hosts tool-call URLs may reach; narrows the command-line allowlist. |
| `ssrf.resolve` | `true` to resolve every URL host and check the addresses, or a list of tools. |
| `cel_deadline_ms` | Lower the per-rule CEL deadline. |

## Servers

```yaml
servers:
  postgres:
    tools: { ... }
    prompts:   { allow: ["*"] }
    resources: { allow_uris: ["postgres://*/schema/*"] }
    client_features: { ... }
    sanitizer: { ... }
```

| Key | Meaning |
|---|---|
| `tools` | Tool rules by exact name or glob. |
| `prompts.allow` | Prompt names or globs; absent means none in policy mode. |
| `resources.allow_uris` | URI globs the host may list and read. |
| `client_features` | What the server may ask of the host. |
| `sanitizer` | The output sanitizer for this server's results. |

### Tool rules

A tool's rule is the exact name, else the longest matching glob, else the server's `"*"`
rule, else denied (policy mode).

```yaml
tools:
  query:
    allow: true
    tags: [untrusted_output]
    when:
      - id: read-only-sql
        rule: 'sql_read_only(args.sql, "postgres")'
        message: "Only read-only SQL is allowed"
    params:
      tenant_id: { lock: "${ctx:tenant}", hide: true, on_override: deny }
    strict_args: true
  write_file:
    hold: { timeout: 120s, on_timeout: deny }
  "drop_*": { allow: false }
```

| Key | Meaning |
|---|---|
| `allow` | `true` or `false`. A rule with other keys and no `allow` allows. |
| `tags` | `untrusted_output` sends the results through the sanitizer. |
| `when` | CEL conditions; **all** must hold. Each has an `id` (the finding's rule), a `rule`, and an optional `message` shown on deny. An evaluation error or timeout denies. |
| `params` | Parameter rules, by parameter name. |
| `hold` | Hold the call for a local approval: `timeout` (`120s`, `2m`, `500ms`) and `on_timeout` (`deny`, the default, or `allow`). Approve in the UI or with `aircurtain approve HOLD_ID` (`--args` to approve an edited call) / `aircurtain deny HOLD_ID`. |
| `strict_args` | Validate the final arguments against the server's own schema with no extra keys. |

### Parameter rules

| Key | Meaning |
|---|---|
| `lock` | The value the parameter always has. Inserted into every call, type-checked against the schema at load. |
| `hide` | `true`: removed from the schema the host sees (and from `required`). `false`: kept as `const` and `readOnly`. |
| `on_override` | When the host sets a locked parameter anyway: `deny` the call, or `overwrite` its value (a finding is recorded). |
| `allowed_paths` | Path globs this parameter must stay within. Windows-aware: drive letters, `\\?\` and UNC prefixes, 8.3 short names, case and `..` are normalized first. |

A locked parameter must be reachable through plain `properties` (no `$ref`, `allOf`,
`oneOf`, `anyOf`, `items` or `if`). If it isn't, the tool is hidden and a
`lock_unenforceable` error is raised. Look-alike keys (`Tenant_ID`, zero-width
characters, full-width letters) are denied.

### Client features

```yaml
client_features:
  sampling: deny                     # deny (default) | allow | { max_tokens: 2000 }
  elicitation:
    form: allow                      # allow (default) | deny
    url: deny                        # deny (default) | allow | { allow_hosts: [login.example.com] }
  roots: { expose: ["${workspace}"] }
```

| Key | Meaning |
|---|---|
| `sampling` | Server-initiated model calls. When allowed, `maxTokens` is capped, `includeContext` forced to `none`, tools removed. |
| `elicitation.form` | Form questions to the user. Credential-like fields raise findings. |
| `elicitation.url` | URL elicitation (a phishing vector): denied by default, or limited to hosts. |
| `roots.expose` | The directories the server sees in the host's roots answer. |

### Sanitizer

Runs on results of tools tagged `untrusted_output` (and tools whose annotations say
`openWorldHint: true`), or on every tool with `all_tools: true`.

```yaml
sanitizer:
  all_tools: false
  invisible_unicode: strip
  injection: { action: annotate, block_score: 0.9 }
  exfil_links: neutralize
  allow_hosts: [docs.example.com]
  secrets: redact
  pii: redact
```

| Detector | Default |
|---|---|
| `invisible_unicode` (tag characters, zero-width, bidi, variation-selector abuse) | `strip` |
| `injection` (phrase set and a weighted score) | `annotate`; blocked at `block_score` (0..1, default 0.9) |
| `exfil_links` (Markdown and HTML links or images to other hosts that carry data) | `neutralize` |
| `secrets` (AWS, GitHub, Slack, OpenAI and Anthropic keys, PEM, JWT) | `redact` |
| `pii` (email, phone, card, IBAN, US SSN) | `off` |

| Action | Effect on the matched text |
|---|---|
| `off` | The detector doesn't run. |
| `detect` | Findings only. |
| `strip` | Removed. |
| `annotate` | A warning is prefixed to the result. |
| `neutralize` | The URL is replaced. |
| `redact` | Replaced with `[REDACTED:<kind>]`. |
| `block` | The whole result is replaced with a tool error. |

`allow_hosts` lists the hosts links may point to without being neutralized. A redaction
that would break the tool's `outputSchema` becomes a tool error with an explanation. In
`mode: monitor` every action is downgraded to `detect`.

## CEL

Conditions are [CEL](https://cel.dev) expressions compiled once at load and evaluated per
call with a deadline. They fail closed: an error, a timeout or a non-boolean result
denies. Expressions are limited in nesting depth, nested comprehensions and length.

### Variables

| Variable | Contents |
|---|---|
| `args` | The call's arguments (after parameter locks). |
| `tool` | `name`, `annotations`, `tags`. |
| `server` | `name`, `version`. |
| `client` | `name`, `version` (from `initialize`). |
| `era` | The protocol era: `"legacy"` or `"modern"`. |
| `ctx` | The `context` values. |
| `env` | The `env_allow` variables. |

### Functions

Besides CEL's standard library (`size`, `has`, `contains`, `startsWith`, `endsWith`,
`matches` with a linear-time regex engine, `all`, `exists`, `map`, `filter`, ...):

| Function | Returns |
|---|---|
| `glob(s, pattern)` | `bool`; `*`, `?`, `[...]`, `{a,b}` |
| `path_within(p, roots)` | `bool`; `p` is inside one of `roots`, Windows-aware |
| `url_host(u)` | the host, lowercase; `""` when unparsable |
| `is_public_host(h)` | `bool`; false for loopback, private, link-local and metadata addresses |
| `json_size(v)` | the serialized size in bytes |
| `sql_read_only(sql, dialect)` | `bool`; one read-only query (dialects: `postgres`, `mysql`, `sqlite`, `mssql`, `generic`) |

`sql_read_only` is defense in depth: use a read-only database role as well.

### Examples

```yaml
when:
  - id: workspace-only
    rule: 'path_within(args.path, [ctx.workspace])'
  - id: public-urls
    rule: 'is_public_host(url_host(args.url))'
  - id: small-payloads
    rule: 'json_size(args) <= 65536'
  - id: no-wildcard-branches
    rule: '!glob(args.branch, "release/*")'
```

## Error codes

| Code | Meaning |
|---|---|
| `-32010` | Denied by policy (unlisted or hidden tool, a `when` rule, a parameter rule). |
| `-32011` | Blocked by the lockfile (the item drifted). |
| `-32012` | A floor limit (frame size, in-flight cap). |
| `-32015` | Egress: a URL argument points at a disallowed host. |

With `deny_style: tool_error`, `tools/call` denies arrive as tool results with
`isError: true` and the reason, instead of these JSON-RPC errors.
