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

struct Args {
    run_id: String,
    artifacts: Vec<(String, String)>, // (kind, path)
    endpoint: String,
    api_key_env: String,
    task: Option<String>,
    git_rev: String,
    update_baseline: bool, // P3 §九：tpch 上报后自动回写基线；独立调用时免 run-id/artifact
    min_samples: usize,    // P3 §九：样本下限（默认 5，窗口样本不足不回写；backfill/验收可调低）
    task_failed: Option<String>, // P3 §十：任务级失败落表（PS1 传任务退出码/产物缺失）
    failure_kind: String,  // P3 §十：failures.kind（parse|exec|assert|timeout|other，默认 exec）
}

fn usage_exit(msg: &str) -> ! {
    eprintln!("[testhub-report] 参数错误: {msg}");
    eprintln!("用法: testhub-report --run-id <id> [--artifact kind=path]... [--task name] [--git-rev rev]");
    eprintln!("                     [--endpoint url] [--api-key-env VAR] [--update-baseline [--min-samples N]]");
    eprintln!("任务级失败: testhub-report --run-id <id> --task <name> --task-failed <detail> [--failure-kind exec|parse|assert|timeout|other]");
    std::process::exit(2);
}

fn parse_args() -> Args {
    let argv: Vec<String> = env::args().skip(1).collect();
    let mut run_id: Option<String> = None;
    let mut artifacts: Vec<(String, String)> = Vec::new();
    let mut endpoint = "http://192.168.4.102:3947/dsqp".to_string();
    let mut api_key_env = "PKS_SERVER_API_KEY".to_string();
    let mut task: Option<String> = None;
    let mut git_rev = String::new();
    let mut update_baseline = false;
    let mut min_samples: usize = 5;
    let mut task_failed: Option<String> = None;
    let mut failure_kind = "exec".to_string();

    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--run-id" => {
                i += 1;
                run_id = Some(argv.get(i).cloned().unwrap_or_else(|| usage_exit("--run-id 缺值")));
            }
            "--artifact" => {
                i += 1;
                let spec = argv.get(i).cloned().unwrap_or_else(|| usage_exit("--artifact 缺值"));
                let (kind, path) = spec
                    .split_once('=')
                    .unwrap_or_else(|| usage_exit(&format!("--artifact 格式须为 kind=path， got `{spec}`")));
                let kind = kind.trim().to_lowercase();
                if !matches!(kind.as_str(), "tpch" | "census" | "mutants" | "fuzz") {
                    usage_exit(&format!("未知 artifact kind `{kind}`（认 tpch|census|mutants|fuzz）"));
                }
                artifacts.push((kind, path.trim().to_string()));
            }
            "--endpoint" => {
                i += 1;
                endpoint = argv.get(i).cloned().unwrap_or_else(|| usage_exit("--endpoint 缺值"));
            }
            "--api-key-env" => {
                i += 1;
                api_key_env = argv.get(i).cloned().unwrap_or_else(|| usage_exit("--api-key-env 缺值"));
            }
            "--task" => {
                i += 1;
                task = Some(argv.get(i).cloned().unwrap_or_else(|| usage_exit("--task 缺值")));
            }
            "--git-rev" => {
                i += 1;
                git_rev = argv.get(i).cloned().unwrap_or_else(|| usage_exit("--git-rev 缺值"));
            }
            "--update-baseline" => {
                update_baseline = true;
            }
            "--min-samples" => {
                i += 1;
                let v = argv.get(i).cloned().unwrap_or_else(|| usage_exit("--min-samples 缺值"));
                min_samples = v.parse().unwrap_or_else(|_| {
                    usage_exit(&format!("--min-samples 须为非负整数，got `{v}`"))
                });
            }
            "--task-failed" => {
                i += 1;
                task_failed = Some(
                    argv.get(i).cloned().unwrap_or_else(|| usage_exit("--task-failed 缺值")),
                );
            }
            "--failure-kind" => {
                i += 1;
                let v = argv.get(i).cloned().unwrap_or_else(|| usage_exit("--failure-kind 缺值"));
                if !matches!(v.as_str(), "parse" | "exec" | "assert" | "timeout" | "other") {
                    usage_exit(&format!("--failure-kind 须为 parse|exec|assert|timeout|other，got `{v}`"));
                }
                failure_kind = v;
            }
            other => usage_exit(&format!("未知参数 `{other}`")),
        }
        i += 1;
    }

    // P3：--update-baseline 可独立调用（不带 artifact，run-id 免填）；
    // --task-failed 可独立调用（不带 artifact，但须 --task 定任务名）
    let run_id = run_id.unwrap_or_default();
    if task_failed.is_some() {
        if run_id.is_empty() {
            usage_exit("--task-failed 需要 --run-id");
        }
        if task.is_none() {
            usage_exit("--task-failed 需要 --task（任务名，与适配器上报口径一致，如 tpch）");
        }
    } else if !update_baseline {
        if run_id.is_empty() {
            usage_exit("--run-id 必填（独立基线回写请用 --update-baseline）");
        }
        if artifacts.is_empty() {
            usage_exit("至少一个 --artifact kind=path");
        }
    }
    Args { run_id, artifacts, endpoint, api_key_env, task, git_rev, update_baseline, min_samples, task_failed, failure_kind }
}

