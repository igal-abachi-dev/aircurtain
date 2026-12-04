# aircurtain contributor instructions

- Work within this repository root. Use repository fixtures for host-config experiments.
- Use [plan.md](plan.md) for design decisions and [backlog.md](backlog.md) for task scope, dependencies, and acceptance criteria. Read section 0 of the backlog before starting a task.
- Keep MCP stdout reserved for protocol frames. Follow the workspace lints and use stderr for diagnostics.
- Use the Rust toolchain pinned in `rust-toolchain.toml`. Run `cargo xtask ci` and `cargo xtask backlog check` before review.
- Put standalone experiments under `spikes/` and record commands, observed results, and decisions in `docs/adr/`.
- Follow the [contributing guide](CONTRIBUTING.md) for backlog-keyed commits and DCO sign-off.
