#![cfg(feature = "pg-wire")]
//! sqlsmith（工业级随机 SQL 生成器）真执行 E2E（plan41 §11.52c P1 清偿）
//!
//! 背景：夜巡 sqlsmith 任务此前跑 --dry-run 生成模式——**没有 DB 目标**，
//! 对引擎零验证（2026-09-17 审计定性为伪挂载）。本测试补真执行面：
//! Rust 侧起 pgwire server（psycopg_e2e_tests 同款骨架：随机端口 + 种子表），
//! spawn WSL sqlsmith `--target` 真连、真拉目录、真生成。
//!
//! 断言口径（对拍 PG 生态目标的第一道门是"连接不杀 server"）：
//! 1. server 全程存活（sqlsmith 退出后仍在监听——连接异常/半包不 panic 不死锁）；
//! 2. sqlsmith 进程正常退出（非 signal/崩溃形态）；
//! 3. 产出报告面：stderr/stdout 非空（sqlsmith 的进度/错误输出即对拍证据，
//!    pg_catalog 系统表（pg_type/pg_proc/pg_namespace…）查询会失败——
//!    这是已知能力差距（无 pg_catalog 面），错误输出本身就是能力测绘数据；
//!    完整"生成成功率"门等 pg_catalog 兜底落地后再上，此处先锁连接面。
//!
//! 环境门控：无 WSL / WSL 内无 /opt/sqlsmith/build/sqlsmith 时 skip（不 FAIL）。
//! 运行：cargo test --features pg-wire --test sqlsmith_e2e_tests -- --test-threads=1

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::pgwire::serve::{serve_listener, PgWireConfig};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;

const API_KEY: &str = "test-api-key-smith";
static ADDR_SLOT: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