// ── 适配器（4 产物格式 2026-09-05 实采钉死，不信记忆信采样）───────────
//
// tpch     benches/reports/tpch_report.md：`| Q1 | 2 | 1755.5 | ✅ OK |`
// census   target/llm-sql-gen/execution_report.json：顶层 8 键
//          （generated/executed_ok/executed_fail/fragile_count/…/fragility_runs）
// mutants  mutants.out/outcomes.json：顶层汇总 total_mutants/missed/caught/timeout/
//          unviable/success——**无 killed/survived 键**，映射 caught→killed、missed→survived
// fuzz     transcript：`=== <label> start|done: HH:MM:SS` + `[<label>] exit code: N`，
//          无 cov/corpus 行——§七 cov/corpus 不可得，降级 runs/crash_runs/duration_ms；
//          同 label 多轮：runs 计数、crash_runs 计非零轮、末轮 exit 判状态

use std::collections::HashMap;

fn split_marker<'a>(rest: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let idx = rest.find(sep)?;
    Some((rest.get(..idx)?, rest.get(idx + sep.len()..)?))
}

/// "15:45:33" → 当日秒数。transcript 无日期，跨午夜由调用方 +86400 兜底。
fn parse_hms(s: &str) -> Option<i64> {
    let mut it = s.trim().split(':');
    let h: i64 = it.next()?.trim().parse().ok()?;
    let m: i64 = it.next()?.trim().parse().ok()?;
    let sec: i64 = it.next()?.trim().parse().ok()?;
    Some(h * 3600 + m * 60 + sec)
}

fn finish_status(total: i64, passed: i64) -> String {
    if total > 0 && passed == total {
        "success".into()
    } else if passed == 0 {
        "failed".into()
    } else {
        "partial".into()
    }
}

fn adapt_tpch(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
    // plan41 V4 口径防线同源（check-tpch-perf-regression.py:70-75 parse_input）：tpch_report.md
    // 是共享争写资源（SF=300 压测轮会覆写）。P3d 实测翻车：2026-09-01 的 SF=3 产物曾被
    // P2 管道入库成 22 条毒 metrics + 毒基线（Q1=1755.5 实为 SF=3 口径）。宁拒勿毒：
    // 头部无 "SF=0.5" 即拒收（拒收走 failures 台账 kind=parse，不静默）。
    let header = text.lines().next().unwrap_or("");
    if !header.contains("SF=0.5") {
        return Err(format!(
            "报告头非 SF=0.5 口径（{artifact_path} 头部: {header:?}）——防跨口径毒数据入库"
        ));
    }
    let mut out = TaskOutcome::new("tpch", artifact_path);
    for line in text.lines() {
        let t = line.trim();
        if !t.starts_with("| Q") {
            continue;
        }
        let cols: Vec<&str> = t.split('|').map(|c| c.trim()).collect();
        if cols.len() < 6 {
            continue;
        }
        let q = cols.get(1).copied().unwrap_or("");
        if !q.starts_with('Q')
            || q.len() < 2
            || q.get(1..).is_none_or(|tail| tail.chars().any(|c| !c.is_ascii_digit()))
        {
            continue;
        }
        let rows = parse_f64_lenient(cols.get(2).copied().unwrap_or("")).unwrap_or(0.0);
        let ms = parse_f64_lenient(cols.get(3).copied().unwrap_or("")).unwrap_or(0.0);
        let ok = cols
            .get(4)
            .is_some_and(|c| c.contains("OK") && !c.contains("FAIL"));
        out.total += 1;
        if ok { out.passed += 1; } else { out.failed += 1; }
        out.metrics.push(MetricRow {
            run_id: String::new(), task_name: String::new(),
            case_name: q.to_string(), metric_name: "median_ms".into(), metric_value: ms,
        });
        out.metrics.push(MetricRow {
            run_id: String::new(), task_name: String::new(),
            case_name: q.to_string(), metric_name: "rows".into(), metric_value: rows,
        });
        if !ok {
            out.failures.push(FailureRow {
                run_id: String::new(), case_name: q.to_string(),
                kind: "assert".into(), detail: cols.join(" "),
            });
        }
    }
    if out.total == 0 {
        return Err(format!("无 Q 数据行（表格式不符？）: {artifact_path}"));
    }
    out.status = finish_status(out.total, out.passed);
    out.summary = format!("{}/{} 查询通过", out.passed, out.total);
    Ok(out)
}

