use super::*;
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(crate) fn host_tag() -> String {
    env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".into())
}

pub(crate) fn warn(msg: &str) {
    eprintln!("[testhub-report] WARN {msg}");
}

pub(crate) fn info(msg: &str) {
    eprintln!("[testhub-report] {msg}");
}

/// 解析 f64 容忍千分位逗号（"1,234.5"）与整数。
pub(crate) fn parse_f64_lenient(s: &str) -> Option<f64> {
    let cleaned: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
    cleaned.parse::<f64>().ok()
}

pub(crate) struct Args {
    pub(crate) run_id: String,
    pub(crate) artifacts: Vec<(String, String)>, // (kind, path)
    pub(crate) endpoint: String,
    pub(crate) api_key_env: String,
    pub(crate) task: Option<String>,
    pub(crate) git_rev: String,
    pub(crate) update_baseline: bool, // P3 §九：tpch 上报后自动回写基线；独立调用时免 run-id/artifact
    pub(crate) min_samples: usize,    // P3 §九：样本下限（默认 5，窗口样本不足不回写；backfill/验收可调低）
    pub(crate) task_failed: Option<String>, // P3 §十：任务级失败落表（PS1 传任务退出码/产物缺失）
    pub(crate) failure_kind: String,  // P3 §十：failures.kind（parse|exec|assert|timeout|other，默认 exec）
}

pub(crate) fn usage_exit(msg: &str) -> ! {
    eprintln!("[testhub-report] 参数错误: {msg}");
    eprintln!("用法: testhub-report --run-id <id> [--artifact kind=path]... [--task name] [--git-rev rev]");
    eprintln!("                     [--endpoint url] [--api-key-env VAR] [--update-baseline [--min-samples N]]");
    eprintln!("任务级失败: testhub-report --run-id <id> --task <name> --task-failed <detail> [--failure-kind exec|parse|assert|timeout|other]");
    std::process::exit(2);
}

pub(crate) fn parse_args() -> Args {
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
