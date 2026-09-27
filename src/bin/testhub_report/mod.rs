//! testhub-report（plan42 P2）：夜巡产物上报 CLI。
//! 数据面 100% DSQP 原生协议（POST /dsqp：insert 数组批量 / select / delete / upsert）。
//! 铁律：网络失败只 WARN 不阻断夜巡（exit 0）——transcript（watch_session.log）是原始事实源。
//!
//! 用法：
//!   testhub-report --run-id 2026-09-03T19:00-nightly \
//!       [--artifact tpch=benches/reports/tpch_report.md] \
//!       [--artifact census=target/execution_report.json] \
//!       [--artifact mutants=mutants.out/outcomes.json] \
//!       [--artifact fuzz=benches/reports/watch_session.log] \
//!       [--task <task_name>] [--git-rev <rev>] \
//!       [--endpoint http://192.168.4.102:3947/dsqp] [--api-key-env PKS_SERVER_API_KEY]
//!   # P3 §九 基线回写（可与上报同call，也可独立）：
//!   testhub-report --update-baseline [--min-samples 5]
//!   # P3 §十 failures 台账（任务命令非零退出/产物缺失/适配失败 → 落表）：
//!   testhub-report --run-id <id> --task tpch --task-failed "exit code 101" [--failure-kind exec]
//!
//! 协议事实（P1 实测，见 plan42 §五/§六）：
//! - /dsqp v2 路由无 bulk_insert —— 批量用 {operation:"insert", data:[...数组]}（原生批量，单次提交等价 W8）
//! - 鉴权 Bearer（PKS_SERVER_API_KEY，回环也强制）
//! - 本机 loopback 被环境级黑洞，默认端点走 LAN-IP
//! - task_metrics / failures 无主键 —— 幂等 = 先 delete(run_id+task_name) 再 insert
//! - reqwest 必须 no_proxy()：本机 clash 死代理会黑洞 LAN-IP 请求

use std::env;
use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

// ── 行模型（§五 schema）──────────────────────────────────────────────

#[derive(Clone)]
struct MetricRow {
    run_id: String,
    task_name: String,
    case_name: String,
    metric_name: String,
    metric_value: f64,
}

impl MetricRow {
    fn to_json(&self, recorded_ts: i64) -> Value {
        json!({
            "run_id": self.run_id,
            "task_name": self.task_name,
            "case_name": self.case_name,
            "metric_name": self.metric_name,
            "metric_value": self.metric_value,
            "recorded_ts": recorded_ts,
        })
    }
}

#[derive(Clone)]
struct FailureRow {
    run_id: String,
    case_name: String,
    kind: String, // parse|exec|assert|timeout|other
    detail: String,
}

impl FailureRow {
    fn to_json(&self) -> Value {
        json!({
            "run_id": self.run_id,
            "case_name": self.case_name,
            "kind": self.kind,
            "detail": self.detail,
        })
    }
}

/// 一个适配器的产出：一个 test_runs 行素材 + N 条 metrics + N 条 failures。
struct TaskOutcome {
    task_name: String,
    status: String,     // success|failed|partial
    total: i64,
    passed: i64,
    failed: i64,
    duration_ms: i64,
    summary: String,
    artifact_path: String,
    metrics: Vec<MetricRow>,
    failures: Vec<FailureRow>,
}

impl TaskOutcome {
    fn new(task_name: &str, artifact_path: &str) -> Self {
        TaskOutcome {
            task_name: task_name.to_string(),
            status: "success".into(),
            total: 0,
            passed: 0,
            failed: 0,
            duration_ms: 0,
            summary: String::new(),
            artifact_path: artifact_path.to_string(),
            metrics: Vec::new(),
            failures: Vec::new(),
        }
    }
    fn metrics_json(&self, ts: i64) -> Vec<Value> {
        self.metrics.iter().map(|m| m.to_json(ts)).collect()
    }
}

// ── DSQP 客户端 ──────────────────────────────────────────────────────

struct DsqpClient {
    endpoint: String,
    api_key: String,
    http: reqwest::blocking::Client,
}

impl DsqpClient {
    fn new(endpoint: &str, api_key: String) -> Self {
        let http = reqwest::blocking::Client::builder()
            .no_proxy() // 防系统代理黑洞 LAN-IP（clash 前科）
            .timeout(Duration::from_secs(30))
            .build()
            .expect("build reqwest client");
        DsqpClient { endpoint: endpoint.to_string(), api_key, http }
    }

    /// 单次 DSQP 调用；Err = 网络或服务端错误（调用方决定 WARN 还是退出）。
    fn call(&self, body: &Value) -> Result<Value, String> {
        let resp = self
            .http
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(body)
            .send()
            .map_err(|e| format!("http: {e}"))?;
        let status = resp.status();
        let txt = resp.text().map_err(|e| format!("read body: {e}"))?;
        if !status.is_success() {
            let snip: String = txt.chars().take(200).collect();
            return Err(format!("HTTP {status}: {snip}"));
        }
        let v: Value = serde_json::from_str(&txt)
            .map_err(|e| format!("non-json body ({e}): {}", txt.chars().take(120).collect::<String>()))?;
        if v.get("error").is_some() {
            let snip: String = txt.chars().take(200).collect();
            return Err(format!("dsqp error: {snip}"));
        }
        Ok(v)
    }

