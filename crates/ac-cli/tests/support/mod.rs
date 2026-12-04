//! Shared helpers: run the built binaries in an isolated home.
#![allow(dead_code)]

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// The `aircurtain` binary under test.
pub fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_aircurtain"))
}

/// The `ac` launcher under test.
pub fn ac_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ac"))
}

/// A throwaway home: data dir, user dirs and a project, all inside one temp dir.
pub struct Sandbox {
    pub dir: tempfile::TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["home", "appdata", "data", "project"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        Self { dir }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    pub fn home(&self) -> PathBuf {
        self.path("home")
    }

    pub fn appdata(&self) -> PathBuf {
        self.path("appdata")
    }

    pub fn data(&self) -> PathBuf {
        self.path("data")
    }

    pub fn project(&self) -> PathBuf {
        self.path("project")
    }

    /// Writes `text` at `rel`, creating parents.
    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// The environment that points every lookup into the sandbox.
    pub fn env(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("AIRCURTAIN_HOME", self.data().into()),
            ("USERPROFILE", self.home().into()),
            ("HOME", self.home().into()),
            ("APPDATA", self.appdata().into()),
            ("XDG_CONFIG_HOME", self.appdata().into()),
            ("AIRCURTAIN_POLICY", OsString::new()),
            ("AC_LOG", OsString::new()),
        ]
    }

    /// Runs the binary inside the sandbox (cwd = the project).
    pub fn run(&self, args: &[&str]) -> Output {
        run_in(&bin(), args, &self.env(), &self.project())
    }
}

