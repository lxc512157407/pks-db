// 端到端验证 ZSet 排行榜链路（A.13）：ZINCRBY → ZREVRANK → ZREVRANGE WITHSCORES → ZRANGEBYSCORE → ZCOUNT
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

    send(&["DEL", "board"]);

    // 涨分
    send(&["ZINCRBY", "board", "100", "alice"]);
    send(&["ZINCRBY", "board", "90", "bob"]);
    send(&["ZINCRBY", "board", "95", "carol"]);

    // 榜单（降序 + 分数）
    println!("=== ZREVRANGE board 0 -1 WITHSCORES ===");
    let r = send(&["ZREVRANGE", "board", "0", "-1", "WITHSCORES"]);
    println!("{r}");
    let ai = r.find("$5\r\nalice\r\n").expect("alice 在榜");
    let ci = r.find("$5\r\ncarol\r\n").expect("carol 在榜");
    let bi = r.find("$3\r\nbob\r\n").expect("bob 在榜");
    assert!(ai < ci && ci < bi, "降序 100/95/90: {r}");

    // 名次
    assert_eq!(send(&["ZREVRANK", "board", "alice"]), ":0\r\n", "alice 榜首");
    assert_eq!(send(&["ZRANK", "board", "bob"]), ":0\r\n", "bob 分数最低升序第一");

    // 分数段
    let r = send(&["ZRANGEBYSCORE", "board", "90", "95", "WITHSCORES"]);
    println!("=== ZRANGEBYSCORE 90..95 WITHSCORES ===\n{r}");
    assert!(r.contains("bob") && r.contains("carol") && !r.contains("alice"), "段取排除 alice: {r}");

    // 计数
    assert_eq!(send(&["ZCOUNT", "board", "-inf", "+inf"]), ":3\r\n");
    assert_eq!(send(&["ZCOUNT", "board", "(90", "(96"]), ":1\r\n", "开区间只含 carol(95)");

    // ZINCRBY 追加涨分后名次变动
    send(&["ZINCRBY", "board", "20", "bob"]); // bob 90→110
    assert_eq!(send(&["ZREVRANK", "board", "bob"]), ":0\r\n", "bob 涨分后登顶");
    assert_eq!(send(&["ZSCORE", "board", "bob"]), "$3\r\n110\r\n");

    println!("\n=== LEADERBOARD E2E ALL PASSED ===");
}