    /// WARN 不阻断版：失败打 stderr 警告返回 false，夜巡继续。
    fn warn_call(&self, what: &str, body: &Value) -> bool {
        match self.call(body) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("[testhub-report] WARN {what}: {e}");
                false
            }
        }
    }

    /// F1-③（testhub e2e 20260904）：test_runs insert 撞 DUPLICATE_KEY 自愈重试。
    /// 实例硬杀重启后的 auto-id 回退窗口内，前几次 insert 报 duplicate primary key
    /// （引擎计数器 fetch_add 单调递增，重试即越过）；新引擎已在 insert 侧自愈
    /// （heal_auto_id_on_collision，insert.rs），此处重试覆盖旧 pinned 二进制窗口。
    /// 上限 5 次 + 200ms 间隔（e2e 三轮复现回退窗口 ≤3 次碰撞）。
    fn insert_with_dup_retry(&self, what: &str, body: &Value) -> bool {
        const MAX: usize = 5;
        for attempt in 1..=MAX {
            match self.call(body) {
                Ok(_) => return true,
                Err(e) => {
                    let le = e.to_lowercase();
                    let dup = le.contains("duplicate primary key") || le.contains("already exists");
                    if dup && attempt < MAX {
                        eprintln!(
                            "[testhub-report] WARN {what}: 第 {attempt}/{MAX} 次撞 DUPLICATE_KEY（auto-id 回退窗口自愈中，重试）: {e}"
                        );
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                    eprintln!("[testhub-report] WARN {what}: {e}");
                    return false;
                }
            }
        }
        false
    }
}

// ── 小工具 ──────────────────────────────────────────────────────────

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn host_tag() -> String {
    env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".into())
}

fn warn(msg: &str) {
    eprintln!("[testhub-report] WARN {msg}");
}

fn info(msg: &str) {
    eprintln!("[testhub-report] {msg}");
}

/// 解析 f64 容忍千分位逗号（"1,234.5"）与整数。
fn parse_f64_lenient(s: &str) -> Option<f64> {
    let cleaned: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    cleaned.parse::<f64>().ok()
}

// ── 参数解析 ────────────────────────────────────────────────────────

// ===== 模块拆分（2026-09-26，自原 967 行单文件按层拆出）=====
mod adapters;
mod report;
mod util;

pub(crate) use adapters::*;
pub(crate) use report::*;
pub(crate) use util::*;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

fn main() {
    let args = parse_args();

    let api_key = env::var(&args.api_key_env).unwrap_or_else(|_| {
        warn(&format!(
            "环境变量 {} 未设——鉴权将失败（仍继续尝试，铁律：上报失败不阻断夜巡）",
            args.api_key_env
        ));
        String::new()
    });
    let client = DsqpClient::new(&args.endpoint, api_key);
    let ts = now_ms();

    // P3 §十：任务级失败独立上报（PS1 在任务非零退出/产物缺失时调用）
    if let Some(detail) = &args.task_failed {
        if let Some(task) = args.task.as_deref() {
            if report_task_failure(&client, &args.run_id, &args.git_rev, task, detail, &args.failure_kind, "", ts) {
                info(&format!("任务级失败已落表: {task}（kind={}）", args.failure_kind));
            }
        }
    }

    let mut reported = 0usize;
    let mut total_metrics = 0usize;
    for (kind, path) in &args.artifacts {
        let task_name = args.task.clone().unwrap_or_else(|| kind.clone());
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                warn(&format!("读取 {path} 失败: {e}（落表任务级失败 kind=other）"));
                report_task_failure(&client, &args.run_id, &args.git_rev, &task_name,
                    &format!("artifact read fail: {e}"), "other", path, ts);
                continue;
            }
        };
        let parsed = match kind.as_str() {
            "tpch" => adapt_tpch(&text, path),
            "census" => adapt_census(&text, path),
            "mutants" => adapt_mutants(&text, path),
            "fuzz" => adapt_fuzz(&text, path),
            _ => unreachable!("parse_args 已白名单校验"),
        };
        let mut outcome = match parsed {
            Ok(o) => o,
            Err(e) => {
                warn(&format!("{kind} 适配失败: {e}（落表任务级失败 kind=parse）"));
                report_task_failure(&client, &args.run_id, &args.git_rev, &task_name,
                    &format!("{kind} 适配失败: {e}"), "parse", path, ts);
                continue;
            }
        };
        // 回填 run_id / task_name（行构造时空着）
        outcome.task_name = task_name.clone();
        for m in &mut outcome.metrics {
            m.run_id = args.run_id.clone();
            m.task_name = task_name.clone();
        }
        for f in &mut outcome.failures {
            f.run_id = args.run_id.clone();
        }
        info(&format!(
            "{kind}: {}（metrics {} 条，failures {} 条）",
            outcome.summary,
            outcome.metrics.len(),
            outcome.failures.len()
        ));
        if report_task(&client, &args.run_id, &args.git_rev, &outcome, ts) {
            reported += 1;
        }
        total_metrics += outcome.metrics.len();
    }
    if !args.artifacts.is_empty() {
        println!(
            "[testhub-report] 完成：{}/{} 任务上报，metrics 共 {total_metrics} 条（run_id={}）",
            reported,
            args.artifacts.len(),
            args.run_id
        );
    }
    // P3 §九：tpch 上报后自动回写基线（fresh 数据已入表）；独立调用时只跑这一步
    if args.update_baseline {
        update_baseline(&client, args.min_samples);
    }
    // 铁律：无论上报成败 exit 0——transcript 是原始事实源，夜巡不被平台故障阻断
}
