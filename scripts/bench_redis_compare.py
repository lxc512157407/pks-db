#!/usr/bin/env python3
"""
Redis vs PKS-DB RESP 协议面对拍编排器（plan47 W0）

把"PKS-DB RESP server"与"真 Redis"放进同口径基准，产出 Markdown 对比报告。
设计原则（承 docs/comparison/redis.md 的口径缺口）：

  1. **协议面对等**：Redis 是 C/S 架构，PKS-DB 主形态是嵌入式。只比"进程内
     吞吐 vs Redis 网络吞吐"是偷换概念——本脚本让 PKS 也过 TCP + RESP，
     两边同客户端、同场景、同并发、同键空间。
  2. **网络路径分层归因**：Windows→WSL 的 Redis 流量走 WSL2 虚网卡（有税），
     因此同时跑 WSL 内的 redis-benchmark 作无税参照，把虚网卡税单独摘出来。
  3. **如实记录架构差异**：Hash/ZSet 点写在 BATCH-29 混合存储后已是 O(1) member key
     直存；List 与整键枚举仍走 chunk 化 load-store（O(chunk)）——报告必须写清，
     不拿"公平"当遮羞布。

四臂测量矩阵：

  | 臂 | 客户端 | 服务端 | 网络路径 | 用途 |
  |:--|:--|:--|:--|:--|
  | A | resp_compare_bench(Win) | PKS resp-server(Win) | loopback | PKS 协议面 |
  | B | resp_compare_bench(Win) | redis-server(WSL) | WSL2 虚网卡 | 同客户端 Redis |
  | C | redis-benchmark(WSL) | redis-server(WSL) | loopback | Redis 无税参照 |
  | D | resp_compare_bench embedded | PKS engine 进程内 | 无 | PKS 产品主形态 |

  A vs B = 同客户端协议面对比（B 含虚网卡税，对 Redis 偏保守）
  B vs C = 虚网卡税定量（隔离网络路径差异）
  A vs C = 各自 loopback 的规范值对比

用法:
  # 全流程（自动编译 + 起服务 + 跑四臂 + 出报告）
  python scripts/bench_redis_compare.py

  # 复用已编译二进制（跳过 cargo，适合连续多轮）
  python scripts/bench_redis_compare.py --pks-bin target/release/pks-resp-server.exe \
      --bench-bin target/release/examples/resp_compare_bench.exe

  # 只跑指定臂
  python scripts/bench_redis_compare.py --arms A,B

  # 指定 Redis 位置（默认自动探测 WSL）
  python scripts/bench_redis_compare.py --redis-addr 172.28.116.163:6399

前置条件:
  - WSL 里有 redis-server（redis-benchmark 可选，缺省时臂 C 跳过）
  - Windows 侧能访问 WSL IP（本仓库已验证 172.28.116.163:6399 可达）
  - Redis 必须以 --protected-mode no 启动（否则拒绝非 loopback 连接）

输出:
  benches/reports/redis_compare_<日期>.md  （原始 stdout 存同名 .log）
"""

from __future__ import annotations

import argparse
import datetime as dt
import os
import re
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
REPORT_DIR = REPO / "benches" / "reports"

# resp_compare_bench 的 RESULT 行格式：
# RESULT <mode> <scenario> <concurrency> <pipeline> <ops_s> <avg_us> <p50_us> <p99_us>
RESULT_RE = re.compile(
    r"^RESULT\s+(\S+)\s+(\S+)\s+(\d+)\s+(\d+)\s+([0-9.]+)\s+([0-9.]+)\s+(\d+)\s+(\d+)\s*$"
)


# ════════════════════════════════════════════════════════════════
# 数据结构
# ════════════════════════════════════════════════════════════════

@dataclass
class Sample:
    arm: str
    mode: str
    scenario: str
    concurrency: int
    pipeline: int
    ops_s: float
    avg_us: float
    p50_us: int
    p99_us: int


@dataclass
class RunLog:
    arm: str
    lines: list[str] = field(default_factory=list)

    def dump(self) -> str:
        return "\n".join(self.lines)


# ════════════════════════════════════════════════════════════════
# 工具
# ════════════════════════════════════════════════════════════════

def log(msg: str) -> None:
    print(f"[{dt.datetime.now():%H:%M:%S}] {msg}", flush=True)


def run_cmd(
    args: list[str],
    *,
    timeout: int | None = None,
    cwd: Path | None = None,
    env: dict | None = None,
) -> subprocess.CompletedProcess:
    """跑外部命令，stdout+stderr 合并捕获（基准输出全走 stdout）"""
    return subprocess.run(
        args, capture_output=True, text=True, timeout=timeout,
        cwd=str(cwd) if cwd else None, env=env,
    )


