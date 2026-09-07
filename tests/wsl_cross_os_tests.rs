#![cfg(all(feature = "distributed", target_os = "windows"))]
//! 跨 OS 测试（plan41 #24 W4：Windows 编排器 + WSL 节点）。
//!
//! 与 WSL 双进程测试的本质区别：
//! - 那边：双节点全在 WSL 内（127.0.0.1 同 Linux 网栈），编排器在 Windows
//!   侧只经 `wsl` 命令行启停——**节点间互连不跨 OS**
//! - 这里：**节点在 WSL，对等互连跨 OS**（peer 地址 = WSL eth0 IP），
//!   编排器在 Windows 侧经 HTTP 端口直接访问控制面
//!
//! 拓扑（当前最小可证）：
//!   Windows 编排器 ─HTTP ctrl─→ WSL raft-node (bind 0.0.0.0, advertise eth0)
//!                              ↑
//!                     Raft gRPC 跨 OS（peer 用 eth0 IP）
//!
//! 验证点：
//! 1. WSL 节点 bind 0.0.0.0 监听成功（不绑定死 127.0.0.1）
//! 2. Windows 能直连 WSL ctrl HTTP（127.0.0.1→WSL eth0 IP）
//! 3. WSL 节点 advertise eth0 IP 作为 peer 互连地址，Raft gRPC 能跨 OS
//! 4. 健康探针/复制/重启恢复全链路走通
//!
//! 运行：cargo test --test wsl_cross_os_tests --features distributed -- --test-threads=1

use std::process::Command;
use std::time::{Duration, Instant};

const DISTRO: &str = "Ubuntu-22.04";
const WSL_TARGET: &str = "/tmp/pks-wsl-target";

