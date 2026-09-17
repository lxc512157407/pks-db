//! 无 sanitizer 的 crash 输入重放器——判别 fuzz crash 是真 panic 还是 ASan×stacker 假阳。
//!
//! 用法: cargo +nightly run --release --bin repro_sqlparse -- <input-file>
//! 退出码: 0=无 panic（ParseError/Ok 都是干净路径）；2=无 sanitizer 下 panic 复现（真 bug）。

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: repro_sqlparse <input-file>");
    let bytes = std::fs::read(&path).expect("read input");
    let s = String::from_utf8(bytes).expect("input not utf8");
    let result = std::panic::catch_unwind(|| pks_sql_compat::parser::parse_sql(&s));
    match result {
        Ok(Ok(stmts)) => println!("OK: {} statements parsed", stmts.len()),
        Ok(Err(e)) => println!("ParseError (no panic): {e}"),
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "<non-string panic>".into());
            println!("PANIC REPRODUCED without sanitizer => REAL BUG\npanic: {msg}");
            std::process::exit(2);
        }
    }
}
