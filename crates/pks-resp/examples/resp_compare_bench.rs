//! RESP 协议面对比基准（plan47：PKS-DB RESP server vs Redis，同客户端同口径）
//!
//! 设计动机：`docs/comparison/redis.md` 的性能表长期引用 `dsqp_e2e_bench` 的
//! 进程内数字，缺一条**协议面对等**的证据线——Redis 是 C/S 架构，公平对比必须
//! 让两边都过 TCP + RESP 编解码。本基准即补这条线。
//!
//! ## 三种运行形态（BENCH_MODE）
//!
//! | 形态 | 客户端 | 服务端 | 网络 | 测的是什么 |
//! |:--|:--|:--|:--|:--|
//! | `network`（默认） | 本二进制 | `BENCH_ADDR` 指定的服务端 | 真实 TCP | 协议面端到端（含网络往返） |
//! | `inproc` | 本二进制 | 进程内自起 PKS RESP server | loopback | PKS 协议面（排除外部服务启动差异） |
//! | `embedded` | 本二进制 | 进程内直调 `PksEngine` | 无 | PKS 产品主形态（零协议零网络） |
//!
//! 同一客户端跑 PKS 与 Redis 两端（`BENCH_ADDR` 指向谁就是谁），网络路径差异
//! 由编排脚本（`scripts/bench_redis_compare.py`）分层归因，本文件只负责出数。
//!
//! ## 口径对齐 redis-benchmark
//!
//! - 吞吐模式：流水线 `BENCH_BATCH`（默认 16）条一批，并发 `BENCH_CONCURRENCY`（默认 50），
//!   请求总数 `BENCH_REQS`（默认 100_000）——redis-benchmark 默认 `-c 50 -n 100000`。
//! - RTT 模式（`BENCH_RTT=1`）：串行一问一答（redis-benchmark 默认 `-P 1`），
//!   每连接 `RTT_SAMPLES` 条，输出 avg/P50/P99。
//! - 键空间：`BENCH_KEYSPACE`（默认 100_000），LCG 伪随机取键（对齐 `redis-benchmark -r`）。
//!
//! ## ⚠️ 架构性差异（如实记录，不在代码里抹平）
//!
//! Hash/ZSet 点写（HSET/ZADD/HGET 等）在 BATCH-29 混合存储后已是 O(1) member key
//! 直存（BATCH-29.md 29-🟢-3）；List 与整键枚举（HGETALL/ZRANGE 全量）仍走
//! chunk 化 load-store（O(chunk)），大 ZSet 的超越轴（ZRANGEBYSCORE 全键扫描）
//! 是 plan 级 PAX 化立项范围。Redis 的对应操作是 O(1)/O(log n)——剩余差距
//! 场景如实出数，不在客户端抹平。
//!
//! 运行示例：
//!   cargo run --release --example resp_compare_bench -p pks-resp
//!   BENCH_ADDR=172.28.116.163:6399 cargo run --release --example resp_compare_bench -p pks-resp
//!   BENCH_MODE=embedded cargo run --release --example resp_compare_bench -p pks-resp
//!
//! 输出：每场景一行 `RESULT <mode> <scenario> <concurrency> <pipeline> <ops_s> <avg_us> <p50_us> <p99_us>`，
//! 供编排脚本机械解析。

use std::sync::Arc;
use std::time::Instant;

use pks_bitcask::bitcask::engine::PksEngine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use pks_resp::{RespHandler, RespServer};

const TOTAL_REQS: usize = 100_000;
const RTT_SAMPLES_PER_CONN: usize = 2_000;
const DEFAULT_KEYSPACE: usize = 100_000;
/// MGET/MSET 的键空间（与 DEFAULT_KEYSPACE 相等，取模收敛用）
const MKEY_SPACE: usize = DEFAULT_KEYSPACE;

// ════════════════════════════════════════════════════════════════
// 场景定义
// ════════════════════════════════════════════════════════════════

