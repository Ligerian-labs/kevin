//! Reproducible benchmark for [`Redactor::redact_str`] — the redaction hot
//! path applied to every transcript line, log field, event payload and memory
//! content (`plan/09-security.md` §Redaction).
//!
//! Run on any branch with:
//!
//! ```sh
//! cargo run --release --example redact_bench -p kevin-telemetry
//! ```
//!
//! The workload mimics real Kevin traffic: JSONL transcript lines emitted by
//! the worker adapters (claude/codex/pi/opencode `stream-json` output), log
//! field values, and event payloads. The vast majority of lines carry no
//! secret (redaction is a safety net, not the common case); ~5% do. A separate
//! workload registers runtime secrets so the `apply_secrets` scan is exercised
//! too.
//!
//! Reports warm-up + N measured iterations with median / mean / min / max.
//! Under heavy system load, prefer the `min` column: it is the least-contended
//! sample and the most stable across runs.

use std::time::{Duration, Instant};

use kevin_telemetry::Redactor;

/// Number of measured iterations (after warm-up).
const ITERATIONS: u32 = 25;
/// Warm-up iterations (not recorded).
const WARMUP: u32 = 5;
/// Lines processed per iteration.
const LINES_PER_ITER: usize = 2_000;

/// Builds a realistic corpus of transcript/log lines: mostly clean JSONL from
/// agent CLIs, with ~5% of lines carrying a secret (redaction is a safety
/// net; production transcripts rarely contain secrets).
fn build_corpus() -> Vec<String> {
    let mut lines = Vec::with_capacity(LINES_PER_ITER);
    for i in 0..LINES_PER_ITER {
        let line = match i % 20 {
            // ~5% of lines carry a secret of some kind (1 in 20).
            0 => format!(
                r#"{{"type":"assistant","message":{{"id":"m{i}","content":[{{"type":"text","text":"Reading file with ANTHROPIC_API_KEY=sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789 in it"}}]}}}}"#
            ),
            1 => format!(
                r#"{{"type":"result","subtype":"error","result":"request failed: postgres://kevin:kevin-secret@localhost:5433/kevin connection refused","session_id":"sess-{i}"}}"#
            ),
            // The remaining ~90% are clean lines — the common case.
            _ => clean_line(i),
        };
        lines.push(line);
    }
    lines
}

/// A clean JSONL transcript line of realistic size (~300–600 bytes), the kind
/// the supervisor writes to the transcript and the redactor scans.
fn clean_line(i: usize) -> String {
    match i % 5 {
        0 => format!(
            r#"{{"type":"assistant","message":{{"id":"msg_{i:04}","content":[{{"type":"thinking","thinking":"Let me analyze the codebase structure and understand the event-driven architecture before making changes. I need to check the domain model, the store layer, and the bus dispatch mechanism."}},{{"type":"tool_use","id":"toolu_{i:04}","name":"Read","input":{{"file_path":"/workspace/crates/kevin-domain/src/aggregate.rs","offset":0,"limit":200}}}}],"usage":{{"input_tokens":{},"output_tokens":{},"cache_read_input_tokens":8000,"cache_creation_input_tokens":2000}}}}}}"#,
            1200 + i,
            45 + i
        ),
        1 => format!(
            r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"toolu_{i:04}","content":"     1\t//! Aggregate root base (`plan/02-domain-model.md`).\n     2\t//!\n     3\t//! Every aggregate implements [`Aggregate`]: a `handle` that turns a\n     4\t//! command into events and an `apply` that folds events into state.\n     5\tpub trait Aggregate: Default {{\n     6\t    type Command;\n     7\t    type Event;\n     8\t    type State;\n     9\t    fn handle(&self, cmd: Self::Command) -> Result<Vec<Self::Event>, DomainError>;\n    10\t    fn apply(&mut self, event: Self::Event);\n    11\t}}","is_error":false}}]}}}}"#
        ),
        2 => format!(
            r#"{{"type":"assistant","message":{{"id":"msg_{i:04}","content":[{{"type":"text","text":"I see the structure now. The aggregate pattern uses event sourcing with a command handler that validates and produces events, then an apply method that mutates state. Let me look at how the event store persists these."}}],"usage":{{"input_tokens":{},"output_tokens":{}}}}}}}"#,
            3400 + i,
            120 + i
        ),
        3 => format!(
            r#"{{"type":"assistant","message":{{"id":"msg_{i:04}","content":[{{"type":"tool_use","id":"toolu_{i:04}","name":"Grep","input":{{"pattern":"pub async fn","path":"/workspace/crates/kevin-store/src","glob":"*.rs","output_mode":"content","-n":true}}}}]}}}}"#
        ),
        _ => format!(
            r#"{{"type":"result","subtype":"success","is_error":false,"session_id":"sess-{i:04}","result":"Implemented the feature. All tests pass.","duration_ms":{},"total_cost_usd":0.00123}}"#,
            4000 + i
        ),
    }
}

