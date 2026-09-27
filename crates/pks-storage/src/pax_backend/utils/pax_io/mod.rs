//! pax_io（目录化 1:1 下沉）：v4 编码与落盘域。

mod consts;
mod encoders;
mod flush;

pub(crate) use consts::*;
pub(crate) use encoders::*;
pub use flush::*;

#[cfg(test)]
mod pax_io_r1_tests;
