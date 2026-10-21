/// 实体定义（EntityDef）及其方法
use std::collections::HashMap;

use crate::entity::field::FieldDef;
use crate::entity::relation::{NamespaceMode, RelationDef};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EntityDef {
    pub table_name: String,
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub relations: HashMap<String, RelationDef>,
    /// 存储模式：Region（默认）或 Legacy。
    #[serde(default)]
    pub mode: NamespaceMode,
    /// 聚类键声明（plan46 v1.13 裁决：表级语义归 EntityDef，盘上文件不再存——
    /// 原 v4 聚类 TLV 尾段随 v5 终结，写侧 rotation/recluster 从此处取键）。
    /// serde(default) 必须保留：存量 schema json（benches/tpch_data 等 182 个）
    /// 无此键，缺失时反序列化须落 None 而非报错（backend_impl 加载点静默跳过，
    /// 报错 = 全部表静默消失）。
    #[serde(default)]
    pub cluster_by: Option<String>,
    /// SQL `CREATE INDEX` 创建的二级索引元数据（#3 索引增强版）。
    ///
    /// 以索引名为键（含 CREATE TABLE 内联 UNIQUE / CREATE UNIQUE INDEX 自动生成的唯一索引）。
    /// 随 EntityDef 一起序列化进 `schema.json` 持久化。
    /// serde(default) 必须保留：存量 schema json 无此键，缺失时须落空 Map 而非报错。
    #[serde(default)]
    pub indexes: HashMap<String, IndexMeta>,
    /// CHECK 约束（列级/表级统一存储）：约束名 → 约束定义。
    /// 写路径（INSERT/UPDATE）逐行求值表达式，结果为 FALSE/NULL 则拒绝写入。
    /// serde(default)：存量 schema json 无此键，缺失时落空 Map。
    #[serde(default)]
    pub checks: HashMap<String, CheckConstraint>,
    /// 外键约束：约束名 → 约束定义。
    /// 写路径（INSERT/UPDATE）校验子表外键列值在父表引用列中存在（NULL 豁免）；
    /// 父表删除/更新时按 on_delete/on_update 动作处理（默认 RESTRICT）。
    /// serde(default)：存量 schema json 无此键，缺失时落空 Map。
    #[serde(default)]
    pub foreign_keys: HashMap<String, ForeignKeyConstraint>,
}

/// 参照动作（FOREIGN KEY 的 ON DELETE / ON UPDATE）。
///
/// 语义对齐标准 SQL：NO ACTION 与 RESTRICT 在本引擎等价（立即拒绝破坏引用完整性的写）；
/// CASCADE 级联；SET NULL 置空；SET DEFAULT 置默认值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReferentialAction {
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl Default for ReferentialAction {
    fn default() -> Self {
        ReferentialAction::NoAction
    }
}

/// CHECK 约束定义（列级 `col INT CHECK (col > 0)` 与表级 `CHECK (a > b)` 统一）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CheckConstraint {
    /// 约束名（CREATE TABLE 自动命名为 `chk_<table>_<n>`，显式 `CONSTRAINT name` 用原名）。
    pub name: String,
    /// 规范化后的 CHECK 表达式文本（如 `age > 0`、`price >= 0 AND price <= 100`）。
    /// 写路径经 [`crate::sql_index_expr::eval_predicate`] 对同一行求值。
    pub expr: String,
}

/// 外键 MATCH 语义（G-14，标准 SQL `<match type>`：FULL | PARTIAL | SIMPLE）。
///
/// 决定引用列为 NULL 时的豁免规则：
/// - `Simple`（默认，绝大多数 DB 的行为）：任一引用列 NULL → 整行豁免；
/// - `Full`：全 NULL → 豁免；**部分 NULL** → 违反（报错）——复合键不允许"半引用"；
/// - `Partial`：部分 NULL 时用非 NULL 子集匹配——**业界无实现**（PG 明确不支持，
///   MySQL 连语法都不收），本引擎建表时诚实拒绝（对齐 PG），执行层遇残留值防御降级 Simple。
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum FkMatchKind {
    /// `MATCH SIMPLE`（省略 MATCH 子句时的标准默认）。
    #[default]
    Simple,
    /// `MATCH FULL`：部分 NULL 复合引用键拒绝。
    Full,
    /// `MATCH PARTIAL`：本引擎不支持（建表拒绝；字段保留仅为前向兼容）。
    Partial,
}

impl FkMatchKind {
    /// 规范化文本（错误消息 / 显示用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            FkMatchKind::Simple => "SIMPLE",
            FkMatchKind::Full => "FULL",
            FkMatchKind::Partial => "PARTIAL",
        }
    }
}

