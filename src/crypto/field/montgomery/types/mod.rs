//! Montgomery 域试验类型。
//!
//! 拆分 Fp/Fp2/Fp6/Fp12，避免扩域试验逻辑挤在 Montgomery 热路径文件里。

pub mod fp;
pub mod fp12;
pub mod fp2;
pub mod fp6;

pub use fp::FpMont;
pub use fp12::{Fp12Mont, LineEvalMont};
pub use fp2::Fp2Mont;
pub use fp6::Fp6Mont;
