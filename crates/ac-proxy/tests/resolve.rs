//! `CommandResolver`: npm shims → node + script, native executables, the cmd fallback.

use std::path::Path;

use ac_proxy::process::{
    CommandSpec, ResolveError, Via,
    resolve::{check_cmd_args, is_js_entry, parse_shim},
};

fn shim(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/shims")
            .join(name),
    )
    .unwrap()
}

#[test]
fn shim_vectors_parse_on_every_os() {
    assert_eq!(
        parse_shim(&shim("npx.cmd")).as_deref(),
        Some(r"..\npm\bin\npx-cli.js")
    );
    assert_eq!(
        parse_shim(&shim("server-filesystem.cmd")).as_deref(),
        Some(r"..\@modelcontextprotocol\server-filesystem\dist\index.js")
    );
    assert_eq!(
        parse_shim(&shim("pnpm.cmd")).as_deref(),
        Some(r"..\pnpm\pnpm")
    );
    assert_eq!(
        parse_shim(&shim("npm-bin-npx.cmd")).as_deref(),
        Some(r"node_modules\npm\bin\npx-cli.js")
    );
    assert_eq!(
        parse_shim(&shim("custom.cmd")),
        None,
        "hand-written scripts aren't shims"
    );
    assert!(is_js_entry("a/b.cjs") && is_js_entry("A.MJS") && !is_js_entry(r"..\pnpm\pnpm"));
    assert!(
        check_cmd_args(&[
            "--port=8080".into(),
            "https://x/y".into(),
            "@scope/pkg@1.2.3".into()
        ])
        .is_ok()
    );
    for bad in [
        r#"{"a":"b c"}"#,
        "https://x/?a=1&b=2",
        "100%",
        "a^b",
        "a|b",
        "a b",
    ] {
        assert!(
            matches!(
                check_cmd_args(&[bad.into()]),
                Err(ResolveError::UnsafeCmdArgs { index: 0, .. })
            ),
            "{bad}"
        );
    }
}

#[cfg(windows)]
mod windows {
    use std::{ffi::OsString, path::Path};

    use super::*;
    use ac_proxy::process::resolve;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn spec(program: &str, args: &[&str]) -> CommandSpec {
        CommandSpec {
            program: program.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            ..CommandSpec::default()
        }
    }

    const JSON_AND_URL: [&str; 3] = ["-y", r#"{"a":"b c"}"#, "https://x/?a=1&b=2"];

    #[test]
    fn resolves_npx_cmd_to_node_and_npx_cli_js() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("node_modules/.bin");
        write(&bin.join("npx.cmd"), &shim("npx.cmd"));
        write(&bin.join("node.exe"), "");
        write(&dir.path().join("node_modules/npm/bin/npx-cli.js"), "");
        let resolved = resolve(&spec("npx", &JSON_AND_URL), bin.as_os_str()).unwrap();
        let script =
            dunce::canonicalize(dir.path().join("node_modules/npm/bin/npx-cli.js")).unwrap();
        assert_eq!(
            resolved.via,
            Via::NodeShim {
                script: script.clone()
            }
        );
        assert_eq!(
            resolved.program,
            dunce::canonicalize(bin.join("node.exe")).unwrap()
        );
        let mut expected: Vec<OsString> = vec![script.into_os_string()];
        expected.extend(JSON_AND_URL.iter().map(OsString::from));
        assert_eq!(
            resolved.args, expected,
            "the script then the original args, untouched"
        );
        assert!(
            !resolved.args[0].to_string_lossy().starts_with(r"\\?\"),
            "no verbatim prefix"
        );
    }

    #[test]
    fn resolves_global_package_shim() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("npm-global");
        let node_dir = dir.path().join("nodejs");
        write(
            &prefix.join("server-filesystem.cmd"),
            &shim("server-filesystem.cmd").replace(
                r"..\@modelcontextprotocol",
                r"node_modules\@modelcontextprotocol",
            ),
        );
        write(
            &prefix.join("node_modules/@modelcontextprotocol/server-filesystem/dist/index.js"),
            "",
        );
        write(&node_dir.join("node.exe"), "");
        let path = std::env::join_paths([&prefix, &node_dir]).unwrap();
        let resolved = resolve(&spec("server-filesystem", &["C:/data"]), &path).unwrap();
        assert!(
            matches!(&resolved.via, Via::NodeShim { script } if script.ends_with("dist/index.js") || script.ends_with(r"dist\index.js"))
        );
        assert_eq!(
            resolved.program,
            dunce::canonicalize(node_dir.join("node.exe")).unwrap(),
            "node from PATH"
        );
        assert_eq!(resolved.args.len(), 2);
        // A shim whose script is missing is an error, not a cmd.exe fallback.
        std::fs::remove_file(
            prefix.join("node_modules/@modelcontextprotocol/server-filesystem/dist/index.js"),
        )
        .unwrap();
        assert!(matches!(
            resolve(&spec("server-filesystem", &[]), &path),
            Err(ResolveError::MissingScript { .. })
        ));
    }

    #[test]
    fn exe_is_native() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("tool.exe"), "");
        let resolved = resolve(&spec("tool", &JSON_AND_URL), dir.path().as_os_str()).unwrap();
        assert_eq!(resolved.via, Via::Native);
        assert_eq!(
            resolved.program,
            dunce::canonicalize(dir.path().join("tool.exe")).unwrap()
        );
        assert_eq!(resolved.args.len(), 3);
        assert!(matches!(
            resolve(&spec("no-such-tool", &[]), dir.path().as_os_str()),
            Err(ResolveError::NotFound { .. })
        ));
    }

    #[test]
    fn unsafe_args_rejected_without_script() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("custom.cmd"), &shim("custom.cmd"));
        let error = resolve(
            &spec("custom", &["ok", r#"{"a":"b c"}"#]),
            dir.path().as_os_str(),
        )
        .unwrap_err();
        assert!(
            matches!(&error, ResolveError::UnsafeCmdArgs { index: 1, arg } if arg == r#"{"a":"b c"}"#)
        );
        assert!(error.to_string().contains("ac doctor"));
    }

    #[test]
    fn safe_args_use_cmd_fallback() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("custom.cmd"), &shim("custom.cmd"));
        let resolved = resolve(
            &spec("custom", &["--port=8080", "https://x/y"]),
            dir.path().as_os_str(),
        )
        .unwrap();
        assert_eq!(resolved.via, Via::CmdFallback);
        assert!(
            resolved
                .program
                .to_string_lossy()
                .to_lowercase()
                .ends_with("custom.cmd")
        );
    }
}
