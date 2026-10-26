//! 数据归属章（ownership stamp）—— `_pks_owner` 系统列的构造、剥离与盖章。
//!
//! # 模型（默认行级安全）
//!
//! "数据是谁的就是谁的"成为物理事实：
//! - **写侧盖章**：INSERT 时系统自动给行盖 `_pks_owner = "{tenant}:{id}"` 章
//!   （剥离客户端自带的值，防伪造）；UPDATE/整行替换**永不可改归属列**。
//! - **读侧过滤**：查询 filter 构造处自动注入 `_pks_owner = 当前主体` 等值条件
//!   （先递归剥离客户端对归属列的所有引用再注入——strip-then-inject，
//!   攻击者**根本无法表达**他人归属，而非"表达了被拒绝"）。
//! - **豁免显式**：超管（`is_super_admin()`）跳过读写过滤，可代写
//!   （INSERT 时显式指定归属值，归属保持原主人）。
//!
//! # 三档模式（rls_mode）
//!
//! | 模式 | 表有归属列 | 表无归属列（存量表） | 无 principal |
//! |:---|:---|:---|:---|
//! | `off` | 不过滤（数据仍盖章） | 不过滤 | 不过滤 |
//! | `owner` | 按 owner 过滤 | 放行（启动 linter 告警） | **fail-closed 拒绝** |
//! | `strict` | 按 owner 过滤 | 非超管不可见 | **fail-closed 拒绝** |
//!
//! 归属列为 NULL 的行（迁移前存量数据）：等值过滤天然排除——仅超管可见可写。
//!
//! # 为什么盖章不在钩子里
//!
//! 钩子契约是"观察 + 短路"（`HookCtx.values` 是副本，改了不回写）；数据变换
//! 沿 `_pks_uid` 注入 / `apply_rls_filters` 的 executor 层先例。**行级拒绝**
//! 仍由 `RlsHook` 插件在 before_gate 承担（插件优先范式不变）。
//!
//! # v1 已知边界（显式豁免，非遗漏）
//!
//! - **存量表迁移**：无 ALTER TABLE 基础设施（全库无 add_column 路径），
//!   `migrate_owner` 补列+回填 API 留 v2；当前 owner 档存量表放行（启动
//!   linter 告警），重建表即纳入保护。
//! - **CDC 订阅**：`engine.cdc_stream` 是进程内 API，无 HTTP/gRPC 外部订阅
//!   端点（远程拉取为骨架，cdc.rs 自证待实现）——行变更不含外部泄露面。
//! - **QueryView**：查询注册视图的物化结果 + ZSetView 表级基数——非实时行
//!   数据面（基数数字与 statistics 同级的计数侧信道残留，见 B6）。
//! - **ColumnarScan/Filter/Aggregate**（`columnar_store` 独立列存表）：无
//!   entity_graph schema、无归属列——按"无归属列表"三档语义处理
//!   （owner 档放行 / strict 档非管理员不可见）。纳入保护需 ColumnarSchema
//!   注入归属列，v2。
//! - **向量检索 / agent-memory 表**：行级归属 v2（SIGMOD'26 结论：向量场景
//!   需按角色预分区，非逐行过滤）。
//! - **委派（on-behalf）**：归属 = 操作主体 id（agent 代写的行归 agent）。
//!
//! # owner 值为什么是 `"{tenant}:{id}"`
//!
//! 裸 `principal.id` 在跨租户场景会碰撞（两个租户各有一个 `"alice"`）。
//! 复合格式（tenant 为 None 时用 `_` 占位——超管/单租户部署）保证全局唯一。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use super::Principal;
use pks_common::entity::field::{FieldDef, FieldType};

/// 归属系统列名（与 `_pks_uid` 同前缀惯例）。
pub const OWNER_FIELD: &str = "_pks_owner";

/// 行级拒绝统一文案（D6）：不区分"无权限"与"不存在"，防行存在性预言机。
pub const DENY_OR_MISSING: &str = "无权限或目标不存在";

// ── 三档模式 ────────────────────────────────────────────────────────────

/// 行级安全模式（见模块文档语义表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RlsMode {
    /// 完全关闭（嵌入式默认；数据仍盖章，读不过滤）。
    Off = 0,
    /// 有归属列的表按 owner 过滤；存量无列表放行（C/S·分布式·云默认）。
    Owner = 1,
    /// 无归属列的表对非管理员也不可见（最严，全新部署用）。
    Strict = 2,
}

impl RlsMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "lenient" | "disabled" => Some(Self::Off),
            "owner" | "on" | "enabled" => Some(Self::Owner),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Owner => "owner",
            Self::Strict => "strict",
        }
    }
}

/// 进程级模式（builder 启动时设置一次；AtomicU8 读取为无锁 relaxed 级开销，
/// 且可测试重置——OnceLock 无法 reset，不支持多模式测试）。
static RLS_MODE: AtomicU8 = AtomicU8::new(0);

/// 设置全局行级安全模式（builder/配置加载时调用；后续调用覆盖先前值）。
pub fn set_rls_mode(mode: RlsMode) {
    RLS_MODE.store(mode as u8, Ordering::Release);
}

/// 读取全局行级安全模式（未设置 = Off，安全渐进上线）。
pub fn rls_mode() -> RlsMode {
    match RLS_MODE.load(Ordering::Acquire) {
        1 => RlsMode::Owner,
        2 => RlsMode::Strict,
        _ => RlsMode::Off,
    }
}

// ── 值构造与表判定 ──────────────────────────────────────────────────────

/// owner 值：`"{tenant_id}:{id}"`（tenant None 用 `_` 占位）。
pub fn owner_value(p: &Principal) -> String {
    format!("{}:{}", p.tenant_id.as_deref().unwrap_or("_"), p.id)
}

/// 内部表豁免：`__` 前缀（审计/CDC 等系统内部表）不注入归属列、不过滤。
pub fn is_internal_table(table: &str) -> bool {
    table.starts_with("__")
}

/// 表 schema 是否含归属列。
pub fn has_owner_field(fields: &[FieldDef]) -> bool {
    fields.iter().any(|f| f.name == OWNER_FIELD)
}

/// 归属列 FieldDef（建表注入用）：String、nullable、hidden（不回显）、
/// zone_map（PAX 块级 min/max 剪枝——归属过滤与存储聚类对齐）。
pub fn owner_field_def() -> FieldDef {
    FieldDef {
        name: OWNER_FIELD.into(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: true,
        default: None,
        default_expr: None,
        indexed: false,
        zone_map: true,
        // json_gin：FieldDef 新增字段（同事 WIP 的附带破坏点，最小补齐解构建；
        // 归属列非 JSON 列，恒 false）
        json_gin: false,
        embed: false,
        max_length: None,
        auto_increment: false,
        // plan71 P1-①：FieldDef 新增字段最小补齐（归属列非浮点/range，恒 false）
        narrow_float: false,
        range_text: false,
    }
}

// ── strip-then-inject（B4：递归剥离客户端归属引用）──────────────────────

/// 递归剥离 JSON 值内所有层级的 `_pks_owner` 键（含 $or/$and/$not/$nor
/// 嵌套数组、表对象嵌套）。剥离后残空的复合子句按"条件不成立"方向收敛，
/// 不会放大权限。

mod read_filter;
mod write_path;

pub use read_filter::*;
pub use write_path::*;