/// Runs `program` with `args`, extra env and cwd; stdin is closed.
// Tests drive the built binaries directly; the proxy's process rules don't apply here.
#[allow(clippy::disallowed_methods)]
pub fn run_in(program: &Path, args: &[&str], env: &[(&str, OsString)], cwd: &Path) -> Output {
    Command::new(program)
        .args(args)
        .envs(env.iter().map(|(k, v)| (*k, v)))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A child process the test drives (killed on drop).
pub struct Child(pub std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts `program` with piped stdout/stderr.
#[allow(clippy::disallowed_methods)]
pub fn spawn_in(program: &Path, args: &[&str], env: &[(&str, OsString)], cwd: &Path) -> Child {
    Child(
        Command::new(program)
            .args(args)
            .envs(env.iter().map(|(k, v)| (*k, v)))
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A free loopback port.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A host fixture from `testdata/hosts`.
pub fn fixture(rel: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/hosts")
            .join(rel),
    )
    .unwrap()
}

/// `aircurtain [--db DB] wrap <args…> -- <fixture>` under a scripted host.
pub fn wrap_host(sandbox: &Sandbox, wrap_args: &[&str]) -> ac_testkit::ScriptedHost {
    let db = sandbox.path("traces.db");
    let fixture = ac_testkit::fixture_bin();
    let mut args: Vec<String> = vec!["--db".into(), db.display().to_string(), "wrap".into()];
    args.extend(wrap_args.iter().map(|a| (*a).to_owned()));
    args.push("--".into());
    args.push(fixture.display().to_string());
    let mut host = ac_testkit::ScriptedHost::spawn_with_env(bin(), args, sandbox.env()).unwrap();
    host.set_timeout(std::time::Duration::from_secs(20));
    host
}

/// Waits until `check` holds (up to `secs`).
pub async fn eventually(secs: u64, mut check: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if check() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    check()
}

pub mod hosts {
    //! Library-level helpers for the host adapter tests.

    use std::path::{Path, PathBuf};

    use ac_cli::{
        commands::install::{Mode, plan, rewrite},
        hosts::{
            ConfigFile, Format, HostEnv, HostId, Scope, Seg, adapter, entry::WrapOpts,
            splice::LocatedEntry,
        },
    };

    pub const BIN: &str = r"C:\Tools\aircurtain.exe";

    pub fn install_mode() -> Mode {
        Mode::Install {
            opts: WrapOpts {
                binary_abs: PathBuf::from(BIN),
                workspace: None,
                policy: None,
            },
            only: Vec::new(),
            remote: false,
        }
    }

    pub fn file(host: HostId, format: Format, container: &[&str]) -> ConfigFile {
        ConfigFile::new(
            PathBuf::from("config"),
            Scope::User,
            format,
            host,
            container.iter().map(|k| Seg::key(k)).collect(),
        )
    }

    pub fn json_file(container: &str) -> ConfigFile {
        file(HostId::Cursor, Format::Json, &[container])
    }

    pub fn toml_file() -> ConfigFile {
        file(HostId::Codex, Format::Toml, &["mcp_servers"])
    }

    pub fn install(file: &ConfigFile, text: &str) -> String {
        rewrite(adapter(file.hosts[0]).as_ref(), file, text, &install_mode()).unwrap()
    }

    pub fn uninstall(file: &ConfigFile, text: &str) -> String {
        rewrite(
            adapter(file.hosts[0]).as_ref(),
            file,
            text,
            &Mode::Uninstall,
        )
        .unwrap()
    }

    pub fn entries(file: &ConfigFile, text: &str) -> Vec<LocatedEntry> {
        adapter(file.hosts[0]).read_entries(file, text).unwrap()
    }

    pub fn rows(file: &ConfigFile, text: &str, mode: &Mode) -> Vec<ac_cli::commands::install::Row> {
        plan(adapter(file.hosts[0]).as_ref(), file, text, mode)
            .unwrap()
            .0
    }

    pub fn env(root: &Path) -> HostEnv {
        HostEnv {
            home: root.join("home"),
            app_config: root.join("appdata"),
            project: root.join("project"),
        }
    }

    /// install → uninstall restores every byte.
    pub fn assert_roundtrip(file: &ConfigFile, text: &str) {
        let wrapped = install(file, text);
        assert_ne!(wrapped, text, "something was wrapped");
        assert!(
            entries(file, &wrapped)
                .iter()
                .filter(|e| e.problem.is_none())
                .all(|e| e.is_wrapped()
                    || !matches!(e.entry.kind, ac_cli::hosts::entry::EntryKind::Stdio { .. }))
        );
        assert_eq!(install(file, &wrapped), wrapped, "idempotent");
        assert_eq!(uninstall(file, &wrapped), text, "byte-identical restore");
    }
}

/// The project's HTTP client (no redirects, no system proxy).
pub fn client() -> reqwest::Client {
    ac_proxy::http::client::build_client(ac_proxy::http::client::ClientOpts::default()).unwrap()
}

/// GET `url`.
pub async fn http_get(url: impl AsRef<str>) -> reqwest::Result<reqwest::Response> {
    client().get(url.as_ref()).send().await
}

/// `ac-fixture --transport http`, with its stderr collected.
pub struct HttpFixture {
    child: std::process::Child,
    pub port: u16,
    pub lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl HttpFixture {
    #[allow(clippy::disallowed_methods)]
    pub fn start(args: &[&str]) -> Self {
        use std::io::BufRead as _;
        let mut child = Command::new(ac_testkit::fixture_bin())
            .args(["--transport", "http"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = lines.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                if let Some(port) = line.strip_prefix("LISTENING=") {
                    let _ = tx.send(port.parse::<u16>().unwrap());
                }
                sink.lock().unwrap().push(line);
            }
        });
        let port = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        Self { child, port, lines }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    pub fn saw(&self, needle: &str) -> bool {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains(needle))
    }

    /// Closes its stdin and waits, so the final counters are logged.
    pub fn stop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `aircurtain wrap --headless --url URL` under a scripted host.
pub fn bridge_host(sandbox: &Sandbox, url: &str) -> ac_testkit::ScriptedHost {
    let db = sandbox.path("traces.db");
    let args = [
        "--db",
        db.to_str().unwrap(),
        "wrap",
        "--headless",
        "--name",
        "remote",
        "--url",
        url,
    ];
    let mut host = ac_testkit::ScriptedHost::spawn_with_env(bin(), args, sandbox.env()).unwrap();
    host.set_timeout(std::time::Duration::from_secs(20));
    host
}
