use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use serde_json::{Value, json};
use std::{hint::black_box, time::Duration};

fn frame(bytes: usize) -> Vec<u8> {
    let mut frame = json!({"jsonrpc":"2.0","id":1,"result":{"tools":[],"_meta":{"padding":""}}});
    let tools = frame["result"]["tools"].as_array_mut().unwrap();
    for index in 0..(bytes / 700).min(2_000) {
        tools.push(json!({
            "name": format!("read_article_{index}"),
            "description": "Read one article with the supplied ID. Results are returned as text.",
            "inputSchema": {"type":"object","properties":{
                "id":{"type":"string","description":"Stable ID of the article to retrieve"},
                "language":{"type":"string","default":"en"}
            },"required":["id"]}
        }));
    }
    let base = serde_json::to_vec(&frame).unwrap().len();
    frame["result"]["_meta"]["padding"] = Value::String("x".repeat(bytes - base));
    let serialized = serde_json::to_vec(&frame).unwrap();
    assert_eq!(serialized.len(), bytes);
    serialized
}

fn compare(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("json");
    for bytes in [1_024, 65_536, 1_048_576, 16_777_216] {
        let input = frame(bytes);
        group.throughput(Throughput::Bytes(bytes as u64));
        group.bench_with_input(BenchmarkId::new("plain", bytes), &input, |b, input| {
            b.iter(|| serde_json::from_slice::<Value>(black_box(input)).unwrap());
        });
        group.bench_with_input(BenchmarkId::new("strict", bytes), &input, |b, input| {
            b.iter(|| strictjson_spike::from_slice(black_box(input)).unwrap());
        });
    }
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20).warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2));
    targets = compare
}
criterion_main!(benches);