fn adapt_census(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("json 解析失败: {e}"))?;
    let get = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let generated = get("generated");
    let ok = get("executed_ok");
    let fail = get("executed_fail");
    let fragile = get("fragile_count");
    if generated == 0.0 {
        return Err(format!("generated=0，疑似空报告: {artifact_path}"));
    }
    let mut out = TaskOutcome::new("census", artifact_path);
    out.total = generated as i64;
    out.passed = ok as i64;
    out.failed = fail as i64;
    out.status = "success".into(); // 任务跑完即 success；fail 是语料执行计数，非任务失败
    out.summary = format!("executed_ok {ok:.0}/{generated:.0}（fail {fail:.0}，fragile {fragile:.0}）");
    for (name, val) in
        [("generated", generated), ("executed_ok", ok), ("executed_fail", fail), ("fragile_count", fragile)]
    {
        out.metrics.push(MetricRow {
            run_id: String::new(), task_name: String::new(),
            case_name: "overall".into(), metric_name: name.into(), metric_value: val,
        });
    }
    Ok(out)
}

fn adapt_mutants(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("json 解析失败: {e}"))?;
    let get = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let total = get("total_mutants");
    let caught = get("caught"); // §七 词汇 killed
    let missed = get("missed"); // §七 词汇 survived
    let timeout = get("timeout");
    let unviable = get("unviable");
    if total == 0.0 {
        return Err(format!("total_mutants=0: {artifact_path}"));
    }
    let viable = caught + missed;
    let score = if viable > 0.0 { caught / viable * 100.0 } else { 0.0 };
    let mut out = TaskOutcome::new("mutants", artifact_path);
    out.total = total as i64;
    out.passed = caught as i64;
    out.failed = missed as i64;
    out.status = "success".into();
    out.summary = format!("killed {caught:.0}/{total:.0}（survived {missed:.0}，score {score:.1}%）");
    for (name, val) in
        [("total", total), ("killed", caught), ("survived", missed), ("timeout", timeout), ("unviable", unviable), ("score", score)]
    {
        out.metrics.push(MetricRow {
            run_id: String::new(), task_name: String::new(),
            case_name: "overall".into(), metric_name: name.into(), metric_value: val,
        });
    }
    Ok(out)
}

