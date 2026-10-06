//! pks-mywire —— PKS-DB 的 MySQL wire-protocol 接入层。
//!
//! ## 定位（handoff ④，2026-10-06 脚手架）
//! 三生态矩阵补全项：MySQL 迁移桥入口。一期只做**文本协议**（COM_QUERY）+
//! `mysql_native_password` 认证（JDBC / 大部分 MySQL 客户端可用）；
//! `caching_sha2_password` 与二进制 prepared statement 二期。
//!
//! 命名避坑：MySQL 是商标敏感词，对外表述用"wire protocol 兼容"，不写
//! "MySQL compatible" 直述（见 handoff ④）。
//!
//! 当前脚手架：报文封帧 + COM 解析 + native_password 握手已实现且单测可验；
//! SQL 执行是占位（`execute_placeholder`）——真实执行待接 `PksSqlRouter`
//! （pks-datafusion，同事会话地基 WIP 落地后接线，见 handoff ③/④）。

pub mod protocol;
pub mod auth;
pub mod serve;
