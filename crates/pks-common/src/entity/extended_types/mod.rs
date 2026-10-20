//! 扩展类型域（extended_types.rs 目录化 1:1 下沉）。

//! 扩展类型系统 - 新增类型的值表示和操作
//!
//! 为新增的类型（Date/Timestamp、Decimal、Enum、Array、Struct、UUID、Serial）
//! 提供值表示、序列化、反序列化和操作逻辑。

use super::field::FieldType;
use serde::{Deserialize, Serialize};
use std::fmt;

mod converter;
mod interval;
mod timezone;
mod value;

pub use converter::*;
pub use interval::*;
pub use timezone::*;
pub use value::*;

#[cfg(test)]
mod tests;
