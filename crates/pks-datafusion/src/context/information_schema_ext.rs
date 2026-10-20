//! information_schema 完整实现（plan60 G-06，2026-10-02）。
//!
//! ## 为什么不用 DF 原生 `with_information_schema(true)`
//!
//! DF 54 在 `SessionState::schema_for_ref` 对 `information_schema` 硬编码短路
//! （config 开启时直接 new 原生 `InformationSchemaProvider`，不走 catalog_list），
//! 第三方无法替换或扩展其表面。原生的三个缺口：
//! 1. 仅 7 张虚拟表，**无任何约束元数据视图**（table_constraints /
//!    key_column_usage / referential_constraints / check_constraints）——ORM
//!    （Hibernate/SQLAlchemy/Django）与迁移工具的反射探查全部依赖它们；
//! 2. `columns.data_type` 用 Arrow Debug 记法（"Utf8"/"Int64"）——任何 SQL
//!    dialect 的类型映射都识别不了，反射即失败；
//! 3. `column_default` 恒 NULL、`character_maximum_length` 恒 NULL——DDL 迁移
//!    工具无法重建 schema。
//!
//! ## 本实现
//!
//! 关闭 DF 原生开关（config 默认 false），把自定义 [`PksInformationSchemaProvider`]
//! 注册进默认 catalog 的 `information_schema` schema：
//! - **原生 7 张表 1:1 复刻**（tables/columns/views/schemata/df_settings/routines/
//!   parameters，列集与原生完全一致，BATCH-26 行为面不变）；
//! - **新增 4 张标准约束视图**，从 `EntityDef` 的 PK/UNIQUE/CHECK/FK 投影；
//! - `data_type` 规范为标准 SQL 记法（PKS 表从 `FieldType` 出精准名，外部表走
//!   Arrow 通用映射）；PKS 列补充 `column_default` / `character_maximum_length`；
//! - 系统列（`_pks_*` 前缀）与内部表（`_` 前缀）不暴露——与 SELECT * 口径一致；
//! - routines/parameters 为空表（UDF 自省低频，pgwire 路径有独立 pg_catalog 快照）。
//!
//! 视图按查询现算（与原生 on-demand 同口径），行数 = catalog 规模，查询结束即弃。

use crate::entity::{
    CheckConstraint, EntityDef, ForeignKeyConstraint, IndexKeyPart, ReferentialAction,
};
use datafusion::arrow::array::{StringBuilder, UInt64Builder};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{
    CatalogProviderList, MemTable, SchemaProvider, TableProvider,
};
use datafusion::common::DataFusionError;
use datafusion::execution::session_state::SessionState;
use datafusion::prelude::SessionContext;
use datafusion::logical_expr::TableType;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use crate::entity::field::FieldDef;

/// information_schema 自身暴露的虚拟表全集（原生 7 + 约束 4）。
const INFO_TABLES: &[&str] = &[
    "tables",
    "views",
    "columns",
    "df_settings",
    "schemata",
    "routines",
    "parameters",
    "table_constraints",
    "key_column_usage",
    "referential_constraints",
    "check_constraints",
    // ⑤ 收编（2026-10-08）：MySQL 8 直方图统计视图；PKS 暂未采集列统计，空表占位
    // （语句级语料只求不报错，返回 0 行与 MySQL 空库行为一致）。
    "column_statistics",
    "column_stat",
];

/// PKS 的 information_schema SchemaProvider。
///
/// 持 `Weak` catalog_list（provider 本身被 catalog_list 持有，强引用成环泄漏）；
/// 查询期 SessionState 持强引用，upgrade 必成功。
#[derive(Debug)]
pub(crate) struct PksInformationSchemaProvider {
    catalog_list: Weak<dyn CatalogProviderList>,
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 默认 catalog / schema 名（config 装配时快照；约束视图的定位基准）。
    default_catalog: String,
    default_schema: String,
    /// df_settings 行（构造时物化：table() 无 TaskContext，拿不到运行期 config；
    /// router 会话 config 在构造后不变，快照即精确）。
    df_settings_rows: Vec<RecordBatch>,
}

impl PksInformationSchemaProvider {
    pub(crate) fn new(
        catalog_list: Weak<dyn CatalogProviderList>,
        entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
        default_catalog: String,
        default_schema: String,
        df_settings_rows: Vec<RecordBatch>,
    ) -> Self {
        Self {
            catalog_list,
            entity_graph,
            default_catalog,
            default_schema,
            df_settings_rows,
        }
    }

    /// 装配点：把本 provider 注册进默认 catalog 的 `information_schema` schema。
    ///
    /// 由 `PksSessionContext::with_session` 调用（config 已定、表未注册——注册时
    /// catalog_list 已就绪，表后续注册对视图查询透明可见，与原生 on-demand 一致）。
    pub(crate) fn install(ctx: &SessionContext, entity_graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        let state = ctx.state();
        let catalog_list = state.catalog_list().clone();
        let default_catalog = state.config().options().catalog.default_catalog.clone();
        let default_schema = state.config().options().catalog.default_schema.clone();
        let df_settings_rows = build_df_settings_rows(&state);

        let provider = Arc::new(Self::new(
            Arc::downgrade(&catalog_list),
            entity_graph,
            default_catalog.clone(),
            default_schema,
            df_settings_rows,
        ));
        match catalog_list.catalog(&default_catalog) {
            Some(catalog) => {
                if let Err(e) = catalog.register_schema("information_schema", provider) {
                    tracing::warn!(error = %e, "information_schema provider registration failed");
                }
            }
            None => tracing::warn!(
                catalog = %default_catalog,
                "default catalog not found, information_schema unavailable"
            ),
        }
    }

    fn catalog_list(&self) -> datafusion::common::Result<Arc<dyn CatalogProviderList>> {
        self.catalog_list.upgrade().ok_or_else(|| {
            DataFusionError::Internal("information_schema: catalog list has been dropped".into())
        })
    }

    /// 把批次包装成 MemTable（支持谓词下推，`WHERE table_name='t'` 走过滤）。
    fn mem(schema: SchemaRef, batches: Vec<RecordBatch>) -> Result<Arc<dyn TableProvider>, DataFusionError> {
        let table = MemTable::try_new(schema, vec![batches])?;
        Ok(Arc::new(table) as Arc<dyn TableProvider>)
    }

