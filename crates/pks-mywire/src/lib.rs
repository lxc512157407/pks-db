//! pks-mywire —— PKS-DB 的 MySQL wire-protocol 接入层。
//!
//! ## 定位（handoff ④；二期 2026-10-07 接真实执行）
//! 三生态矩阵补全项：MySQL 迁移桥入口。文本协议（COM_QUERY）+
//! `mysql_native_password` 认证（AuthSwitch 降级兜底异插件客户端）；
//! SQL 执行镜像 `pks-pgwire` 执行链——SELECT→DataFusion / DML→DSQP 转译 /
//! DDL→SqlCompatPlugin / 事务→per-connection `PksSqlRouter`，零新执行路径。
//! `caching_sha2_password` 与二进制 prepared statement 留二期。
//!
//! 命名避坑：MySQL 是商标敏感词，对外表述用"wire protocol 兼容"，不写
//! "MySQL compatible" 直述（见 handoff ④）。
//!
//! 模块：
//! - [`protocol`]：报文封帧 + COM 解析 + OK/ERR/EOF/列定义/行编码 +
//!   HandshakeResponse41 解析（能力位/lenenc 原语）
//! - [`auth`]：native_password 校验（盐熵：RandomState 混 pid/时钟）
//! - [`exec`]：SQL 四臂路由 + MySQL 会话网关（SET/USE/SHOW/@@变量）+ 多语句分割
//! - [`serve`]：TCP 监听 → 握手 → 认证 → 命令循环

pub mod auth;
pub mod exec;
pub mod protocol;
pub mod serve;

#[cfg(test)]
mod serve_tests;
