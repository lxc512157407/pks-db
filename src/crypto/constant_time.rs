//! 常量时间操作工具模块
//!
//! 提供密码学安全的常量时间比较函数，用于防止时序侧信道攻击。
//! 同时提供带指数退避的重试辅助函数，用于 CSPRNG 生成失败时的重试。
//!
//! S2.14: 常量时间比较底层委托给 `subtle` crate（dalek-cryptography 维护，
//! 密码学界广泛使用的常量时间实现库），避免手写 XOR-OR 循环在编译器
//! 优化下被意外短路。
//!
//! 实现成熟度: [Full]

use std::thread;
use std::time::Duration;

use subtle::ConstantTimeEq;

/// 常量时间字节比较
///
/// 比较两个字节切片是否相等。执行时间仅依赖于切片长度，不依赖于内容，
/// 从而避免通过时序分析推断出秘密数据的差异。
///
/// # 参数
/// - `a`: 第一个字节切片
/// - `b`: 第二个字节切片
///
/// # 返回值
/// 两个字节切片内容完全相等时返回 `true`，否则返回 `false`。
///
/// # 注意
/// 若长度不同则直接返回 `false`，此分支会造成微小的时间差异，
/// 但本项目中用于固定长度（32 字节）的标量比较，不影响安全性。
///
/// # 实现
/// S2.14: 委托给 `subtle::ConstantTimeEq`，保证编译器不会通过
/// 短路优化破坏常量时间性质。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// 密码学重试指数退避
///
/// 当 CSPRNG 生成的随机数不满足安全条件（如为零或超出范围）时，
/// 使用指数退避短暂等待，避免在随机源异常时忙等或高频重试。
///
/// # 参数
/// - `retry`: 当前重试次数（从 0 开始）
///
/// # 说明
/// 最大延迟限制在 1 毫秒以内，确保不会显著影响正常签名/加密路径。
pub fn crypto_retry_backoff(retry: usize) {
    // 2^retry - 1 微秒，最大 1000 微秒（1 毫秒）
    let micros = 2_u64
        .saturating_pow(retry as u32)
        .saturating_sub(1)
        .min(1000);
    if micros > 0 {
        thread::sleep(Duration::from_micros(micros));
    }
}
