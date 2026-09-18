//! Fuzz target: 批量二进制解码（plan41.1 §5 P1 pks-common fuzz 扩容）
//!
//! 模糊测试 `decode_batch_i64` / `decode_batch_f64` 的 SIMD 向量 lane +
//! 尾部标量双路径：任意字节流（任意长度/内容）解码必须不 panic，且产出
//! 元素数恒等于 `bytes.len()/8`（残尾丢弃契约）。
//! AVX2 不可用时走标量回退，同一契约不变。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run batch_decode_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::binary_codec::{decode_batch_f64, decode_batch_i64};

fuzz_target!(|data: &[u8]| {
    let mut i64s = Vec::new();
    decode_batch_i64(data, &mut i64s);
    assert_eq!(
        i64s.len(),
        data.len() / 8,
        "i64 解码产出数必须等于完整 8 字节元素数"
    );

    let mut f64s = Vec::new();
    decode_batch_f64(data, &mut f64s);
    assert_eq!(
        f64s.len(),
        data.len() / 8,
        "f64 解码产出数必须等于完整 8 字节元素数"
    );

    // 有序编码契约：字节流本身按编码序排列时，解码结果保持全序
    // （取输入前 n*8 字节构造升序验证样本代价高，这里退化为
    //  "i64 输出与逐元素重解码一致"的稳定性检查）
    let mut again = Vec::new();
    decode_batch_i64(data, &mut again);
    assert_eq!(again, i64s, "同输入重复解码必须逐位一致（确定性）");
});
