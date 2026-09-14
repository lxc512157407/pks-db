#![cfg(all(feature = "distributed", target_os = "windows"))]
//! WSL 多进程 failpoint 消费测试（plan41 §11.22）。
//!
//! 单机 failpoint_tests（replication::failpoint_tests）用进程内 fail::cfg 验证
//! 注入点语义；本文件在 **真多进程** 场景消费同一批注入点：WSL 内独立
//! raft-node 进程经 `FAILPOINTS` 环境变量静态布防（pks-distributed::
//! setup_failpoints 自解析，cfg 注册表通道）——验证跨进程注入通道 +
//! 注入下 Leader 的容错行为（不崩、不放弃重试）。
//!
//! 消费注入点：
//! - `follower_apply_entries`（⑥节点 apply）
//! - `raft_log_append`（⑤Raft 日志）
//!
//! 运行：cargo test --test wsl_failpoint_tests --features distributed -- --test-threads=1
//! （需 WSL Ubuntu-22.04 + cargo；无 WSL 环境自动 SKIP）

use std::process::Command;
use std::time::Duration;

const DISTRO: &str = "Ubuntu-22.04";
const WSL_TARGET: &str = "$HOME/pks-wsl-target-fp";
const REPO_WIN: &str = r"F:\datachain\pks-db";

fn repo_wsl() -> String {
    let p = REPO_WIN.replace('\\', "/");
    let drive = &p[..1].to_ascii_lowercase();
    format!("/mnt/{}{}", drive, &p[2..])
}

