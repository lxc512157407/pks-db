//! plan43 P1 验收冒烟：起 ephemeral RESP 服务 + 真实生态客户端（py-redis 8.1）全命令验证。
//!
//! 运行：cargo run --example resp_p1_smoke -p pks-resp
//! 脚本自带最小 Python 客户端验证（不依赖 redis-cli 是否安装）。

use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let addr = "127.0.0.1:7639";
    let server = tokio::spawn(async move {
        let _ = pks_resp::RespServer::serve_ephemeral(addr).await;
    });
    tokio::time::sleep(Duration::from_millis(300)).await;

    println!("== plan43 P1 验收：py-redis 生态客户端冒烟 ==\n");

    let script = r#"
import redis, sys
r = redis.Redis(host='127.0.0.1', port=7639, socket_timeout=5, decode_responses=False)
results = []
def check(name, got, want):
    ok = got == want
    results.append((name, ok, got))
    print(f"{'PASS' if ok else 'FAIL'} {name}: got={got!r} want={want!r}")

check("PING", r.ping(), True)
check("ECHO", r.echo(b"hello"), b"hello")
check("SET k1", r.set(b"k1", b"v1"), True)
check("GET k1", r.get(b"k1"), b"v1")
check("GET missing", r.get(b"nope"), None)
check("SET k2", r.set(b"k2", b"v2"), True)
check("EXISTS k1,k2,zzz", r.exists(b"k1", b"k2", b"zzz"), 2)
check("DBSIZE", r.dbsize(), 2)
keys = sorted(r.keys(b"*"))
check("KEYS", keys, [b"k1", b"k2"])
cur, batch = r.scan(cursor=0, count=10)
check("SCAN cursor", cur, 0)
check("SCAN keys", sorted(batch), [b"k1", b"k2"])
check("DEL k1", r.delete(b"k1"), 1)
check("GET after DEL", r.get(b"k1"), None)
check("DBSIZE after DEL", r.dbsize(), 1)
check("SELECT 0", r.select(0), True)
failed = [n for n, ok, _ in results if not ok]
print(f"\n== {len(results)-len(failed)}/{len(results)} PASS ==")
sys.exit(1 if failed else 0)
"#;

    let out = std::process::Command::new("python")
        .arg("-c")
        .arg(script)
        .output()
        .expect("spawn python");

    println!("{}", String::from_utf8_lossy(&out.stdout));
    if !out.stderr.is_empty() {
        eprintln!("stderr: {}", String::from_utf8_lossy(&out.stderr));
    }
    server.abort();
    if !out.status.success() {
        std::process::exit(1);
    }
    println!("== P1 验收通过 ==");
}