/// 一个对比场景。`frame(key_idx, seq)` 生成一条请求的 RESP 帧；
/// `replies` 是该命令应返回的完整顶层回复数（数组回复恒为 1）。
/// `seq` 是全局递增序号——复合类型写入必须用它造不同 member/field，
/// 否则同一键反复写同一成员，ZSET/LIST 永远只有 1 个元素，范围查询失去意义。
struct Scenario {
    name: &'static str,
    /// 生成第 seq 条请求的 RESP 帧（键下标由调用方的 LCG 随机值决定）
    frame: fn(usize, usize) -> String,
    /// 该命令返回的顶层 RESP 回复数（MGET 等也是 1 个数组回复）
    replies: usize,
    /// 读场景是否需要预灌数据
    needs_preload: bool,
    /// embedded 形态是否适用（PksEngine 是纯 KV，复合类型不适用）
    embedded_ok: bool,
}

/// 场景键空间大小：复合类型用较小的键集合，控制单键元素量级与真实缓存负载相称
/// （大 fanout 的枚举/范围查询会放大 chunk 化 load-store 的 O(chunk) 成本，
/// 那是 ZSet PAX 化立项（见 BATCH-29 负结果节）要解决的轴，不是本基准的口径）。
fn scenario_keyspace(name: &str, base: usize) -> usize {
    match name {
        "HSET" | "HGET" | "ZADD" | "ZRANGE" | "ZRANGEBYSCORE" | "LPUSH" | "LRANGE" => 1_000,
        _ => base,
    }
}

/// 复合类型每键预灌的元素数（ZADD/LPUSH 跑完后每键的元素量级）
const COMPOSITE_FANOUT: usize = 100;

fn bulk(s: &str) -> String {
    format!("${}\r\n{s}\r\n", s.len())
}

/// 命令帧构造辅助：`cmd(&["SET", key, val])` → `*3\r\n$3\r\nSET\r\n...`
fn cmd(parts: &[&str]) -> String {
    let mut out = format!("*{}\r\n", parts.len());
    for p in parts {
        out.push_str(&bulk(p));
    }
    out
}

/// LCG 伪随机键下标（对齐 redis-benchmark -r 的随机键空间访问形态；
/// 顺序访问会让 PKS 的 region 顺序读占便宜，随机访问更接近真实负载）
struct KeyGen {
    state: u64,
    keyspace: u64,
}
impl KeyGen {
    fn new(seed: u64, keyspace: usize) -> Self {
        Self {
            state: seed,
            keyspace: keyspace as u64,
        }
    }
    fn next(&mut self) -> usize {
        // Numerical Recipes LCG——与仓库其他 bench 的 LCG 同族
        self.state = self.state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.state >> 33) % self.keyspace) as usize
    }
}

fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "PING",
            frame: |_, _| cmd(&["PING"]),
            replies: 1,
            needs_preload: false,
            embedded_ok: false,
        },
        Scenario {
            name: "SET",
            frame: |i, _| cmd(&["SET", &format!("bench:key:{i:012}"), "vale"]),
            replies: 1,
            needs_preload: false,
            embedded_ok: true,
        },
        Scenario {
            name: "GET",
            frame: |i, _| cmd(&["GET", &format!("bench:key:{i:012}")]),
            replies: 1,
            needs_preload: true,
            embedded_ok: true,
        },
        Scenario {
            name: "MSET",
            // 10 对键值一次写完（批量写口径）。mkey 空间取模收敛到 keyspace，
            // 避免 i*10+j 把键域放大 10 倍（100K → 1M，预灌成本失控）。
            frame: |i, _| {
                let mut parts = vec!["MSET".to_string()];
                for j in 0..10 {
                    parts.push(format!("bench:mkey:{:012}", (i * 10 + j) % MKEY_SPACE));
                    parts.push("vale".to_string());
                }
                let refs: Vec<&str> = parts.iter().map(|s| s.as_str()).collect();
                cmd(&refs)
            },
            replies: 1,
            needs_preload: false,
            embedded_ok: true,
        },
        Scenario {
            name: "MGET",
            frame: |i, _| {
                let mut parts = vec!["MGET".to_string()];
                for j in 0..10 {
                    parts.push(format!("bench:mkey:{:012}", (i * 10 + j) % MKEY_SPACE));
                }
                let refs: Vec<&str> = parts.iter().map(|s| s.as_str()).collect();
                cmd(&refs)
            },
            replies: 1,
            needs_preload: true,
            embedded_ok: true,
        },
        Scenario {
            name: "HSET",
            // 10 个 field 轮换（f0..f9），每键最终持有 10 个字段
            frame: |i, seq| cmd(&["HSET", &format!("bench:hash:{i:012}"), &format!("f{}", seq % 10), "vale"]),
            replies: 1,
            needs_preload: false,
            embedded_ok: false,
        },
        Scenario {
            name: "HGET",
            frame: |i, _| cmd(&["HGET", &format!("bench:hash:{i:012}"), "f0"]),
            replies: 1,
            needs_preload: true,
            embedded_ok: false,
        },
        Scenario {
            name: "ZADD",
            // score = seq%1000：每键累积约 100 个不同 member，分数铺满 0..999，
            // ZRANGEBYSCORE 0 100 稳定返回约 10 个成员（真实范围查询）
            frame: |i, seq| {
                cmd(&[
                    "ZADD",
                    &format!("bench:zset:{i:012}"),
                    &(seq % 1000).to_string(),
                    &format!("m{seq}"),
                ])
            },
            replies: 1,
            needs_preload: false,
            embedded_ok: false,
        },
        Scenario {
            name: "ZRANGE",
            frame: |i, _| cmd(&["ZRANGE", &format!("bench:zset:{i:012}"), "0", "9"]),
            replies: 1,
            needs_preload: true,
            embedded_ok: false,
        },
        Scenario {
            name: "ZRANGEBYSCORE",
            frame: |i, _| cmd(&["ZRANGEBYSCORE", &format!("bench:zset:{i:012}"), "0", "100"]),
            replies: 1,
            needs_preload: true,
            embedded_ok: false,
        },
        Scenario {
            name: "INCR",
            frame: |i, _| cmd(&["INCR", &format!("bench:ctr:{i:012}")]),
            replies: 1,
            needs_preload: false,
            embedded_ok: true,
        },
        Scenario {
            name: "LPUSH",
            frame: |i, _| cmd(&["LPUSH", &format!("bench:list:{i:012}"), "vale"]),
            replies: 1,
            needs_preload: false,
            embedded_ok: false,
        },
        Scenario {
            name: "LRANGE",
            frame: |i, _| cmd(&["LRANGE", &format!("bench:list:{i:012}"), "0", "9"]),
            replies: 1,
            needs_preload: true,
            embedded_ok: false,
        },
    ]
}

// ════════════════════════════════════════════════════════════════
// RESP 回复解析（缓冲读 + 数组感知）
//
// ⚠️ 测量有效性关键：早期版本逐字节 `sock.read(&mut buf[0..1])`，
// 每条回复十几次 syscall——客户端自己成了瓶颈，A/B 两臂测的是客户端
// 上限而非服务端能力（实测：同打 Redis，缓冲读前 73 万 ops/s，
// redis-benchmark 151 万 ops/s，差距全在客户端）。改为"一次 read 灌满
// 缓冲区、多次解析"后，客户端开销降一个量级，服务端差异才测得出来。
// ════════════════════════════════════════════════════════════════

/// 带缓冲的 RESP 读取器：一次 syscall 灌 64KB，按需解析
struct RespReader {
    buf: Vec<u8>,
    /// 已消费位置（解析游标）
    pos: usize,
    /// 有效数据末尾
    end: usize,
}

impl RespReader {
    fn new() -> Self {
        Self {
            buf: vec![0u8; 64 * 1024],
            pos: 0,
            end: 0,
        }
    }

