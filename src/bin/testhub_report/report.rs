use super::*;

const BASELINE_TASK: &str = "tpch";
const BASELINE_METRIC: &str = "median_ms";
const BASELINE_COPY_PATH: &str = "benches/reports/tpch_sf05_baseline.json";
const BASELINE_WINDOW_MS: i64 = 7 * 24 * 3600 * 1000;
use std::collections::HashMap;
pub(crate) fn report_task(c: &DsqpClient, run_id: &str, git_rev: &str, outcome: &TaskOutcome, ts: i64) -> bool {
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

pub(crate) fn truncate_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n).collect() }
}

pub(crate) fn report_task_failure(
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

/// 排序取中位数；空返回 0.0（调用方已保证非空）。
pub(crate) fn median_sorted(vals: &mut Vec<f64>) -> f64 {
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
pub(crate) fn q_num(case: &str) -> i64 {
    case.trim_start_matches('Q').parse().unwrap_or(i64::MAX)
}

pub(crate) fn update_baseline(c: &DsqpClient, min_samples: usize) {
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