fn adapt_fuzz(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
    // 每 target: (runs, crash_runs, duration_ms, last_exit)
    let mut runs: HashMap<String, (i64, i64, i64, i64)> = HashMap::new();
    let mut open: HashMap<String, i64> = HashMap::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== ") {
            if let Some((label, time)) = split_marker(rest, " start: ") {
                if label.starts_with("fuzz_") {
                    if let Some(s) = parse_hms(time) {
                        open.insert(label.to_string(), s);
                    }
                }
            } else if let Some((label, time)) = split_marker(rest, " done: ") {
                if label.starts_with("fuzz_") {
                    if let (Some(s0), Some(s1)) = (open.remove(label), parse_hms(time)) {
                        let mut d = s1 - s0;
                        if d < 0 { d += 86400; } // 跨午夜
                        if d >= 0 {
                            runs.entry(label.to_string()).or_insert((0, 0, 0, 0)).2 += d * 1000;
                        }
                    }
                }
            }
            continue;
        }
        if t.starts_with('[') {
            if let Some(close) = t.find(']') {
                let label = t.get(1..close).unwrap_or("");
                if label.starts_with("fuzz_") {
                    if let Some(nstr) = t.get(close + 1..).unwrap_or("").strip_prefix(" exit code: ") {
                        if let Ok(n) = nstr.trim().parse::<i64>() {
                            let e = runs.entry(label.to_string()).or_insert((0, 0, 0, 0));
                            e.0 += 1;
                            if n != 0 { e.1 += 1; }
                            e.3 = n;
                        }
                    }
                }
            }
        }
    }
    if runs.is_empty() {
        return Err(format!("transcript 无 fuzz_* 标记: {artifact_path}"));
    }
    let mut out = TaskOutcome::new("fuzz", artifact_path);
    let mut entries: Vec<(&String, &(i64, i64, i64, i64))> = runs.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut total_crash_runs = 0i64;
    for (name, &(r, c, dur, last)) in entries {
        out.total += 1;
        if last == 0 {
            out.passed += 1;
        } else {
            out.failed += 1;
            out.failures.push(FailureRow {
                run_id: String::new(), case_name: name.clone(),
                kind: "exec".into(), detail: format!("exit code {last}"),
            });
        }
        total_crash_runs += c;
        for (mname, mval) in [("runs", r as f64), ("crash_runs", c as f64), ("duration_ms", dur as f64)] {
            out.metrics.push(MetricRow {
                run_id: String::new(), task_name: String::new(),
                case_name: name.clone(), metric_name: mname.into(), metric_value: mval,
            });
        }
        out.duration_ms += dur;
    }
    out.status = finish_status(out.total, out.passed);
    out.summary = format!("{}/{} target 干净（非零轮次 {total_crash_runs}）", out.passed, out.total);
    Ok(out)
}

// ── 上报（幂等写序：delete-before-insert）────────────────────────────
// 实测（P2）：4 表 insert 带主键也不去重——同 run_id+task_name 重复 insert 追加成两行
// （存储层自增 _pks_uid，§五"主键覆盖"论断仅对 actuate 建表路径成立）。故每次上报
// 先按 (run_id, task_name) 清场再写入；failures 无 task_name 列，按 case_name $in 清。

fn report_task(c: &DsqpClient, run_id: &str, git_rev: &str, outcome: &TaskOutcome, ts: i64) -> bool {
    let task = &outcome.task_name;
    let mut ok = true;

    // 1. 清场
    ok &= c.warn_call(
        "delete test_runs",
        &json!({"operation":"delete","table":"test_runs",
                "filters":{"run_id":run_id,"task_name":task}}),
    );
    ok &= c.warn_call(
        "delete task_metrics",
        &json!({"operation":"delete","table":"task_metrics",
                "filters":{"run_id":run_id,"task_name":task}}),
    );
    if !outcome.failures.is_empty() {
        let cases: Vec<&str> = outcome.failures.iter().map(|f| f.case_name.as_str()).collect();
        ok &= c.warn_call(
            "delete failures",
            &json!({"operation":"delete","table":"failures",
                    "filters":{"run_id":run_id,"case_name":{"$in":cases}}}),
        );
    }

    // 2. 写入（finished_ts 取产物文件 mtime——比 CLI 执行时刻更接近任务真实结束）
    let finished_ts = fs::metadata(&outcome.artifact_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(ts);
    let started_ts = (finished_ts - outcome.duration_ms.max(0)).max(0);

    ok &= c.insert_with_dup_retry(
        "insert test_runs",
        &json!({"operation":"insert","table":"test_runs","data":[{
            "run_id": run_id,
            "task_name": task,
            "started_ts": started_ts,
            "finished_ts": finished_ts,
            "status": outcome.status,
            "git_rev": git_rev,
            "schema_version": 1,
            "total": outcome.total,
            "passed": outcome.passed,
            "failed": outcome.failed,
            "duration_ms": outcome.duration_ms,
            "machine_tag": host_tag(),
            "summary": outcome.summary,
            "artifact_path": outcome.artifact_path,
        }]}),
    );
    let mrows = outcome.metrics_json(finished_ts);
    if !mrows.is_empty() {
        ok &= c.warn_call(
            "insert task_metrics",
            &json!({"operation":"insert","table":"task_metrics","data":mrows}),
        );
    }
    let frows: Vec<Value> = outcome.failures.iter().map(|f| f.to_json()).collect();
    if !frows.is_empty() {
        ok &= c.warn_call(
            "insert failures",
            &json!({"operation":"insert","table":"failures","data":frows}),
        );
    }
    ok
}

// ── P3 §十：failures 台账——任务级失败落表 ─────────────────────────────
// 三条进入路径：① 任务命令非零退出（PS1 传 --task-failed "exit code N"，kind=exec）
// ② 产物文件缺失（PS1 Test-Path 检出 / CLI 读取失败，kind=other）
// ③ 适配器解析失败（kind=parse）。统一写 test_runs(status=failed)
// + failures(case_name=任务名)——宁可红也不静默跳过（平台失明比红更糟）。

fn truncate_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect() }
}

