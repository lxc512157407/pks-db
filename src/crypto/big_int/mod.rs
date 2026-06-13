/// 大整数运算模块
///
/// 提供 256-bit（U256）和 512-bit（U512）无符号整数类型，
/// 用于 SM2/SM9 椭圆曲线运算和有限域运算。

mod u256;
mod u512;
mod u512_div;

/// 256-bit 无符号整数
pub use u256::U256;
/// 512-bit 无符号整数
pub use u512::U512;

#[cfg(test)]
#[path = "../big_int_tests.rs"]
mod big_int_tests;
