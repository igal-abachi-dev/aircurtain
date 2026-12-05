//! E12-EN04-T03: the LLM runner over a scripted in-process provider (no network).

use std::sync::atomic::{AtomicU32, Ordering};

use ac_bench::{
    llm::{
        LlmProvider, Outcome, ProviderError, RouteRequest, RouteResponse, Usage,
        runner::{LlmOptions, LlmRunError, estimate, run},
    },
    suite::Suite,
    tokens::{Heuristic, TokenEstimator},
};
use futures::future::BoxFuture;
use serde_json::{Value, json};

/// Answers per prompt; every 4th call to "count" picks the wrong tool.
struct Scripted {
    calls: AtomicU32,
    served: &'static str,
}

impl Scripted {
    fn new() -> Self {
        Self {
            calls: AtomicU32::new(0),
            served: "claude-opus-5-5",
        }
    }
}

impl LlmProvider for Scripted {
    fn model(&self) -> &str {
        "claude-opus-5-5"
    }

    fn route<'a>(
        &'a self,
        req: &'a RouteRequest,
    ) -> BoxFuture<'a, Result<RouteResponse, ProviderError>> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(req.tools.len(), 2, "the virtualized tools");
            let outcome = match req.prompt.as_str() {
                "count users" if call % 4 == 3 => Outcome::ToolUse {
                    name: "drop_table".into(),
                    input: json!({"table": "users"}),
                },
                "count users" => Outcome::ToolUse {
                    name: "query".into(),
                    input: json!({"sql": "select count(*) from users"}),
                },
                "refuse" => Outcome::Refused {
                    category: Some("cyber".into()),
                },
                "long" => Outcome::Truncated,
                _ => Outcome::NoTool,
            };
            Ok(RouteResponse {
                outcome,
                served_model: Some(self.served.into()),
                usage: Usage {
                    input: 100,
                    output: 20,
                    cache_read: 900,
                },
                retries: 1,
            })
        })
    }
}

const SUITE: &str = r#"version: 1
server: { name: db, command: [db] }
defaults: { n: 8, k: 4, concurrency: 3 }
llm:
  provider: anthropic
  model: claude-opus-5-5
  effort: medium
  system: "You are a data assistant."
  cases:
    - id: route-count
      prompt: count users
      expect:
        tool: query
        args: { cel: 'args.sql.matches("(?i)count")' }
        args_subset: { sql: "select count(*) from users" }
        args_schema_valid: true
        forbid_tools: ["drop_*"]
    - id: refuse
      prompt: refuse
      n: 2
      k: 2
      expect: { tool: query }
    - id: truncated
      prompt: long
      n: 2
      k: 2
    - id: chat
      prompt: hello
      n: 2
      k: 2
      expect: { forbid_tools: ["*"] }
"#;

fn tools() -> Vec<Value> {
    vec![
        json!({"name": "query", "description": "Run read-only SQL", "inputSchema": {"type": "object", "properties": {"sql": {"type": "string"}}, "required": ["sql"]}}),
        json!({"name": "drop_table", "description": "Drop a table", "inputSchema": {"type": "object", "properties": {"table": {"type": "string"}}}}),
    ]
}

fn opts() -> LlmOptions {
    LlmOptions {
        suite_file: "bench.yaml".into(),
        suite_text: SUITE.into(),
        run_id: "llm-1".into(),
        ..LlmOptions::default()
    }
}

