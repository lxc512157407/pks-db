//! 二进制编解码模块（Plan34 S3-c 批1：列存二进制编解码已下沉
//! `pks_common::binary_codec`（有序编码/SIMD 批量解码/CompactValue 编解码，
//! 依赖仅 value::CompactValue + decimal::format_decimal_i128，与 pks_codec 同层）。
//! 原位 glob re-export 保持 `crate::storage::binary_codec::X`（含
//! decoding/encoding/simd/pks_codec 子模块路径）全库零改动。

pub use pks_common::binary_codec::*;
