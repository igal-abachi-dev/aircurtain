//! E12-EN02-T02: pass@k, pass^k and latency percentiles (plan §11.3).

use std::time::Duration;

use ac_bench::score::{CaseScore, Latency, pass_at_k, pass_hat_k, suite_pass_hat_k};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}

#[test]
fn pass_hat_k_known_values() {
    assert!(close(pass_hat_k(10, 8, 5), 6720.0 / 30240.0));
    assert!(close(pass_hat_k(10, 8, 5), 0.222_222_222_222_222_2));
    assert_eq!(pass_hat_k(5, 5, 5), 1.0);
    assert_eq!(pass_hat_k(5, 4, 5), 0.0);
    assert!(close(pass_hat_k(10, 7, 1), 0.7));
}

#[test]
fn pass_at_k_known_values() {
    assert_eq!(pass_at_k(10, 8, 5), 1.0);
    assert!(close(pass_at_k(10, 1, 1), 0.1));
    assert_eq!(pass_at_k(10, 0, 5), 0.0);
    // 1 − C(7,3)/C(10,3) = 1 − 35/120.
    assert!(close(pass_at_k(10, 3, 3), 1.0 - 35.0 / 120.0));
}

#[test]
fn case_score_and_suite_mean() {
    let mut passed = vec![true; 8];
    passed.extend([false, false]);
    let score = CaseScore::new(&passed, &[]);
    assert_eq!((score.n, score.c), (10, 8));
    assert!(close(score.pass_at_1, 0.8));
    assert_eq!(score.by_k.len(), 10);
    assert!(close(score.by_k[4].pass_hat_k, 6720.0 / 30240.0));
    let perfect = CaseScore::new(&[true; 10], &[]);
    let suite = suite_pass_hat_k([&score, &perfect], 5);
    assert!(close(suite, (6720.0 / 30240.0 + 1.0) / 2.0));
}

#[test]
fn latency_percentiles() {
    let samples: Vec<Duration> = (1..=100).map(Duration::from_millis).collect();
    let latency = Latency::of(&samples);
    let near = |value: Option<f64>, want: f64| (value.unwrap() - want).abs() <= want * 0.01;
    assert!(near(latency.p50, 50.0), "{latency:?}");
    assert!(near(latency.p95, 95.0), "{latency:?}");
    assert!(near(latency.p99, 99.0), "{latency:?}");
    assert_eq!(Latency::of(&[]), Latency::default());
    assert_eq!(Latency::redacted().p95, None);
}
