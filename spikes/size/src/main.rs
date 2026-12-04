use axum::{Router, extract::State, http::StatusCode, routing::get};
use cel::{Context, Program};
use rusqlite::Connection;
use rust_embed::RustEmbed;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlparser::{dialect::PostgreSqlDialect, parser::Parser};
use std::{hint::black_box, time::Instant};

#[derive(RustEmbed)]
#[folder = "$AC_SIZE_DIST"]
struct Assets;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(sql) = std::env::args().nth(1) {
        exercise(&sql).await?;
    } else {
        benchmark()?;
    }
    Ok(())
}

async fn exercise(sql: &str) -> Result<(), Box<dyn std::error::Error>> {
    let statements = Parser::parse_sql(&PostgreSqlDialect {}, sql)?;
    let yaml: Value = serde_saphyr::from_str("version: 1\nmode: enforce")?;
    let schema = jsonschema::validator_for(&json!({"type":"object","required":["mode"]}))?;
    assert!(schema.is_valid(&yaml));
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE VIRTUAL TABLE catalog USING fts5(name); INSERT INTO catalog VALUES ('demo');",
    )?;
    let count: i64 = db.query_row("SELECT count(*) FROM catalog", [], |row| row.get(0))?;
    let mut context = Context::default();
    context.add_variable("count", count)?;
    let result = Program::compile("count > 0")?.execute(&context)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?;
    let summary = format!(
        "{result:?} {} {}",
        statements.len(),
        unicode_security::skeleton(sql).collect::<String>()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = Router::new().route("/", get(asset)).with_state(summary);
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let response = client
        .get(format!("http://{address}/"))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(response.bytes().await?.len(), 500_000);
    server.abort();
    println!("All runtime libraries exercised");
    Ok(())
}

async fn asset(State(summary): State<String>) -> Result<Vec<u8>, StatusCode> {
    black_box(summary);
    Assets::get("bundle.js")
        .map(|asset| asset.data.into_owned())
        .ok_or(StatusCode::NOT_FOUND)
}

fn benchmark() -> Result<(), Box<dyn std::error::Error>> {
    let tools: Vec<_> = (0..100).map(|index| json!({
        "name": format!("query_{index}"),
        "description": "Read demo records by ID",
        "inputSchema": {"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}
    })).collect();
    let bytes = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"result":{"tools":tools}}))?;
    let mut samples = Vec::with_capacity(10_000);
    for _ in 0..10_000 {
        let start = Instant::now();
        let value: Value = serde_json::from_slice(black_box(&bytes))?;
        let digest = Sha256::digest(serde_json::to_vec(&value)?);
        black_box(digest);
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!(
        "100 tools, {} bytes: p50={} ns, p99={} ns",
        bytes.len(),
        samples[4999],
        samples[9899]
    );
    Ok(())
}
