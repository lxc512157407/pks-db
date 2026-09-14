//! Fuzz target: COPY TO/FROM 方言重写器（2026-09-14）
//!
//! `rewrite_copy_to_dialect` / `rewrite_copy_from_dialect` 是字节级手写扫描器
//! （手写 TO 定位/引号感知/括号配对），畸形输入面大——fuzz 不变式：
//! 1. 不 panic（越界/UTF-8 边界/字节切片 panic 全在猎杀范围）
//! 2. 确定性：同输入两次调用结果一致
//! 3. 幂等性：f(f(x)) == f(x)（重写产物再过一次不变）
//! 4. 输出体积上界：len(out) <= 4*len(in)+256（不是放大器）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run copy_rewrite_fuzz -- -runs=100000 -max_len=65536

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_sql_compat::parser::{rewrite_copy_from_dialect, rewrite_copy_to_dialect};

fuzz_target!(|data: &[u8]| {
    // 字节流按 UTF-8 尝试解码；非法 UTF-8 直接跳过（重写器契约是 &str 入口）
    let Ok(sql) = std::str::from_utf8(data) else {
        return;
    };

    // 不变式 2+3+4：COPY FROM 方向
    let r1 = rewrite_copy_from_dialect(sql);
    let r2 = rewrite_copy_from_dialect(sql);
    assert_eq!(r1, r2, "rewrite_copy_from_dialect 非确定性");
    let r_idem = rewrite_copy_from_dialect(&r1);
    assert_eq!(r1, r_idem, "rewrite_copy_from_dialect 非幂等");
    let bound = sql.len().saturating_mul(4) + 256;
    assert!(
        r1.len() <= bound,
        "FROM 输出爆炸: in={} out={}",
        sql.len(),
        r1.len()
    );

    // 不变式 2+3+4：COPY TO 方向
    let t1 = rewrite_copy_to_dialect(sql);
    let t2 = rewrite_copy_to_dialect(sql);
    assert_eq!(t1, t2, "rewrite_copy_to_dialect 非确定性");
    let t_idem = rewrite_copy_to_dialect(&t1);
    assert_eq!(t1, t_idem, "rewrite_copy_to_dialect 非幂等");
    assert!(
        t1.len() <= bound,
        "TO 输出爆炸: in={} out={}",
        sql.len(),
        t1.len()
    );
});