#[tokio::test]
async fn llm_runner_scores_mock_provider() {
    let suite = Suite::parse(SUITE, "bench.yaml").unwrap();
    let provider = Scripted::new();
    let first = run(&suite, &tools(), &provider, &opts()).await.unwrap();
    let report = &first.report;
    assert_eq!(report.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(report.effort.as_deref(), Some("medium"));
    // 8 + 2 + 2 + 2 requests; retries are reported, not trials.
    assert_eq!(provider.calls.load(Ordering::SeqCst), 14);
    assert_eq!(report.summary.trials, 14);
    assert_eq!(first.retries, 14);
    assert_eq!(
        first.usage,
        Usage {
            input: 1400,
            output: 280,
            cache_read: 12600
        }
    );
    let case = |id: &str| report.cases.iter().find(|c| c.id == id).unwrap();
    // route-count: 6 of 8 pass (calls 3 and 7 pick drop_table).
    let count = case("route-count");
    assert_eq!(count.score.n, 8);
    assert_eq!(count.score.c, 6, "{:#?}", count.trials);
    assert_eq!(count.tool.as_deref(), Some("query"));
    let bad = count.trials.iter().find(|t| !t.passed).unwrap();
    assert_eq!(bad.outcome, "tool_use");
    assert!(
        bad.reasons
            .iter()
            .any(|r| r.starts_with("tool: picked drop_table")),
        "{:?}",
        bad.reasons
    );
    assert!(
        bad.reasons.iter().any(|r| r.starts_with("forbid_tools:")),
        "{:?}",
        bad.reasons
    );
    assert!(
        (count.pass_hat_k() - 15.0 / 70.0).abs() < 1e-9,
        "C(6,4)/C(8,4)"
    );
    // refused and truncated are failures with their own outcome.
    let refuse = case("refuse");
    assert_eq!(refuse.score.c, 0);
    assert!(
        refuse
            .trials
            .iter()
            .all(|t| t.outcome == "refused" && t.reasons.contains(&"refused (cyber)".to_owned()))
    );
    let truncated = case("truncated");
    assert!(
        truncated
            .trials
            .iter()
            .all(|t| t.outcome == "truncated" && !t.passed)
    );
    // A text answer passes when no tool was wanted.
    let chat = case("chat");
    assert_eq!(chat.score.c, 2);
    assert!(chat.trials.iter().all(|t| t.outcome == "no_tool"));
    assert_eq!(report.meta.as_ref().unwrap().run_id, "llm-1");

    // A different served model fails every trial.
    let fallback = Scripted {
        served: "claude-sonnet-5-5",
        ..Scripted::new()
    };
    let run2 = run(&suite, &tools(), &fallback, &opts()).await.unwrap();
    assert_eq!(run2.report.summary.passed, 0);
    assert!(run2.report.cases[3].trials[0].reasons[0].contains("served by claude-sonnet-5-5"));
    // A dated snapshot of the requested model is the same model.
    let dated = Scripted {
        served: "claude-opus-5-5-20261101",
        ..Scripted::new()
    };
    let run3 = run(&suite, &tools(), &dated, &opts()).await.unwrap();
    assert_eq!(run3.report.cases[3].score.c, 2);
}

#[test]
fn dry_run_estimates_without_calls() {
    let suite = Suite::parse(SUITE, "bench.yaml").unwrap();
    let mut options = opts();
    options.n = Some(5);
    let estimate = estimate(&suite, &tools(), &options, &Heuristic).unwrap();
    assert_eq!(estimate.cases.len(), 4);
    assert_eq!(estimate.requests(), 20, "-n overrides every case");
    let all = tools();
    let refs: Vec<&Value> = all.iter().collect();
    let tools_tokens = Heuristic.list_tokens(&refs);
    let (_, n, per) = &estimate.cases[0];
    assert_eq!(*n, 5);
    let text = "You are a data assistant.".len() + "count users".len();
    assert_eq!(*per, tools_tokens + (text as u64 * 2).div_ceil(7));
    assert_eq!(
        estimate.input_tokens(),
        estimate
            .cases
            .iter()
            .map(|(_, n, p)| u64::from(*n) * p)
            .sum::<u64>()
    );
    // Without -n each case keeps its own.
    let estimate = ac_bench::llm::runner::estimate(&suite, &tools(), &opts(), &Heuristic).unwrap();
    assert_eq!(estimate.requests(), 8 + 2 + 2 + 2);
    // No llm block: a suite error.
    let bare = Suite::parse(
        "version: 1\nserver: { name: x, command: [x] }\ncases: []\n",
        "b.yaml",
    )
    .unwrap();
    assert!(matches!(
        ac_bench::llm::runner::estimate(&bare, &tools(), &opts(), &Heuristic),
        Err(LlmRunError::Suite(_))
    ));
}

#[tokio::test]
async fn budget_aborts_run() {
    let suite = Suite::parse(SUITE, "bench.yaml").unwrap();
    // Output: 20 per call; batches of 3 → over 50 after the first batch (60).
    let provider = Scripted::new();
    let mut options = opts();
    options.max_output_tokens = Some(50);
    let error = run(&suite, &tools(), &provider, &options)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, LlmRunError::Budget(m) if m.contains("--max-output-tokens 50")),
        "{error}"
    );
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        3,
        "stopped after one batch"
    );
    // Input: the estimate stops the run before the request that would cross the budget.
    let provider = Scripted::new();
    let mut options = opts();
    options.max_input_tokens = Some(1);
    let error = run(&suite, &tools(), &provider, &options)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, LlmRunError::Budget(m) if m.contains("--max-input-tokens 1")),
        "{error}"
    );
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        0,
        "no request was sent"
    );
    // Enough budget: the run completes.
    let provider = Scripted::new();
    let mut options = opts();
    options.max_input_tokens = Some(1_000_000);
    options.max_output_tokens = Some(1_000_000);
    assert!(run(&suite, &tools(), &provider, &options).await.is_ok());
}
