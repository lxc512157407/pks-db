//! plan45 S3：浸泡深度扩展——真 kill -9 恢复正确性 + 重启 RSS 基线（泄漏金标准）。
//!
//! 手法：`current_exe` 自 spawn（`--exact` 定向子模式测试），env 分支切换父子
//! 行为；`Child::kill()` = Windows TerminateProcess（无任何清理，等价 kill -9）。
//! 父子协调走**信号文件**（stdout 管道在 kill 场景不可靠）。
//!
//! 对账口径（与 crash_recovery_tests 的 drop-reopen 互补，这里是硬杀）：
//! flush 后的数据必须全部存活（WAL 承诺：只认 WAL+fsync）；硬杀不允许半条
//! 记录或结构损坏（reopen 不 panic）。
//!
//! 重启 RSS 基线：同进程内 open→churn→drop→reopen→churn 两段工作集对比，
//! 差值超过阈值（默认 64MB，粗基线——防"重开叠加常驻泄漏"型回归）。

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::path::Path;
use std::time::{Duration, Instant};

fn users_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// RLS 会话作用域内执行（soak_tests 同款：super_admin 过权限闸门）。
fn exec(db: &PksDb, req: &DsqpRequest) -> pks_db::protocol::DsqpResponse {
    scope_with_auth_sync(Some(Principal::super_admin("kill9")), None, || {
        db.execute(req)
    })
    .expect("execute failed")
}

fn insert_user(db: &PksDb, id: i64, name: &str, age: i64) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"id": id, "name": name, "age": age}),
        ..Default::default()
    };
    exec(db, &req);
}

fn count_users(db: &PksDb) -> i64 {
    let resp = exec(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        },
    );
    resp.data.len() as i64
}

/// 采样本进程当前工作集 MB（tasklist CSV；soak_tests 同款解析——按 `","`
/// 分隔 + 数字过滤，正确处理内存字段千分位逗号）。
fn sample_mem_mb() -> u64 {
    let out = std::process::Command::new("tasklist")
        .args([
            "/FI",
            &format!("PID eq {}", std::process::id()),
            "/FO",
            "CSV",
            "/NH",
        ])
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            for line in s.lines() {
                let cols: Vec<&str> = line.split("\",\"").collect();
                if cols.len() >= 5 {
                    let k: String = cols[4]
                        .trim_end_matches('"')
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    if let Ok(kb) = k.parse::<u64>() {
                        return kb / 1024;
                    }
                }
            }
            0
        }
        Err(_) => 0,
    }
}