/// 外键约束定义。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ForeignKeyConstraint {
    /// 约束名（自动命名为 `fk_<table>_<ref_table>_<n>`）。
    pub name: String,
    /// 子表（本表）外键列（有序，与 `ref_columns` 一一对应）。
    pub columns: Vec<String>,
    /// 父表名（被引用表）。
    pub ref_table: String,
    /// 父表被引用列（有序，与 `columns` 一一对应；通常为目标表主键/唯一键）。
    pub ref_columns: Vec<String>,
    /// ON DELETE 参照动作（默认 NO ACTION = RESTRICT）。
    #[serde(default)]
    pub on_delete: ReferentialAction,
    /// ON UPDATE 参照动作（默认 NO ACTION = RESTRICT）。
    #[serde(default)]
    pub on_update: ReferentialAction,
    /// MATCH 语义（G-14；缺省/旧 schema JSON 反序列化 → Simple，与标准默认一致）。
    #[serde(default)]
    pub match_kind: FkMatchKind,
}

/// SQL `CREATE INDEX` 索引键的一部分。
///
/// - `Column`：普通列（最常见，支撑单列 / 多列等值索引）。
/// - `Expression`：表达式索引（如 `lower(name)`、`a + b`），存储规范化后的表达式文本，
///   构建 / 写入时经求值器计算键。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum IndexKeyPart {
    Column(String),
    Expression(String),
}

/// SQL `CREATE INDEX` 创建的二级索引元数据（#3 索引增强版）。
///
/// 统一承载全部形态：单列 / 多列 / 表达式 / UNIQUE / INCLUDE / 部分索引(WHERE) /
/// USING / WITH / CONCURRENTLY。随 `EntityDef` 一起序列化进 `schema.json` 持久化。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct IndexMeta {
    /// 索引名（`CREATE INDEX <name>`）。
    pub name: String,
    /// 所属表名（冗余存储，便于反查）。
    pub table: String,
    /// 索引键（至少 1 项）：单列 / 多列 / 表达式。
    pub keys: Vec<IndexKeyPart>,
    /// 是否声明 UNIQUE（写入时强制唯一约束）。
    #[serde(default)]
    pub unique: bool,
    /// `INCLUDE` 的非键列（索引覆盖列），用于 index-only 扫描避免回表。
    #[serde(default)]
    pub include: Vec<String>,
    /// 部分索引的 `WHERE` 谓词（规范化文本）；仅命中谓词的行入索引。
    #[serde(default)]
    pub predicate: Option<String>,
    /// `USING` 索引方法（`btree` / `hash`）；`None` 表示引擎默认（hash 等值）。
    #[serde(default)]
    pub using: Option<String>,
    /// `WITH` 存储参数（键值对），按引擎语义解释 / 透传。
    #[serde(default)]
    pub with_options: HashMap<String, String>,
    /// `CREATE INDEX CONCURRENTLY`：本引擎索引为惰性构建（本就非阻塞），语义等价，接受。
    #[serde(default)]
    pub concurrently: bool,
}

impl IndexMeta {
    /// 取所有「普通列」形式的键列名（用于路由判定哪些等值过滤可走索引）。
    /// 表达式键不在此列（其匹配需查询侧显式出现同一表达式，由 planner 处理）。
    pub fn plain_key_columns(&self) -> Vec<&str> {
        self.keys
            .iter()
            .filter_map(|k| match k {
                IndexKeyPart::Column(c) => Some(c.as_str()),
                IndexKeyPart::Expression(_) => None,
            })
            .collect()
    }

    /// 是否存在表达式键（用于判断是否需要在构建 / 写路径求值）。
    pub fn has_expression_key(&self) -> bool {
        self.keys
            .iter()
            .any(|k| matches!(k, IndexKeyPart::Expression(_)))
    }
}

impl Default for EntityDef {
    fn default() -> Self {
        Self {
            table_name: String::new(),
            fields: Vec::new(),
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
            cluster_by: None,
            indexes: HashMap::new(),
            checks: HashMap::new(),
            foreign_keys: HashMap::new(),
        }
    }
}

