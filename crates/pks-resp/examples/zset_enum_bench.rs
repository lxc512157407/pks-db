//! plan56 W0 网络臂对拍：大 zset 枚举/范围读，PKS vs Redis 同客户端同帧。
//!
//! 聚焦 G5 验收口径：@N 成员 ZRANGEBYSCORE 窄窗口 LIMIT 10。
//! - clean：预灌后零点更新（PKS 走 zset_load_view 注册表快路径）
//! - dirty：每次范围查询前置一次同键 ZADD 更新（PKS 恒走合并读——
//!   BATCH-29 对拍塌方形态"持续热更新+高频枚举同键"；Redis 无脏概念，
//!   同帧序列保证两侧负载一致）
//! 同步 std 客户端单连接：RTT 口径（串行 req/reply）+ 可选流水线吞吐。
//! 用法：zset_enum_bench --addr 127.0.0.1:6399 --label pks [--n 100000] [--pipe 0]
//! 输出 RESULT 行（external_comparison / plan56 W0 引用）。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Instant;

fn bulk(s: &str) -> String {
    format!("${}\r\n{s}\r\n", s.len())
}

fn cmd(parts: &[&str]) -> String {
    let mut out = format!("*{}\r\n", parts.len());
    for p in parts {
        out.push_str(&bulk(p));
    }
    out
}

/// 最小 RESP 回复读取：返回 (类型前缀, 一行头, bulk 体列表)。
/// 只需识别简单整数行、bulk 与定长数组，不做全协议。
struct Reader {
    buf: Vec<u8>,
    pos: usize,
    end: usize,
}
impl Reader {
    fn new() -> Self {
        Reader { buf: vec![0; 256 * 1024], pos: 0, end: 0 }
    }
    fn fill(&mut self, s: &mut TcpStream) {
        self.pos = 0;
        self.end = s.read(&mut self.buf).expect("read");
    }
    /// 读一行（到 \n，不含）——跨 fill 拼接
    fn line(&mut self, s: &mut TcpStream) -> String {
        let mut out = Vec::new();
        loop {
            if self.pos >= self.end {
                self.fill(s);
                if self.end == 0 {
                    return String::from_utf8_lossy(&out).into_owned();
                }
            }
            if let Some(off) = self.buf[self.pos..self.end].iter().position(|&b| b == b'\n') {
                out.extend_from_slice(&self.buf[self.pos..self.pos + off]);
                self.pos += off + 1;
                break;
            }
            out.extend_from_slice(&self.buf[self.pos..self.end]);
            self.pos = self.end;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    fn bulk_body(&mut self, s: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n + 2]; // 含 \r\n
        let mut got = 0;
        while got < out.len() {
            if self.pos >= self.end {
                self.fill(s);
                continue;
            }
            let take = (out.len() - got).min(self.end - self.pos);
            out[got..got + take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            got += take;
        }
        out[..n].to_vec()
    }
    /// 读一条完整回复，返回 (bulk 元素数, 顶层整数值)——只服务本 bench 的
    /// 数组/整数回复形态。
    fn reply(&mut self, s: &mut TcpStream) -> (usize, i64) {
        let head = self.line(s);
        match head.as_bytes().first() {
            Some(b'*') => {
                let n: i64 = head[1..].trim().parse().unwrap_or(0);
                if n <= 0 {
                    return (0, 0);
                }
                for _ in 0..n {
                    let h = self.line(s);
                    if h.starts_with('$') {
                        let len: i64 = h[1..].trim().parse().unwrap_or(-1);
                        if len >= 0 {
                            // $0 空.bulk 也有 2 字节 \r\n 体要消费
                            self.bulk_body(s, len as usize);
                        }
                    }
                }
                (n as usize, 0)
            }
            Some(b':') => (0, head[1..].trim().parse().unwrap_or(0)),
            _ => (0, 0),
        }
    }
}

fn main() {
    let mut addr = String::from("127.0.0.1:6399");
    let mut label = String::from("pks");
    let mut n: usize = 100_000;
    let mut pipe: usize = 0;
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--addr" => addr = args[i + 1].clone(),
            "--label" => label = args[i + 1].clone(),
            "--n" => n = args[i + 1].parse().unwrap(),
            "--pipe" => pipe = args[i + 1].parse().unwrap(),
            _ => {}
        }
        i += 2;
    }

    let mut sock = TcpStream::connect(&addr).expect("connect");
    let mut rd = Reader::new();