/// 等信号文件出现（子进程 ready / 结果落盘），超时 panic。
fn wait_signal(path: &Path, timeout: Duration) {
    let t0 = Instant::now();
    while !path.exists() {
        if t0.elapsed() > timeout {
            panic!("等待信号文件超时: {}", path.display());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ═══════════════════════════════════════════════════════════
// 子进程模式（被父测试 spawn，--exact 定向；正常套件跑直接跳过）
// ═══════════════════════════════════════════════════════════

/// kill -9 子模式：写 N 条 + flush → 落 READY 信号 → 继续写未 flush 尾批
/// （父进程在 READY 后硬杀——模拟写中途断电）。
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn child_kill9_writer() {
    let Ok(db_path) = std::env::var("SOAK_KILL9_PATH") else {
        return; // 正常套件执行：跳过（子模式只被父测试定向 spawn）
    };
    let db = PksDb::open_path(Path::new(&db_path)).expect("child open failed");
    db.create_table(users_entity()).expect("create table");
    for i in 0..200i64 {
        insert_user(&db, i, &format!("pre-{i}"), 20 + i);
    }
    db.flush().expect("flush (durable set)");

    std::fs::write(format!("{db_path}.ready"), b"READY").expect("ready signal");
    // 尾批：未 flush（允许丢失，不允许损坏）——写完后原地循环等被杀
    for i in 1000..1200i64 {
        insert_user(&db, i, &format!("tail-{i}"), 30);
    }
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// 重启 RSS 子模式：open→churn→采样→drop→reopen→churn→采样→落结果文件。
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn child_restart_rss() {
    let Ok(db_path) = std::env::var("SOAK_RSS_PATH") else {
        return;
    };
    let churn = |db: &PksDb, base: i64, tag: &str| {
        for i in 0..300i64 {
            insert_user(db, base + i, &format!("{tag}-{i}"), 40);
        }
        db.flush().expect("flush");
    };

    let db1 = PksDb::open_path(Path::new(&db_path)).expect("open #1");
    db1.create_table(users_entity()).expect("create");
    churn(&db1, 0, "r1");
    std::thread::sleep(Duration::from_millis(300)); // 让后台落盘安定
    let rss1 = sample_mem_mb();
    drop(db1);

    let db2 = PksDb::open_path(Path::new(&db_path)).expect("open #2");
    churn(&db2, 300, "r2");
    std::thread::sleep(Duration::from_millis(300));
    let rss2 = sample_mem_mb();

    std::fs::write(
        format!("{db_path}.result"),
        format!("{rss1} {rss2}"),
    )
    .expect("result file");
}

// ═══════════════════════════════════════════════════════════
// 父测试
// ═══════════════════════════════════════════════════════════

fn spawn_child(test_name: &str, envs: &[(&str, &str)]) -> std::process::Child {
    let exe = std::env::current_exe().expect("current_exe");
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--exact", test_name, "--nocapture", "--test-threads=1"])
        .envs(envs.iter().copied())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().expect("spawn child")
}

/// kill -9 恢复正确性：flush 集（0..200）在硬杀后必须完整存活；
/// reopen 不允许 panic/结构损坏；未 flush 尾批允许丢（不断言其存活）。
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn kill9_recovery_preserves_durability() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("kill9.pksdb");
    let db_str = db_path.to_str().expect("utf8 path").to_string();

    let mut child =
        spawn_child("child_kill9_writer", &[("SOAK_KILL9_PATH", db_str.as_str())]);
    wait_signal(&dir.path().join("kill9.pksdb.ready"), Duration::from_secs(60));

    // 硬杀（TerminateProcess：无 WAL 关闭钩子、无 drop、无 flush）
    child.kill().expect("kill child");
    let _ = child.wait();

    let db = PksDb::open_path(&db_path).expect("硬杀后 reopen（不允许结构损坏）");
    let rows = count_users(&db);
    assert!(
        rows >= 200,
        "flush 集 200 条必须存活（WAL 承诺），实际 {rows}"
    );
}

/// 重启 RSS 基线：第二次 open+churn 后工作集与第一次差 < 64MB
/// （粗基线防"重开叠加常驻泄漏"；精确泄漏归因归 soak 遥测，此处只防回归）。
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn restart_rss_baseline_stable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("rss.pksdb");
    let db_str = db_path.to_str().expect("utf8 path").to_string();

    let mut child =
        spawn_child("child_restart_rss", &[("SOAK_RSS_PATH", db_str.as_str())]);
    let status = child
        .wait()
        .expect("child wait")
        .code()
        .expect("child exit code");
    assert_eq!(status, 0, "子进程应正常退出");

    let result = std::fs::read_to_string(dir.path().join("rss.pksdb.result"))
        .expect("result file");
    let vals: Vec<u64> = result
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    assert!(vals.len() == 2, "结果文件应含两个 RSS 值: {result}");
    let (rss1, rss2) = (vals[0], vals[1]);
    assert!(rss1 > 0 && rss2 > 0, "RSS 采样不可缺（rss1={rss1} rss2={rss2}）");
    let delta = rss2.abs_diff(rss1);
    assert!(
        delta < 64,
        "重启后工作集漂移 {delta}MB 超基线 64MB（rss1={rss1} rss2={rss2}）——疑似重开叠加泄漏"
    );
}