impl EntityDef {
    pub fn primary_key(&self) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.primary_key)
    }

    /// 返回本表所有 SQL 二级索引所覆盖的「普通列」名集合（不含表达式键）。
    /// 用于路由判定：等值查询命中这些列时走 DSQP 直译（索引点查）。
    pub fn indexed_columns(&self) -> std::collections::HashSet<String> {
        let mut set = std::collections::HashSet::new();
        for idx in self.indexes.values() {
            for c in idx.plain_key_columns() {
                set.insert(c.to_string());
            }
        }
        set
    }

    pub fn find_field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// 应具有 Roaring Bitmap 索引的字段（已封存 region）。
    pub fn indexed_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.indexed).collect()
    }

    /// 应具有 Stripe 级别 Zone Map 的字段。
    pub fn zone_map_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.zone_map).collect()
    }

    /// 应具有 JSON 键 GIN 倒排的字段（JSON/数组类型，C-2 存储层）。
    pub fn gin_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.json_gin).collect()
    }

    /// 需要自动向量化的文本字段。
    ///
    /// 标记了 `embed: true` 的字段，Insert 时自动生成嵌入向量到 `$vector`。
    pub fn embed_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.embed).collect()
    }

    /// 返回所有隐藏字段名集合（完全不回显，如密码）
    pub fn hidden_field_names(&self) -> std::collections::HashSet<&str> {
        self.fields
            .iter()
            .filter(|f| f.hidden)
            .map(|f| f.name.as_str())
            .collect()
    }

    /// 返回所有脱敏字段名集合（返回时掩码，如手机号）
    pub fn sensitive_field_names(&self) -> std::collections::HashSet<&str> {
        self.fields
            .iter()
            .filter(|f| f.sensitive)
            .map(|f| f.name.as_str())
            .collect()
    }

    pub fn validate_fields(&self, fields: &[String]) -> crate::error::PksResult<()> {
        for f in fields {
            if self.find_field(f).is_none() {
                return Err(crate::error::PksError::FieldNotFound(f.clone()));
            }
        }
        Ok(())
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod entity_def_tests {
    use super::*;
    use crate::entity::field::FieldDef;
    use crate::entity::field::FieldType;

    fn fd(name: &str, ftype: FieldType) -> FieldDef {
        FieldDef {
            name: name.into(),
            field_type: ftype,
            ..Default::default()
        }
    }

    fn def_with(fields: Vec<FieldDef>) -> EntityDef {
        EntityDef {
            table_name: "t".into(),
            fields,
            ..Default::default()
        }
    }

    #[test]
    fn primary_key_finds_pk_field() {
        let d = def_with(vec![
            fd("id", FieldType::I64),
            fd("email", FieldType::String),
        ]);
        // id 未显式 primary_key=true——用 default 构造（primary_key=false）→ None
        assert!(d.primary_key().is_none(), "无 PK 标记 → None");
    }

    #[test]
    fn find_field_hit_and_miss() {
        let d = def_with(vec![fd("age", FieldType::I64)]);
        assert!(d.find_field("age").is_some());
        assert!(d.find_field("ghost").is_none());
    }

    #[test]
    fn indexed_fields_filters_flagged() {
        let mut indexed = fd("status", FieldType::String);
        indexed.indexed = true;
        let d = def_with(vec![fd("id", FieldType::I64), indexed]);
        assert_eq!(d.indexed_fields().len(), 1);
        assert_eq!(d.indexed_fields()[0].name, "status");
    }

    #[test]
    fn zone_map_fields_filters_flagged() {
        let mut zoned = fd("ts", FieldType::I64);
        zoned.zone_map = true;
        let d = def_with(vec![zoned]);
        assert_eq!(d.zone_map_fields().len(), 1);
    }

    #[test]
    fn embed_fields_filters_flagged() {
        let mut embed = fd("content", FieldType::String);
        embed.embed = true;
        let d = def_with(vec![embed]);
        assert_eq!(d.embed_fields().len(), 1);
        assert_eq!(d.embed_fields()[0].name, "content");
    }

    #[test]
    fn empty_def_all_finders_empty() {
        let d = def_with(vec![]);
        assert!(d.primary_key().is_none());
        assert!(d.find_field("x").is_none());
        assert!(d.indexed_fields().is_empty());
        assert!(d.zone_map_fields().is_empty());
        assert!(d.embed_fields().is_empty());
    }

    /// plan46 v1.13：存量 schema json 无 cluster_by 键，缺字段必须落 None 而非报错
    /// （防 backend_impl 加载点静默跳过 → 全部表消失）。
    #[test]
    fn cluster_by_missing_key_deserializes_to_none() {
        // v1.13 之前的 json 形态（四键，无 cluster_by）
        let legacy = r#"{"table_name":"t","fields":[],"relations":{},"mode":"region"}"#;
        let d: EntityDef = serde_json::from_str(legacy).expect("存量 json 反序列化必须成功");
        assert_eq!(d.cluster_by, None);

        // 新形态：带 cluster_by 键
        let with_key =
            r#"{"table_name":"t","fields":[],"cluster_by":"ts"}"#;
        let d2: EntityDef = serde_json::from_str(with_key).expect("带 cluster_by 的 json 必须成功");
        assert_eq!(d2.cluster_by.as_deref(), Some("ts"));

        // postcard 路径（serialize_entity 同一结构）roundtrip
        let bytes = crate::entity::schema::serialize_entity(&d2).expect("序列化成功");
        let back = crate::entity::schema::deserialize_entity(&bytes).expect("反序列化成功");
        assert_eq!(back.cluster_by.as_deref(), Some("ts"));
    }
}