    // ────────────────── 原生面复刻 ──────────────────

    /// information_schema.tables（1:1 原生：枚举 catalog_list 全部表 + 自身 11 张 View）。
    /// 视图"自动可更新"判定（views.is_updatable 与 tables.is_insertable_into
    /// 共用口径，BATCH-93）：定义分析器在 view_updatable.rs（PG 语义镜像）。
    fn view_auto_updatable(&self, t: &Arc<dyn datafusion::catalog::TableProvider>) -> bool {
        let def_sql = t.get_table_definition().unwrap_or_default();
        if def_sql.is_empty() {
            return false;
        }
        let entity_graph = &self.entity_graph;
        let base_updatable = |base: &str| entity_graph.contains_key(base);
        super::view_updatable::analyze_view_updatability(&def_sql, &base_updatable)
            .auto_updatable
    }

    async fn build_tables(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("table_catalog", DataType::Utf8, false),
            Field::new("table_schema", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("table_type", DataType::Utf8, false),
            // 批 B（updatable_views.slt）：PG 标准列——基表/临时表 YES；
            // 视图按定义分析（自动可更新视图 YES）；information_schema 自表 NO。
            Field::new("is_insertable_into", DataType::Utf8, false),
        ]));
        let mut catalogs = StringBuilder::new();
        let mut schemas = StringBuilder::new();
        let mut tables = StringBuilder::new();
        let mut types = StringBuilder::new();
        let mut insertables = StringBuilder::new();

        let list = self.catalog_list()?;
        for catalog_name in list.catalog_names() {
            let Some(catalog) = list.catalog(&catalog_name) else { continue };
            for schema_name in catalog.schema_names() {
                if schema_name == "information_schema" {
                    continue;
                }
                let Some(s) = catalog.schema(&schema_name) else { continue };
                for table_name in s.table_names() {
                    let (table_type, insertable) = match s.table(&table_name).await? {
                        Some(t) => match t.table_type() {
                            TableType::Base => ("BASE TABLE", "YES"),
                            TableType::Temporary => ("LOCAL TEMPORARY", "YES"),
                            TableType::View => {
                                if self.view_auto_updatable(&t) {
                                    ("VIEW", "YES")
                                } else {
                                    ("VIEW", "NO")
                                }
                            }
                        },
                        None => continue,
                    };
                    catalogs.append_value(&catalog_name);
                    schemas.append_value(&schema_name);
                    tables.append_value(&table_name);
                    types.append_value(table_type);
                    insertables.append_value(insertable);
                }
            }
            // 自身 11 张（原生行为：information_schema 自表列为 View 型）
            for t in INFO_TABLES {
                catalogs.append_value(&catalog_name);
                schemas.append_value("information_schema");
                tables.append_value(*t);
                types.append_value("VIEW");
                insertables.append_value("NO");
            }
        }

        Ok(vec![RecordBatch::try_new(
            schema,
            vec![
                Arc::new(catalogs.finish()),
                Arc::new(schemas.finish()),
                Arc::new(tables.finish()),
                Arc::new(types.finish()),
                Arc::new(insertables.finish()),
            ],
        )?])
    }

    /// information_schema.views（原生 4 列 + 批 B 可更新性 3 列：
    /// is_updatable/is_insertable_into/is_trigger_updatable——updatable_views.slt 矿，
    /// 判定器见 view_updatable.rs）。
    async fn build_views(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("table_catalog", DataType::Utf8, false),
            Field::new("table_schema", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("definition", DataType::Utf8, true),
            Field::new("is_updatable", DataType::Utf8, false),
            Field::new("is_insertable_into", DataType::Utf8, false),
            Field::new("is_trigger_updatable", DataType::Utf8, false),
        ]));
        let mut catalogs = StringBuilder::new();
        let mut schemas = StringBuilder::new();
        let mut tables = StringBuilder::new();
        let mut definitions = StringBuilder::new();
        let mut updatables = StringBuilder::new();
        let mut insertables = StringBuilder::new();
        let mut trigger_upds = StringBuilder::new();

        let list = self.catalog_list()?;
        for catalog_name in list.catalog_names() {
            let Some(catalog) = list.catalog(&catalog_name) else { continue };
            for schema_name in catalog.schema_names() {
                if schema_name == "information_schema" {
                    continue;
                }
                let Some(s) = catalog.schema(&schema_name) else { continue };
                for table_name in s.table_names() {
                    let Some(t) = s.table(&table_name).await? else { continue };
                    if t.table_type() != TableType::View {
                        continue;
                    }
                    catalogs.append_value(&catalog_name);
                    schemas.append_value(&schema_name);
                    tables.append_value(&table_name);
                    let definition = t.get_table_definition();
                    definitions.append_option(definition.as_deref());
                    // 可更新性：与 tables.is_insertable_into 同口径
                    let updatable = self.view_auto_updatable(&t);
                    updatables.append_value(if updatable { "YES" } else { "NO" });
                    insertables.append_value(if updatable { "YES" } else { "NO" });
                    trigger_upds.append_value("NO");
                }
            }
        }

        Ok(vec![RecordBatch::try_new(
            schema,
            vec![
                Arc::new(catalogs.finish()),
                Arc::new(schemas.finish()),
                Arc::new(tables.finish()),
                Arc::new(definitions.finish()),
                Arc::new(updatables.finish()),
                Arc::new(insertables.finish()),
                Arc::new(trigger_upds.finish()),
            ],
        )?])
    }

    /// information_schema.columns（原生列集 + PKS 类型名/默认值增强）。
    async fn build_columns(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("table_catalog", DataType::Utf8, false),
            Field::new("table_schema", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("column_name", DataType::Utf8, false),
            Field::new("ordinal_position", DataType::UInt64, false),
            Field::new("column_default", DataType::Utf8, true),
            Field::new("is_nullable", DataType::Utf8, false),
            Field::new("data_type", DataType::Utf8, false),
            Field::new("character_maximum_length", DataType::UInt64, true),
            Field::new("character_octet_length", DataType::UInt64, true),
            Field::new("numeric_precision", DataType::UInt64, true),
            Field::new("numeric_precision_radix", DataType::UInt64, true),
            Field::new("numeric_scale", DataType::UInt64, true),
            Field::new("datetime_precision", DataType::UInt64, true),
            Field::new("interval_type", DataType::Utf8, true),
            // 批 B：列级可更新性（updatable_views.slt 列矿）——实表恒 YES；
            // 视图按定义分析（裸基表列 YES，表达式/系统列 NO）。
            Field::new("is_updatable", DataType::Utf8, false),
            // identity 列族（BATCH-101，identity.slt 实锚）：auto_increment 列
            // is_identity=YES + identity_generation='BY DEFAULT'。
            Field::new("is_identity", DataType::Utf8, false),
            Field::new("identity_generation", DataType::Utf8, true),
        ]));
        let mut b = ColumnsBuilder::new(schema);

        let list = self.catalog_list()?;
        for catalog_name in list.catalog_names() {
            let Some(catalog) = list.catalog(&catalog_name) else { continue };
            for schema_name in catalog.schema_names() {
                if schema_name == "information_schema" {
                    continue;
                }
                let Some(s) = catalog.schema(&schema_name) else { continue };
                for table_name in s.table_names() {
                    let Some(t) = s.table(&table_name).await? else { continue };
                    // PKS 表：从 EntityDef 出精准类型元数据（按列名匹配；
                    // clone FieldDef 脱离 guard 借用——元数据量小，代价可忽略）
                    let pks_fields: Option<HashMap<String, FieldDef>> = self
                        .entity_graph
                        .get(&table_name)
                        .map(|e| e.fields.iter().map(|f| (f.name.clone(), f.clone())).collect());
                    // 批 B：视图列的可更新性——按投影序分析（裸基表列 YES，
                    // 表达式/系统列 NO）。视图列数与 schema 列数以 schema 为准
                    // 对齐（Wildcard 投影的分析器单 flag 展开到实际列数）。
                    let mut view_flags: Option<Vec<bool>> = None;
                    if t.table_type() == TableType::View {
                        let def_sql = t.get_table_definition().unwrap_or_default();
                        let entity_graph = &self.entity_graph;
                        let base_updatable = |base: &str| entity_graph.contains_key(base);
                        let r = super::view_updatable::analyze_view_updatability(
                            &def_sql,
                            &base_updatable,
                        );
                        let n_cols = t.schema().fields().len();
                        let mut flags = r.column_flags;
                        if r.auto_updatable && flags.len() == 1 && n_cols > 1 {
                            // Wildcard 投影：单 flag 展开为基表列数（全 YES）
                            let f0 = flags[0];
                            flags = vec![f0; n_cols];
                        }
                        flags.resize(n_cols, false);
                        view_flags = Some(flags);
                    }
                    for (pos, field) in t.schema().fields().iter().enumerate() {
                        // 系统列不暴露（归属列 _pks_owner 等——hidden 列已被
                        // Arrow schema 过滤，此为第二道防线）
                        if field.name().starts_with("_pks_") {
                            continue;
                        }
                        // 实表恒 YES；视图按投影序 flag（越界防御 NO）
                        let is_updatable = match &view_flags {
                            None => true,
                            Some(flags) => flags.get(pos).copied().unwrap_or(false),
                        };
                        b.add_column(
                            &catalog_name,
                            &schema_name,
                            &table_name,
                            pos,
                            field,
                            pks_fields.as_ref().and_then(|m| m.get(field.name())),
                            is_updatable,
                        );
                    }
                }
            }
        }
        b.finish()
    }

    /// information_schema.schemata（1:1 原生）。
    fn build_schemata(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("catalog_name", DataType::Utf8, false),
            Field::new("schema_name", DataType::Utf8, false),
            Field::new("schema_owner", DataType::Utf8, true),
            Field::new("default_character_set_catalog", DataType::Utf8, true),
            Field::new("default_character_set_schema", DataType::Utf8, true),
            Field::new("default_character_set_name", DataType::Utf8, true),
            Field::new("sql_path", DataType::Utf8, true),
        ]));
        let mut catalog = StringBuilder::new();
        let mut sname = StringBuilder::new();
        let mut owner = StringBuilder::new();
        let mut cs_catalog = StringBuilder::new();
        let mut cs_schema = StringBuilder::new();
        let mut cs_name = StringBuilder::new();
        let mut sql_path = StringBuilder::new();

        let list = self.catalog_list()?;
        for catalog_name in list.catalog_names() {
            let Some(c) = list.catalog(&catalog_name) else { continue };
            for schema_name in c.schema_names() {
                if schema_name == "information_schema" {
                    continue;
                }
                let owner_name = c.schema(&schema_name).and_then(|s| s.owner_name().map(str::to_string));
                catalog.append_value(&catalog_name);
                sname.append_value(&schema_name);
                owner.append_option(owner_name);
                cs_catalog.append_null();
                cs_schema.append_null();
                cs_name.append_null();
                sql_path.append_null();
            }
        }

        Ok(vec![RecordBatch::try_new(
            schema,
            vec![
                Arc::new(catalog.finish()),
                Arc::new(sname.finish()),
                Arc::new(owner.finish()),
                Arc::new(cs_catalog.finish()),
                Arc::new(cs_schema.finish()),
                Arc::new(cs_name.finish()),
                Arc::new(sql_path.finish()),
            ],
        )?])
    }

    // ────────────────── 约束视图（G-06 新增面）──────────────────

    /// information_schema.table_constraints：PK/UNIQUE/CHECK/FK 全量。
    fn build_table_constraints(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("constraint_catalog", DataType::Utf8, false),
            Field::new("constraint_schema", DataType::Utf8, false),
            Field::new("constraint_name", DataType::Utf8, false),
            Field::new("table_catalog", DataType::Utf8, false),
            Field::new("table_schema", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("constraint_type", DataType::Utf8, false),
            Field::new("enforced", DataType::Utf8, false),
            Field::new("initially_deferred", DataType::Utf8, false),
        ]));
        let mut b = TableConstraintsBuilder::new(schema);
        // 先 collect 再填充（iter_constraints 借 self，add_row 需 &mut self）
        let rows = self.iter_constraints();
        for (cat, sch, name, tbl, ctype) in rows {
            b.add_row(
                &self.default_catalog, &self.default_schema, &name,
                &cat, &sch, &tbl, &ctype,
            );
        }
        b.finish()
    }

    /// information_schema.key_column_usage：约束的列构成（PK/UNIQUE/FK 列，1-based 序号）。
    fn build_key_column_usage(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("constraint_catalog", DataType::Utf8, false),
            Field::new("constraint_schema", DataType::Utf8, false),
            Field::new("constraint_name", DataType::Utf8, false),
            Field::new("table_catalog", DataType::Utf8, false),
            Field::new("table_schema", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("column_name", DataType::Utf8, false),
            Field::new("ordinal_position", DataType::UInt64, false),
            Field::new("position_in_unique_constraint", DataType::UInt64, true),
        ]));
        let mut b = KeyColumnUsageBuilder::new(schema);

        for entry in self.entity_graph.iter() {
            let def = entry.value();
            let table = def.table_name.as_str();
            if table.starts_with('_') {
                continue;
            }
            // PK（MySQL 口径约束名 "PRIMARY"）
            if let Some(pk) = def.primary_key() {
                b.add_row(&self.default_catalog, &self.default_schema, "PRIMARY",
                    table, &pk.name, 1, None);
            }
            // UNIQUE 索引（表达式键跳过——非列约束）
            for idx in def.indexes.values().filter(|i| i.unique) {
                for (i, key) in idx.keys.iter().enumerate() {
                    if let IndexKeyPart::Column(c) = key {
                        b.add_row(&self.default_catalog, &self.default_schema, &idx.name,
                            table, c, (i + 1) as u64, None);
                    }
                }
            }
            // FK（子表侧列；position_in_unique_constraint = 父列序）
            for fk in def.foreign_keys.values() {
                for (i, c) in fk.columns.iter().enumerate() {
                    b.add_row(&self.default_catalog, &self.default_schema, &fk.name,
                        table, c, (i + 1) as u64, Some((i + 1) as u64));
                }
            }
        }
        b.finish()
    }

    /// information_schema.referential_constraints：FK 的父侧约束关联与参照动作。
    fn build_referential_constraints(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("constraint_catalog", DataType::Utf8, false),
            Field::new("constraint_schema", DataType::Utf8, false),
            Field::new("constraint_name", DataType::Utf8, false),
            Field::new("unique_constraint_catalog", DataType::Utf8, true),
            Field::new("unique_constraint_schema", DataType::Utf8, true),
            Field::new("unique_constraint_name", DataType::Utf8, true),
            Field::new("match_option", DataType::Utf8, false),
            Field::new("update_rule", DataType::Utf8, false),
            Field::new("delete_rule", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("referenced_table_name", DataType::Utf8, false),
        ]));
        let mut b = ReferentialBuilder::new(schema);

        for entry in self.entity_graph.iter() {
            let def = entry.value();
            let table = def.table_name.as_str();
            if table.starts_with('_') {
                continue;
            }
            for fk in def.foreign_keys.values() {
                let unique_name = self.find_parent_unique(&fk.ref_table, &fk.ref_columns);
                b.add_row(
                    &self.default_catalog, &self.default_schema, &fk.name,
                    unique_name.as_deref(),
                    referential_action(fk.on_update),
                    referential_action(fk.on_delete),
                    table, &fk.ref_table,
                );
            }
        }
        b.finish()
    }

    /// information_schema.check_constraints：CHECK 表达式文本。
    fn build_check_constraints(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("constraint_catalog", DataType::Utf8, false),
            Field::new("constraint_schema", DataType::Utf8, false),
            Field::new("constraint_name", DataType::Utf8, false),
            Field::new("check_clause", DataType::Utf8, false),
        ]));
        let mut names = StringBuilder::new();
        let mut clauses = StringBuilder::new();

        let mut collected: Vec<(String, String)> = Vec::new();
        for entry in self.entity_graph.iter() {
            let def = entry.value();
            if def.table_name.starts_with('_') {
                continue;
            }
            for chk in def.checks.values() {
                collected.push((chk.name.clone(), chk.expr.clone()));
            }
        }
        for (name, expr) in &collected {
            names.append_value(name);
            clauses.append_value(expr);
        }

        let (cat_col, sch_col) =
            repeat_strings(&self.default_catalog, &self.default_schema, collected.len());
        Ok(vec![RecordBatch::try_new(
            schema,
            vec![
                Arc::new(cat_col),
                Arc::new(sch_col),
                Arc::new(names.finish()),
                Arc::new(clauses.finish()),
            ],
        )?])
    }

    /// information_schema.column_statistics / column_stat（⑤ 收编，2026-10-08）：
    /// MySQL 8 直方图统计视图；PKS 暂未采集列统计，返回 0 行空表（schema 对齐
    /// MySQL 8 四列）。语句级语料只求不报错，空库返回 0 行与 MySQL 行为一致。
    fn build_column_statistics(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("schema_name", DataType::Utf8, false),
            Field::new("table_name", DataType::Utf8, false),
            Field::new("column_name", DataType::Utf8, false),
            Field::new("histogram", DataType::Utf8, true),
        ]));
        Ok(vec![empty_batch(&schema)?])
    }

    /// 约束三元组迭代器：(catalog, schema, 约束名, 表名, 类型)。
    fn iter_constraints(&self) -> Vec<(String, String, String, String, &'static str)> {
        let mut out = Vec::new();
        for entry in self.entity_graph.iter() {
            let def = entry.value();
            let table = def.table_name.as_str();
            if table.starts_with('_') {
                continue;
            }
            if def.primary_key().is_some() {
                out.push((
                    self.default_catalog.clone(),
                    self.default_schema.clone(),
                    "PRIMARY".to_string(),
                    table.to_string(),
                    "PRIMARY KEY",
                ));
            }
            for idx in def.indexes.values().filter(|i| i.unique) {
                out.push((
                    self.default_catalog.clone(),
                    self.default_schema.clone(),
                    idx.name.clone(),
                    table.to_string(),
                    "UNIQUE",
                ));
            }
            for chk in def.checks.values() {
                out.push((
                    self.default_catalog.clone(),
                    self.default_schema.clone(),
                    chk.name.clone(),
                    table.to_string(),
                    "CHECK",
                ));
            }
            for fk in def.foreign_keys.values() {
                out.push((
                    self.default_catalog.clone(),
                    self.default_schema.clone(),
                    fk.name.clone(),
                    table.to_string(),
                    "FOREIGN KEY",
                ));
            }
        }
        out
    }

    /// 父表侧被引用约束查找（referential_constraints.unique_constraint_name）。
    ///
    /// 单列 FK 优先匹配 PK（"PRIMARY"），再扫 UNIQUE 索引；多列匹配 UNIQUE 键序。
    fn find_parent_unique(&self, parent: &str, cols: &[String]) -> Option<String> {
        let e = self.entity_graph.get(parent)?;
        if let Some(pk) = e.primary_key() {
            if cols.len() == 1 && pk.name.eq_ignore_ascii_case(&cols[0]) {
                return Some("PRIMARY".to_string());
            }
        }
        for idx in e.indexes.values().filter(|i| i.unique) {
            let idx_cols = idx.plain_key_columns();
            if idx_cols.len() == cols.len()
                && idx_cols.iter().zip(cols.iter()).all(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                return Some(idx.name.clone());
            }
        }
        None
    }

    /// routines/parameters：空表（schema 与原生对齐，行集为空——UDF 自省由
    /// pgwire pg_catalog 快照承担，见文件头注释边界说明）。
    fn build_routines(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("specific_catalog", DataType::Utf8, false),
            Field::new("specific_schema", DataType::Utf8, false),
            Field::new("specific_name", DataType::Utf8, false),
            Field::new("routine_catalog", DataType::Utf8, false),
            Field::new("routine_schema", DataType::Utf8, false),
            Field::new("routine_name", DataType::Utf8, false),
            Field::new("routine_type", DataType::Utf8, false),
            Field::new("is_deterministic", DataType::Boolean, true),
            Field::new("data_type", DataType::Utf8, true),
            Field::new("function_type", DataType::Utf8, true),
            Field::new("description", DataType::Utf8, true),
            Field::new("syntax_example", DataType::Utf8, true),
        ]));
        Ok(vec![empty_batch(&schema)?])
    }

    fn build_parameters(&self) -> datafusion::common::Result<Vec<RecordBatch>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("specific_catalog", DataType::Utf8, false),
            Field::new("specific_schema", DataType::Utf8, false),
            Field::new("specific_name", DataType::Utf8, false),
            Field::new("ordinal_position", DataType::UInt64, false),
            Field::new("parameter_mode", DataType::Utf8, false),
            Field::new("parameter_name", DataType::Utf8, true),
            Field::new("data_type", DataType::Utf8, false),
            Field::new("parameter_default", DataType::Utf8, true),
            Field::new("is_variadic", DataType::Boolean, false),
            Field::new("rid", DataType::UInt8, false),
        ]));
        Ok(vec![empty_batch(&schema)?])
    }
}