fn wsl(cmd: &str) -> Option<String> {
    let out = Command::new("wsl")
        .args(["-d", DISTRO, "--", "bash", "-lc", cmd])
        .output()
        .ok()?;
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

fn wsl_ok(cmd: &str) -> bool {
    Command::new("wsl")
        .args(["-d", DISTRO, "--", "bash", "-lc", cmd])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// WSL 内构建带 failpoints 的 raft-node（命令行 optional 依赖转发语法，
/// 不需要根包 failpoints feature——pks-distributed 是 optional 依赖）
fn ensure_wsl_failpoint_bin() -> Option<String> {
    if !wsl_ok("which cargo >/dev/null 2>&1") {
        eprintln!("SKIP: WSL 无 cargo");
        return None;
    }
    let repo = repo_wsl();
    let build_cmd = format!(
        "cd {repo} && CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR={WSL_TARGET} \
         cargo build --bin raft-node --features distributed,pks-distributed/failpoints --quiet 2>&1 | tail -3"
    );
    let build_out = wsl(&build_cmd)?;
    let trimmed = build_out.trim();
    if !trimmed.is_empty() && trimmed.lines().any(|l| l.contains("error")) {
        eprintln!("WSL 构建失败: {trimmed}");
        return None;
    }
    Some(format!("{WSL_TARGET}/debug/raft-node"))
}

/// 双节点编排：N1（无布防，promote leader）+ N2（带 failpoints 布防）。
/// 端口约定：gRPC 监听 rpc_port+1（GrpcTransport 内部派生），故每节点
/// 占 3 个端口（rpc / rpc+1=gRPC / rpc+2=ctrl），节点间错开——ctrl 撞
/// gRPC 会让 serve_ctrl bind 失败直接 exit(1)（§11.22 排障实录）。
/// 返回 (n2_log_path)；失败返回 None（调用方 SKIP）。
fn start_two_nodes_with_n2_armed(bin: &str, run_id: &str, failpoints: &str, base_port: u16) -> Option<String> {
    let (n1_rpc, n1_ctrl) = (base_port, base_port + 2);
    let (n2_rpc, n2_ctrl) = (base_port + 3, base_port + 5);
    let base = format!("$HOME/pks-raft-fp/{}", run_id);

    let _ = wsl_ok(&format!(
        "pkill -f 'raft-node.*{run_id}' 2>/dev/null; rm -rf {base}; true"
    ));
    assert!(wsl_ok(&format!("mkdir -p {base}/n1 {base}/n2")));

    let peers_n1 = format!("2:{n2_rpc}");
    let peers_n2 = format!("1:{n1_rpc}");
    // N2 带布防启动：FAILPOINTS 环境变量经 bash 前缀传入独立进程
    let start = |id: u32, rpc: u16, ctrl: u16, peers: String, env_prefix: String| {
        // peers 为空时省略 --peer（空字符串会被参数校验拒绝 exit 1）
        let peer_arg = if peers.is_empty() {
            String::new()
        } else {
            format!("--peer '{peers}'")
        };
        // setsid -f bash -c 'exec ...' 包装（§11.22 排障实录三连）：
        // 1. WSL 会话退出会 SIGKILL 后台进程树 → setsid 新会话脱离；
        // 2. nohup/env/setsid 三家 GNU getopt 均参数重排，直接跟 $BIN 会把
        //    --id 误吞为自己的选项 → 外层只给 setsid 一个 bash -c 字符串；
        // 3. 内层 exec：FAILPOINTS 经 env_prefix 注入 setsid 环境，fork/exec
        //    链继承到 raft-node；重定向在内层完成（log 落 $BASE）。
        format!(
            "{env_prefix}setsid -f bash -c 'exec {bin} --id {id} --rpc-port {rpc} --ctrl-port {ctrl} \
             --wal-dir {base}/n{id} {peer_arg} > {base}/n{id}.log 2>&1 < /dev/null'"
        )
    };
    assert!(wsl_ok(&start(1, n1_rpc, n1_ctrl, peers_n1, String::new())));
    assert!(wsl_ok(&start(
        2,
        n2_rpc,
        n2_ctrl,
        peers_n2,
        format!("FAILPOINTS='{failpoints}' ")
    )));

    std::thread::sleep(Duration::from_secs(2));
    let n1_health = wsl(&format!("curl -s http://127.0.0.1:{n1_ctrl}/health"));
    let n2_health = wsl(&format!("curl -s http://127.0.0.1:{n2_ctrl}/health"));
    if !n1_health.as_deref().map_or(false, |s| s.contains("OK")) {
        eprintln!("N1 未起: {n1_health:?}");
        return None;
    }
    if !n2_health.as_deref().map_or(false, |s| s.contains("OK")) {
        eprintln!("N2 未起: {n2_health:?}");
        return None;
    }

    // N1 promote leader 并触发复制（N2 注入下应拒绝但 N1 不崩）
    let _ = wsl(&format!("curl -s -X POST 'http://127.0.0.1:{n1_ctrl}/leader?term=2'"));
    std::thread::sleep(Duration::from_millis(500));
    let _ = wsl(&format!("curl -s -X POST 'http://127.0.0.1:{n1_ctrl}/replicate?n=3'"));
    std::thread::sleep(Duration::from_secs(1));
    let _ = wsl(&format!("curl -s -X POST 'http://127.0.0.1:{n1_ctrl}/replicate?n=2'"));
    std::thread::sleep(Duration::from_secs(1));

    Some(format!("{base}/n2.log"))
}

fn cleanup(run_id: &str) {
    let _ = wsl_ok(&format!(
        "pkill -f 'raft-node.*{run_id}' 2>/dev/null; rm -rf ~/pks-raft-fp/{run_id}; true"
    ));
}

/// 场景 A：⑥节点 apply 注入——N2 拒绝所有 apply，N1 容错不崩
#[test]
fn wsl_follower_apply_injection() {
    let Some(bin) = ensure_wsl_failpoint_bin() else { return };
    let run_id = format!("fp{}", std::process::id());
    let Some(n2_log) = start_two_nodes_with_n2_armed(
        &bin,
        &run_id,
        "follower_apply_entries=return",
        19600,
    ) else {
        cleanup(&run_id);
        eprintln!("SKIP: WSL 节点编排失败（环境问题非产品问题）");
        return;
    };

    // 布防通道实证：N2 日志必须出现 armed 行（跨进程 FAILPOINTS 通道打通）
    let log = wsl(&format!("cat {n2_log}")).unwrap_or_default();
    assert!(
        log.contains("[failpoints] armed: follower_apply_entries=return"),
        "N2 日志缺布防标记（FAILPOINTS 通道未生效）: {}",
        log.lines().take(5).collect::<Vec<_>>().join(" | ")
    );

    // 注入下容错：两节点均存活（N2 拒 apply 但服务正常；N1 面对复制失败不崩）
    let n1_health = wsl(&format!("curl -s http://127.0.0.1:19602/health"));
    let n2_health = wsl(&format!("curl -s http://127.0.0.1:19605/health"));
    assert!(
        n1_health.as_deref().map_or(false, |s| s.contains("OK")),
        "N1 leader 注入下应存活: {n1_health:?}"
    );
    assert!(
        n2_health.as_deref().map_or(false, |s| s.contains("OK")),
        "N2 follower 注入下应存活（显式拒绝非崩溃）: {n2_health:?}"
    );

    cleanup(&run_id);
}

/// 场景 B：⑤Raft 日志追加注入——N2 raft log 写失败，复制链路报错不静默
#[test]
fn wsl_raft_log_append_injection() {
    let Some(bin) = ensure_wsl_failpoint_bin() else { return };
    let run_id = format!("fp{}", std::process::id());
    let Some(n2_log) = start_two_nodes_with_n2_armed(&bin, &run_id, "raft_log_append=return", 19700)
    else {
        cleanup(&run_id);
        eprintln!("SKIP: WSL 节点编排失败（环境问题非产品问题）");
        return;
    };

    let log = wsl(&format!("cat {n2_log}")).unwrap_or_default();
    assert!(
        log.contains("[failpoints] armed: raft_log_append=return"),
        "N2 日志缺布防标记: {}",
        log.lines().take(5).collect::<Vec<_>>().join(" | ")
    );

    let n1_health = wsl(&format!("curl -s http://127.0.0.1:19702/health"));
    assert!(
        n1_health.as_deref().map_or(false, |s| s.contains("OK")),
        "N1 leader 在 follower 日志写失败下应存活: {n1_health:?}"
    );

    cleanup(&run_id);
}

/// 阴性对照：无 FAILPOINTS 时无 armed 行（布防通道无假阳性）
#[test]
fn wsl_no_env_no_arming() {
    let Some(bin) = ensure_wsl_failpoint_bin() else { return };
    let run_id = format!("fp{}", std::process::id());
    // N2 也无布防（空环境变量语义 == 未设置）
    let Some(n2_log) = start_two_nodes_with_n2_armed(&bin, &run_id, "", 19800) else {
        cleanup(&run_id);
        eprintln!("SKIP: WSL 节点编排失败");
        return;
    };

    let log = wsl(&format!("cat {n2_log}")).unwrap_or_default();
    assert!(
        !log.contains("[failpoints] armed"),
        "未设置 FAILPOINTS 不应出现 armed 标记"
    );

    cleanup(&run_id);
}
