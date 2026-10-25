//! pks-mywire —— PKS-DB 的 MySQL wire-protocol 接入层。
//!
//! ## 定位（handoff ④；二期 2026-10-07 接真实执行；prepared statement 2026-10-11 落地）
//! 三生态矩阵补全项：MySQL 迁移桥入口。文本协议（COM_QUERY）+
//! `mysql_native_password` 认证（AuthSwitch 降级兜底异插件客户端）+
//! `caching_sha2_password` 认证（API Key 单凭证面）：fast-auth proof + full
//! path 的 TLS 通道变体（BATCH-127；非 TLS fail-closed，RSA-OAEP 裸通道不做）；
//! SQL 执行镜像 `pks-pgwire` 执行链——SELECT→DataFusion / DML→DSQP 转译 /
//! DDL→SqlCompatPlugin / 事务→per-connection `PksSqlRouter`，零新执行路径。
//! **prepared statement（2026-10-11）**：COM_STMT_PREPARE/EXECUTE/CLOSE/
//! RESET/SEND_LONG_DATA 五命令——stmt-id 会话表 + 二进制协议参数解析
//! （null-bitmap/类型区/值区，残余字节拒绝不静默吞）+ `?` 文本插值
//! （引号/注释感知，MySQL 文本转义）复用 COM_QUERY 执行链。已知边界：
//! prepare 应答列定义与执行结果集一致性由插值保真保证（DDL 后列变不自洽）。
//! 二进制结果集行（BATCH-121 类型保真）：列定义按 Arrow 类型声明具体类型码
//! （Int64→LONGLONG / Float64→DOUBLE / Timestamp→DATETIME…，无符号列带
//! UNSIGNED_FLAG），行值按声明类型编码（数值定长小端 / DATETIME 变长尾零
//! 截断 / 字符串族 lenenc）——声明与值区同源函数族产出，不再可能错位
//! （此前值区一律 lenenc 串，真实驱动按声明定长解码直接读垃圾）。
//!
//! 命名避坑：MySQL 是商标敏感词，对外表述用"wire protocol 兼容"，不写
//! "MySQL compatible" 直述（见 handoff ④）。
//!
//! 模块：
//! - [`protocol`]：报文封帧 + COM 解析 + OK/ERR/EOF/列定义/行编码 +
//!   HandshakeResponse41 解析（能力位/lenenc 原语）+ prepared statement
//!   应答/参数二进制协议解析
//! - [`auth`]：native_password / caching_sha2 fast + full path(TLS 变体) 校验（盐熵：项目 CSPRNG）
//! - [`exec`]：SQL 四臂路由 + MySQL 会话网关（SET/USE/SHOW/@@变量）+ 多语句
//!   分割 + prepared statement 插值（占位符计数/绑定值转 SQL 字面量）
//! - [`serve`]：TCP 监听 → 握手 → 认证 → 命令循环（含 stmt 命令分发）

pub mod auth;
pub mod dialect_rewrite;
pub mod exec;
pub mod protocol;
pub mod serve;

#[cfg(test)]
mod serve_tests;
