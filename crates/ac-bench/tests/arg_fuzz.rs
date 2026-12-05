//! E12-EN03-T02: the schema-aware argument fuzzer.

use ac_bench::{
    chaos::fuzz::{OVERSIZE_BYTES, UNKNOWN_KEY, mutate},
    suite::FuzzStrategy,
};
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde_json::{Value, json};

fn schema() -> Value {
    json!({"type": "object", "required": ["query", "limit"], "properties": {
        "query": {"type": "string", "maxLength": 8},
        "limit": {"type": "integer", "minimum": 1, "maximum": 100},
        "verbose": {"type": "boolean"}
    }})
}

fn args() -> Value {
    json!({"query": "users", "limit": 10, "verbose": false})
}

#[test]
fn fuzzer_each_strategy_changes_args() {
    for strategy in FuzzStrategy::ALL {
        for seed in 0..25 {
            let mut rng = ChaCha8Rng::seed_from_u64(seed);
            let (mutated, mutation) = mutate(&schema(), &args(), &mut rng, &[strategy]);
            assert_ne!(mutated, args(), "{strategy:?} seed {seed}");
            assert_eq!(mutation.strategy, strategy);
            assert!(mutation.pointer.starts_with('/'));
            let touched = mutation.pointer.trim_start_matches('/');
            match strategy {
                FuzzStrategy::Boundary => {
                    let value = &mutated[touched];
                    let ok = [json!(0), json!(101), json!(""), json!("xxxxxxxxx")].contains(value);
                    assert!(ok, "boundary value {value} for {touched}");
                }
                FuzzStrategy::TypeConfusion => {
                    let before = &args()[touched];
                    let after = &mutated[touched];
                    let same_type = std::mem::discriminant(before) == std::mem::discriminant(after);
                    assert!(!same_type || after.is_object(), "{before} -> {after}");
                }
                FuzzStrategy::Unicode => {
                    let text = mutated["query"].as_str().unwrap();
                    assert!(!text.is_ascii(), "{text:?}");
                    assert_eq!(touched, "query");
                }
                FuzzStrategy::Oversize => {
                    assert_eq!(mutated["query"].as_str().unwrap().len(), OVERSIZE_BYTES);
                }
                FuzzStrategy::MissingRequired => {
                    assert!(mutated.get(touched).is_none());
                    assert!(["query", "limit"].contains(&touched));
                }
                FuzzStrategy::UnknownProps => {
                    assert_eq!(mutated[UNKNOWN_KEY], 1);
                }
            }
            assert!(
                mutation
                    .label()
                    .starts_with(&format!("arg_fuzz:{}@", strategy.as_str()))
            );
        }
    }
    // Nothing to work on: a schema without properties still changes the arguments.
    let mut rng = ChaCha8Rng::seed_from_u64(1);
    let (mutated, mutation) = mutate(
        &json!({"type": "object"}),
        &json!({}),
        &mut rng,
        &[FuzzStrategy::Boundary],
    );
    assert_eq!(mutated[UNKNOWN_KEY], 1);
    assert!(mutation.detail.contains("nothing to change"));
}

#[test]
fn fuzzer_deterministic_with_seed() {
    let run = |seed: u64| {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        (0..50)
            .map(|_| mutate(&schema(), &args(), &mut rng, &[]))
            .map(|(v, m)| {
                (
                    if m.strategy == FuzzStrategy::Oversize {
                        json!("<1 MiB>")
                    } else {
                        v
                    },
                    m,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run(42), run(42));
    assert_ne!(run(42), run(43));
    // Every strategy shows up over 50 draws with all strategies allowed.
    let seen: std::collections::HashSet<_> = run(42).into_iter().map(|(_, m)| m.strategy).collect();
    assert_eq!(seen.len(), FuzzStrategy::ALL.len());
}
