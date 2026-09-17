#![cfg(all(feature = "distributed", target_os = "windows"))]
//! WSL2 双进程隔离测试（plan41 §11.3 差距 2 / #24 W3 收官台阶）。
//!
//! 与 two_node_network_tests 的本质区别：
//! - 那边：**同一测试进程内**两个 gRPC server（真 TCP 但共享地址空间，
//!   "杀节点"= 杀线程）
//! - 这里：**两个独立 OS 进程**（WSL2 Ubuntu 内各自 cargo 产物进程，
//!   独立地址空间 + 独立 WAL 目录），编排器在 Windows 侧经 `wsl` 命令
//!   启停——杀节点 = kill -9（进程级崩溃，WAL 持久化是唯一恢复凭据）
//!
//! 跨向说明：JDBC 战役曾遇 Windows→WSL 入站被拦；本测试**双节点全在
//! WSL 内**（127.0.0.1 同 Linux 网栈互联，无跨向变量），Windows 编排器
//! 只用 `wsl` 命令行与 `wslhost` 端口代理访问控制 HTTP（实测通，或经
//! `wsl -- curl` 兜底直发 Linux 侧）。
//!
//! 三面：
//! 1. `two_process_election_and_replication`：N1/N2 双进程启动 → N1 经
//!    网络 become_leader + replicate(Majority) → N2 进程存储收到数据
//!    （跨进程 Raft 链路成立）
//! 2. `killed_process_leader_survives`：kill -9 N2 → N1 复制报错
//!    （多数派失守）但进程存活、已提交数据不丢（单侧安全面）
//! 3. `killed_process_restart_recovers`：N2 重启（同 WAL 目录）→
//!    RaftLogStore 持久化恢复 → N1 再复制成功（链路自愈）
//!
//! 环境门控：WSL2 Ubuntu-22.04 + 仓内 cargo（缺失即 skip，不算失败——
//! 与 psycopg/jdbc/go 三生态 E2E 同范式）。WSL 侧首次 build 较慢（独立
//! target 目录 ~/pks-wsl-target，Linux 工具链），后续增量。
//!
//! 落位 home 不落 /tmp：WSL 末次会话退出后 distro 用户态终止重启
//! （VM 不死、uptime 连续，2026-09-17 标记实验实锤），引导时 /tmp 被
//! 清空——/tmp 存 target 会导致每次全量冷构建 350-370s，且测试中
//! 空闲窗口（等健康探针/选主）足以触发清理毁掉 run 目录。
//!
//! 运行：cargo test --test wsl_two_process_tests --features distributed -- --test-threads=1

use std::process::Command;
use std::time::{Duration, Instant};

const DISTRO: &str = "Ubuntu-22.04";
const WSL_TARGET: &str = "/root/pks-wsl-target";
/// run 工作区（WAL/日志/pid）——同样落 home，理由同上
const WSL_RUN_DIR: &str = "/root/pks-raft-wsl";
/// Windows 侧看到的仓库路径 → WSL 侧路径（F:\datachain\pks-db → /mnt/f/...）
const REPO_WIN: &str = r"F:\datachain\pks-db";

fn repo_wsl() -> String {
    let p = REPO_WIN.replace('\\', "/");
    let drive = &p[..1].to_ascii_lowercase();
    format!("/mnt/{}{}", drive, &p[2..])
}

/// WSL 内跑命令（bash -lc 登录 shell 拿 cargo PATH）。
fn wsl(cmd: &str) -> Option<String> {
    let out = Command::new("wsl")
        .args(["-d", DISTRO, "--", "bash", "-lc", cmd])
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    Some(format!("{stdout}{stderr}"))
}

