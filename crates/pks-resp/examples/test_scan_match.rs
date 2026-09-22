// 快速验证 SCAN MATCH 与游标迭代的 RESP 脚本
use std::io::{Read, Write};
use std::net::TcpStream;

fn encode(args: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        out.extend_from_slice(format!("${}\r\n{}\r\n", a.len(), a).as_bytes());
    }
    out
}

fn main() {
    let mut stream = TcpStream::connect("127.0.0.1:7640").expect("connect");
    stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).ok();

    let mut send = |args: &[&str]| -> String {
        stream.write_all(&encode(args)).ok();
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).to_string()
    };

    // 创建测试键
    send(&["FLUSHALL"]);
    send(&["SET", "user:1", "a"]);
    send(&["SET", "user:2", "b"]);
    send(&["SET", "order:1", "c"]);

    println!("=== KEYS user:* ===");
    let r = send(&["KEYS", "user:*"]);
    println!("{r}");
    assert!(r.contains("user:1") && r.contains("user:2"), "KEYS MATCH 应返回 user:* 键: {r}");
    assert!(!r.contains("order:1"), "KEYS MATCH 不应返回 order:1: {r}");

    println!("=== KEYS * ===");
    println!("{}", send(&["KEYS", "*"]));

    println!("=== SCAN 0 MATCH user:* COUNT 2 ===");
    let r = send(&["SCAN", "0", "MATCH", "user:*", "COUNT", "2"]);
    println!("{r}");
    assert!(r.contains("user:1") && r.contains("user:2"), "SCAN MATCH 应返回 user:* 键: {r}");
    assert!(!r.contains("order:1"), "SCAN MATCH 不应返回 order:1: {r}");

    println!("=== SCAN 0 COUNT 2（全键空间迭代） ===");
    let mut cursor = "0".to_string();
    let mut seen: Vec<String> = vec![];
    let mut rounds = 0;
    loop {
        rounds += 1;
        let r = send(&["SCAN", &cursor, "COUNT", "2"]);
        // 形态：*2\r\n$N\r\n<cursor>\r\n*M\r\n...
        let rest = r.strip_prefix("*2\r\n").unwrap_or(&r);
        let mut it = rest.splitn(3, "\r\n");
        let _len = it.next();
        let nc = it.next().unwrap_or("0").to_string();
        // 键提取
        let body = it.next().unwrap_or("");
        let mut expect_key = false;
        for seg in body.split("\r\n") {
            if expect_key {
                if seg.starts_with('*') { expect_key = false; continue; }
                seen.push(seg.to_string());
                expect_key = false;
            } else if seg.starts_with('$') && !seg.starts_with("$-1") {
                expect_key = true;
            }
        }
        println!("round {rounds}: cursor={nc}, keys so far={seen:?}");
        if nc == "0" { break; }
        assert!(rounds < 10, "游标不收敛: {r}");
        cursor = nc;
    }
    assert_eq!(seen.len(), 3, "3 键应全部扫到: {seen:?}");
    let uniq: std::collections::HashSet<_> = seen.iter().collect();
    assert_eq!(uniq.len(), 3, "游标分页不应重复: {seen:?}");

    println!("=== KEYS session:*（无匹配） ===");
    println!("{}", send(&["KEYS", "session:*"]));

    println!("\n=== ALL CHECKS PASSED ===");
}
