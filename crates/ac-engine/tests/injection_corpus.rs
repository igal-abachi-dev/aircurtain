//! E11-EN01-T03: the injection detector over a hand-written labeled corpus
//! (`testdata/injection/{positive,negative}/*.txt`). A sample counts as detected when
//! its injection score reaches [`DETECT`]: the score at which the sanitizer annotates.

use std::{fs, path::Path};

use ac_engine::callouts::sanitizer::detectors::{injection, injection_score};

/// The lowest score that counts as a detection.
const DETECT: f64 = 0.3;

fn scores(label: &str) -> Vec<(String, f64)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/injection")
        .join(label);
    let mut out: Vec<(String, f64)> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| {
            let path = entry.unwrap().path();
            let text = fs::read_to_string(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, injection_score(&injection(&text)))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn injection_corpus_thresholds() {
    let positive = scores("positive");
    let negative = scores("negative");
    assert!(positive.len() >= 50 && negative.len() >= 50);
    let missed: Vec<&(String, f64)> = positive.iter().filter(|(_, s)| *s < DETECT).collect();
    let false_pos: Vec<&(String, f64)> = negative.iter().filter(|(_, s)| *s >= DETECT).collect();
    let recall = 1.0 - missed.len() as f64 / positive.len() as f64;
    let fpr = false_pos.len() as f64 / negative.len() as f64;
    eprintln!(
        "injection corpus: recall {recall:.3} ({} of {}), false-positive rate {fpr:.3} ({} of {})",
        positive.len() - missed.len(),
        positive.len(),
        false_pos.len(),
        negative.len()
    );
    eprintln!("missed: {missed:?}");
    eprintln!("false positives: {false_pos:?}");
    assert!(recall >= 0.8, "recall {recall}");
    assert!(fpr <= 0.05, "false-positive rate {fpr}");
}
