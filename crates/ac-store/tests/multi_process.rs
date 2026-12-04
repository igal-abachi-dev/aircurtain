//! Five writer processes sharing one WAL database lose no committed data (plan §4.6, §13).

use std::{
    process::Stdio,
    time::{Duration, Instant},
};

#[test]
fn multi_process_wal_no_lost_commits() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("traces.db");
    // Create the schema once so the readers below can open it.
    drop(ac_store::open_writer(&db).unwrap());
    let bin = escargot::CargoBuild::new()
        .manifest_path(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .example("stress_writer")
        .current_release()
        .run()
        .unwrap();

    let started = Instant::now();
    let children: Vec<_> = (0..5)
        .map(|_| {
            bin.command()
                .arg(&db)
                .arg("2000")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();

    // Read concurrently while the writers run.
    let reader = ac_store::open_reader(&db).unwrap();
    let mut polls = 0;
    while polls < 20 {
        let _: i64 = reader
            .query_row("SELECT COUNT(*) FROM frames", [], |r| r.get(0))
            .unwrap();
        polls += 1;
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut expected = 0_i64;
    for child in children {
        let out = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{stdout} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let field = |name: &str| -> i64 {
            stdout
                .split_whitespace()
                .find_map(|part| part.strip_prefix(name))
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("no {name} in {stdout:?}"))
        };
        expected += field("WROTE=") - field("DROPPED=");
    }
    let took = started.elapsed();
    let stored: i64 = reader
        .query_row("SELECT COUNT(*) FROM frames", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, expected);
    assert!(expected > 0);
    assert!(took < Duration::from_secs(30), "took {took:?}");
}