    /// 确保缓冲区里至少有 1 字节可读（不够则从 socket 灌）
    async fn fill(&mut self, sock: &mut TcpStream) -> std::io::Result<()> {
        if self.pos < self.end {
            return Ok(());
        }
        self.pos = 0;
        self.end = 0;
        loop {
            let n = sock.read(&mut self.buf).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "eof",
                ));
            }
            self.end = n;
            return Ok(());
        }
    }

    /// 从缓冲区取一行（到 \n 为止，含 \n）；跨缓冲区边界时拼接
    async fn read_line(&mut self, sock: &mut TcpStream) -> std::io::Result<String> {
        let mut line: Vec<u8> = Vec::with_capacity(32);
        loop {
            if self.pos >= self.end {
                self.fill(sock).await?;
            }
            // 在 [pos, end) 里找 \n
            let slice = &self.buf[self.pos..self.end];
            if let Some(off) = slice.iter().position(|&b| b == b'\n') {
                line.extend_from_slice(&slice[..=off]);
                self.pos += off + 1;
                // 去掉尾部 \r\n
                while matches!(line.last(), Some(b'\r') | Some(b'\n')) {
                    line.pop();
                }
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            // 整段都不是行尾，全部并入 line 后继续灌
            line.extend_from_slice(slice);
            self.pos = self.end;
            self.fill(sock).await?;
        }
    }

    /// 精确读 n 字节（bulk 数据体）
    async fn read_exact_n(&mut self, sock: &mut TcpStream, n: usize) -> std::io::Result<()> {
        let mut got = 0usize;
        while got < n {
            if self.pos >= self.end {
                self.fill(sock).await?;
            }
            let take = (n - got).min(self.end - self.pos);
            got += take;
            self.pos += take;
        }
        Ok(())
    }

    /// 读一个完整 RESP 回复（数组元素递归消费）
    async fn read_one_reply(&mut self, sock: &mut TcpStream) -> std::io::Result<()> {
        if self.pos >= self.end {
            self.fill(sock).await?;
        }
        let type_byte = self.buf[self.pos];
        self.pos += 1;
        let line = self.read_line(sock).await?;

        match type_byte {
            b'+' | b'-' | b':' => Ok(()),
            b'$' => {
                let len: i64 = line.parse().map_err(|_| std::io::Error::other("bad bulk len"))?;
                if len < 0 {
                    return Ok(()); // null bulk（$-1）
                }
                // bulk 数据体 + 尾部 \r\n
                self.read_exact_n(sock, len as usize + 2).await
            }
            b'*' => {
                let count: i64 = line.parse().map_err(|_| std::io::Error::other("bad array len"))?;
                if count <= 0 {
                    return Ok(()); // null/empty array
                }
                for _ in 0..count {
                    // 递归 async fn 必须 Box::pin（E0733：否则 future 无限尺寸）
                    Box::pin(self.read_one_reply(sock)).await?;
                }
                Ok(())
            }
            _ => Err(std::io::Error::other("unknown reply type")),
        }
    }
}

// ════════════════════════════════════════════════════════════════
// 环境参数
// ════════════════════════════════════════════════════════════════

struct Cfg {
    addr: Option<std::net::SocketAddr>,
    mode: String,
    concurrency: usize,
    batch: usize,
    reqs: usize,
    keyspace: usize,
    rtt: bool,
    workers: usize,
}

fn load_cfg() -> Cfg {
    let env = |k: &str, d: usize| {
        std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
    };
    Cfg {
        addr: std::env::var("BENCH_ADDR").ok().and_then(|a| a.parse().ok()),
        mode: std::env::var("BENCH_MODE").unwrap_or_else(|_| "network".into()),
        concurrency: env("BENCH_CONCURRENCY", 50),
        batch: env("BENCH_BATCH", 16),
        reqs: env("BENCH_REQS", TOTAL_REQS),
        keyspace: env("BENCH_KEYSPACE", DEFAULT_KEYSPACE),
        rtt: std::env::var("BENCH_RTT").as_deref() == Ok("1"),
        workers: env(
            "BENCH_WORKERS",
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
        ),
    }
}

// ════════════════════════════════════════════════════════════════
// 统计
// ════════════════════════════════════════════════════════════════

fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64) * p / 100.0) as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn emit(mode: &str, scenario: &str, concurrency: usize, pipeline: usize, ops: f64, samples: &[u64]) {
    let mut s = samples.to_vec();
    s.sort_unstable();
    let avg = if s.is_empty() {
        0.0
    } else {
        s.iter().sum::<u64>() as f64 / s.len() as f64
    };
    println!(
        "RESULT {mode} {scenario} {concurrency} {pipeline} {ops:.0} {avg:.1} {} {}",
        pct(&s, 50.0),
        pct(&s, 99.0),
    );
}

// ════════════════════════════════════════════════════════════════
// 网络形态：流水线吞吐 + 串行 RTT
// ════════════════════════════════════════════════════════════════

