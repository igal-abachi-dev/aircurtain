use cel::{Context, Env, ExecutionError, RuntimeOptions, runtime::Deadline};
use serde_json::json;
use std::{
    hint::black_box,
    panic::catch_unwind,
    sync::Arc,
    time::{Duration, Instant},
};

fn glob(text: Arc<String>, pattern: Arc<String>) -> bool {
    let mut reachable = vec![false; text.chars().count() + 1];
    reachable[0] = true;
    for token in pattern.chars() {
        let mut next = vec![false; reachable.len()];
        next[0] = token == '*' && reachable[0];
        for (index, character) in text.chars().enumerate() {
            next[index + 1] = match token {
                '*' => reachable[index + 1] || next[index],
                '?' => reachable[index],
                literal => literal == character && reachable[index],
            };
        }
        reachable = next;
    }
    reachable[text.chars().count()]
}

fn main() {
    let mut env = Env::stdlib();
    env.set_options(RuntimeOptions::default().with_max_iterations(10_000_000));
    let env = Arc::new(env);
    let mut context = Context::with_env(Arc::clone(&env));
    context
        .add_variable("tool", json!({"name":"query"}))
        .unwrap();
    context
        .add_variable("args", json!({"limit":100,"sql":"SELECT id FROM demo"}))
        .unwrap();
    context.add_function("glob", glob).unwrap();

    for rule in [
        r#"tool.name == "query" && args.limit <= 1000"#,
        r#"glob(tool.name, "q*")"#,
        r#"has(args.limit)"#,
        r#"args.sql.matches("(?i)^select")"#,
        r#"has(args.missing)"#,
        r#"args.missing <= 100"#,
        r#"args.limit.matches("x")"#,
    ] {
        println!("{rule}: {:?}", env.compile(rule).unwrap().execute(&context));
    }

    let program = env.compile("rows.all(row, row > 0)").unwrap();
    let deadline;
    let mut timed = Context::with_env(Arc::clone(&env));
    timed.add_variable("rows", vec![1_i64; 100_000]).unwrap();
    let start = Instant::now();
    deadline = Deadline::after(Duration::from_millis(2));
    timed.set_interrupt(&deadline);
    let result = program.execute(&timed);
    println!(
        "2 ms budget: {result:?} after {:.3} ms",
        start.elapsed().as_secs_f64() * 1_000.0
    );
    assert!(matches!(result, Err(ExecutionError::Interrupted)));

    let mut rng = 0x29b5_c61a_5cb7_a4a9_u64;
    let mut panics = 0;
    let mut compiled = 0;
    for index in 0..10_000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        let input = match index {
            0 => format!("{}true{}", "(".repeat(80), ")".repeat(80)),
            1 => format!("\"{}\"", "x".repeat(64 * 1024)),
            index if index % 3 == 0 => format!("args.limit <= {}", rng % 3_000),
            index if index % 3 == 1 => format!("(has(args.limit) && args.limit <= {}", rng % 3_000),
            _ => format!("glob(tool.name, \"q{}*\"", rng % 3_000),
        };
        let trial = catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(program) = env.compile(&input) {
                let _ = program.execute(&context);
                return true;
            }
            false
        }));
        match trial {
            Ok(true) => compiled += 1,
            Ok(false) => {}
            Err(_) => panics += 1,
        }
    }
    println!("Robustness corpus: 10000 cases, {compiled} compiled, {panics} panics");
    assert_eq!(panics, 0);

    let programs: Vec<_> = (1000..1010)
        .map(|limit| {
            env.compile(&format!(r#"tool.name == "query" && args.limit <= {limit}"#))
                .unwrap()
        })
        .collect();
    let mut samples = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        let start = Instant::now();
        for program in &programs {
            assert_eq!(black_box(program.execute(&context)), Ok(true.into()));
        }
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!(
        "Ten-rule evaluation: p50={} ns, p99={} ns",
        samples[4999], samples[9899]
    );
}