fn report_task_failure(
    c: &DsqpClient, run_id: &str, git_rev: &str, task: &str,
    detail: &str, kind: &str, artifact_path: &str, ts: i64,
) -> bool {
    let detail = truncate_chars(detail, 300);
    let mut ok = true;
    ok &= c.warn_call(
        "delete test_runs",
        &json!({"operation":"delete","table":"test_runs",
                "filters":{"run_id":run_id,"task_name":task}}),
    );
    ok &= c.warn_call(
        "delete failures",
        &json!({"operation":"delete","table":"failures",
                "filters":{"run_id":run_id,"case_name":task}}),
    );
    ok &= c.insert_with_dup_retry(
        "insert test_runs",
        &json!({"operation":"insert","table":"test_runs","data":[{
            "run_id": run_id, "task_name": task,
            "started_ts": ts, "finished_ts": ts,
            "status": "failed", "git_rev": git_rev, "schema_version": 1,
            "total": 1, "passed": 0, "failed": 1, "duration_ms": 0,
            "machine_tag": host_tag(),
            "summary": format!("task-failed: {detail}"),
            "artifact_path": artifact_path,
        }]}),
    );
    ok &= c.warn_call(
        "insert failures",
        &json!({"operation":"insert","table":"failures","data":[{
            "run_id": run_id, "case_name": task, "kind": kind, "detail": detail,
        }]}),
    );
    ok
}

// ── P3 §九：基线自动回写（解 plan41 §10.2「check 脚本只读不写」）────────
// select 7 天窗口 task_metrics(tpch, median_ms) → Rust 侧中位数（G1：DSQP 无 median
// 聚合，缺口已登记）→ upsert baselines（filters+data 双带铁律，键列双带进 data）
// → 同步兼容副本 benches/reports/tpch_sf05_baseline.json——check-tpch-perf-regression.py
// 的读取口径 {"Q1":{"median_ms":...}}，其 load_baseline 过滤 `_` 前缀键，_meta 可共存。
// 样本（distinct run 数）< min_samples 的 case 不回写（§九：早期数据不稳定）。

const BASELINE_TASK: &str = "tpch";
const BASELINE_METRIC: &str = "median_ms";
const BASELINE_COPY_PATH: &str = "benches/reports/tpch_sf05_baseline.json";
const BASELINE_WINDOW_MS: i64 = 7 * 24 * 3600 * 1000;

/// 排序取中位数；空返回 0.0（调用方已保证非空）。
fn median_sorted(vals: &mut Vec<f64>) -> f64 {
    vals.sort_by(f64::total_cmp);
    let n = vals.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        *vals.get(n / 2).unwrap_or(&0.0)
    } else {
        let a = vals.get(n / 2 - 1).copied().unwrap_or(0.0);
        let b = vals.get(n / 2).copied().unwrap_or(0.0);
        (a + b) / 2.0
    }
}

/// "Q7" → 7（自然序 Q2 < Q10 < Q22；解析失败落到 i64::MAX 保尾序稳定）。
fn q_num(case: &str) -> i64 {
    case.trim_start_matches('Q').parse().unwrap_or(i64::MAX)
}