/// 预灌读场景所需数据（与测量同连接同键空间，避免冷/热不对称）
async fn preload(addr: std::net::SocketAddr, sc: &Scenario, keyspace: usize) {
    let mut sock = TcpStream::connect(addr).await.expect("preload connect");
    let ks = scenario_keyspace(sc.name, keyspace);
    let mut rd = RespReader::new();
    let per_batch = 500usize;

    // 纯 KV 读场景：灌 ks 个键
    let total = match sc.name {
        "GET" => ks,
        "MGET" => ks,
        // 复合类型：每键灌 COMPOSITE_FANOUT 个元素
        "HGET" | "ZRANGE" | "ZRANGEBYSCORE" | "LRANGE" => ks * COMPOSITE_FANOUT,
        _ => 0,
    };
    let mut seq = 0usize;
    while seq < total {
        let n = per_batch.min(total - seq);
        let mut w = String::new();
        for _ in 0..n {
            // 键空间内均匀铺开（顺序铺，与测量的随机读形成冷/热对照）
            let i = seq % ks;
            w.push_str(&preload_frame(sc.name, i, seq, ks));
            seq += 1;
        }
        sock.write_all(w.as_bytes()).await.expect("preload write");
        for _ in 0..n {
            rd.read_one_reply(&mut sock).await.expect("preload read");
        }
    }
    let _ = sock.shutdown().await;
}

/// 预灌用的写帧（与场景读帧严格同键同结构）
///
/// ⚠️ 复合类型的 score/field 必须随**成员序号**变化，不能随全局 seq 取模：
/// 取模会让同一键的每次写入落同一个 score/field（例：键 i 的 100 次 ZADD
/// 全部同分），预灌出的结构与真实负载不符，范围查询/字段读的口径即失真。
/// 成员序号 = seq / ks（每键第几个元素），score = 序号 × 10 铺满 0..990。
fn preload_frame(name: &str, i: usize, seq: usize, ks: usize) -> String {
    let member_idx = if ks > 0 { seq / ks } else { seq };
    match name {
        "GET" => cmd(&["SET", &format!("bench:key:{i:012}"), "vale"]),
        "MGET" => cmd(&["SET", &format!("bench:mkey:{i:012}"), "vale"]),
        "HGET" => cmd(&[
            "HSET",
            &format!("bench:hash:{i:012}"),
            &format!("f{}", member_idx % 10),
            "vale",
        ]),
        // ZSET：分数铺满 0..990，ZRANGEBYSCORE 0 100 返回约 11 个成员
        "ZRANGE" | "ZRANGEBYSCORE" => cmd(&[
            "ZADD",
            &format!("bench:zset:{i:012}"),
            &((member_idx % 100) * 10).to_string(),
            &format!("m{seq}"),
        ]),
        "LRANGE" => cmd(&["LPUSH", &format!("bench:list:{i:012}"), "vale"]),
        _ => String::new(),
    }
}

async fn bench_throughput(addr: std::net::SocketAddr, sc: &Scenario, c: &Cfg) {
    let per_conn = c.reqs / c.concurrency;
    let ks = scenario_keyspace(sc.name, c.keyspace);
    let t = Instant::now();
    let mut handles = Vec::with_capacity(c.concurrency);
    for conn in 0..c.concurrency {
        let frame_fn = sc.frame;
        let replies = sc.replies;
        let batch = c.batch;
        handles.push(tokio::spawn(async move {
            let mut sock = TcpStream::connect(addr).await.expect("connect");
            let mut kg = KeyGen::new(0xA11CE ^ conn as u64, ks);
            let mut wbuf = String::new();
            let mut rd = RespReader::new();
            let mut sent = 0usize;
            let mut seq = 0usize;
            let mut lat: Vec<u64> = Vec::with_capacity(per_conn / batch + 1);
            while sent < per_conn {
                let n = batch.min(per_conn - sent);
                wbuf.clear();
                for _ in 0..n {
                    wbuf.push_str(&frame_fn(kg.next(), seq));
                    seq += 1;
                }
                let t0 = Instant::now();
                sock.write_all(wbuf.as_bytes()).await.expect("write");
                for _ in 0..n * replies {
                    rd.read_one_reply(&mut sock).await.expect("read reply");
                }
                lat.push(t0.elapsed().as_micros() as u64);
                sent += n;
            }
            lat
        }));
    }
    let mut all: Vec<u64> = Vec::new();
    for h in handles {
        all.extend(h.await.expect("join"));
    }
    let elapsed = t.elapsed().as_secs_f64();
    let ops = (per_conn * c.concurrency) as f64 / elapsed;
    emit("network", sc.name, c.concurrency, c.batch, ops, &all);
}