#[async_trait::async_trait]
impl SchemaProvider for PksInformationSchemaProvider {
    fn table_names(&self) -> Vec<String> {
        INFO_TABLES.iter().map(|t| (*t).to_string()).collect()
    }

    async fn table(
        &self,
        name: &str,
    ) -> datafusion::common::Result<Option<Arc<dyn TableProvider>>> {
        let batches = match name.to_ascii_lowercase().as_str() {
            "tables" => self.build_tables().await?,
            "views" => self.build_views().await?,
            "columns" => self.build_columns().await?,
            "schemata" => self.build_schemata()?,
            "df_settings" => self.df_settings_rows.clone(),
            "routines" => self.build_routines()?,
            "parameters" => self.build_parameters()?,
            "table_constraints" => self.build_table_constraints()?,
            "key_column_usage" => self.build_key_column_usage()?,
            "referential_constraints" => self.build_referential_constraints()?,
            "check_constraints" => self.build_check_constraints()?,
            "column_statistics" => self.build_column_statistics()?,
            "column_stat" => self.build_column_statistics()?,
            _ => return Ok(None),
        };
        // 各构建函数自带 schema；从首批取（构建函数保证非空批列表）
        let schema = batches[0].schema();
        Ok(Some(Self::mem(schema, batches)?))
    }

