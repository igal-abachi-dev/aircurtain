//! E09-EN02-T03: `pathnorm` and path allowlists.

use ac_engine::pathnorm::{
    NormPath, PathReject, PathStyle, normalize, path_within, resolve_symlinks,
};

use PathStyle::{Posix, Windows};

fn ok(input: &str, style: PathStyle) -> String {
    normalize(input, style)
        .unwrap_or_else(|e| panic!("{input:?} rejected: {e}"))
        .as_str()
        .to_owned()
}

fn rejected(input: &str, style: PathStyle) -> PathReject {
    normalize(input, style).expect_err(input)
}

#[test]
fn path_allowlist_table() {
    use PathReject::*;
    // Accepted, with their normal form.
    let accepted = [
        (r"C:\work\notes.txt", Windows, "C:/work/notes.txt"),
        (r"c:/work/./a/../notes.txt", Windows, "C:/work/notes.txt"),
        (r"C:\work/mixed\sep/file", Windows, "C:/work/mixed/sep/file"),
        (r"C:\work\\double\\", Windows, "C:/work/double"),
        (r"C:\work\%2e%2e\other", Windows, "C:/other"),
        (r"C:%5cwork%2ffile", Windows, "C:/work/file"),
        (r"\rooted\path", Windows, "/rooted/path"),
        (r"docs\readme.md", Windows, "docs/readme.md"),
        (r"CONFIG.txt", Windows, "CONFIG.txt"),
        (r"console\log", Windows, "console/log"),
        (r"COM10", Windows, "COM10"),
        (r"/srv/data/../app/x", Posix, "/srv/app/x"),
        (r"/srv//app/./x/", Posix, "/srv/app/x"),
        (r"a\b", Posix, r"a\b"),
        (r"NUL.txt", Posix, "NUL.txt"),
        (r"file.txt:stream", Posix, "file.txt:stream"),
        (r"100%", Posix, "100%"),
    ];
    for (input, style, want) in accepted {
        assert_eq!(ok(input, style), want, "{input:?}");
    }
    // Rejected, with why.
    let refused = [
        (r"..\..\Windows\System32", Windows, AboveRoot),
        (r"%2e%2e/%2e%2e/etc/passwd", Windows, AboveRoot),
        (r"%2e%2e/etc", Posix, AboveRoot),
        (r"C:\..\Windows", Windows, AboveRoot),
        (r"/../etc/passwd", Posix, AboveRoot),
        (r"a/../../b", Posix, AboveRoot),
        (r"%252e%252e/etc", Posix, StillEncoded),
        (r"C:\work\%41", Windows, StillEncoded),
        (r"\\server\share\x", Windows, Unc),
        (r"//server/share/x", Windows, Unc),
        (r"//server/share", Posix, Unc),
        (r"%5c%5cserver%5cshare", Windows, Unc),
        (r"\\?\C:\", Windows, Device),
        (r"\\.\PhysicalDrive0", Windows, Device),
        (r"C:foo", Windows, DriveRelative),
        (r"C:", Windows, DriveRelative),
        (r"file.txt:stream", Windows, AltStream),
        (r"C:\work\file.txt::$DATA", Windows, AltStream),
        (r"NUL.txt", Windows, ReservedName("NUL.txt".into())),
        (r"C:\work\con", Windows, ReservedName("con".into())),
        (r"aux.tar.gz", Windows, ReservedName("aux.tar.gz".into())),
        (r"dir\COM1\x", Windows, ReservedName("COM1".into())),
        (r"lpt9.log", Windows, ReservedName("lpt9.log".into())),
        ("", Posix, Empty),
        (".", Windows, Empty),
        ("a\0b", Posix, Nul),
    ];
    for (input, style, why) in refused.clone() {
        assert_eq!(rejected(input, style), why, "{input:?}");
    }
    assert!(accepted.len() + refused.len() >= 25);

    // Allowlist checks after normalization.
    let roots = [r"C:\work", "D:/data/*/public/**"];
    let within = |p: &str| path_within(&normalize(p, Windows).unwrap(), &roots);
    assert!(within(r"C:\work\a\b.txt"));
    assert!(within(r"C:\work"));
    assert!(within(r"d:\DATA\team\Public\x.csv"));
    assert!(!within(r"C:\work\..\secret.txt"));
    assert!(!within(r"C:\workshop\x"), "a sibling with the same prefix");
    assert!(!within(r"D:\data\team\private\x.csv"));
    assert!(
        !within(r"D:\data\a\b\public\x"),
        "* stays within one component"
    );
    let posix = |p: &str| path_within(&normalize(p, Posix).unwrap(), &["/srv/app"]);
    assert!(posix("/srv/app/x"));
    assert!(!posix("/srv/app/../etc"));
    assert!(!posix("/SRV/app/x"), "case-sensitive on Posix");
    assert!(!path_within(
        &normalize("/x", Posix).unwrap(),
        &["[invalid"]
    ));
}

#[test]
fn path_within_case_insensitive_on_windows() {
    let path = normalize(r"c:\Users\Bob\PROJECTS\app\Main.rs", Windows).unwrap();
    assert_eq!(path.as_str(), "C:/Users/Bob/PROJECTS/app/Main.rs");
    assert!(path_within(&path, &[r"C:\users\bob\projects"]));
    assert!(path_within(&path, &["c:/USERS/*/projects/**/*.RS"]));
    assert!(!path_within(&path, &[r"C:\users\alice"]));
    let posix = normalize("/Users/Bob/x", Posix).unwrap();
    assert!(!path_within(&posix, &["/users/bob"]));
}

#[test]
fn symlinks_resolve_for_existing_paths() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f.txt");
    std::fs::write(&file, "x").unwrap();
    let style = PathStyle::native();
    let norm: NormPath = normalize(&file.to_string_lossy(), style).unwrap();
    let real = resolve_symlinks(&norm).expect("exists").unwrap();
    assert!(real.as_str().ends_with("f.txt"), "{}", real.as_str());
    let missing = normalize(&dir.path().join("nope").to_string_lossy(), style).unwrap();
    assert!(resolve_symlinks(&missing).is_none());
}

#[test]
fn egress_guard_enforces_path_rules() {
    use ac_engine::floor::{EgressGuard, EgressPolicy, PathRule};
    use serde_json::json;
    let policy = EgressPolicy {
        paths: vec![PathRule {
            tool: "read_file".into(),
            param: "/path".into(),
            roots: vec![r"C:\work".into()],
        }],
        path_style: Windows,
        ..EgressPolicy::default()
    };
    let guard = EgressGuard::new(policy);
    assert_eq!(
        guard.first_path_violation("read_file", &json!({"path": r"C:\work\a.txt"})),
        None
    );
    let (param, reason) = guard
        .first_path_violation("read_file", &json!({"path": r"C:\work\..\Windows\win.ini"}))
        .unwrap();
    assert_eq!(param, "/path");
    assert!(reason.contains("outside the allowed paths"), "{reason}");
    let (_, reason) = guard
        .first_path_violation("read_file", &json!({"path": r"\\attacker\share\x"}))
        .unwrap();
    assert!(reason.contains("UNC"), "{reason}");
    assert_eq!(
        guard.first_path_violation("other_tool", &json!({"path": r"\\attacker\share"})),
        None,
        "rules are per tool"
    );
}