async fn bench_rtt(addr: std::net::SocketAddr, sc: &Scenario, c: &Cfg) {
    let ks = scenario_keyspace(sc.name, c.keyspace);
    let frame_fn = sc.frame;
    let replies = sc.replies;
    let t = Instant::now();
    let mut handles = Vec::with_capacity(c.concurrency);
    for conn in 0..c.concurrency {
        handles.push(tokio::spawn(async move {
            let mut sock = TcpStream::connect(addr).await.expect("connect");
            let mut kg = KeyGen::new(0xBEEF ^ conn as u64, ks);
            let mut rd = RespReader::new();
            let mut lat: Vec<u64> = Vec::with_capacity(RTT_SAMPLES_PER_CONN);
            for seq in 0..RTT_SAMPLES_PER_CONN {
                let f = frame_fn(kg.next(), seq);
                let t0 = Instant::now();
                sock.write_all(f.as_bytes()).await.expect("write");
                for _ in 0..replies {
                    rd.read_one_reply(&mut sock).await.expect("read reply");
                }
                lat.push(t0.elapsed().as_micros() as u64);
            }
            lat
        }));
    }
    let mut all: Vec<u64> = Vec::new();
    for h in handles {
        all.extend(h.await.expect("join"));
    }
    let n = all.len();
    let ops = n as f64 / t.elapsed().as_secs_f64();
    emit("network-rtt", sc.name, c.concurrency, 1, ops, &all);
}

// ════════════════════════════════════════════════════════════════
// 嵌入式形态：直调 PksEngine（PKS 产品主形态，零协议零网络）
// ════════════════════════════════════════════════════════════════

/// embedded 形态下每个场景对应的引擎操作。返回该操作 per-op 微秒样本。
/// `engine` 由调用方传入（与预热同一个实例——否则预热数据对测量不可见）。
fn bench_embedded(engine: &PksEngine, sc: &Scenario, c: &Cfg) {
    let ns = "resp"; // 与 RespHandler DB_NS[0] 一致，保证与 network 形态同库语义

    let ks = scenario_keyspace(sc.name, c.keyspace);
    let mut kg = KeyGen::new(0xC0FFEE, ks);
    let mut lat: Vec<u64> = Vec::with_capacity(c.reqs);
    let key_of = |i: usize| -> Vec<u8> { format!("bench:key:{i:012}").into_bytes() };

    let t = Instant::now();
    for _ in 0..c.reqs {
        let i = kg.next();
        let t0 = Instant::now();
        match sc.name {
            // SET
            "SET" => {
                let k = key_of(i);
                engine.insert(ns, &k, b"vale").expect("insert");
            }
            // GET（数据在预热阶段已灌）
            "GET" => {
                let k = key_of(i);
                let _ = engine.get(ns, &k).expect("get");
            }
            // MSET：10 对一次写完
            "MSET" => {
                for j in 0..10 {
                    let k: Vec<u8> = format!("bench:mkey:{:012}", (i * 10 + j) % MKEY_SPACE).into_bytes();
                    engine.insert(ns, &k, b"vale").expect("insert");
                }
            }
            // MGET：双臂归因（29-🟡-13 / §10③ 闭环）——
            // BENCH_MGET_EMBEDDED=batch（默认）走 get_many_option 批量合并读
            // （29-🟠-19 引擎侧收益的真身：region 分组单锁 + miss 提前返回）；
            // =loop 走 10 次逐 key get（inproc 线性基线，量化批量臂差值）。
            "MGET" => {
                let keys: Vec<Vec<u8>> = (0..10)
                    .map(|j| format!("bench:mkey:{:012}", (i * 10 + j) % MKEY_SPACE).into_bytes())
                    .collect();
                match std::env::var("BENCH_MGET_EMBEDDED").as_deref() {
                    Ok("loop") => {
                        for k in &keys {
                            let _ = engine.get(ns, k).expect("get");
                        }
                    }
                    _ => {
                        let borrowed: Vec<&[u8]> = keys.iter().map(|k| k.as_slice()).collect();
                        let _ = engine.get_many_option(ns, &borrowed).expect("get_many_option");
                    }
                }
            }
            // INCR：引擎层无原子整数，用 read-modify-write 模拟（如实标注）
            "INCR" => {
                let k: Vec<u8> = format!("bench:ctr:{i:012}").into_bytes();
                let cur = engine
                    .get(ns, &k)
                    .ok()
                    .flatten()
                    .and_then(|v| String::from_utf8(v).ok())
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                engine.insert(ns, &k, (cur + 1).to_string().as_bytes()).expect("insert");
            }
            _ => unreachable!("embedded 不适用的场景应在调用前过滤"),
        }
        lat.push(t0.elapsed().as_micros() as u64);
    }
    let elapsed = t.elapsed().as_secs_f64();
    let ops = c.reqs as f64 / elapsed;
    emit("embedded", sc.name, 1, 1, ops, &lat);
}

