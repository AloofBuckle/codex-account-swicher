use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn usage_event(model: &str, id: &str, input: u64, cached: u64, output: u64) -> Vec<Value> {
    vec![
        json!({"type": "turn_context", "payload": {"model": model}}),
        json!({"type": "response_item", "payload": {
            "type": "custom_tool_call", "call_id": id, "name": "functions.exec", "input": "{}"
        }}),
        json!({"type": "token_usage_record", "timestamp": "2026-10-08T11:00:00Z",
            "payload": {"thread_id": "test-thread", "response_id": id,
                "usage": {"input_tokens": input, "cached_input_tokens": cached,
                    "cache_write_input_tokens": 0, "output_tokens": output}
            }
        }),
    ]
}

fn run_usage(name: &str, flags: &[&str], jsonl: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cas"))
        .env("NO_COLOR", "1")
        .env("LANG", "zh_CN.UTF-8")
        .env("LC_ALL", "zh_CN.UTF-8")
        .arg(name)
        .args(flags)
        .arg(jsonl)
        .output()
        .expect("run CAS usage command")
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("UTF-8 usage output")
}

#[test]
fn summary_hides_details_but_detailed_and_json_preserve_everything() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tokens.jsonl");
    let mut lines = vec![json!({"type": "session_meta", "payload": {"id": "test-thread"}})];
    lines.extend(usage_event("gpt-6-sol", "call-1", 236_437, 197_888, 909));
    lines.extend(usage_event(
        "gpt-6.1-sol",
        "call-2",
        1_250_000,
        1_050_000,
        4_500,
    ));
    let mut contents = lines
        .into_iter()
        .map(|entry| serde_json::to_string(&entry).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    // Malformed input must remain available as a warning in Detailed and
    // JSON even though it is intentionally hidden from the Summary UI.
    contents.push_str("\n{\"type\":\"token_usage_record\",not valid json!\n");
    fs::write(&file, contents).unwrap();

    for alias in ["usage", "cost", "price"] {
        let summary = stdout(&run_usage(alias, &[], &file));
        assert_eq!(summary, stdout(&run_usage(alias, &["--summary"], &file)));
        let detailed_run = run_usage(alias, &["--detailed"], &file);
        let detailed = stdout(&detailed_run);
        let detailed_stderr = String::from_utf8(detailed_run.stderr).unwrap();

        assert!(!summary.contains("按模型："), "{alias}: {summary}");
        assert!(!summary.contains("分价："), "{alias}: {summary}");
        assert!(!summary.contains("按计价模式："), "{alias}: {summary}");
        assert!(!summary.contains("警告"), "{alias}: {summary}");
        assert!(summary.contains("输入=1.49M"), "{alias}: {summary}");
        assert!(summary.contains("缓存读取=1.25M"), "{alias}: {summary}");
        assert!(summary.contains("平均每工具用量："));
        assert!(summary.contains("缓存命中率="));
        assert!(summary.contains("总价："));
        assert!(summary.contains("已计价=2 / 2"));
        assert!(!summary.contains("按请求档位估算="), "{alias}: {summary}");

        assert!(detailed.contains("按模型："), "{alias}: {detailed}");
        assert!(detailed.contains("分价："), "{alias}: {detailed}");
        assert!(detailed.contains("按计价模式："), "{alias}: {detailed}");
        assert!(detailed.contains("订阅"), "{alias}: {detailed}");
        assert!(detailed.contains("API Key"), "{alias}: {detailed}");
        assert!(detailed.contains("按请求档位估算="), "{alias}: {detailed}");
        assert!(
            !detailed.contains("含未证实 API Key 的请求"),
            "{alias}: {detailed}"
        );
        assert!(!detailed.contains("请求日志已确认"), "{alias}: {detailed}");
        assert!(detailed.contains("输入=236437"), "{alias}: {detailed}");
        assert!(detailed.contains("输入=1250000"), "{alias}: {detailed}");
        assert!(
            detailed_stderr.contains("警告1:"),
            "{alias}: {detailed_stderr}"
        );
        assert!(detailed_stderr.contains("malformed"));

        let json_output = stdout(&run_usage(alias, &["--json"], &file));
        let parsed: Value = serde_json::from_str(&json_output).unwrap();
        assert_eq!(
            parsed,
            serde_json::from_str::<Value>(&stdout(&run_usage(
                alias,
                &["--json", "--summary"],
                &file
            )))
            .unwrap()
        );
        assert_eq!(
            parsed,
            serde_json::from_str::<Value>(&stdout(&run_usage(
                alias,
                &["--json", "--detailed"],
                &file
            )))
            .unwrap()
        );
        assert_eq!(parsed["warning_count"], 1);
        assert_eq!(parsed["responses"], 2);
        assert_eq!(parsed["pricing"]["tier_unpriced_responses"], 0);
        assert_eq!(
            parsed["pricing"]["estimated_usd"],
            parsed["pricing"]["standard_usd"]
        );
        assert_eq!(parsed["models"][0]["tokens"]["input_tokens"], 236_437);

        assert!(
            !run_usage(alias, &["--summary", "--detailed"], &file)
                .status
                .success()
        );
    }
}

