//! plan43 P2 基准：RESP 面吞吐/延迟（对齐 redis-benchmark 口径）。
//!
//! 场景：PING / SET / GET × {16, 50} 并发 × 100_000 请求（in-proc TCP 连接）。
//! redis-benchmark 默认口径 = 50 并发 × 100_000 请求，本基准同参数可直接对标。
//!
//! 运行：cargo run --release --example resp_p2_bench -p pks-resp

use std::sync::Arc;
use std::time::Instant;

use pks_bitcask::bitcask::engine::PksEngine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use pks_resp::{RespHandler, RespServer};

const TOTAL_REQS: usize = 100_000;

/// RTT 场景每连接采样条数（串行一问一答，非流水线延迟口径）
const RTT_SAMPLES_PER_CONN: usize = 2_000;

fn main() {
    // worker 数可调，默认满配（机器核数）：in-proc 场景客户端+服务端共享
    // runtime——v7i 实测 8C8T 上 4→8 worker 各场景 +40~51%（SET@16 因写路径
    // 串行点竞争反降，见引擎微基准）。headline 口径 = 满配。
    let workers: usize = std::env::var("BENCH_WORKERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        });
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .unwrap()
        .block_on(run());
}

async fn run() {
    // BENCH_ADDR=host:port 时打外部 server（对照实验：网络路径拆解），
    // 不再内部起 in-proc server。
    let ext_addr = std::env::var("BENCH_ADDR").ok().and_then(|a| a.parse().ok());
    let addr = match ext_addr {
        Some(a) => {
            println!("（外部 server 模式：BENCH_ADDR={a}）");
            a
        }
        None => {
            let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            // serve_listener：listener 由外部 bind 后传入（serve() 内部 bind 会撞 AddrInUse）
            tokio::spawn(RespServer::serve_listener(
                RespHandler::new(engine.clone()),
                listener,
            ));
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            addr
        }
    };

    if std::env::var("BENCH_RTT").as_deref() == Ok("1") {
        // 串行 RTT 模式：每连接同步一问一答，测非流水线单命令延迟
        //（redis-benchmark 默认模式即此口径；对打报告必需列）
        println!("== plan43 P2 基准：串行 RTT（非流水线，2K 样本/连接）==");
        println!("{:<14} {:>8} {:>10} {:>10} {:>10} {:>12}", "场景", "并发", "avg", "P50", "P99", "ops/s");
        for &concurrency in &[1usize, 16] {
            bench_rtt("PING", concurrency, addr, "*1\r\n$4\r\nPING\r\n").await;
            bench_rtt("SET", concurrency, addr, "dummy").await;
            bench_rtt("GET", concurrency, addr, "dummy").await;
        }
        println!("== 完成 ==");
        return;
    }

    println!("== plan43 P2 基准：RESP 吞吐/延迟（100K 请求/场景）==");
    println!("{:<14} {:>8} {:>12} {:>12}", "场景", "并发", "ops/s", "P99(avg/conn)");

    for &concurrency in &[16usize, 50] {
        bench_scenario("PING", concurrency, addr, |i| {
            format!("*1\r\n$4\r\nPING\r\n").repeat(1) + &key_suffix(i)
        })
        .await;
    }
    for &concurrency in &[16usize, 50] {
        bench_scenario("SET", concurrency, addr, |i| {
            let k = format!("bench:key:{i}");
            format!("*3\r\n$3\r\nSET\r\n${}\r\n{k}\r\n$4\r\nvale\r\n", k.len())
        })
        .await;
    }
    for &concurrency in &[16usize, 50] {
        bench_scenario("GET", concurrency, addr, |i| {
            let k = format!("bench:key:{i}");
            format!("*2\r\n$3\r\nGET\r\n${}\r\n{k}\r\n", k.len())
        })
        .await;
    }
    println!("== 完成 ==");
}

// PING 不需要 key 后缀——key_suffix 仅用于让闭包签名统一
fn key_suffix(_i: usize) -> String {
    String::new()
}

async fn bench_scenario<F>(name: &str, concurrency: usize, addr: std::net::SocketAddr, frame: F)
where
    F: Fn(usize) -> String + Send + Sync + 'static,
{
    let per_conn = TOTAL_REQS / concurrency;
    let frame = Arc::new(frame);
    let t = Instant::now();
    let mut handles = Vec::with_capacity(concurrency);
    for c in 0..concurrency {
        let frame = Arc::clone(&frame);
        handles.push(tokio::spawn(async move {
            let mut sock = TcpStream::connect(addr).await.unwrap();
            // 流水线：一次写 per_conn 条命令，再读回全部响应（redis-benchmark
            // 也是 pipeline 模式——对齐口径）。分 1000 条一批防写缓冲膨胀。
            let mut write_buf = Vec::new();
            let mut read_total = 0usize;
            let mut sent = 0usize;
            // 流水线批量可配（BENCH_BATCH），默认 1000；对齐 redis-benchmark
            // 的 -P N 口径时设为同值（如 50）。
            let batch = std::env::var("BENCH_BATCH")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1000usize);
            let mut buf = vec![0u8; batch * 64];
            while sent < per_conn {
                let n = batch.min(per_conn - sent);
                write_buf.clear();
                for i in 0..n {
                    write_buf.extend_from_slice(frame(c * per_conn + i).as_bytes());
                }
                sock.write_all(&write_buf).await.unwrap();
                // 读回 n 条响应（每条 ≤64B）
                let mut need = n;
                while need > 0 {
                    let got = sock.read(&mut buf).await.unwrap();
                    // 粗粒度计条：+PONG\r\n=7 / +OK\r\n=5 / $4..≈12——按行数近似
                    let lines = buf[..got].iter().filter(|&&b| b == b'\n').count();
                    read_total += got;
                    need = need.saturating_sub(lines);
                    if lines == 0 && got == 0 {
                        break;
                    }
                }
                sent += n;
            }
            read_total
        }));
    }
    let _totals: Vec<usize> = futures_join_all(handles).await;
    let elapsed = t.elapsed().as_secs_f64();
    let ops = (per_conn * concurrency) as f64 / elapsed;
    println!("{:<14} {:>8} {:>12.0} {:>12}", name, concurrency, ops, "—");
}