/// embedded 读场景预热（同键空间灌数，与测量共用同一引擎实例）
fn embedded_preload(engine: &PksEngine, sc: &Scenario, keyspace: usize) {
    let ns = "resp";
    match sc.name {
        "GET" => {
            for i in 0..keyspace {
                let k: Vec<u8> = format!("bench:key:{i:012}").into_bytes();
                engine.insert(ns, &k, b"vale").expect("insert");
            }
        }
        "MGET" => {
            // mkey 空间 = keyspace（与 MGET 帧的取模一致）
            for i in 0..keyspace {
                let k: Vec<u8> = format!("bench:mkey:{i:012}").into_bytes();
                engine.insert(ns, &k, b"vale").expect("insert");
            }
        }
        // INCR 从 0 开始累加，无需预热
        _ => {}
    }
}

// ════════════════════════════════════════════════════════════════
// main
// ════════════════════════════════════════════════════════════════

fn main() {
    // worker 数可调（BENCH_WORKERS），默认满配——与 resp_p2_bench 同口径：
    // in-proc 场景客户端+服务端共享 runtime，worker 数直接决定协议面吞吐上限
    let c = load_cfg();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(c.workers)
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(run(c));
}

async fn run(c: Cfg) {
    let addr = if c.mode == "embedded" {
        None
    } else {
        Some(match c.addr {
            Some(a) => a,
            None => {
                // inproc：进程内自起 PKS RESP server（排除外部启动差异）
                let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                tokio::spawn(RespServer::serve_listener(
                    RespHandler::new(engine.clone()),
                    listener,
                ));
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                addr
            }
        })
    };

    println!(
        "== RESP 对比基准 mode={} target={} concurrency={} pipeline={} reqs={} keyspace={} rtt={} ==",
        c.mode,
        addr.map(|a| a.to_string()).unwrap_or_else(|| "embedded".into()),
        c.concurrency,
        c.batch,
        c.reqs,
        c.keyspace,
        c.rtt
    );

    // embedded 形态：整个运行共用一个引擎实例（预热与测量必须同库，
    // 否则读场景全部 miss，数字无意义）
    let embedded_engine = if c.mode == "embedded" {
        let e = PksEngine::open_ephemeral().expect("open ephemeral engine");
        e.create_namespace("resp").ok();
        Some(e)
    } else {
        None
    };

    for sc in scenarios() {
        // 场景过滤（诊断用）：BENCH_SCENARIOS="ZRANGE,ZADD" 逗号分隔，
        // 只跑指定场景（preload 仍按场景自身需要执行，保持数据形态）。
        if let Ok(filter) = std::env::var("BENCH_SCENARIOS") {
            let names: Vec<&str> = filter.split(',').map(|s| s.trim()).collect();
            if !names.contains(&sc.name) {
                continue;
            }
        }
        if c.mode == "embedded" {
            if !sc.embedded_ok {
                println!("SKIP embedded {} （PksEngine 为纯 KV，复合类型不适用）", sc.name);
                continue;
            }
            let engine = embedded_engine.as_ref().expect("embedded engine");
            if sc.needs_preload {
                embedded_preload(engine, &sc, scenario_keyspace(sc.name, c.keyspace));
            }
            bench_embedded(engine, &sc, &c);
        } else {
            let a = addr.expect("network 形态必须有 addr");
            if sc.needs_preload {
                preload(a, &sc, c.keyspace).await;
            }
            if c.rtt {
                bench_rtt(a, &sc, &c).await;
            } else {
                bench_throughput(a, &sc, &c).await;
            }
        }
    }
    println!("== 完成 ==");
}