#[test]
fn mixed_api_and_subscription_have_separate_standard_and_fast_prices() {
    let dir = tempfile::tempdir().unwrap();
    let codex_home = dir.path().join(".codex");
    fs::create_dir_all(&codex_home).unwrap();
    let path = codex_home.join("sessions/2026/10/20/rollout-mixed.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let response = |turn: &str, id: &str, timestamp: &str| {
        json!({
            "type":"token_usage_record","timestamp":timestamp,
            "payload":{
                "thread_id":"thread-a", "turn_id":turn, "response_id":id,
                "usage":{
                    "input_tokens":1_000_000,
                    "cached_input_tokens":600_000,
                    "cache_write_input_tokens":100_000,
                    "output_tokens":200_000
                }
            }
        })
    };
    let lines = [
        json!({"type":"session_meta","payload":{"id":"thread-a"}}),
        json!({"type":"event_msg","payload":{"type":"thread_settings_applied",
            "thread_settings":{"model":"gpt-6.1-sol","service_tier":"priority"}}}),
        response("turn-api", "response-api", "2026-10-20T03:00:20Z"),
        response("turn-sub", "response-sub", "2026-10-20T03:00:50Z"),
    ];
    fs::write(
        &path,
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();

    let db = rusqlite::Connection::open(codex_home.join("logs_2.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE logs (ts INTEGER NOT NULL, target TEXT NOT NULL, feedback_log_body TEXT);",
    )
    .unwrap();
    let message = "session_loop{thread_id=thread-a}:turn:run_sampling_request{turn_id=turn-api model=gpt-6.1-sol}:endpoint_session.execute_with{api.path=\"/responses\"}:endpoint=\"/responses\" auth_header_attached=true auth_mode=\"ApiKey\" auth_error=\"\"";
    db.execute(
        "INSERT INTO logs (ts,target,feedback_log_body) VALUES (?1,'feedback_tags',?2)",
        rusqlite::params![1792465219_i64, message],
    )
    .unwrap();
    drop(db);

    let run = |flags: &[&str]| -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_cas"))
            .env("CODEX_HOME", &codex_home)
            .env("NO_COLOR", "1")
            .env("LANG", "zh_CN.UTF-8")
            .env("LC_ALL", "zh_CN.UTF-8")
            .arg("usage")
            .args(flags)
            .arg(&path)
            .output()
            .unwrap();
        stdout(&output)
    };
    let json: Value = serde_json::from_str(&run(&["--json"])).unwrap();
    assert_eq!(json["responses"], 2);
    assert_eq!(json["pricing"]["standard_usd"], "7.68");
    assert_eq!(json["pricing"]["estimated_usd"], "16.79");
    assert_eq!(json["pricing"]["tier_unpriced_responses"], 0);
    assert_eq!(json["pricing"]["cache_write_premium_usd"], "0.1");
    let records = json["sessions"][0]["records"].as_array().unwrap();
    assert_eq!(records[0]["pricing_mode"], "api_key");
    assert_eq!(records[0]["price"]["standard_usd"], "4.82");
    assert_eq!(records[0]["price"]["estimated_usd"], "9.64");
    assert_eq!(records[1]["pricing_mode"], "subscription");
    assert_eq!(records[1]["price"]["standard_usd"], "2.86");
    assert_eq!(records[1]["price"]["estimated_usd"], "7.15");

    let modes = json["pricing"]["modes"].as_array().unwrap();
    let sub = modes.iter().find(|v| v["mode"] == "subscription").unwrap();
    let api = modes.iter().find(|v| v["mode"] == "api_key").unwrap();
    assert_eq!(sub["responses"], 1);
    assert_eq!(api["responses"], 1);
    assert_eq!(sub["standard_usd"], "2.86");
    assert_eq!(sub["estimated_usd"], "7.15");
    assert_eq!(api["standard_usd"], "4.82");
    assert_eq!(api["estimated_usd"], "9.64");

    let summary = run(&["--summary"]);
    let detailed = run(&["--detailed"]);
    assert!(summary.contains("标准费用=$7.68"), "{summary}");
    assert!(summary.contains("按请求档位估算=$16.79"), "{summary}");
    assert!(summary.contains("请求的服务档位："), "{summary}");
    assert!(!summary.contains("按计价模式："), "{summary}");
    assert!(!summary.contains("API Key"), "{summary}");
    assert!(detailed.contains("按计价模式："), "{detailed}");
    assert!(detailed.contains("API Key"), "{detailed}");
    assert!(detailed.contains("订阅"), "{detailed}");
    assert!(!detailed.contains("含未证实 API Key 的请求"), "{detailed}");
    assert!(!detailed.contains("请求日志已确认"), "{detailed}");
    assert!(detailed.contains("标准费用=$4.82"), "{detailed}");
    assert!(detailed.contains("标准费用=$2.86"), "{detailed}");
    assert!(detailed.contains("按请求档位估算=$9.64"), "{detailed}");
    assert!(detailed.contains("按请求档位估算=$7.15"), "{detailed}");
}

#[test]
fn unknown_requested_tier_is_reported_without_losing_standard_estimate() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("unknown-tier.jsonl");
    let mut lines = vec![json!({"type":"event_msg","payload":{
        "type":"thread_settings_applied",
        "thread_settings":{"model":"gpt-6.1-sol","service_tier":"new-unknown-tier"}
    }})];
    lines.extend(usage_event("gpt-6.1-sol", "resp", 1_000, 0, 100));
    fs::write(
        &file,
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();

    let parsed: Value =
        serde_json::from_str(&stdout(&run_usage("usage", &["--json"], &file))).unwrap();
    assert_eq!(parsed["pricing"]["standard_usd"], "0.003");
    assert_eq!(parsed["pricing"]["estimated_usd"], "0");
    assert_eq!(parsed["pricing"]["tier_unpriced_responses"], 1);
    let record = &parsed["sessions"][0]["records"][0];
    assert_eq!(record["requested_service_tier"], "new-unknown-tier");
    assert!(record["price"]["estimated_usd"].is_null());
    let summary = run_usage("usage", &["--summary"], &file);
    assert!(stdout(&summary).contains("标准费用=$0.003"));
    let stderr = String::from_utf8(summary.stderr).unwrap();
    assert!(stderr.contains("请求档位未计价=1"), "{stderr}");
}