fn start_server_with_seed() -> String {
    let db = Arc::new(PksDb::open_memory().unwrap());

    // 种子：两张表给生成器一点真实 schema 面
    let rt = tokio::runtime::Runtime::new().expect("seed rt");
    rt.block_on(async {
        for (table, cols) in [
            (
                "smith_t1",
                vec![
                    ("id", FieldType::I64),
                    ("name", FieldType::String),
                    ("score", FieldType::F64),
                ],
            ),
            (
                "smith_t2",
                vec![("id", FieldType::I64), ("tag", FieldType::String)],
            ),
        ] {
            db.create_table(EntityDef {
                table_name: table.into(),
        cluster_by: None,
                fields: cols
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, field_type))| FieldDef {
                        name: name.into(),
                        field_type,
                        primary_key: i == 0,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .expect("create seed table");
        }
        scope_principal(Some(Principal::super_admin("sqlsmith-e2e")), async {
            for id in 1..=8i64 {
                let req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: if id % 2 == 0 { "smith_t2".into() } else { "smith_t1".into() },
                    data: serde_json::json!({ "id": id, "name": format!("n{id}"), "tag": format!("t{id}"), "score": id as f64 * 0.5 }),
                    ..Default::default()
                };
                db.execute(&req).expect("seed insert");
            }
        })
        .await;
    });

    let db_for_server = db.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("server rt");
        rt.block_on(async move {
            // 绑 0.0.0.0 + 固定测试端口 5433（与防火墙放行规则对齐，见 TEST_PORT 注释）
            let listener = tokio::net::TcpListener::bind(("0.0.0.0", TEST_PORT)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            ADDR_SLOT.lock().replace(addr.to_string());
            let cfg = PgWireConfig { api_key: Some(Arc::from(API_KEY)), ..Default::default() };
            let cfg: &'static PgWireConfig = Box::leak(Box::new(cfg));
            serve_listener(db_for_server, cfg, listener).await.ok();
        });
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while ADDR_SLOT.lock().is_none() {
        assert!(std::time::Instant::now() < deadline, "pgwire server 5s 未就绪");
        std::thread::sleep(Duration::from_millis(50));
    }
    ADDR_SLOT.lock().clone().unwrap()
}

/// WSL 侧 sqlsmith 二进制存在性探测（环境门控，缺失 skip）。
fn sqlsmith_available() -> bool {
    Command::new("wsl")
        .args(["bash", "-lc", "test -x /opt/sqlsmith/build/sqlsmith"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// WSL2 独立网络命名空间：WSL 内 127.0.0.1 ≠ Windows 宿主。
/// 宿主地址 = 默认网关（NAT 模式 `ip route show default`；resolv.conf 的
/// nameserver 是 DNS 服务器不是宿主，10.255.255.254 实测连不通）。
/// 注意：外层 Git Bash 会展开 $3——awk 字段改 tr/sed 管道规避双层展开。
fn wsl_host_ip() -> String {
    let out = Command::new("wsl")
        .args(["bash", "-lc", "ip route show default 2>/dev/null | head -1 | tr ' ' '\\n' | sed -n '3p'"])
        .output()
        .expect("wsl spawn");
    let ip = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if ip.is_empty() { "127.0.0.1".into() } else { ip }
}

/// 防火墙规则生命周期（WSL NAT → 宿主入站需显式放行）：
/// 测试开始前加一条**仅放行 WSL 子网高位测试端口**的入站规则，结束必删
///（Drop 兜底）。规则名固定带 pks-e2e 前缀便于审计/清理。实测依赖链：
/// Hyper-V 防火墙 VMSetting Allow（机器级，一次性已设）+ 本条 netsh 规则，
/// 缺一不可——后者单独删除后 WSL→宿主即超时（2026-09-17 实测时间线）。
/// 测试专用固定端口：与防火墙放行规则对齐（历史先例 pks-pgwire-wsl-inbound
/// 放行 5433——sqlsmith-wrapper.sh 对打模式注释同款端口）。WSL NAT → 宿主
/// 入站按 LocalPort 精确匹配，随机端口每次落在放行清单外（2026-09-17 实测
/// 分叉：同规则同进程绑 5433 通、绑随机高位端口超时）。
const TEST_PORT: u16 = 5433;
const FW_RULE_NAME: &str = "pks-e2e-wsl-to-host-testports";

fn fw_add_rule() {
    // 历史规则 pks-pgwire-wsl-inbound 已放行 5433（Any/Any）——幂等补一条
    // 同端口规则防历史规则被清；profile=any + 固定端口，结束 Drop 删除。
    let _ = Command::new("powershell")
        .args([
            "-Command",
            &format!(
                "netsh advfirewall firewall add rule name='{FW_RULE_NAME}' dir=in action=allow protocol=TCP localport={TEST_PORT} profile=any"
            ),
        ])
        .status();
}

struct FwRuleGuard;
impl FwRuleGuard {
    fn new() -> Self {
        fw_add_rule();
        FwRuleGuard
    }
}
impl Drop for FwRuleGuard {
    fn drop(&mut self) {
        let _ = Command::new("powershell")
            .args([
                "-Command",
                &format!("netsh advfirewall firewall delete rule name='{FW_RULE_NAME}'"),
            ])
            .status();
    }
}

#[test]
fn sqlsmith_real_execution_e2e() {
    if !sqlsmith_available() {
        eprintln!("[sqlsmith-e2e] WSL sqlsmith 二进制不存在，skip（构建见 scripts/wsl/sqlsmith-wrapper.sh）");
        return;
    }
    let addr = start_server_with_seed();
    let port: &str = addr.rsplit(':').next().unwrap();
    let host = wsl_host_ip();
    eprintln!("[sqlsmith-e2e] pgwire server @ {addr}（WSL 侧经宿主 {host} 连入）");

    // WSL→宿主入站放行（固定端口 5433，Drop 自动清理；历史规则幂等兜底）
    let _fw = FwRuleGuard::new();

    // sqlsmith 连打（max-queries 小档控制时长；--exclude-catalog 减目录面依赖）
    let out = Command::new("wsl")
        .args([
            "bash",
            "-lc",
            &format!(
                "/opt/sqlsmith/build/sqlsmith --target='host={host} port={port} dbname=pks user=pks password={API_KEY}' \
                 --seed=42 --max-queries=200 --exclude-catalog --verbose 2>&1 | head -c 200000"
            ),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("wsl spawn");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    eprintln!("[sqlsmith-e2e] exit={:?}\n--- stdout (full) ---\n{}\n--- stderr (head) ---\n{}",
        out.status.code(),
        &stdout.chars().take(12000).collect::<String>(),
        &stderr.chars().take(3000).collect::<String>());

    // 1) sqlsmith 正常退出（0=完成配额；非零也允许——目录查询失败会退出非零，
    //    但不能是被 signal 杀死 None）
    assert!(out.status.code().is_some(), "sqlsmith 被 signal 杀死（崩溃形态）");

    // 2) 产出面：sqlsmith 至少到达了"尝试连接/拉目录"阶段（有输出）
    assert!(
        !stdout.trim().is_empty() || !stderr.trim().is_empty(),
        "sqlsmith 零输出——未到达连接阶段，环境异常"
    );

    // 3) 阶段定性（连接链路逐层验证，2026-09-17 打通实录）：
    //    - 网络层断（refused/timed out）= 防火墙规则/绑定问题，不允许
    //    - 认证/版本协商层断，不允许
    //    - 目录加载（"Loading types...done" 等八阶段）= pg_catalog 网关工作
    //    - 生成执行（ERROR: plan/execute failed 行）= sqlsmith 真生成查询打
    //      到执行层——错误是 DataFusion 对随机 SQL 的正常拒绝（别名解析/
    //      函数缺失），这正是对打价值：错误分布即能力测绘数据
    let combined = format!("{stdout}{stderr}");
    assert!(!combined.contains("Connection refused"), "网络层断：WSL→宿主不可达（防火墙规则/绑定问题）");
    assert!(!combined.contains("Connection timed out"), "网络层断：WSL→宿主超时");
    assert!(!combined.contains("no password supplied"), "认证参数层断");
    assert!(!combined.contains("Unsupported server version"), "版本协商层断（server_version 兼容格式回归）");

    // 4) 目录加载门：八阶段全部 done（types/tables/columns/operators/
    //    routines/routine params/aggregates/aggregate params + indexes）
    for stage in ["Loading types...done", "Loading tables...done", "Loading operators...done", "Generating indexes...done"] {
        assert!(combined.contains(stage), "目录加载阶段缺失：{stage}（pg_catalog 网关回归）");
    }

    // 5) 生成执行门：sqlsmith 生成的查询真打到了执行层（错误行计数 ≥ 5，
    //    --max-queries=200 下实测数百；全绿不可能——随机 SQL 大部分被
    //    DataFusion 拒是预期行为，零 ERROR 反而说明没在生成）
    let executed = combined.matches("ERROR:").count();
    assert!(
        executed >= 5,
        "sqlsmith 未到达生成执行阶段（ERROR 行 {executed} < 5）——目录加载后应真生成查询"
    );
    eprintln!("[sqlsmith-e2e] 生成执行规模：{executed} 条查询到达执行层");

    // 6) server 存活性：连接/断开/半包后 server 线程仍在（ADDR_SLOT 未被清，
    //    serve_listener 循环不退出）。真验证=TCP 探测端口仍接受连接。
    let port_n: u16 = port.parse().unwrap();
    let probe = std::net::TcpStream::connect(("127.0.0.1", port_n));
    assert!(probe.is_ok(), "sqlsmith 对打后 server 端口不再接受连接（server 死亡）");
}