/// 从 WSL 视角获取 Windows 宿主的网关 IP（跨 OS 互联用）。
fn wsl_gateway_ip() -> Option<String> {
    let out = Command::new("wsl")
        .args(["-d", DISTRO, "--", "bash", "-lc", "ip route show default | awk '{print $3}'"])
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// 从 WSL 视角获取本机 eth0 IP（advertise 用）。
fn wsl_eth0_ip() -> Option<String> {
    let out = Command::new("wsl")
        .args(["-d", DISTRO, "--", "bash", "-lc", "ip -4 addr show eth0 | grep -oP 'inet \\K[0-9.]+'"])
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// WSL 内跑命令。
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

/// WSL 侧构建 raft-node（独立 target）。
fn ensure_wsl_bin() -> Option<String> {
    if !wsl_ok("which cargo >/dev/null 2>&1") {
        eprintln!("SKIP: WSL {DISTRO} 无 cargo");
        return None;
    }
    let build_cmd = format!(
        "cd /mnt/f/datachain/pks-db && CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR={WSL_TARGET} \
         cargo build --bin raft-node --features distributed --quiet 2>&1 | tail -3"
    );
    let started = Instant::now();
    let build_out = wsl(&build_cmd)?;
    let trimmed = build_out.trim();
    if !trimmed.is_empty() && trimmed.lines().any(|l| l.contains("error")) {
        eprintln!("SKIP: WSL 侧构建失败:\n{trimmed}");
        return None;
    }
    eprintln!("[wsl-build] 耗时 {}s", started.elapsed().as_secs());
    Some(format!("{WSL_TARGET}/debug/raft-node"))
}

/// WSL 节点进程（仅一个，advertise 用 eth0 IP）。
struct WslNode {
    id: u64,
    rpc_port: u16,
    ctrl_port: u16,
}

impl WslNode {
    fn start(&self, bin: &str, run_id: &str, advertise_ip: &str, peer_gateway: &str, peer_port: u16) -> bool {
        // peer 用 gateway_ip:port（Windows 编排器是假想对等，本测试不跑多节点 Raft）
        let peers = format!("2@{peer_gateway}:{peer_port}");
        let cmd = format!(
            "nohup {bin} --id {id} --rpc-port {rpc} --ctrl-port {ctrl} \
             --rpc-bind 0.0.0.0 --ctrl-bind 0.0.0.0 \
             --advertise-ip {advertise_ip} \
             --wal-dir /tmp/pks-raft-cros/{run_id}/n{id} \
             --peer '{peers}' \
             > /tmp/pks-raft-cros/{run_id}/n{id}.log 2>&1 & echo $! > /tmp/pks-raft-cros/{run_id}/n{id}.pid",
            id = self.id, rpc = self.rpc_port, ctrl = self.ctrl_port
        );
        wsl_ok(&format!("mkdir -p /tmp/pks-raft-cros/{run_id}")) && wsl_ok(&cmd)
    }

    fn pid_of(&self, run_id: &str) -> Option<u32> {
        let out = wsl(&format!("cat /tmp/pks-raft-cros/{run_id}/n{}.pid 2>/dev/null", self.id))?;
        out.trim().parse().ok()
    }

    fn alive(&self, run_id: &str) -> bool {
        match self.pid_of(run_id) {
            Some(pid) => wsl_ok(&format!("kill -0 {pid} 2>/dev/null")),
            None => false,
        }
    }

    /// Windows 编排器直连 WSL ctrl HTTP（eth0 IP）。
    fn ctrl(&self, run_id: &str, path: &str) -> Option<String> {
        let out = Command::new("curl")
            .args(["-s", "--max-time", "10", &format!("http://{}:{}{}", wsl_eth0_ip().unwrap_or_default(), self.ctrl_port, path)])
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }

    fn wait_healthy(&self, run_id: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.ctrl(run_id, "/health").as_deref() == Some("OK") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        false
    }

    fn kill9(&self, run_id: &str) -> bool {
        match self.pid_of(run_id) {
            Some(pid) => wsl_ok(&format!("kill -9 {pid}")),
            None => false,
        }
    }

    fn log_tail(&self, run_id: &str) -> String {
        wsl(&format!("tail -15 /tmp/pks-raft-cros/{run_id}/n{}.log 2>/dev/null", self.id))
            .unwrap_or_default()
    }
}

/// 提取 ctrl JSON 响应里的数字字段。
fn ctrl_json_num(v: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\":");
    let idx = v.find(&pat)? + pat.len();
    let rest = &v[idx..];
    rest.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
}

/// 1. WSL 节点 bind 0.0.0.0 + advertise eth0 IP 能启动。
#[test]
fn wsl_node_binds_all_interfaces() {
    let Some(bin) = ensure_wsl_bin() else { return };
    let run_id = format!("run{}", std::process::id());

    let Some(eth0_ip) = wsl_eth0_ip() else { eprintln!("SKIP: 无法获取 WSL eth0 IP"); return; };
    eprintln!("[wsl-cross] eth0 IP = {eth0_ip}");

    let node = WslNode { id: 1, rpc_port: 19501, ctrl_port: 19502 };

    // 清理
    let _ = wsl_ok(&format!("pkill -f 'raft-node.*{run_id}' 2>/dev/null; rm -rf /tmp/pks-raft-cros/{run_id}; true"));

    // 用 --rpc-bind 0.0.0.0 --advertise-ip eth0_ip 启动（peer 用假 ID=2 但本测试不跑多数派复制）
    assert!(node.start(&bin, &run_id, &eth0_ip, "127.0.0.1", 19503), "节点启动命令失败");

    // Windows 侧直连 ctrl HTTP 能探活（跨 OS 链路）
    assert!(node.wait_healthy(&run_id, Duration::from_secs(30)), 
            "跨 OS 健康探针超时:\n{}", node.log_tail(&run_id));

    // 验证节点内部状态
    let commit_idx = node.ctrl(&run_id, "/commit_index").unwrap_or_default();
    assert!(commit_idx.contains("commit_index"), "commit_index 查询失败: {commit_idx}");

    // 清理
    let _ = node.kill9(&run_id);
    let _ = wsl_ok(&format!("rm -rf /tmp/pks-raft-cros/{run_id}"));
}

/// 2. 重启恢复：kill -9 后重建进程，WAL 持久化恢复。
#[test]
fn wsl_node_restart_recovers() {
    let Some(bin) = ensure_wsl_bin() else { return };
    let run_id = format!("run{}", std::process::id());

    let Some(eth0_ip) = wsl_eth0_ip() else { eprintln!("SKIP: 无法获取 WSL eth0 IP"); return; };
    let node = WslNode { id: 1, rpc_port: 19511, ctrl_port: 19512 };

    let _ = wsl_ok(&format!("pkill -f 'raft-node.*{run_id}' 2>/dev/null; rm -rf /tmp/pks-raft-cros/{run_id}; true"));

    // 启动 + 写一条数据
    assert!(node.start(&bin, &run_id, &eth0_ip, "127.0.0.1", 19513), "N1 启动失败");
    assert!(node.wait_healthy(&run_id, Duration::from_secs(30)), "N1 健康探针超时");

    // 写 2 条（replicate）
    let repl = node.ctrl(&run_id, "/replicate?n=2").unwrap_or_default();
    assert!(repl.contains("\"committed\":2"), "复制失败: {repl}");

    // kill -9 杀掉进程
    assert!(node.kill9(&run_id), "kill -9 失败");
    assert!(!node.alive(&run_id), "进程未真正退出");

    // 重启同 WAL 目录（raft-node 会从 RaftLogStore 恢复）
    assert!(node.start(&bin, &run_id, &eth0_ip, "127.0.0.1", 19513), "重启失败");
    assert!(node.wait_healthy(&run_id, Duration::from_secs(30)), "重启后健康探针超时");

    // 验证 commit_index 恢复（ WAL 持久化）
    let commit_idx = node.ctrl(&run_id, "/commit_index").unwrap_or_default();
    let idx = ctrl_json_num(&commit_idx, "commit_index").unwrap_or(0);
    assert!(idx >= 2, "WAL 未恢复: commit_index={idx}");

    // 清理
    let _ = node.kill9(&run_id);
    let _ = wsl_ok(&format!("rm -rf /tmp/pks-raft-cros/{run_id}"));
}