/// 极简 join_all（避免引入 futures crate 依赖）
async fn futures_join_all(handles: Vec<tokio::task::JoinHandle<usize>>) -> Vec<usize> {
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        out.push(h.await.unwrap());
    }
    out
}

/// 串行 RTT 场景：每连接同步一问一答（发一条→等完整响应→记一条延迟），
/// 非流水线口径 = redis-benchmark 默认模式（-P 1）。
/// `nl_target`：完整响应的行数（+PONG/+OK=1；bulk 命中 $n..+data=2）。
/// 返回该连接的全部 RTT 样本（微秒）。
async fn rtt_conn(
    addr: std::net::SocketAddr,
    conn_id: usize,
    nl_target: usize,
    frame: Arc<dyn Fn(usize) -> String + Send + Sync>,
) -> Vec<u64> {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let mut samples = Vec::with_capacity(RTT_SAMPLES_PER_CONN);
    let mut buf = vec![0u8; 512];
    for i in 0..RTT_SAMPLES_PER_CONN {
        let cmd = frame(conn_id * RTT_SAMPLES_PER_CONN + i);
        let t0 = Instant::now();
        sock.write_all(cmd.as_bytes()).await.unwrap();
        // 串行模式无预发，不会读到下一条的字节；按 nl_target 收满即完整
        let mut nl = 0usize;
        while nl < nl_target {
            let got = sock.read(&mut buf).await.unwrap();
            assert!(got > 0, "RTT 连接被对端关闭");
            nl += buf[..got].iter().filter(|&&b| b == b'\n').count();
        }
        samples.push(t0.elapsed().as_micros() as u64);
    }
    samples
}

/// RTT 场景驱动：并发 rtt_conn，汇总 avg/P50/P99 与总吞吐
async fn bench_rtt(name: &str, concurrency: usize, addr: std::net::SocketAddr, ping_or_dummy: &str) {
    // nl_target：完整响应行数——PING(+PONG)=1 / SET(+OK)=1 / GET(bulk 值行)=2
    let ping_frame = ping_or_dummy.to_string();
    let (frame, nl_target): (Arc<dyn Fn(usize) -> String + Send + Sync>, usize) = match name {
        "PING" => (Arc::new(move |_i: usize| ping_frame.clone()), 1),
        "SET" => (
            Arc::new(|i: usize| {
                let k = format!("bench:key:{i}");
                format!("*3\r\n$3\r\nSET\r\n${}\r\n{k}\r\n$4\r\nvale\r\n", k.len())
            }),
            1,
        ),
        _ => (
            Arc::new(|i: usize| {
                let k = format!("bench:key:{i}");
                format!("*2\r\n$3\r\nGET\r\n${}\r\n{k}\r\n", k.len())
            }),
            2,
        ),
    };
    let t = Instant::now();
    let mut handles = Vec::with_capacity(concurrency);
    for c in 0..concurrency {
        let frame = Arc::clone(&frame);
        handles.push(tokio::spawn(async move { rtt_conn(addr, c, nl_target, frame).await }));
    }
    let mut all: Vec<u64> = Vec::with_capacity(concurrency * RTT_SAMPLES_PER_CONN);
    for h in handles {
        all.extend(h.await.unwrap());
    }
    all.sort_unstable();
    let n = all.len();
    let avg = all.iter().sum::<u64>() as f64 / n as f64;
    let p50 = all[n / 2];
    let p99 = all[(n as f64 * 0.99) as usize % n];
    let ops = n as f64 / t.elapsed().as_secs_f64();
    println!(
        "{:<14} {:>8} {:>8.1}µs {:>8.1}µs {:>8.1}µs {:>12.0}",
        name, concurrency, avg, p50, p99, ops
    );
}