    fn table_exist(&self, name: &str) -> bool {
        INFO_TABLES.contains(&name.to_ascii_lowercase().as_str())
    }

    /// 静态应答（`SELECT * FROM information_schema.tables` 热路径优化——
    /// 默认实现会完整构建 MemTable 只为拿 TableType）。
    async fn table_type(&self, name: &str) -> datafusion::common::Result<Option<TableType>> {
        Ok(if self.table_exist(name) {
            Some(TableType::View)
        } else {
            None
        })
    }
}

// ────────────────── 类型映射（标准 SQL 记法）──────────────────

/// PKS `FieldDef` → (data_type, char_max, num_prec, radix, scale, dt_prec, interval_type)。
///
/// 口径对齐 PG information_schema：整数族 radix=2（位精度），numeric radix=10；
/// Timestamp/Time 微秒精度 → datetime_precision=6。
#[allow(clippy::type_complexity)]
fn pks_type_info(f: &FieldDef) -> (String, Option<u64>, Option<u64>, Option<u64>, Option<u64>, Option<u64>, Option<String>) {
    use crate::entity::field::FieldType as Ft;
    let s = |v: u64| Some(v);
    match &f.field_type {
        Ft::I64 | Ft::Serial => ("bigint".into(), None, s(64), s(2), None, None, None),
        Ft::F64 => ("double precision".into(), None, s(53), s(2), None, None, None),
        Ft::String => ("character varying".into(), f.max_length.map(|m| m as u64), None, None, None, None, None),
        Ft::Bool => ("boolean".into(), None, None, None, None, None, None),
        Ft::Bytes => ("bytea".into(), None, None, None, None, None, None),
        Ft::Json => ("json".into(), None, None, None, None, None, None),
        Ft::Date => ("date".into(), None, None, None, None, s(0), None),
        Ft::Time => ("time without time zone".into(), None, None, None, None, s(6), None),
        Ft::Timestamp => ("timestamp without time zone".into(), None, None, None, None, s(6), None),
        // plan65 S1：timestamptz 原生变体（此前两者同映射，目录层把 naive
        // 列也谎报成 with time zone）
        Ft::TimestampTz => ("timestamp with time zone".into(), None, None, None, None, s(6), None),
        Ft::Decimal { precision, scale } => (
            "numeric".into(), None, Some(*precision as u64), s(10), Some(*scale as u64), None, None,
        ),
        // Enum 存储即字符串（arrow Utf8）——按存储语义报 varchar，不谎报 USER-DEFINED
        Ft::Enum { .. } => ("character varying".into(), None, None, None, None, None, None),
        Ft::Array { .. } => ("text[]".into(), None, None, None, None, None, None),
        Ft::Struct { .. } => ("struct".into(), None, None, None, None, None, None),
        Ft::Uuid => ("uuid".into(), None, None, None, None, None, None),
        Ft::Vector { .. } => ("vector".into(), None, None, None, None, None, None),
        Ft::Interval { leading_field, .. } => (
            "interval".into(), None, None, None, None, None, leading_field.clone(),
        ),
    }
}

