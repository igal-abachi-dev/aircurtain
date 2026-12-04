#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const INTERVAL: Duration = Duration::from_millis(25);
const BATCH: i64 = 512;
const PAYLOAD: &str =
    r#"{"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"demo result"}]}}"#;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("hold-no-delete") | Some("hold-read") => {
            let no_delete = std::env::args().nth(1).as_deref() == Some("hold-no-delete");
            hold(
                Path::new(&args.next().ok_or("missing lock path")?),
                no_delete,
            )?;
        }
        Some("writer") => {
            let path = PathBuf::from(args.next().ok_or("missing DB path")?);
            writer(&path, args.next().ok_or("missing duration")?.parse()?)?;
        }
        Some("reader") => {
            let path = PathBuf::from(args.next().ok_or("missing DB path")?);
            reader(&path, args.next().ok_or("missing duration")?.parse()?)?;
        }
        Some("bind") => {
            let port: u16 = args.next().ok_or("missing port")?.parse()?;
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(_) => println!("TCP {port}: bind succeeded"),
                Err(error) => println!(
                    "TCP {port}: kind={:?}, os={:?}, {error}",
                    error.kind(),
                    error.raw_os_error()
                ),
            }
        }
        Some("locks") => {
            let directory = scratch()?;
            lock_case(directory.path(), "hold-no-delete")?;
            lock_case(directory.path(), "hold-read")?;
        }
        Some("sqlite") => sqlite(args.next().as_deref().unwrap_or("60").parse()?)?,
        _ => return Err("usage: winio-spike locks | bind <port> | sqlite [seconds]".into()),
    }
    Ok(())
}

fn scratch() -> io::Result<tempfile::TempDir> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&base)?;
    tempfile::tempdir_in(base)
}

fn hold(path: &Path, no_delete: bool) -> Result<()> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    if no_delete {
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    #[cfg(not(windows))]
    let _ = no_delete;
    let _file = options.open(path)?;
    println!("held");
    let _ = io::stdin().read(&mut [0])?;
    Ok(())
}

fn lock_case(directory: &Path, mode: &str) -> Result<()> {
    let target = directory.join(format!("{mode}.txt"));
    fs::write(&target, "old")?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg(mode)
        .arg(&target)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut readiness = String::new();
    BufReader::new(child.stdout.take().ok_or("missing child stdout")?).read_line(&mut readiness)?;
    if readiness.trim() != "held" {
        return Err("file holder failed to open the target".into());
    }
    let mut replacement = NamedTempFile::new_in(directory)?;
    fs::write(replacement.path(), "new")?;
    let mut rng = u64::from(child.id());
    for attempt in 1..=5 {
        match replacement.persist(&target) {
            Ok(_) => {
                println!("{mode}, attempt {attempt}: persisted");
                break;
            }
            Err(error) => {
                let io = &error.error;
                println!(
                    "{mode}, attempt {attempt}: kind={:?}, os={:?}, {io}",
                    io.kind(),
                    io.raw_os_error()
                );
                // In this controlled fixture, the exact file lock is known.
                if attempt == 5 || !matches!(io.raw_os_error(), Some(5 | 32)) {
                    return Err(error.error.into());
                }
                replacement = error.file;
                if attempt == 2 {
                    drop(child.stdin.take());
                    if !child.wait()?.success() {
                        return Err("holder failed".into());
                    }
                }
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                let delay = 10 + rng % 21;
                println!("{mode}: backoff {delay} ms");
                thread::sleep(Duration::from_millis(delay));
            }
        }
    }
    drop(child.stdin.take());
    if !child.wait()?.success() || fs::read_to_string(target)? != "new" {
        return Err("replacement verification failed".into());
    }
    Ok(())
}

fn configure(db: &Connection) -> rusqlite::Result<()> {
    db.busy_timeout(Duration::from_millis(5_000))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;")
}

fn sqlite(seconds: u64) -> Result<()> {
    if seconds == 0 {
        return Err("duration must be positive".into());
    }
    let directory = scratch()?;
    let path = directory.path().join("spike.db");
    let db = Connection::open(&path)?;
    configure(&db)?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE frames (ts INTEGER NOT NULL, body TEXT NOT NULL) STRICT;",
    )?;
    let executable = std::env::current_exe()?;
    let launch = |mode: &str| {
        Command::new(&executable)
            .arg(mode)
            .arg(&path)
            .arg(seconds.to_string())
            .stdout(Stdio::piped())
            .spawn()
    };
    let start = Instant::now();
    let writers = (0..5)
        .map(|_| launch("writer"))
        .collect::<io::Result<Vec<_>>>()?;
    let reader = launch("reader")?;
    let mut busy: u64 = 0;
    let mut latencies: Vec<u128> = Vec::new();
    for child in writers {
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err("SQLite writer failed".into());
        }
        let text = String::from_utf8(output.stdout)?;
        let mut numbers = text.split_whitespace();
        busy += numbers.next().ok_or("missing busy count")?.parse::<u64>()?;
        for latency in numbers {
            latencies.push(latency.parse()?);
        }
    }
    let reader = reader.wait_with_output()?;
    if !reader.status.success() {
        return Err("SQLite reader failed".into());
    }

    latencies.sort_unstable();
    let rows: i64 = db.query_row("SELECT count(*) FROM frames", [], |row| row.get(0))?;
    assert_eq!(rows, latencies.len() as i64 * BATCH);
    let p99 = latencies.get((latencies.len() * 99).div_ceil(100).saturating_sub(1));
    println!(
        "SQLite: rows={rows}, rows/s={:.1}, SQLITE_BUSY={busy}, successful_batches={}, commit_p99_us={p99:?}",
        rows as f64 / start.elapsed().as_secs_f64(),
        latencies.len()
    );
    print!("{}", String::from_utf8(reader.stdout)?);
    Ok(())
}

fn writer(path: &Path, seconds: u64) -> Result<()> {
    let mut db = Connection::open(path)?;
    configure(&db)?;
    let start = Instant::now();
    let duration = Duration::from_secs(seconds);
    let mut busy = 0_u64;
    let mut commits = Vec::new();
    while start.elapsed() < duration {
        let batch_start = Instant::now();
        match write_batch(&mut db) {
            Ok(commit) => commits.push(commit.as_micros()),
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => busy += 1,
            Err(error) => return Err(error.into()),
        }
        thread::sleep(INTERVAL.saturating_sub(batch_start.elapsed()));
    }
    print!("{busy}");
    for commit in commits {
        print!(" {commit}");
    }
    println!();
    Ok(())
}

fn write_batch(db: &mut Connection) -> rusqlite::Result<Duration> {
    let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        let mut insert = transaction.prepare_cached("INSERT INTO frames VALUES (?1, ?2)")?;
        for index in 0..BATCH {
            insert.execute((index, PAYLOAD))?;
        }
    }
    let start = Instant::now();
    transaction.commit()?;
    Ok(start.elapsed())
}

fn reader(path: &Path, seconds: u64) -> Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    configure(&db)?;
    let start = Instant::now();
    let mut polls = 0;
    let mut newest = 0;
    while start.elapsed() < Duration::from_secs(seconds) {
        newest = db.query_row("SELECT coalesce(max(rowid), 0) FROM frames", [], |row| {
            row.get::<_, i64>(0)
        })?;
        polls += 1;
        thread::sleep(Duration::from_millis(50));
    }
    println!("Reader: polls={polls}, last_rowid={newest}");
    Ok(())
}