/// A corpus of log-field values (shorter strings, also very common).
fn build_log_fields() -> Vec<String> {
    (0..LINES_PER_ITER)
        .map(|i| match i % 10 {
            0 => format!("spawning worker process pid={} cwd=/workspace/run-{i}", 1000 + i),
            1 => format!("route selected kind=implement policy=thompson model_alias=sonnet5-claude explored=false attempt={i}"),
            2 => "API error: rate limit exceeded for key sk-proj-AbCdEfGhIjKlMnOp1234, retrying".to_string(),
            _ => format!("task attempt completed run_id=01910000-0000-7000-8000-{i:012} status=ok duration_ms={}", 500 + i),
        })
        .collect()
}

fn bench<F>(name: &str, mut f: F) -> BenchResult
where
    F: FnMut(),
{
    // Warm-up.
    for _ in 0..WARMUP {
        f();
    }
    let mut samples = Vec::with_capacity(ITERATIONS as usize);
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        f();
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    let mean = samples.iter().sum::<Duration>() / u32::try_from(samples.len()).unwrap_or(u32::MAX);
    let min = samples[0];
    let max = samples[samples.len() - 1];
    let result = BenchResult {
        name: name.to_owned(),
        median,
        mean,
        min,
        max,
    };
    println!(
        "{:<44} median={:>10.3?} mean={:>10.3?} min={:>10.3?} max={:>10.3?}",
        result.name, result.median, result.mean, result.min, result.max
    );
    result
}

struct BenchResult {
    name: String,
    median: Duration,
    mean: Duration,
    min: Duration,
    #[allow(dead_code)]
    max: Duration,
}

fn main() {
    println!(
        "redact_bench — {LINES_PER_ITER} lines/iter, {WARMUP} warm-up + {ITERATIONS} measured iterations"
    );
    println!();

    let corpus = build_corpus();
    let log_fields = build_log_fields();

    // --- Workload 1: transcript lines (~5% secrets), no registered secrets ---
    let redactor = Redactor::default();
    let r1 = bench("transcript lines (~5% secrets)", || {
        for line in &corpus {
            std::hint::black_box(redactor.redact_str(std::hint::black_box(line)));
        }
    });

    // --- Workload 2: log field values, no registered secrets ---
    let redactor = Redactor::default();
    let r2 = bench("log field values", || {
        for field in &log_fields {
            std::hint::black_box(redactor.redact_str(std::hint::black_box(field)));
        }
    });

    // --- Workload 3: transcript lines WITH registered runtime secrets ---
    // Exercises the apply_secrets scan path on top of the pattern pass.
    let redactor = Redactor::default();
    redactor.register_secret("hunter2-token-value-abcdef");
    redactor.register_secret("my-runtime-api-token-12345");
    let corpus_with_secrets: Vec<String> = corpus
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if i % 7 == 0 {
                format!("{line} token=hunter2-token-value-abcdef")
            } else {
                line.clone()
            }
        })
        .collect();
    let r3 = bench("transcript lines (2 secrets registered)", || {
        for line in &corpus_with_secrets {
            std::hint::black_box(redactor.redact_str(std::hint::black_box(line)));
        }
    });

    // --- Workload 4: clean-only lines (the purest common case) ---
    let clean_corpus: Vec<String> = (0..LINES_PER_ITER).map(clean_line).collect();
    let redactor = Redactor::default();
    let r4 = bench("clean-only lines (no secrets anywhere)", || {
        for line in &clean_corpus {
            std::hint::black_box(redactor.redact_str(std::hint::black_box(line)));
        }
    });

    println!();
    println!("Summary (min — most stable under load):");
    println!("  {:<44} {:>10.3?}", r1.name, r1.min);
    println!("  {:<44} {:>10.3?}", r2.name, r2.min);
    println!("  {:<44} {:>10.3?}", r3.name, r3.min);
    println!("  {:<44} {:>10.3?}", r4.name, r4.min);
    println!();
    println!("Summary (median):");
    println!("  {:<44} {:>10.3?}", r1.name, r1.median);
    println!("  {:<44} {:>10.3?}", r2.name, r2.median);
    println!("  {:<44} {:>10.3?}", r3.name, r3.median);
    println!("  {:<44} {:>10.3?}", r4.name, r4.median);
}