    // ── 预灌：单键 N 成员，score=i，member=m{i}（与 bigobj_flat_bench 同构）
    let key = "bench:bigzset";
    let t0 = Instant::now();
    for chunk_start in (0..n).step_by(1000) {
        let mut w = String::new();
        let end = (chunk_start + 1000).min(n);
        for j in (chunk_start..end).rev() {
            // rev：后写先灌不影响 zset 语义（member 去重排序），任意序均可
            w.push_str(&cmd(&["ZADD", key, &j.to_string(), &format!("m{j}")]));
        }
        sock.write_all(w.as_bytes()).unwrap();
        for _ in (chunk_start..end).rev() {
            rd.reply(&mut sock);
        }
    }
    let preload_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // ZCARD 校验（整数回复）
    sock.write_all(cmd(&["ZCARD", key]).as_bytes()).unwrap();
    let (_, card) = rd.reply(&mut sock);
    assert_eq!(card as usize, n, "ZCARD 校验失败: {card} != {n}");

    // ── 场景帧
    let mid = n / 2;
    let range_frame = cmd(&[
        "ZRANGEBYSCORE",
        key,
        &mid.to_string(),
        &(mid + 9).to_string(),
        "LIMIT",
        "0",
        "10",
    ]);
    let upd_member = format!("m{}", n / 3); // 窗口外成员，改分不影响窗口计数
    let upd_frame = cmd(&["ZADD", key, "1.5", &upd_member]);

    // clean 首查校验：恰 10 个成员
    sock.write_all(range_frame.as_bytes()).unwrap();
    let (len, _) = rd.reply(&mut sock);
    assert_eq!(len, 10, "clean 首查应返回 10 成员, got {len}");

    // ── ① clean RTT（串行）
    let k = 200usize;
    let mut lat: Vec<f64> = Vec::with_capacity(k);
    for _ in 0..k {
        let t = Instant::now();
        sock.write_all(range_frame.as_bytes()).unwrap();
        let (len, _) = rd.reply(&mut sock);
        assert_eq!(len, 10);
        lat.push(t.elapsed().as_secs_f64() * 1e6);
    }
    stat(&format!("RESULT zset_enum label={label} n={n} op=zrangebyscore_limit10_clean"), &lat, preload_ms);

    // ── ② clean 流水线吞吐（--pipe > 0 时）——必须在 dirty 段之前：
    // dirty 段的点更新置脏后不收敛，跑在后面测的就不是 clean 快路径
    if pipe > 0 {
        let batches = 20usize;
        let mut lat: Vec<f64> = Vec::with_capacity(batches);
        let mut w = String::new();
        for _ in 0..pipe {
            w.push_str(&range_frame);
        }
        let bytes = w.as_bytes();
        for _ in 0..batches {
            let t = Instant::now();
            sock.write_all(bytes).unwrap();
            for _ in 0..pipe {
                let (len, _) = rd.reply(&mut sock);
                assert_eq!(len, 10);
            }
            lat.push(t.elapsed().as_secs_f64() * 1e6 / pipe as f64);
        }
        stat(&format!("RESULT zset_enum label={label} n={n} op=zrangebyscore_limit10_clean_pipe{pipe}"), &lat, 0.0);
    }

    // ── ③ dirty RTT：每次范围查询前置一次同键点更新（此后键恒脏）
    let k = 100usize;
    let mut lat_r: Vec<f64> = Vec::with_capacity(k);
    let mut lat_w: Vec<f64> = Vec::with_capacity(k);
    for _ in 0..k {
        let t = Instant::now();
        sock.write_all(upd_frame.as_bytes()).unwrap();
        rd.reply(&mut sock);
        lat_w.push(t.elapsed().as_secs_f64() * 1e6);

        let t = Instant::now();
        sock.write_all(range_frame.as_bytes()).unwrap();
        let (len, _) = rd.reply(&mut sock);
        assert_eq!(len, 10);
        lat_r.push(t.elapsed().as_secs_f64() * 1e6);
    }
    stat(&format!("RESULT zset_enum label={label} n={n} op=zrangebyscore_limit10_dirty_range"), &lat_r, 0.0);
    stat(&format!("RESULT zset_enum label={label} n={n} op=zadd_update_dirty_write"), &lat_w, 0.0);
    let _ = sock.shutdown(std::net::Shutdown::Both);
}

fn stat(line: &str, lat_us: &[f64], preload_ms: f64) {
    let mut v = lat_us.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    let avg = v.iter().sum::<f64>() / n as f64;
    let p50 = v[n * 50 / 100];
    let p99 = v[(n - 1).min(n * 99 / 100)];
    let ops = 1e6 / avg;
    let extra = if preload_ms > 0.0 { format!(" preload_ms={preload_ms:.0}") } else { String::new() };
    println!("{line} avg_us={avg:.1} p50_us={p50:.1} p99_us={p99:.1} ops_s={ops:.0}{extra}");
}