/// Arrow `DataType` → (data_type, num_prec, radix, scale, dt_prec)（非 PKS 表通用口径）。
#[allow(clippy::type_complexity)]
fn arrow_type_info(dt: &DataType) -> (String, Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
    let s = |v: u64| Some(v);
    match dt {
        DataType::Int8 | DataType::UInt8 | DataType::Int16 | DataType::UInt16 => {
            ("smallint".into(), s(16), s(2), None, None)
        }
        DataType::Int32 | DataType::UInt32 => ("integer".into(), s(32), s(2), None, None),
        DataType::Int64 | DataType::UInt64 => ("bigint".into(), s(64), s(2), None, None),
        DataType::Float16 | DataType::Float32 => ("real".into(), s(24), s(2), None, None),
        DataType::Float64 => ("double precision".into(), s(53), s(2), None, None),
        DataType::Decimal128(p, sc) => ("numeric".into(), Some(*p as u64), s(10), Some(*sc as u64), None),
        DataType::Decimal256(_, _) => ("numeric".into(), None, s(10), None, None),
        DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8 => ("character varying".into(), None, None, None, None),
        DataType::Boolean => ("boolean".into(), None, None, None, None),
        DataType::Binary | DataType::LargeBinary | DataType::FixedSizeBinary(_) => {
            ("bytea".into(), None, None, None, None)
        }
        DataType::Date32 | DataType::Date64 => ("date".into(), None, None, None, s(0)),
        DataType::Time32(_) | DataType::Time64(_) => ("time without time zone".into(), None, None, None, s(6)),
        DataType::Timestamp(_, None) => ("timestamp without time zone".into(), None, None, None, s(6)),
        DataType::Timestamp(_, Some(_)) => ("timestamp with time zone".into(), None, None, None, s(6)),
        DataType::Interval(_) | DataType::Duration(_) => ("interval".into(), None, None, None, None),
        DataType::List(f) if matches!(f.data_type(), DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View) => {
            ("text[]".into(), None, None, None, None)
        }
        DataType::List(_) | DataType::LargeList(_) | DataType::FixedSizeList(_, _) => {
            ("array".into(), None, None, None, None)
        }
        other => (format!("{other:?}").to_ascii_lowercase(), None, None, None, None),
    }
}

