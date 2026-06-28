//! 有限域运算模块
//!
//! 提供多层有限域类型，用于 SM2/SM9 椭圆曲线运算：
//! - Fp：素数域（SM2/SM9 共用）
//! - Fp2：二次扩域（SM9 配对需要）
//! - Fp4：四次扩域（SM9 配对需要）
//! - Fp6：六次扩域（SM9 配对需要）
//! - Fp12：十二次扩域（SM9 Tate 配对的目标域）

pub mod fp;
pub mod fp12;
mod fp4;
mod fp6;
pub mod montgomery;
mod sm2_solinas;
#[allow(unused)]
pub use sm2_solinas::{sm2_fast_reduce, sm2_modmul_fused};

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
/// 配对线函数稀疏表示
pub use fp12::LineEval;
