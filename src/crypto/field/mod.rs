//! 有限域运算模块
//!
//! 提供多层有限域类型，用于 SM2/SM9 椭圆曲线运算：
//! - Fp：素数域（SM2/SM9 共用）
//! - Fp2：二次扩域（SM9 配对需要）
//! - Fp4：四次扩域（SM9 配对需要）
//! - Fp6：六次扩域（SM9 配对需要）
//! - Fp12：十二次扩域（SM9 Tate 配对的目标域）

mod fp;
mod fp4;
mod fp6;
mod fp12;

/// 素数域元素
pub use fp::Fp;
/// 二次扩域元素
pub use fp::Fp2;
/// 四次扩域元素
pub use fp4::Fp4;
/// 六次扩域元素
pub use fp6::Fp6;
/// 十二次扩域元素
pub use fp12::Fp12;