/// `FieldDef.default`（serde_json）→ information_schema.column_default 文本。
fn default_to_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(format!("'{}'", s.replace('\'', "''"))),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

fn referential_action(a: ReferentialAction) -> &'static str {
    match a {
        ReferentialAction::NoAction => "NO ACTION",
        ReferentialAction::Restrict => "RESTRICT",
        ReferentialAction::Cascade => "CASCADE",
        ReferentialAction::SetNull => "SET NULL",
        ReferentialAction::SetDefault => "SET DEFAULT",
    }
}

// ────────────────── builder 小工具 ──────────────────

/// 生成 n 行定值列（catalog/schema 两列同长）。
fn repeat_strings(a: &str, b: &str, n: usize) -> (datafusion::arrow::array::StringArray, datafusion::arrow::array::StringArray) {
    let av: Vec<_> = std::iter::repeat(a.to_string()).take(n).collect();
    let bv: Vec<_> = std::iter::repeat(b.to_string()).take(n).collect();
    (av.into(), bv.into())
}

/// 空 batch（0 行，schema 完整）。
fn empty_batch(schema: &SchemaRef) -> datafusion::common::Result<RecordBatch> {
    let cols = schema
        .fields()
        .iter()
        .map(|f| datafusion::arrow::array::new_empty_array(f.data_type()))
        .collect();
    Ok(RecordBatch::try_new(Arc::clone(schema), cols)?)
}

/// columns 视图构建器（原生 15 列 + PKS 增强）。
struct ColumnsBuilder {
    schema: SchemaRef,
    catalogs: StringBuilder,
    schemas: StringBuilder,
    tables: StringBuilder,
    columns: StringBuilder,
    positions: UInt64Builder,
    defaults: StringBuilder,
    nullables: StringBuilder,
    types: StringBuilder,
    char_max: UInt64Builder,
    char_octet: UInt64Builder,
    num_prec: UInt64Builder,
    num_radix: UInt64Builder,
    num_scale: UInt64Builder,
    dt_prec: UInt64Builder,
    interval_types: StringBuilder,
    updatables: StringBuilder,
    // identity 列族（BATCH-101）：PG 列 is_identity YES/NO（auto_increment ≈
    // GENERATED BY DEFAULT AS IDENTITY）；identity_generation 报 BY DEFAULT。
    identities: StringBuilder,
    identity_generations: StringBuilder,
}