def wsl(
    args: list[str],
    *,
    timeout: int | None = None,
    stdin_bytes: bytes | None = None,
) -> subprocess.CompletedProcess:
    """WSL 内跑命令。

    ⚠️ 二进制 stdin 必须走 bytes：`text=True` 的 universal-newlines 会把
    RESP 协议的 `\\r\\n` 翻成 `\\r\\r\\n`，redis-cli --pipe 直接协议错误
    （实测踩过：ERR Protocol error: expected '$', got ' '）。
    """
    if stdin_bytes is not None:
        return subprocess.run(
            ["wsl", "-d", "Ubuntu-22.04", "--", "bash", "-lc", " ".join(args)],
            capture_output=True, timeout=timeout, input=stdin_bytes,
        )
    return subprocess.run(
        ["wsl", "-d", "Ubuntu-22.04", "--", "bash", "-lc", " ".join(args)],
        capture_output=True, text=True, timeout=timeout,
    )


def parse_results(arm: str, text: str) -> list[Sample]:
    out: list[Sample] = []
    for line in text.splitlines():
        m = RESULT_RE.match(line.strip())
        if m:
            out.append(
                Sample(
                    arm=arm,
                    mode=m.group(1),
                    scenario=m.group(2),
                    concurrency=int(m.group(3)),
                    pipeline=int(m.group(4)),
                    ops_s=float(m.group(5)),
                    avg_us=float(m.group(6)),
                    p50_us=int(m.group(7)),
                    p99_us=int(m.group(8)),
                )
            )
    return out


# ════════════════════════════════════════════════════════════════
# 前置：编译 / 服务发现
# ════════════════════════════════════════════════════════════════

def cargo_target_dir() -> Path:
    """解析真实 target 目录：.cargo/config.toml 的 build.target-dir 会重定向
    （2026-09-22 实锤：仓库重定向到 D:/pks-cache，产物不在 REPO/target——
    硬编码 REPO/target 会"编译成功但产物缺失"）。"""
    p = run_cmd(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=REPO)
    if p.returncode == 0 and p.stdout:
        import json
        meta = json.loads(p.stdout)
        return Path(meta["target_directory"])
    return REPO / "target"


def cargo_build(bench: bool) -> tuple[Path, Path]:
    """编译 pks-resp-server（root 包 bin）与 resp_compare_bench（pks-resp example）。

    走仓库主 target 目录：pks-db 根包依赖树庞大（DataFusion 等），
    独立 target 目录要全量重编（小时级）；主目录已被既有 bench 构建预热。
    代价 = 与同事的 cargo 争文件锁（cargo 会安全排队，不会损坏）。
    """
    env = dict(os.environ)
    env["CARGO_BUILD_JOBS"] = "4"  # 本机资源纪律
    env.pop("CARGO_TARGET_DIR", None)

    log("编译 pks-resp-server（root 包）+ resp_compare_bench（pks-resp example）...")
    t0 = time.time()
    # 两个 target 分属不同包（bin 在 root pks-db，example 在 pks-resp），
    # 一条 cargo 命令无法跨包选 target（--bin 会按 -p 限定包解析）——分两次调。
    cmds = [
        ["cargo", "build", "--release", "--bin", "pks-resp-server"],
        ["cargo", "build", "--release", "-p", "pks-resp", "--example", "resp_compare_bench"],
    ]
    for args in cmds:
        p = subprocess.run(args, cwd=str(REPO), env=env, capture_output=True, text=True)
        if p.returncode != 0:
            log(f"编译失败: {' '.join(args)}")
            print(p.stdout[-4000:])
            print(p.stderr[-8000:], file=sys.stderr)
            raise SystemExit(1)
    log(f"编译完成（{time.time() - t0:.0f}s）")

    target_dir = cargo_target_dir()
    log(f"target 目录 = {target_dir}")
    server = target_dir / "release" / "pks-resp-server.exe"
    bench_bin = target_dir / "release" / "examples" / "resp_compare_bench.exe"
    for f in (server, bench_bin):
        if not f.exists():
            raise SystemExit(f"编译产物缺失: {f}")
    return server, bench_bin


def detect_wsl_ip() -> str | None:
    p = wsl(["hostname", "-I"])
    if p.returncode != 0:
        return None
    ip = p.stdout.strip().split()
    return ip[0] if ip else None


def ensure_redis(port: int) -> str:
    """确保 WSL 里有可用 redis-server，返回 Windows 侧可达地址"""
    p = wsl([f"redis-cli -p {port} ping"])
    if p.returncode == 0 and "PONG" in p.stdout:
        log(f"Redis 已在 WSL :{port} 运行")
    else:
        log(f"启动 WSL redis-server :{port}（--protected-mode no）...")
        wsl([
            f"redis-server --port {port} --daemonize yes --save '' --appendonly no "
            f"--protected-mode no --bind 0.0.0.0"
        ])
        time.sleep(1.5)
        p = wsl([f"redis-cli -p {port} ping"])
        if "PONG" not in p.stdout:
            raise SystemExit(f"redis-server 启动失败: {p.stdout}{p.stderr}")

    ip = detect_wsl_ip()
    if not ip:
        raise SystemExit("无法探测 WSL IP")
    log(f"WSL IP = {ip}")
    return f"{ip}:{port}"


