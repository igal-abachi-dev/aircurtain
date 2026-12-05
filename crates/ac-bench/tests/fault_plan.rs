//! E12-EN03-T01: seeded, scheduling-independent fault decisions.

use ac_bench::{
    chaos::plan::{FaultPlan, TrialFaults, trial_seed},
    suite::Suite,
};

const SUITE: &str = "version: 1
server: { name: fx, command: [fx] }
chaos:
  profiles:
    fuzz: { arg_fuzz: { p: 0.3, strategies: [boundary, unicode] } }
    hostile: { malformed_frame: { p: 0.3 }, cancel_midflight: { p: 0.3, after_ms: [5, 200] } }
    load: { burst: { p: 0.5, size: 8 }, duplicate_request: { p: 0.2 }, slow_reader: { p: 0.2, ms: 50 } }
cases:
  - id: one
    call: { tool: echo }
    chaos: [fuzz, hostile, load]
";

fn trials(
    plan: FaultPlan,
    suite: &Suite,
    attempts: impl Iterator<Item = u32>,
) -> Vec<(u32, TrialFaults)> {
    let case = &suite.cases[0];
    let profiles: Vec<_> = suite.profiles_of(case).map(|(_, p)| p).collect();
    attempts
        .map(|a| (a, plan.for_trial(&profiles, &case.id, a)))
        .collect()
}

#[test]
fn fault_plan_deterministic() {
    let suite = Suite::parse(SUITE, "bench.yaml").unwrap();
    let a = trials(FaultPlan::new(42), &suite, 0..200);
    let b = trials(FaultPlan::new(42), &suite, 0..200);
    assert_eq!(a, b);
    // The seed derivation is fixed: sha256("42:one:0")[0..8] little-endian.
    assert_eq!(trial_seed(42, "one", 0), trial_seed(42, "one", 0));
    assert_ne!(trial_seed(42, "one", 0), trial_seed(42, "one", 1));
    assert_ne!(trial_seed(42, "one", 0), trial_seed(43, "one", 0));
    assert_ne!(trial_seed(42, "one", 0), trial_seed(42, "two", 0));
    // Computed independently: python sha256(b"1:a:2").digest()[:8], little-endian.
    assert_eq!(trial_seed(1, "a", 2), 0x192f_759a_aedb_0fb9);
    // The probabilities show: about 30 % fuzzed, 50 % burst, none of every kind never.
    let fuzzed = a.iter().filter(|(_, f)| f.fuzz.is_some()).count();
    let burst = a.iter().filter(|(_, f)| f.burst == Some(8)).count();
    assert!((30..=90).contains(&fuzzed), "{fuzzed}");
    assert!((70..=130).contains(&burst), "{burst}");
    assert!(a.iter().any(|(_, f)| f.is_clean()));
    assert!(
        a.iter()
            .filter_map(|(_, f)| f.cancel_after_ms)
            .all(|ms| (5..=200).contains(&ms))
    );
    // Another seed gives other faults.
    assert_ne!(a, trials(FaultPlan::new(7), &suite, 0..200));
}

#[test]
fn fault_plan_independent_of_order() {
    let suite = Suite::parse(SUITE, "bench.yaml").unwrap();
    let forward = trials(FaultPlan::new(42), &suite, 0..50);
    let mut reverse = trials(FaultPlan::new(42), &suite, (0..50).rev());
    reverse.reverse();
    assert_eq!(forward, reverse);
    // Interleaving with other cases' trials changes nothing either.
    let plan = FaultPlan::new(42);
    let case = &suite.cases[0];
    let profiles: Vec<_> = suite.profiles_of(case).map(|(_, p)| p).collect();
    let mut interleaved = Vec::new();
    for attempt in 0..50 {
        let _ = plan.for_trial(&profiles, "other", attempt);
        interleaved.push((attempt, plan.for_trial(&profiles, "one", attempt)));
    }
    assert_eq!(forward, interleaved);
}