fn update_baseline(c: &DsqpClient, min_samples: usize) {
    let now = now_ms();
    let window_start = now - BASELINE_WINDOW_MS;
    let sel = json!({
        "operation": "select", "table": "task_metrics",
        "filters": { "task_name": BASELINE_TASK, "metric_name": BASELINE_METRIC,
                      "recorded_ts": { "$gte": window_start } },
    });
    let resp = match c.call(&sel) {
        Ok(v) => v,
        Err(e) => {
            warn(&format!("基线 select 失败: {e}"));
            return;
        }
    };
    // case → (values, distinct run_ids)
    let mut groups: HashMap<String, (Vec<f64>, Vec<String>)> = HashMap::new();
    if let Some(rows) = resp.get("data").and_then(Value::as_array) {
        for r in rows {
            let Some(case) = r.get("case_name").and_then(Value::as_str) else { continue };
            let val = r.get("metric_value").and_then(Value::as_f64).unwrap_or(0.0);
            let rid = r.get("run_id").and_then(Value::as_str).unwrap_or("");
            let g = groups.entry(case.to_string()).or_insert_with(|| (Vec::new(), Vec::new()));
            g.0.push(val);
            if !rid.is_empty() && !g.1.iter().any(|x| x == rid) {
                g.1.push(rid.to_string());
            }
        }
    }
    let mut cases: Vec<(&String, &(Vec<f64>, Vec<String>))> = groups.iter().collect();
    cases.sort_by_key(|(case, _)| q_num(case));

    let mut copy = serde_json::Map::new();
    let mut sample_counts = serde_json::Map::new();
    let mut written = 0usize;
    for (case, (vals, rids)) in &cases {
        if rids.len() < min_samples {
            info(&format!("基线 {case}: 样本 {} < {min_samples}，跳过", rids.len()));
            continue;
        }
        let median = median_sorted(&mut vals.clone());
        let metric_name = format!("{case}_{BASELINE_METRIC}");
        let mut sorted_rids = rids.clone();
        sorted_rids.sort();
        let ok = c.warn_call(
            "upsert baselines",
            &json!({ "operation": "upsert", "table": "baselines",
                "filters": { "task_name": BASELINE_TASK, "metric_name": metric_name },
                "data": [{ "task_name": BASELINE_TASK, "metric_name": metric_name,
                    "median_value": median, "sample_count": rids.len() as i64,
                    "window_start_ts": window_start, "window_end_ts": now,
                    "source_run_ids": serde_json::to_string(&sorted_rids).unwrap_or_default() }] }),
        );
        if ok {
            written += 1;
            copy.insert(case.to_string(), json!({ BASELINE_METRIC: median }));
            sample_counts.insert(case.to_string(), json!(rids.len()));
        }
    }
    if copy.is_empty() {
        warn("无可回写基线（样本不足或 upsert 全败），兼容副本不覆盖旧文件");
        return;
    }
    // P3d 所有权裁定（2026-09-05）：tpch_sf05_baseline.json 改由 check-tpch-perf-regression.py
    // V5 棘轮独占回写（history FIFO + 四守卫，plan41 #9 会话落地）；本 CLI 仅在文件不存在时
    // 播种 v1 兼容格式（V5 的 load_baseline 对 v1 自动播种 history）——存在即不碰，防清空其 history。
    if fs::metadata(BASELINE_COPY_PATH).is_ok() {
        info(&format!(
            "基线回写 {written} 条（DSQP baselines）；{BASELINE_COPY_PATH} 已存在——V5 棘轮所有，不覆写"
        ));
        return;
    }
    copy.insert(
        "_meta".into(),
        json!({ "task_name": BASELINE_TASK, "metric": BASELINE_METRIC,
                 "window_start_ts": window_start, "window_end_ts": now,
                 "min_samples": min_samples, "sample_counts": sample_counts,
                 "source": "testhub baselines（plan42 P3 自动回写）" }),
    );
    match serde_json::to_string_pretty(&Value::Object(copy))
        .map_err(|e| e.to_string())
        .and_then(|txt| fs::write(BASELINE_COPY_PATH, txt).map_err(|e| e.to_string()))
    {
        Ok(_) => info(&format!("基线回写 {written} 条 + 兼容副本 {BASELINE_COPY_PATH}")),
        Err(e) => warn(&format!("兼容副本写入失败: {e}（baselines 表已更新，不阻断）")),
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tpch_rows() {
        let md = "# TPC-H 基准报告 SF=0.5（verify）\n\n| Q1 | 2 | 1755.5 | ✅ OK |\n| Q7 | 12 | 6095.0 | ❌ FAIL |\n| 66 | x | y | z |";
        let o = adapt_tpch(md, "x.md").unwrap();
        assert_eq!((o.total, o.passed, o.failed), (2, 1, 1));
        assert_eq!(o.status, "partial");
        assert_eq!(o.metrics.len(), 4); // 2 行 × (median_ms + rows)
        assert_eq!(o.failures.len(), 1);
        // SF 口径守卫（P3d 实测：SF=3 毒数据曾入库）：非 SF=0.5 头一律拒收
        assert!(adapt_tpch("# TPC-H 基准报告（等效规范 SF=3，180,000,000 行 lineitem）\n| Q1 | 2 | 1 | ✅ OK |", "x.md").is_err());
        assert!(adapt_tpch("# TPC-H\n| Q1 | 2 | 1 | ✅ OK |", "x.md").is_err());
        assert!(adapt_tpch("", "x.md").is_err());
    }

    #[test]
    fn truncate_boundary() {
        assert_eq!(truncate_chars("abc", 5), "abc");
        let long = "x".repeat(400);
        assert_eq!(truncate_chars(&long, 300).chars().count(), 300);
        let cn = "测".repeat(400); // 中文按 char 边界截断，不出 panic/乱码
        assert_eq!(truncate_chars(&cn, 300).chars().count(), 300);
    }

    #[test]
    fn median_and_qnum() {
        let mut v = vec![3.0, 1.0, 2.0];
        assert_eq!(median_sorted(&mut v), 2.0);
        let mut v = vec![4.0, 1.0, 3.0, 2.0];
        assert_eq!(median_sorted(&mut v), 2.5);
        assert_eq!(median_sorted(&mut Vec::new()), 0.0);
        assert_eq!(q_num("Q2"), 2);
        assert_eq!(q_num("Q10"), 10);
        assert_eq!(q_num("Q22"), 22);
        // 自然序验证：Q2 < Q10 < Q22（字典序会把 Q10 排在 Q2 前）
        let mut qs = vec!["Q22", "Q2", "Q10"];
        qs.sort_by_key(|c| q_num(c));
        assert_eq!(qs, vec!["Q2", "Q10", "Q22"]);
    }

    #[test]
    fn fuzz_transcript() {
        let log = "=== fuzz_a start: 15:45:33\n[fuzz_a] cov: 0\n=== fuzz_a done: 15:46:33\n[fuzz_a] exit code: 1\n\
                   === fuzz_b start: 16:00:00\n=== fuzz_b done: 16:00:10\n[fuzz_b] exit code: 0\n";
        let o = adapt_fuzz(log, "watch_session.log").unwrap();
        assert_eq!((o.total, o.passed), (2, 1));
        assert_eq!(o.metrics.len(), 6); // 2 target × 3 指标
        let dur = o.metrics
            .iter()
            .find(|m| m.case_name == "fuzz_a" && m.metric_name == "duration_ms")
            .unwrap()
            .metric_value;
        assert_eq!(dur, 60000.0);
    }

    #[test]
    fn mutants_and_census() {
        let m = adapt_mutants(
            r#"{"total_mutants":656,"missed":324,"caught":298,"timeout":0,"unviable":34,"success":0}"#,
            "x",
        )
        .unwrap();
        assert_eq!((m.total, m.passed), (656, 298));
        let score = m.metrics.iter().find(|x| x.metric_name == "score").unwrap().metric_value;
        assert!((score - 47.91).abs() < 0.1);
        let c = adapt_census(
            r#"{"generated":9613,"executed_ok":9241,"executed_fail":372,"fragile_count":0}"#,
            "y",
        )
        .unwrap();
        assert_eq!((c.total, c.passed), (9613, 9241));
    }
}
