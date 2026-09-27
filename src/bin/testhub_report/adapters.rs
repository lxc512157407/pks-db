use super::*;
use std::collections::HashMap;
pub(crate) fn split_marker<'a>(rest: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let idx = rest.find(sep)?;
    Some((rest.get(..idx)?, rest.get(idx + sep.len()..)?))
}

/// "15:45:33" → 当日秒数。transcript 无日期，跨午夜由调用方 +86400 兜底。
pub(crate) fn parse_hms(s: &str) -> Option<i64> {
    let mut it = s.trim().split(':');
    let h: i64 = it.next()?.trim().parse().ok()?;
    let m: i64 = it.next()?.trim().parse().ok()?;
    let sec: i64 = it.next()?.trim().parse().ok()?;
    Some(h * 3600 + m * 60 + sec)
}

pub(crate) fn finish_status(total: i64, passed: i64) -> String {
    if total > 0 && passed == total {
        "success".into()
    } else if passed == 0 {
        "failed".into()
    } else {
        "partial".into()
    }
}

pub(crate) fn adapt_tpch(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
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

pub(crate) fn adapt_census(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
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

pub(crate) fn adapt_mutants(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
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

pub(crate) fn adapt_fuzz(text: &str, artifact_path: &str) -> Result<TaskOutcome, String> {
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