impl ColumnsBuilder {
    fn new(schema: SchemaRef) -> Self {
        Self {
            schema,
            catalogs: StringBuilder::new(),
            schemas: StringBuilder::new(),
            tables: StringBuilder::new(),
            columns: StringBuilder::new(),
            positions: UInt64Builder::new(),
            defaults: StringBuilder::new(),
            nullables: StringBuilder::new(),
            types: StringBuilder::new(),
            char_max: UInt64Builder::new(),
            char_octet: UInt64Builder::new(),
            num_prec: UInt64Builder::new(),
            num_radix: UInt64Builder::new(),
            num_scale: UInt64Builder::new(),
            dt_prec: UInt64Builder::new(),
            interval_types: StringBuilder::new(),
            updatables: StringBuilder::new(),
            identities: StringBuilder::new(),
            identity_generations: StringBuilder::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_column(
        &mut self,
        catalog: &str,
        schema: &str,
        table: &str,
        pos: usize,
        field: &datafusion::arrow::datatypes::FieldRef,
        pks: Option<&FieldDef>,
        is_updatable: bool,
    ) {
        self.catalogs.append_value(catalog);
        self.schemas.append_value(schema);
        self.tables.append_value(table);
        self.columns.append_value(field.name());
        self.positions.append_value((pos + 1) as u64); // 标准 1-based

        // column_default：PKS 列从 FieldDef.default；外部表 NULL（DF 无默认值概念）
        match pks.and_then(|f| f.default.as_ref()).and_then(default_to_text) {
            Some(d) => self.defaults.append_value(d),
            None => self.defaults.append_null(),
        }

        // is_nullable：PK 列强制 NO（PKS nullable 语义：true=可空）
        let is_pk = pks.map(|f| f.primary_key).unwrap_or(false);
        let nullable = if is_pk { false } else { field.is_nullable() };
        self.nullables.append_value(if nullable { "YES" } else { "NO" });

        // data_type + 精度元数据：PKS 精准名 / Arrow 通用名
        let (type_name, char_max, num_prec, num_radix, num_scale, dt_prec, interval_type) =
            match pks {
                Some(f) => {
                    let (t, cm, np, nr, ns, dp, it) = pks_type_info(f);
                    (t, cm, np, nr, ns, dp, it)
                }
                None => {
                    let (t, np, nr, ns, dp) = arrow_type_info(field.data_type());
                    (t, None, np, nr, ns, dp, None)
                }
            };
        self.types.append_value(type_name);
        self.char_max.append_option(char_max);
        // character_octet_length：字符/二进制列的容量上限（对齐原生口径）
        let octet = match field.data_type() {
            DataType::Utf8 | DataType::Binary | DataType::Utf8View => Some(i32::MAX as u64),
            DataType::LargeUtf8 | DataType::LargeBinary => Some(i64::MAX as u64),
            _ => None,
        };
        self.char_octet.append_option(octet);
        self.num_prec.append_option(num_prec);
        self.num_radix.append_option(num_radix);
        self.num_scale.append_option(num_scale);
        self.dt_prec.append_option(dt_prec);
        match interval_type {
            Some(it) => self.interval_types.append_value(it),
            None => self.interval_types.append_null(),
        }
        self.updatables.append_value(if is_updatable { "YES" } else { "NO" });
        // identity（BATCH-101）：PKS auto_increment ≈ GENERATED BY DEFAULT AS
        // IDENTITY；非 PKS 列（外部表等）NO。
        let is_identity = pks.map(|f| f.auto_increment).unwrap_or(false);
        self.identities.append_value(if is_identity { "YES" } else { "NO" });
        if is_identity {
            self.identity_generations.append_value("BY DEFAULT");
        } else {
            self.identity_generations.append_null();
        }
    }

    fn finish(mut self) -> datafusion::common::Result<Vec<RecordBatch>> {
        Ok(vec![RecordBatch::try_new(
            self.schema,
            vec![
                Arc::new(self.catalogs.finish()),
                Arc::new(self.schemas.finish()),
                Arc::new(self.tables.finish()),
                Arc::new(self.columns.finish()),
                Arc::new(self.positions.finish()),
                Arc::new(self.defaults.finish()),
                Arc::new(self.nullables.finish()),
                Arc::new(self.types.finish()),
                Arc::new(self.char_max.finish()),
                Arc::new(self.char_octet.finish()),
                Arc::new(self.num_prec.finish()),
                Arc::new(self.num_radix.finish()),
                Arc::new(self.num_scale.finish()),
                Arc::new(self.dt_prec.finish()),
                Arc::new(self.interval_types.finish()),
                Arc::new(self.updatables.finish()),
                Arc::new(self.identities.finish()),
                Arc::new(self.identity_generations.finish()),
            ],
        )?])
    }
}

/// table_constraints 视图构建器。
struct TableConstraintsBuilder {
    schema: SchemaRef,
    catalogs: StringBuilder,
    schemas: StringBuilder,
    names: StringBuilder,
    tc_catalogs: StringBuilder,
    tc_schemas: StringBuilder,
    tables: StringBuilder,
    types: StringBuilder,
    enforced: StringBuilder,
    deferred: StringBuilder,
}

impl TableConstraintsBuilder {
    fn new(schema: SchemaRef) -> Self {
        Self {
            schema,
            catalogs: StringBuilder::new(),
            schemas: StringBuilder::new(),
            names: StringBuilder::new(),
            tc_catalogs: StringBuilder::new(),
            tc_schemas: StringBuilder::new(),
            tables: StringBuilder::new(),
            types: StringBuilder::new(),
            enforced: StringBuilder::new(),
            deferred: StringBuilder::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_row(
        &mut self,
        cc: &str, cs: &str, name: &str, tc: &str, ts: &str, table: &str, ctype: &str,
    ) {
        self.catalogs.append_value(cc);
        self.schemas.append_value(cs);
        self.names.append_value(name);
        self.tc_catalogs.append_value(tc);
        self.tc_schemas.append_value(ts);
        self.tables.append_value(table);
        self.types.append_value(ctype);
        self.enforced.append_value("YES");
        self.deferred.append_value("NO");
    }

    fn finish(mut self) -> datafusion::common::Result<Vec<RecordBatch>> {
        Ok(vec![RecordBatch::try_new(
            self.schema,
            vec![
                Arc::new(self.catalogs.finish()),
                Arc::new(self.schemas.finish()),
                Arc::new(self.names.finish()),
                Arc::new(self.tc_catalogs.finish()),
                Arc::new(self.tc_schemas.finish()),
                Arc::new(self.tables.finish()),
                Arc::new(self.types.finish()),
                Arc::new(self.enforced.finish()),
                Arc::new(self.deferred.finish()),
            ],
        )?])
    }
}

/// key_column_usage 视图构建器。
struct KeyColumnUsageBuilder {
    schema: SchemaRef,
    catalogs: StringBuilder,
    schemas: StringBuilder,
    names: StringBuilder,
    tc_catalogs: StringBuilder,
    tc_schemas: StringBuilder,
    tables: StringBuilder,
    columns: StringBuilder,
    ordinals: UInt64Builder,
    in_unique: UInt64Builder,
}

impl KeyColumnUsageBuilder {
    fn new(schema: SchemaRef) -> Self {
        Self {
            schema,
            catalogs: StringBuilder::new(),
            schemas: StringBuilder::new(),
            names: StringBuilder::new(),
            tc_catalogs: StringBuilder::new(),
            tc_schemas: StringBuilder::new(),
            tables: StringBuilder::new(),
            columns: StringBuilder::new(),
            ordinals: UInt64Builder::new(),
            in_unique: UInt64Builder::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_row(
        &mut self,
        cc: &str, cs: &str, name: &str, table: &str, column: &str,
        ordinal: u64, position_in_unique: Option<u64>,
    ) {
        self.catalogs.append_value(cc);
        self.schemas.append_value(cs);
        self.names.append_value(name);
        self.tc_catalogs.append_value(cc);
        self.tc_schemas.append_value(cs);
        self.tables.append_value(table);
        self.columns.append_value(column);
        self.ordinals.append_value(ordinal);
        match position_in_unique {
            Some(p) => self.in_unique.append_value(p),
            None => self.in_unique.append_null(),
        }
    }

    fn finish(mut self) -> datafusion::common::Result<Vec<RecordBatch>> {
        Ok(vec![RecordBatch::try_new(
            self.schema,
            vec![
                Arc::new(self.catalogs.finish()),
                Arc::new(self.schemas.finish()),
                Arc::new(self.names.finish()),
                Arc::new(self.tc_catalogs.finish()),
                Arc::new(self.tc_schemas.finish()),
                Arc::new(self.tables.finish()),
                Arc::new(self.columns.finish()),
                Arc::new(self.ordinals.finish()),
                Arc::new(self.in_unique.finish()),
            ],
        )?])
    }
}

/// referential_constraints 视图构建器。
struct ReferentialBuilder {
    schema: SchemaRef,
    catalogs: StringBuilder,
    schemas: StringBuilder,
    names: StringBuilder,
    uc_catalogs: StringBuilder,
    uc_schemas: StringBuilder,
    uc_names: StringBuilder,
    match_options: StringBuilder,
    update_rules: StringBuilder,
    delete_rules: StringBuilder,
    tables: StringBuilder,
    ref_tables: StringBuilder,
}

impl ReferentialBuilder {
    fn new(schema: SchemaRef) -> Self {
        Self {
            schema,
            catalogs: StringBuilder::new(),
            schemas: StringBuilder::new(),
            names: StringBuilder::new(),
            uc_catalogs: StringBuilder::new(),
            uc_schemas: StringBuilder::new(),
            uc_names: StringBuilder::new(),
            match_options: StringBuilder::new(),
            update_rules: StringBuilder::new(),
            delete_rules: StringBuilder::new(),
            tables: StringBuilder::new(),
            ref_tables: StringBuilder::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_row(
        &mut self,
        cc: &str, cs: &str, name: &str, unique_name: Option<&str>,
        update_rule: &str, delete_rule: &str, table: &str, ref_table: &str,
    ) {
        self.catalogs.append_value(cc);
        self.schemas.append_value(cs);
        self.names.append_value(name);
        match unique_name {
            Some(u) => {
                self.uc_catalogs.append_value(cc);
                self.uc_schemas.append_value(cs);
                self.uc_names.append_value(u);
            }
            None => {
                self.uc_catalogs.append_null();
                self.uc_schemas.append_null();
                self.uc_names.append_null();
            }
        }
        self.match_options.append_value("NONE");
        self.update_rules.append_value(update_rule);
        self.delete_rules.append_value(delete_rule);
        self.tables.append_value(table);
        self.ref_tables.append_value(ref_table);
    }

    fn finish(mut self) -> datafusion::common::Result<Vec<RecordBatch>> {
        Ok(vec![RecordBatch::try_new(
            self.schema,
            vec![
                Arc::new(self.catalogs.finish()),
                Arc::new(self.schemas.finish()),
                Arc::new(self.names.finish()),
                Arc::new(self.uc_catalogs.finish()),
                Arc::new(self.uc_schemas.finish()),
                Arc::new(self.uc_names.finish()),
                Arc::new(self.match_options.finish()),
                Arc::new(self.update_rules.finish()),
                Arc::new(self.delete_rules.finish()),
                Arc::new(self.tables.finish()),
                Arc::new(self.ref_tables.finish()),
            ],
        )?])
    }
}

/// df_settings 行物化（构造时一次，config+runtime entries）。
fn build_df_settings_rows(state: &SessionState) -> Vec<RecordBatch> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("name", DataType::Utf8, false),
        Field::new("value", DataType::Utf8, true),
        Field::new("description", DataType::Utf8, true),
    ]));
    let mut names = StringBuilder::new();
    let mut values = StringBuilder::new();
    let mut descriptions = StringBuilder::new();

    for entry in state.config().options().entries() {
        names.append_value(&entry.key);
        values.append_option(entry.value.clone());
        descriptions.append_value(entry.description);
    }
    for entry in state.runtime_env().config_entries() {
        names.append_value(&entry.key);
        values.append_option(entry.value.clone());
        descriptions.append_value(entry.description);
    }

    match RecordBatch::try_new(
        schema,
        vec![
            Arc::new(names.finish()),
            Arc::new(values.finish()),
            Arc::new(descriptions.finish()),
        ],
    ) {
        Ok(b) => vec![b],
        Err(_) => Vec::new(),
    }
}

// 引用静态检查（防 import 漂移）
const _: fn(&CheckConstraint) = |_| {};
const _: fn(&ForeignKeyConstraint) = |_| {};