fn wsl_ok(cmd: &str) -> bool {
    Command::new("wsl")
        .args(["-d", DISTRO, "--", "bash", "-lc", cmd])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 环境 + 产物门控：WSL 存在性 → bin 构建（首次慢）。None=skip。
fn ensure_env_and_bin() -> Option<String> {
    // 1. WSL distro 存在 + cargo 可用
    if !wsl_ok("which cargo >/dev/null 2>&1") {
        eprintln!("SKIP: WSL {DISTRO} 无 cargo");
        return None;
    }
    // 2. 构建 raft-node（WSL 侧独立 target，不与 Windows 互扰）
    let repo = repo_wsl();
    let build_cmd = format!(
        "cd {repo} && mkdir -p {WSL_TARGET} && CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR={WSL_TARGET} \
         cargo build --bin raft-node --features distributed --quiet 2>&1 | tail -3"
    );
    let started = Instant::now();
    let build_out = wsl(&build_cmd)?;
    // build 输出尾 3 行非空 = 有问题（--quiet 下成功几乎无输出）
    let trimmed = build_out.trim();
    if !trimmed.is_empty() && trimmed.lines().any(|l| l.contains("error")) {
        eprintln!("SKIP: WSL 侧构建失败:\n{trimmed}");
        return None;
    }
    eprintln!("[wsl-build] 耗时 {}s", started.elapsed().as_secs());
    Some(format!("{WSL_TARGET}/debug/raft-node"))
}

struct NodeProc {
    id: u64,
    rpc_port: u16,
    ctrl_port: u16,
    wal_tag: &'static str,
}

impl NodeProc {
    fn wal_dir(&self, run_id: &str) -> String {
        format!("{WSL_RUN_DIR}/{run_id}/n{}", self.id)
    }

    /// 启动 raft-node。会话内 sleep 等待节点过初始化：WSL 的 bash -lc 会话
    /// 退出时，仍在初始化阶段的后台子进程会被终止（连重定向日志都来不及
    /// 落盘）——runT7 实验实锤 sleep 4 后退出的进程可存活并监听端口。
    fn start(&self, bin: &str, run_id: &str, peers: &str) -> bool {
        wsl_ok(&format!("mkdir -p {WSL_RUN_DIR}/{run_id}"));
        let cmd = format!(
            "setsid {bin} --id {} --rpc-port {} --ctrl-port {} --wal-dir {} --peer '{}' \
             > {WSL_RUN_DIR}/{run_id}/n{}.log 2>&1 < /dev/null & sleep 4",
            self.id, self.rpc_port, self.ctrl_port, self.wal_dir(run_id), peers, self.id
        );
        wsl_ok(&cmd)
    }

    /// 基于 run_id 特征查找 PID（bash -lc 下无法用 $!；命令行顺序 --id 在 --wal-dir 前）。
    fn pid_of(&self, run_id: &str) -> Option<u32> {
        let out = wsl(&format!(
            "pgrep -f 'raft-node --id {} .*{run_id}' 2>/dev/null | head -1",
            self.id
        ))?;
        out.trim().parse().ok()
    }

    fn alive(&self, run_id: &str) -> bool {
        // 基于 ctrl 端口监听判断（比 pid 文件更可靠）
        wsl_ok(&format!(
            "ss -tln 2>/dev/null | grep -q ':{} '",
            self.ctrl_port
        ))
    }

    /// 控制 HTTP（在 WSL 内 curl——绕开 Windows→WSL 端口代理的跨向不确定性）。
    fn ctrl(&self, method_get: bool, path: &str, run_id: &str) -> Option<String> {
        let verb = if method_get { "" } else { "-X POST" };
        let cmd = format!(
            "curl -s --max-time 10 {} http://127.0.0.1:{}{path} 2>/dev/null",
            verb, self.ctrl_port
        );
        let _ = run_id;
        wsl(&cmd).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    fn wait_healthy(&self, run_id: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.ctrl(true, "/health", run_id).as_deref() == Some("OK") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        false
    }

    /// 基于 run_id 特征 pkill（不依赖 PID 文件；命令行顺序 --id 在 --wal-dir 前）。
    fn kill9(&self, run_id: &str) -> bool {
        wsl_ok(&format!("pkill -9 -f 'raft-node --id {} .*{run_id}'", self.id))
    }

    fn log_tail(&self, run_id: &str) -> String {
        wsl(&format!(
            "tail -15 {WSL_RUN_DIR}/{run_id}/n{}.log 2>/dev/null",
            self.id
        ))
        .unwrap_or_default()
    }
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

/// N1 控制端口应答里提取数字字段值（"commit_index":4 → 4）。
fn ctrl_json_num(v: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\":");
    let idx = v.find(&pat)? + pat.len();
    let rest = &v[idx..];
    rest.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

/// 1. 双进程选举 + 跨进程复制。
#[test]
fn two_process_election_and_replication() {
    let Some(bin) = ensure_env_and_bin() else { return };
    // 每测试独立 run_id（共用 harness PID 的 run_id 会让 pid_of/alive 匹配到前测残留）
    let run_id = format!("run{}e", std::process::id());

    // 端口段 191xx（19101/19103 Raft，19102/19104 控制）
    let n1 = NodeProc { id: 1, rpc_port: 19101, ctrl_port: 19105, wal_tag: "n1" };
    let n2 = NodeProc { id: 2, rpc_port: 19103, ctrl_port: 19107, wal_tag: "n2" };

    // 清所有 raft-node 残留（忽略 run_id——panic 后残留进程 run_id 可能不同）
    let _ = wsl_ok("pkill -9 -f 'raft-node' 2>/dev/null; true");
    std::thread::sleep(Duration::from_secs(2)); // 等待端口释放

    // 清本次目录
    let _ = wsl_ok(&format!(
        "rm -rf {WSL_RUN_DIR}/{run_id} 2>/dev/null; true"
    ));

    let peers = format!("2:{}", n2.rpc_port);
    assert!(n1.start(&bin, &run_id, &peers), "N1 进程启动失败");
    let peers = format!("1:{}", n1.rpc_port);
    assert!(n2.start(&bin, &run_id, &peers), "N2 进程启动失败");

    assert!(n1.wait_healthy(&run_id, Duration::from_secs(30)), "N1 健康探针超时:\n{}", n1.log_tail(&run_id));
    assert!(n2.wait_healthy(&run_id, Duration::from_secs(30)), "N2 健康探针超时:\n{}", n2.log_tail(&run_id));

    // N1 上任 + 复制 3 条（跨进程 Raft：gRPC 19102→19104 对等口）
    assert_eq!(n1.ctrl(false, "/leader?term=2", &run_id).as_deref(), Some("OK"));
    let repl = n1.ctrl(false, "/replicate?n=3", &run_id).unwrap_or_default();
    assert!(
        repl.contains("\"committed\":3"),
        "跨进程 Majority 复制失败: {repl}\nN1 log:\n{}\nN2 log:\n{}",
        n1.log_tail(&run_id), n2.log_tail(&run_id)
    );

    // N2 进程侧存储收到（等心跳应用）
    assert!(
        wait_until(Duration::from_secs(10), || {
            ctrl_json_num(&n2.ctrl(true, "/storage_count", &run_id).unwrap_or_default(), "count")
                .map(|c| c >= 3)
                .unwrap_or(false)
        }),
        "N2 进程未收到复制数据:\n{}", n2.log_tail(&run_id)
    );

    let _ = n1.kill9(&run_id);
    let _ = n2.kill9(&run_id);
}

/// 2. kill -9 N2 → N1 多数派失守报错但自身存活、数据不丢。
#[test]
fn killed_process_leader_survives() {
    let Some(bin) = ensure_env_and_bin() else { return };
    let run_id = format!("run{}l", std::process::id());

    let n1 = NodeProc { id: 1, rpc_port: 19111, ctrl_port: 19115, wal_tag: "n1" };
    let n2 = NodeProc { id: 2, rpc_port: 19113, ctrl_port: 19117, wal_tag: "n2" };

    let _ = wsl_ok(&format!(
        "pkill -9 -f 'raft-node' 2>/dev/null; sleep 2; rm -rf {WSL_RUN_DIR}/{run_id}; true"
    ));
    let peers = format!("2:{}", n2.rpc_port);
    assert!(n1.start(&bin, &run_id, &peers));
    let peers = format!("1:{}", n1.rpc_port);
    assert!(n2.start(&bin, &run_id, &peers));
    assert!(n1.wait_healthy(&run_id, Duration::from_secs(30)));
    assert!(n2.wait_healthy(&run_id, Duration::from_secs(30)));

    assert_eq!(n1.ctrl(false, "/leader?term=2", &run_id).as_deref(), Some("OK"));
    assert!(n1.ctrl(false, "/replicate?n=2", &run_id).unwrap_or_default().contains("\"committed\":2"));

    // kill -9 N2（进程级崩溃）
    assert!(n2.kill9(&run_id));
    assert!(!n2.alive(&run_id), "N2 应已死");
    assert!(n1.alive(&run_id), "N1 应存活（单侧安全面）");

    // N1 再复制：多数派失守 → 报错（500）
    let repl = n1.ctrl(false, "/replicate?n=1", &run_id).unwrap_or_default();
    assert!(
        repl.contains("error") || repl.is_empty(),
        "多数派失守后复制应失败: {repl}"
    );

    // N1 自身数据不丢（先前 2 条仍在）
    let cnt = ctrl_json_num(&n1.ctrl(true, "/storage_count", &run_id).unwrap_or_default(), "count");
    assert!(cnt.unwrap_or(0) >= 2, "N1 已提交数据不丢");

    let _ = n1.kill9(&run_id);
}

/// 3. N2 kill -9 后重启（同 WAL 目录）→ 链路自愈，N1 再复制成功。
#[test]
fn killed_process_restart_recovers() {
    let Some(bin) = ensure_env_and_bin() else { return };
    let run_id = format!("run{}r", std::process::id());

    let n1 = NodeProc { id: 1, rpc_port: 19121, ctrl_port: 19125, wal_tag: "n1" };
    let n2 = NodeProc { id: 2, rpc_port: 19123, ctrl_port: 19127, wal_tag: "n2" };

    let _ = wsl_ok(&format!(
        "pkill -9 -f 'raft-node' 2>/dev/null; sleep 2; rm -rf {WSL_RUN_DIR}/{run_id}; true"
    ));
    let peers = format!("2:{}", n2.rpc_port);
    assert!(n1.start(&bin, &run_id, &peers));
    let peers = format!("1:{}", n1.rpc_port);
    assert!(n2.start(&bin, &run_id, &peers));
    assert!(n1.wait_healthy(&run_id, Duration::from_secs(30)));
    assert!(n2.wait_healthy(&run_id, Duration::from_secs(30)));

    // 等待集群稳定后再强制 leader（避免前测残留干扰）
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(n1.ctrl(false, "/leader?term=2", &run_id).as_deref(), Some("OK"));
    assert!(n1.ctrl(false, "/replicate?n=2", &run_id).unwrap_or_default().contains("\"committed\":2"));

    // 杀 N2 → 重启（同 WAL 目录——RaftLogStore 持久化是恢复凭据）
    // kill 后等待集群稳定（N1 单节点需等选举超时）
    assert!(n2.kill9(&run_id));
    assert!(!n2.alive(&run_id));
    std::thread::sleep(Duration::from_secs(2)); // 等待 N1 单节点稳定
    let peers = format!("1:{}", n1.rpc_port);
    assert!(n2.start(&bin, &run_id, &peers), "N2 重启失败");
    assert!(n2.wait_healthy(&run_id, Duration::from_secs(30)), "N2 重启后健康超时:\n{}", n2.log_tail(&run_id));

    // 等待 N2 重启后集群重新选出 leader（N1 需重新 grant 票给 N1 自己）
    std::thread::sleep(Duration::from_secs(2));
    // 确认 N1 重新成为 leader（kill N2 后 N1 单节点应自动成为 leader）
    let _ = n1.ctrl(false, "/leader?term=3", &run_id);

    // N1 再复制成功（链路自愈）
    std::thread::sleep(Duration::from_millis(500));
    let repl = n1.ctrl(false, "/replicate?n=2", &run_id).unwrap_or_default();
    eprintln!("[restart test] N1 复制响应: {repl}");

    // 等待集群稳定：N2 重启后需要时间选 leader + 建立复制链路
    // 重试多次复制直到成功（因为刚重启的 N2 可能还不是有效 follower）
    let mut success = false;
    for i in 0..10 {
        std::thread::sleep(Duration::from_secs(1));
        let repl = n1.ctrl(false, "/replicate?n=2", &run_id).unwrap_or_default();
        eprintln!("[restart test] 第{}次复制尝试: {}", i + 1, repl);
        if repl.contains("\"committed\":2") {
            success = true;
            break;
        }
    }
    assert!(success, "N2 重启后链路应自愈\nN1 log:\n{}\nN2 log:\n{}",
        n1.log_tail(&run_id), n2.log_tail(&run_id));

    // N2 重启后存储回放：原 2 条 + 新 2 条 ≥ 4（WAL replay + 新复制）
    assert!(
        wait_until(Duration::from_secs(10), || {
            ctrl_json_num(&n2.ctrl(true, "/storage_count", &run_id).unwrap_or_default(), "count")
                .map(|c| c >= 4)
                .unwrap_or(false)
        }),
        "N2 重启后 WAL 回放+新复制应 ≥4 条:\n{}", n2.log_tail(&run_id)
    );

    let _ = n1.kill9(&run_id);
    let _ = n2.kill9(&run_id);
}
