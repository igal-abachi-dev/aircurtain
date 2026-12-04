//! Entry point for `ac-fixture`, the MCP fixture server used by the test suites.

#[path = "../fixture/mod.rs"]
mod fixture;

fn main() -> std::process::ExitCode {
    fixture::main()
}