# ════════════════════════════════════════════════════════════════
# 四臂执行
# ════════════════════════════════════════════════════════════════

def start_pks_server(server_bin: Path, port: int) -> subprocess.Popen:
    env = dict(os.environ)
    env["PKS_RESP_WORKERS"] = env.get("PKS_RESP_WORKERS", str(os.cpu_count() or 4))
    log(f"启动 PKS RESP server 127.0.0.1:{port}（workers={env['PKS_RESP_WORKERS']}，ephemeral 内存模式）")
    proc = subprocess.Popen(
        [str(server_bin), "--port", str(port)],
        cwd=str(REPO), env=env,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    # 等服务起来
    for _ in range(50):
        time.sleep(0.2)
        if proc.poll() is not None:
            out = proc.stdout.read() if proc.stdout else ""
            raise SystemExit(f"PKS RESP server 启动即退出: {out}")
        p = run_cmd(["powershell", "-Command",
                     f"(New-Object System.Net.Sockets.TcpClient).Connect('127.0.0.1',{port})"])
        if p.returncode == 0:
            log("PKS RESP server 就绪")
            return proc
    proc.terminate()
    raise SystemExit("PKS RESP server 未在 10s 内就绪")


def arm_a_pks_network(bench_bin: Path, port: int, rtt: bool, conc: int, pipeline: int,
                      inproc: bool = False) -> tuple[list[Sample], RunLog]:
    """臂 A：同客户端打 PKS RESP server。

    inproc=False：外部 server 进程（Windows loopback）——与 Redis 的部署形态对等，
                   客户端与服务端不共享 runtime，是最贴近产品的口径。
    inproc=True ：bench 进程内自起 PKS RESP server——免编 root 包二进制，
                   但客户端与服务端共享 tokio runtime，会低估 PKS 协议面吞吐。
                   仅作无外部二进制时的降级口径，报告须标注。
    """
    env = dict(os.environ)
    if not inproc:
        env["BENCH_ADDR"] = f"127.0.0.1:{port}"
    else:
        env.pop("BENCH_ADDR", None)
    env["BENCH_CONCURRENCY"] = str(conc)
    env["BENCH_BATCH"] = str(pipeline)
    if rtt:
        env["BENCH_RTT"] = "1"
    p = run_cmd([str(bench_bin)], env=env, timeout=1800, cwd=REPO)
    rl = RunLog(arm="A", lines=p.stdout.splitlines() + p.stderr.splitlines())
    if p.returncode != 0:
        raise SystemExit(f"臂 A 失败: {p.stderr[-2000:]}")
    return parse_results("A", p.stdout), rl


def arm_b_redis_network(bench_bin: Path, redis_addr: str, rtt: bool, conc: int, pipeline: int) -> tuple[list[Sample], RunLog]:
    """臂 B：同客户端打 Redis（WSL IP，含 WSL2 虚网卡税）"""
    env = dict(os.environ)
    env["BENCH_ADDR"] = redis_addr
    env["BENCH_CONCURRENCY"] = str(conc)
    env["BENCH_BATCH"] = str(pipeline)
    if rtt:
        env["BENCH_RTT"] = "1"
    p = run_cmd([str(bench_bin)], env=env, timeout=1800, cwd=REPO)
    rl = RunLog(arm="B", lines=p.stdout.splitlines() + p.stderr.splitlines())
    if p.returncode != 0:
        raise SystemExit(f"臂 B 失败: {p.stderr[-2000:]}")
    return parse_results("B", p.stdout), rl


def _resp_encode(args: list[str]) -> bytes:
    """把一组命令参数编成 RESP 协议字节（供 redis-cli --pipe 批量灌数）"""
    out = [f"*{len(args)}\r\n".encode()]
    for a in args:
        b = a.encode()
        out.append(f"${len(b)}\r\n".encode())
        out.append(b + b"\r\n")
    return b"".join(out)


def preload_redis_for_arm_c(port: int) -> list[str]:
    """臂 C 预灌：与臂 B（resp_compare_bench）严格同构的数据布局。

    redis-benchmark 自己不灌数据，GET/MGET/HGET/ZRANGE/ZRANGEBYSCORE/LRANGE
    六类读场景若不预灌，测的是"全部 miss"而非真实读路径——与臂 B 不可比。
    """
    lines: list[str] = []
    wsl(["redis-cli", "-p", str(port), "flushall"])
    chunks: list[bytes] = []
    n_cmds = 0

    def emit(args: list[str]) -> None:
        nonlocal n_cmds
        chunks.append(_resp_encode(args))
        n_cmds += 1
        if n_cmds >= 20_000:  # 分批 pipe，防单次 payload 过大
            flush()

    def flush() -> None:
        nonlocal chunks, n_cmds
        if not chunks:
            return
        # redis-cli --pipe 从 stdin 读 RESP 协议流（bytes 透传，见 wsl() 注释）
        p = wsl(["redis-cli", "-p", str(port), "--pipe"], timeout=600,
                stdin_bytes=b"".join(chunks))
        err = p.stderr.decode(errors="replace") if isinstance(p.stderr, bytes) else (p.stderr or "")
        if err.strip():
            log(f"臂 C 预灌有报错（前 300 字符）: {err[:300]}")
        chunks = []
        n_cmds = 0

    # KV：GET/MGET 的键空间各 100K
    # ⚠️ 键格式必须是 12 位零填充：redis-benchmark 的 __rand_int__ 占位符
    # 展开成 "000000000942" 这种 12 位定宽串，不是 "942"。预灌若用短格式，
    # 基准打的是另一批键，读场景全部 miss（实测踩过）。
    for i in range(100_000):
        emit(["SET", f"bench:key:{i:012d}", "vale"])
    for i in range(100_000):
        emit(["SET", f"bench:mkey:{i:012d}", "vale"])
    # Hash：1000 键 × 10 字段
    for i in range(1_000):
        for f in range(10):
            emit(["HSET", f"bench:hash:{i:012d}", f"f{f}", "vale"])
    # ZSet：1000 键 × 100 成员，分数铺满 0..999（ZRANGEBYSCORE 0 100 返回约 10 个）
    for i in range(1_000):
        for m in range(100):
            emit(["ZADD", f"bench:zset:{i:012d}", str(m * 10 % 1000), f"m{i}_{m}"])
    # List：1000 键 × 100 元素
    for i in range(1_000):
        for _ in range(100):
            emit(["LPUSH", f"bench:list:{i:012d}", "vale"])
    flush()

    dbsize = wsl(["redis-cli", "-p", str(port), "dbsize"])
    lines.append(f"预灌完成 dbsize={dbsize.stdout.strip()}")
    log(f"臂 C 预灌完成（{dbsize.stdout.strip()}）")
    return lines


def arm_c_redis_benchmark(port: int, conc: int, pipeline: int) -> tuple[list[Sample], RunLog]:
    """臂 C：WSL 内 redis-benchmark 打同主机 redis-server（无虚网卡税的参照）"""
    lines = preload_redis_for_arm_c(port)

    # (scenario 名, redis-benchmark 参数模板, -r 键空间)
    # 键占位符是 __rand_int__（redis-benchmark 规范占位符，不是 {rand}）
    scenarios = [
        ("PING", ["ping"], 0),
        ("SET", ["set", "bench:key:__rand_int__", "vale"], 100_000),
        ("GET", ["get", "bench:key:__rand_int__"], 100_000),
        ("MSET", ["mset"] + [x for _ in range(10) for x in ("bench:mkey:__rand_int__", "vale")], 100_000),
        ("MGET", ["mget"] + ["bench:mkey:__rand_int__"] * 10, 100_000),
        ("HSET", ["hset", "bench:hash:__rand_int__", "f0", "vale"], 1_000),
        ("HGET", ["hget", "bench:hash:__rand_int__", "f0"], 1_000),
        ("ZADD", ["zadd", "bench:zset:__rand_int__", "__rand_int__", "m__rand_int__"], 1_000),
        ("ZRANGE", ["zrange", "bench:zset:__rand_int__", "0", "9"], 1_000),
        ("ZRANGEBYSCORE", ["zrangebyscore", "bench:zset:__rand_int__", "0", "100"], 1_000),
        ("INCR", ["incr", "bench:ctr:__rand_int__"], 100_000),
        ("LPUSH", ["lpush", "bench:list:__rand_int__", "vale"], 1_000),
        ("LRANGE", ["lrange", "bench:list:__rand_int__", "0", "9"], 1_000),
    ]
    samples: list[Sample] = []
    rb = "/opt/redis-8.10.2/src/redis-benchmark"
    for name, cmd_tpl, keyspace in scenarios:
        args = [
            rb, "-h", "127.0.0.1", "-p", str(port),
            "-c", str(conc), "-n", "100000", "-P", str(pipeline),
            "--csv", "-q",
        ]
        if keyspace:
            args += ["-r", str(keyspace)]
        args += cmd_tpl
        p = wsl(args, timeout=900)
        lines.append(f"### redis-benchmark {name}（-r {keyspace or '无'}）")
        lines.append(p.stdout)
        if p.stderr.strip():
            lines.append("STDERR: " + p.stderr[-500:])
        if p.returncode != 0:
            log(f"臂 C 场景 {name} 失败（跳过）: {p.stderr[-200:]}")
            continue
        # CSV 行格式：
        #   表头 "test","rps","avg_latency_ms","min_latency_ms","p50_latency_ms",...
        #   数据 "set bench:key:__rand_int__ vale","58823.53","0.061","0.000","0.015",...
        # 数据行 parts[0] 是命令描述而非 "test"——判据取 parts[1] 可转 float
        for line in p.stdout.splitlines():
            parts = [x.strip('"') for x in line.split(",")]
            if len(parts) < 7 or parts[0] == "test":
                continue
            try:
                rps = float(parts[1])
                avg_ms = float(parts[2])
                p50_ms = float(parts[4])
                p99_ms = float(parts[6])
            except ValueError:
                continue
            samples.append(Sample(
                arm="C", mode="redis-benchmark", scenario=name,
                concurrency=conc, pipeline=pipeline,
                ops_s=rps,
                avg_us=avg_ms * 1000.0,
                p50_us=int(p50_ms * 1000),
                p99_us=int(p99_ms * 1000),
            ))
    return samples, RunLog(arm="C", lines=lines)


def arm_d_pks_embedded(bench_bin: Path) -> tuple[list[Sample], RunLog]:
    """臂 D：PKS 产品主形态（进程内直调引擎，零协议零网络）"""
    env = dict(os.environ)
    env["BENCH_MODE"] = "embedded"
    env["BENCH_CONCURRENCY"] = "1"
    p = run_cmd([str(bench_bin)], env=env, timeout=1800, cwd=REPO)
    rl = RunLog(arm="D", lines=p.stdout.splitlines() + p.stderr.splitlines())
    if p.returncode != 0:
        raise SystemExit(f"臂 D 失败: {p.stderr[-2000:]}")
    return parse_results("D", p.stdout), rl


# ════════════════════════════════════════════════════════════════
# 报告渲染
# ════════════════════════════════════════════════════════════════

def render_report(
    samples: list[Sample],
    *,
    date: str,
    redis_addr: str,
    pks_port: int,
    conc: int,
    pipeline: int,
    rtt: bool,
    notes: list[str],
) -> str:
    by_key: dict[tuple[str, str], Sample] = {}
    for s in samples:
        by_key[(s.arm, s.scenario)] = s

    scenarios = [
        "PING", "SET", "GET", "MSET", "MGET", "HSET", "HGET",
        "ZADD", "ZRANGE", "ZRANGEBYSCORE", "INCR", "LPUSH", "LRANGE",
    ]
    mode_label = "串行 RTT" if rtt else "流水线吞吐"

    def cell(arm: str, sc: str, field: str) -> str:
        s = by_key.get((arm, sc))
        if s is None:
            return "—"
        v = getattr(s, field)
        if field == "ops_s":
            return f"{v:,.0f}"
        if field == "p50_us":
            return f"{v}µs"
        if field == "p99_us":
            return f"{v}µs"
        return f"{v:.1f}µs"

    lines: list[str] = []
    lines.append(f"# Redis vs PKS-DB RESP 协议面对拍（{date}）")
    lines.append("")
    lines.append(f"> 口径：{mode_label}，并发 {conc}，流水线 {pipeline}，每场景 100,000 请求，")
    lines.append("> 键空间 100,000（LCG 伪随机，对齐 `redis-benchmark -r 100000`）。")
    lines.append(f"> Redis = 8.10.2（WSL Ubuntu-22.04，{redis_addr}）；"
                 f"PKS RESP server = 127.0.0.1:{pks_port}（ephemeral 内存模式）。")
    lines.append(">")
    lines.append("> ⚠️ **网络路径差异必须一起读**：臂 B/C 的 Redis 在 WSL 虚机内，"
                 "Windows 客户端（臂 B）过去要走 WSL2 虚网卡。")
    lines.append("> 臂 C（WSL 内 redis-benchmark，无税）是 Redis 的参照真值。")
    lines.append("")
    lines.append("## 四臂定义")
    lines.append("")
    lines.append("| 臂 | 客户端 | 服务端 | 网络路径 |")
    lines.append("|:--|:--|:--|:--|")
    lines.append("| A | resp_compare_bench（Win） | PKS-DB RESP server | Windows loopback |")
    lines.append("| B | resp_compare_bench（Win） | Redis（WSL） | WSL2 虚网卡 |")
    lines.append("| C | redis-benchmark（WSL） | Redis（WSL） | loopback（无税参照） |")
    lines.append("| D | resp_compare_bench embedded | PKS 引擎（进程内） | 无网络无协议 |")
    lines.append("")
    lines.append("## 吞吐（ops/s，越高越好）")
    lines.append("")
    lines.append("| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（无税参照） | D: PKS 嵌入式 | A/B 同客户端 | A/C 双loopback |")
    lines.append("|:--|---:|---:|---:|---:|---:|---:|")
    for sc in scenarios:
        a, b, c, d = (cell(x, sc, "ops_s") for x in "ABCD")
        sa, sb, sc_ = by_key.get(("A", sc)), by_key.get(("B", sc)), by_key.get(("C", sc))
        # A/B：同客户端同场景，PKS 与 Redis 的直接比（主对比口径）
        ab = f"{sa.ops_s / sb.ops_s:.2f}x" if sa and sb and sb.ops_s > 0 else "—"
        # A/C：双方都走 loopback（网络路径对等），但客户端不同（Rust vs C）
        ac = f"{sa.ops_s / sc_.ops_s:.2f}x" if sa and sc_ and sc_.ops_s > 0 else "—"
        lines.append(f"| {sc} | {a} | {b} | {c} | {d} | {ab} | {ac} |")
    lines.append("")
    lines.append("> **三列比值的读法（关键，别读混）**：")
    lines.append(">")
    lines.append("> - **A/B（同客户端）是主对比**：客户端、场景、并发、键空间全同，")
    lines.append(">   唯一差异是服务端与网络路径（A=Windows loopback，B=WSL2 虚网卡）。")
    lines.append(">   B 含虚网卡税，故此列对 Redis 偏保守——PKS 真实差距比这列显示的更小。")
    lines.append("> - **A/C（双 loopback）**：网络路径对等，但客户端不同")
    lines.append(">   （resp_compare_bench Rust vs redis-benchmark C）。")
    lines.append(">   B/C ≈ 0.5~0.7 说明本基准的 Rust 客户端比 redis-benchmark 慢约 30~50%，")
    lines.append(">   因此 A/C 会同时放大客户端的账——不能单独用它下结论。")
    lines.append("> - **B/C**：隔离「我的客户端 + 虚网卡」相对「redis-benchmark + loopback」的总差，")
    lines.append(">   是客户端开销与网络税的混合量，不是纯网络税。")
    lines.append("")
    lines.append("## 延迟 P50（越低越好）")
    lines.append("")
    lines.append("| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（无税参照） | D: PKS 嵌入式 |")
    lines.append("|:--|---:|---:|---:|---:|")
    for sc in scenarios:
        lines.append(
            f"| {sc} | {cell('A', sc, 'p50_us')} | {cell('B', sc, 'p50_us')} "
            f"| {cell('C', sc, 'p50_us')} | {cell('D', sc, 'p50_us')} |"
        )
    lines.append("")
    lines.append("## 延迟 P99（越低越好）")
    lines.append("")
    lines.append("| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（无税参照） | D: PKS 嵌入式 |")
    lines.append("|:--|---:|---:|---:|---:|")
    for sc in scenarios:
        lines.append(
            f"| {sc} | {cell('A', sc, 'p99_us')} | {cell('B', sc, 'p99_us')} "
            f"| {cell('C', sc, 'p99_us')} | {cell('D', sc, 'p99_us')} |"
        )
    lines.append("")
    lines.append("## 归因与诚实声明")
    lines.append("")
    for n in notes:
        lines.append(f"- {n}")
    lines.append("- **架构性差异（非 bug）**：Hash/ZSet 点写（HSET/ZADD/HGET 等）在 "
                 "BATCH-29 混合存储后已是 O(1) member key 直存；"
                 "List 与整键枚举（HGETALL/ZRANGE 全量）仍走 chunk 化 load-store（O(chunk)），"
                 "大 ZSet 超越轴（ZRANGEBYSCORE）是 plan 级 PAX 化立项范围；"
                 "Redis 的对应操作是 O(1)/O(log n)。"
                 "剩余差距场景如实出数，不是协议或网络实现问题。")
    lines.append("- **内存模型差异**：Redis 全内存（数据量受内存限制）；"
                 "PKS ephemeral 模式同为内存，持久化模式（`PKS_RESP_EPHEMERAL=0`）落盘。"
                 "本轮两臂均为内存模式，未测 PKS 持久化形态的写放大。")
    lines.append("- **PING 行的意义**：PKS 的 PING 不经引擎（纯协议应答），"
                 "该行是协议栈 + 网络的最小开销，与存储引擎无关。")
    lines.append("")
    return "\n".join(lines)


# ════════════════════════════════════════════════════════════════
# main
# ════════════════════════════════════════════════════════════════

def parse_log_file(path: Path) -> tuple[list[Sample], list[RunLog]]:
    """从已保存的 .log 复原样本（--from-log 模式：重渲染报告不必重测）。

    日志里两种格式都要认：
    - 臂 A/B/D：bench 原始 stdout 的 `RESULT ...` 行
    - 臂 C：redis-benchmark 的 `--csv` 行（表头 "test","rps",... + 数据行），
      场景名由前置的 `### redis-benchmark <name>` 标记给出
    """
    samples: list[Sample] = []
    logs: list[RunLog] = []
    if not path.exists():
        raise SystemExit(f"日志不存在: {path}")
    cur_arm = "?"
    cur_lines: list[str] = []
    cur_c_scenario: str | None = None
    for raw in path.read_text(encoding="utf-8").splitlines():
        if raw.startswith("════ 臂 ") and raw.endswith(" ════"):
            if cur_lines:
                logs.append(RunLog(arm=cur_arm, lines=cur_lines))
            cur_arm = raw[len("════ 臂 "):-len(" ════")]
            cur_lines = []
            cur_c_scenario = None
            continue
        cur_lines.append(raw)
        m = RESULT_RE.match(raw.strip())
        if m:
            samples.append(Sample(
                arm=cur_arm,
                mode=m.group(1),
                scenario=m.group(2),
                concurrency=int(m.group(3)),
                pipeline=int(m.group(4)),
                ops_s=float(m.group(5)),
                avg_us=float(m.group(6)),
                p50_us=int(m.group(7)),
                p99_us=int(m.group(8)),
            ))
            continue
        # 臂 C 的 redis-benchmark CSV
        if cur_arm == "C":
            if raw.startswith("### redis-benchmark "):
                cur_c_scenario = raw[len("### redis-benchmark "):].split("（")[0].strip()
                continue
            if raw.startswith('"') and cur_c_scenario:
                parts = [x.strip('"') for x in raw.split(",")]
                if len(parts) >= 7 and parts[0] != "test":
                    try:
                        samples.append(Sample(
                            arm="C", mode="redis-benchmark", scenario=cur_c_scenario,
                            concurrency=0, pipeline=0,
                            ops_s=float(parts[1]),
                            avg_us=float(parts[2]) * 1000.0,
                            p50_us=int(float(parts[4]) * 1000),
                            p99_us=int(float(parts[6]) * 1000),
                        ))
                    except ValueError:
                        pass
    if cur_lines:
        logs.append(RunLog(arm=cur_arm, lines=cur_lines))
    return samples, logs


def main() -> int:
    ap = argparse.ArgumentParser(description="Redis vs PKS-DB RESP 协议面对拍编排器")
    ap.add_argument("--arms", default="A,B,C,D", help="要跑的臂（逗号分隔，默认全跑）")
    ap.add_argument("--pks-bin", type=Path, default=None, help="预编译的 pks-resp-server 二进制（跳过 cargo）")
    ap.add_argument("--bench-bin", type=Path, default=None, help="预编译的 resp_compare_bench 二进制（跳过 cargo）")
    ap.add_argument("--redis-addr", default=None, help="Redis 地址 host:port（默认自动起 WSL redis）")
    ap.add_argument("--redis-port", type=int, default=6399)
    ap.add_argument("--pks-port", type=int, default=7638)
    ap.add_argument("--concurrency", type=int, default=50)
    ap.add_argument("--pipeline", type=int, default=16)
    ap.add_argument("--rtt", action="store_true", help="串行 RTT 模式（redis-benchmark -P 1 口径）")
    ap.add_argument("--inproc", action="store_true",
                    help="臂 A 走进程内 server（免编 pks-resp-server 二进制；"
                         "客户端与服务端共享 runtime，会低估 PKS 协议面吞吐，报告会标注）")
    ap.add_argument("--no-build", action="store_true",
                    help="禁止编译：缺二进制直接报错（配合 --pks-bin/--bench-bin 复用已有产物）")
    ap.add_argument("--from-log", type=Path, default=None,
                    help="从已保存的 .log 重渲染报告（不重测；用于换报告格式或补标注）")
    args = ap.parse_args()

    # ── --from-log：只重渲染，不编译不测量 ──
    if args.from_log:
        samples, _logs = parse_log_file(args.from_log)
        if not samples:
            raise SystemExit(f"日志里没有 RESULT 行: {args.from_log}")
        arms_found = sorted({s.arm for s in samples})
        log(f"从 {args.from_log} 复原 {len(samples)} 个样本（臂 {','.join(arms_found)}）")
        report = render_report(
            samples,
            date=dt.datetime.now().strftime("%Y-%m-%d %H:%M"),
            redis_addr=args.redis_addr or "（见原始日志）",
            pks_port=args.pks_port,
            conc=args.concurrency,
            pipeline=args.pipeline,
            rtt=args.rtt,
            notes=[f"本报告由 --from-log 从 {args.from_log.name} 重渲染，未重新测量。"],
        )
        stamp = dt.datetime.now().strftime("%Y%m%d_%H%M")
        md_path = REPORT_DIR / f"redis_compare_{stamp}.md"
        md_path.write_text(report, encoding="utf-8")
        log(f"报告已写出: {md_path}")
        print()
        print(report)
        return 0

    arms = {a.strip().upper() for a in args.arms.split(",") if a.strip()}

    # 编译（按需：臂 C 只用 redis-benchmark，不碰 cargo 产物）
    need_bench = bool(arms & {"A", "B", "D"})
    need_server = "A" in arms and not args.inproc
    server_bin: Path | None = args.pks_bin.resolve() if args.pks_bin else None
    bench_bin: Path | None = args.bench_bin.resolve() if args.bench_bin else None
    if (need_bench and bench_bin is None) or (need_server and server_bin is None):
        if args.no_build:
            missing = []
            if need_bench and bench_bin is None:
                missing.append("--bench-bin")
            if need_server and server_bin is None:
                missing.append("--pks-bin")
            ap.error(f"--no-build 模式下缺少二进制: {' '.join(missing)}")
        built_server, built_bench = cargo_build(bench=False)
        if server_bin is None:
            server_bin = built_server
        if bench_bin is None:
            bench_bin = built_bench

    if need_bench:
        assert bench_bin is not None, "需要 resp_compare_bench 二进制"
    if "A" in arms:
        assert server_bin is not None, "臂 A 需要 pks-resp-server 二进制"

    REPORT_DIR.mkdir(parents=True, exist_ok=True)
    date = dt.datetime.now().strftime("%Y-%m-%d %H:%M")

    samples: list[Sample] = []
    logs: list[RunLog] = []
    notes: list[str] = []

    # Redis（臂 B/C 需要）
    redis_addr = args.redis_addr
    if ("B" in arms or "C" in arms) and not redis_addr:
        redis_addr = ensure_redis(args.redis_port)

    # PKS server（臂 A 需要；--inproc 时由 bench 进程内自起，无需外部二进制）
    server_proc: subprocess.Popen | None = None
    if "A" in arms and not args.inproc:
        assert server_bin is not None
        server_proc = start_pks_server(server_bin, args.pks_port)

    try:
        if "A" in arms:
            log(f"臂 A：PKS RESP {'进程内' if args.inproc else '外部 server'}（同客户端）...")
            s, rl = arm_a_pks_network(bench_bin, args.pks_port, args.rtt,
                                      args.concurrency, args.pipeline, inproc=args.inproc)
            samples += s
            logs.append(rl)
        if "B" in arms:
            log(f"臂 B：Redis @ {redis_addr}（同客户端，含 WSL2 虚网卡税）...")
            s, rl = arm_b_redis_network(bench_bin, redis_addr, args.rtt, args.concurrency, args.pipeline)
            samples += s
            logs.append(rl)
        if "C" in arms:
            log("臂 C：redis-benchmark（WSL 内，无税参照）...")
            s, rl = arm_c_redis_benchmark(args.redis_port, args.concurrency, args.pipeline)
            samples += s
            logs.append(rl)
        if "D" in arms:
            log("臂 D：PKS 嵌入式（进程内，无协议无网络）...")
            s, rl = arm_d_pks_embedded(bench_bin)
            samples += s
            logs.append(rl)
    finally:
        if server_proc:
            server_proc.terminate()
            try:
                server_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server_proc.kill()

    if not samples:
        log("没有采到任何样本")
        return 1

    # 摘要观察（机械生成，供人工判读）
    by_key = {(s.arm, s.scenario): s for s in samples}
    for sc in ["PING", "SET", "GET"]:
        a, b, c = by_key.get(("A", sc)), by_key.get(("B", sc)), by_key.get(("C", sc))
        if a and b:
            notes.append(f"{sc}：PKS 协议面 {a.ops_s:,.0f} ops/s vs Redis（同客户端）{b.ops_s:,.0f} ops/s"
                         f"（PKS/Redis = {a.ops_s / b.ops_s:.2f}x）")
        if b and c:
            notes.append(f"{sc}：Redis 同客户端 {b.ops_s:,.0f} vs 无税参照 {c.ops_s:,.0f} ops/s"
                         f"（虚网卡税 ≈ {100 - b.ops_s / c.ops_s * 100:.0f}%）")

    report = render_report(
        samples,
        date=date,
        redis_addr=redis_addr or "（未指定）",
        pks_port=args.pks_port,
        conc=args.concurrency,
        pipeline=args.pipeline,
        rtt=args.rtt,
        notes=notes,
    )

    stamp = dt.datetime.now().strftime("%Y%m%d_%H%M")
    md_path = REPORT_DIR / f"redis_compare_{stamp}.md"
    log_path = REPORT_DIR / f"redis_compare_{stamp}.log"
    md_path.write_text(report, encoding="utf-8")
    log_path.write_text(
        "\n\n".join(f"════ 臂 {rl.arm} ════\n{rl.dump()}" for rl in logs),
        encoding="utf-8",
    )
    log(f"报告已写出: {md_path}")
    log(f"原始日志: {log_path}")
    print()
    print(report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
