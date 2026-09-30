//! 构造与表注册基础（自 context.rs 1:1 下沉）：new / runtime / session 规则 / register_table / BIT 算术改写。

use crate::datafusion::foreign_provider::{
    ExternalSourceKind, ForeignTableMeta, ForeignTableProvider,
};
use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::SessionContext;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

use super::PksSessionContext;

impl PksSessionContext {
    /// 从 `PksDb` 构建：取只读 storage 引用 + entity 注册表。新建空 DataFusion 会话。
    ///
    /// **Phase 1-4**：自动从 `__foreign_tables` 系统表恢复外部表本地化进度。
    pub fn new(db: &PksDb) -> Self {
        // 调大递归限制：sqlite-slt 语料大量复杂子查询（plan41 刀2）
        // 默认 50 不够会报 RecursionLimitExceeded
        // information_schema 开启（BATCH-26）：DF 默认 false——tables/columns/
        // schemata/views 虚拟表全 not found（MySQL 语料 51 条根因：SELECT ...
        // FROM information_schema.tables 等）。DF 自带实现按注册 catalog 自动
        // 展开表/列清单；MySQL 专有扩展列（table_comment 等）不在 DF 表面，
        // 那部分错误会转为列缺失（语料期正确暴露能力边界）
        let config = datafusion::prelude::SessionConfig::new()
            .set_usize("datafusion.sql_parser.recursion_limit", 200)
            .with_information_schema(true);
        let ctx = SessionContext::new_with_state(
            Self::state_with_pks_rules(
                SessionStateBuilder::new_with_default_features()
                    .with_config(config),
            ),
        );
        Self::with_session(ctx, db)
    }

    /// plan36 S3：带 RuntimeEnv 构建——执行层 out-of-core 接电。
    ///
    /// 与 `new()` 的唯一区别是 DataFusion 会话用调用方传入的 `RuntimeEnv`
    /// （典型配置：`FairSpillPool` 内存池 + `DiskManager` 溢写目录 +
    /// target_partitions/batch_size）。外部算子（external sort / spillable
    /// aggregate / partitioned hash join）据此获得真溢写能力，查询内存由
    /// 池封顶，而非默认 `UnboundedMemoryPool`。
    ///
    /// 注意：扫描侧（PksScanExec 的块解压分配）不进 DataFusion 内存池的账
    /// ——那是存储层开销，报告口径须分开记录（plan36 文档已注明）。
    pub fn new_with_runtime(db: &PksDb, rt: Arc<datafusion::execution::runtime_env::RuntimeEnv>) -> Self {
        // 调大递归限制：sqlite-slt 语料大量复杂子查询（plan41 刀2）
        // information_schema 开启（BATCH-26，与 new() 同口径）
        let config = datafusion::prelude::SessionConfig::new()
            .set_usize("datafusion.sql_parser.recursion_limit", 200)
            .with_information_schema(true);
        let ctx = SessionContext::new_with_state(
            Self::state_with_pks_rules(
                SessionStateBuilder::new_with_default_features()
                    .with_config(config)
                    .with_runtime_env(rt),
            ),
        );
        Self::with_session(ctx, db)
    }

    /// plan38 S7：PKS 物理优化规则集。规则插在内建 JoinSelection **之后**、
    /// 首个 FilterPushdown **之前**（DF55 语义：join 重排必须在
    /// `FilterPushdown::new_post_optimization()` 构造 dynamic_filter 前完成，
    /// 否则 swap_inputs 断言拒绝——2026-08-30 DF55 升级实证 Q17/Q18/Q20）。
    /// 当前规则：
    /// - [`crate::datafusion::semi_join_build_side::SemiJoinBuildSideRule`]：
    ///   semi/anti join 小侧 build（DuckDB 原则；修 Q18 型 `IN (子查询)` 的
    ///   build 侧 6M/587MB 错置）。
    fn state_with_pks_rules(builder: SessionStateBuilder) -> SessionState {
        // 先构建临时 state 取默认规则表（default_rules 非 pub），插序后重建。
        let default_rules = builder.clone().build().physical_optimizers().to_vec();
        let mut rules = default_rules;
        let insert_at = rules
            .iter()
            .position(|r| {
                // 首个 FilterPushdown（post-opt 那个在其后再次出现，同 name）
                r.name() == "FilterPushdown"
            })
            .unwrap_or(rules.len());
        rules.insert(
            insert_at,
            std::sync::Arc::new(crate::datafusion::semi_join_build_side::SemiJoinBuildSideRule),
        );

        // 挂账②（Plan52 §2.4）：WITH RECURSIVE 深度上限守卫（队尾追加——
        // 包裹动作不改子树结构，与内建规则无顺序耦合）。对齐 MySQL
        // cte_max_recursion_depth=1000：恒真谓词无限递归在 1000 轮熔断报错，
        // 而非同步物化循环卡死整进程（TiDB executor_cte.slt 实证 12min 满核）。
        rules.push(std::sync::Arc::new(
            crate::datafusion::recursive_depth_guard::RecursiveDepthLimitRule::default(),
        ));

        // SLT index/delete/10 深水区根因（2026-09-09）：默认 CommonSubexprEliminate
        // 把 DML Filter 谓词的重复子表达式改写成 __common_expr_N 占位列，
        // delete_from 行级复核不可求值 → 少删。替换为 DML 子树跳过的安全版
        //（SELECT 路径 CSE 红利完整保留——DML 全扫+行级求值本就不吃 CSE）。
        let mut logical_rules = builder.clone().build().optimizers().to_vec();
        for rule in logical_rules.iter_mut() {
            if rule.name() == "common_sub_expression_eliminate" {
                *rule = std::sync::Arc::new(
                    crate::datafusion::dml_safe_cse::DmlSafeCommonSubexprEliminate,
                );
            }
        }
        // 表尾兜底：投影位 uncorrelated IN-subquery → LeftMark join（DF55 内建
        // 解关联规则只覆盖 Filter 谓词位，SLT in1.test 48 条实证漏面）。
        // 插在 SimplifyExpressions **之前**（队首区）：SimplifyExpressions 对
        // InSubquery 求值时做字面量 cast，跨类型（'hello' vs Int）直接抛
        // Cast error——本规则先短路/改写掉 InSubquery，Simplify 只见普通
        // join/CASE（in1.test label-15..18 实锤，append 到尾部时规则序无效）。
        let simp_at = logical_rules
            .iter()
            .position(|r| r.name() == "simplify_expressions")
            .unwrap_or(logical_rules.len());
        logical_rules.insert(
            simp_at,
            std::sync::Arc::new(
                crate::datafusion::projection_in_subquery::InSubqueryProjectionRule,
            ),
        );

        // BATCH-43（语料战役 B41v2 三分法定矿）：MySQL 类型兼容桥接——BIT 列
        // 算术（a+0 探针 52 条）/数值列 IS TRUE/FALSE 真值断言（15 条）/
        // LIKE 数值左操作数（4 条）。**BATCH-49 对拍修正：挂 Analyzer 段**
        // （type_coercion 之前）——首版挂 optimizer 段（simplify 之前），
        // 但 "Cannot coerce arithmetic Binary + Int64" 在 analyzer 的
        // type_coercion 就报错，optimizer 规则永远轮不到（68 条实锤）。
        // 保守边界：只改写 DF 必然报错的组合，合法表达式零动作。
        let mut analyzer_rules = builder.clone().build().analyzer().rules.clone();
        let tc_at = analyzer_rules
            .iter()
            .position(|r| r.name() == "type_coercion")
            .unwrap_or(analyzer_rules.len());
        analyzer_rules.insert(
            tc_at,
            std::sync::Arc::new(
                crate::datafusion::mysql_type_bridge::MysqlCompatTypeBridge,
            ),
        );
        let builder = builder.with_analyzer_rules(analyzer_rules);

        builder
            .with_optimizer_rules(logical_rules)
            .with_physical_optimizer_rules(rules)
            .build()
    }

    /// 共用构造 body（`new`/`new_with_runtime` 共享：自定义函数注册 + 外部表恢复）。
    fn with_session(ctx: SessionContext, db: &PksDb) -> Self {

        // 🎯 注册自定义 SQL 函数（仅在启用 sql-compat feature 时）
        #[cfg(feature = "sql-compat")]
        {
            Self::register_custom_functions(&ctx);
            // read_csv/read_csv_auto + read_arrow + read_parquet + read_json(_auto)
            // 表函数（DuckDB 语料 226 条；DF 55 内置 UDTF 只有 generate_series/range）
            // ——ListingTable + DF 原生类型推断
            for tf in crate::datafusion::read_csv_table_fn::table_functions()
                .into_iter()
                .chain(crate::datafusion::read_arrow_table_fn::table_functions())
                .chain(crate::datafusion::read_parquet_table_fn::table_functions())
                .chain(crate::datafusion::read_json_table_fn::table_functions())
            {
                ctx.register_udtf(tf.name(), Arc::clone(tf.function()));
            }
        }

        // 🎯 Phase 1-4：从 __foreign_tables 恢复外部表元数据
        let foreign_tables = Arc::new(dashmap::DashMap::new());
        match crate::datafusion::copy_engine::load_foreign_tables(db) {
            Ok(entries) => {
                for (name, meta) in entries {
                    tracing::debug!(
                        table = %name,
                        localized = meta.localized,
                        "restored external table metadata from __foreign_tables"
                    );
                    foreign_tables.insert(name, Arc::new(RwLock::new(meta)));
                }
            }
            // 首次启动时 __foreign_tables 表不存在 → 忽略
            Err(crate::error::PksError::TableNotFound(_)) => {}
            Err(e) => {
                tracing::warn!(error = %e, "failed to load __foreign_tables (ignored, using empty metadata)");
            }
        }

        Self {
            ctx,
            storage: db.storage(),
            entity_graph: db.entity_graph(),
            foreign_tables,
            foreign_providers: Arc::new(dashmap::DashMap::new()),
            views: db.views.clone(),
            views_bootstrapped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 会话启动一次性重注册持久化视图（CREATE VIEW 持久化，2026-09-29）。
    ///
    /// 遍历 `db.views`（构造时克隆进本结构），对每个视图定义调 `self.sql` 重注册进
    /// DataFusion catalog。基表由 `sql` 内部的 `register_all` 自动拉起，故视图引用的
    /// 表无需手动注册。幂等：已注册（`table_exist`）跳过；`views_bootstrapped` 守卫
    /// 确保整个会话生命周期只跑一次（首次 `route` 调用触发）。
    ///
    /// 失败容错：单个视图注册失败（如定义引用了已删除的基表）只记 warn 不中断会话——
    /// 与 `register_foreign_all` 同口径，避免一个坏视图拖垮整个 catalog。
    pub async fn ensure_views_registered(&self) {
        if self.views_bootstrapped.load(Ordering::Relaxed) {
            return;
        }
        // 先快照再迭代：释放迭代读锁，避免任何潜在的同 map 写回死锁（dashmap 不可重入）。
        let entries: Vec<(String, String)> = self
            .views
            .iter()
            .map(|r| (r.key().clone(), r.value().clone()))
            .collect();
        for (name, sql) in entries {
            if self.ctx.table_exist(&name).unwrap_or(false) {
                continue;
            }
            match self.sql(&sql).await {
                Ok(_) => tracing::debug!(view = %name, "view re-registered on session start"),
                Err(e) => tracing::warn!(
                    view = %name,
                    error = %e,
                    "view re-registration failed on session start (base table may be missing, skipped)"
                ),
            }
        }
        self.views_bootstrapped.store(true, Ordering::Relaxed);
    }

    /// 注册单张表（已存在则强制替换注册）。
    ///
    /// **强制替换语义**（ALTER ADD/DROP COLUMN 后刷新 provider 的关键）：旧的
    /// `PksTableProvider` 持有注册时的字段快照，不替换则已删列仍可见。
    /// DataFusion `SessionContext::register_table` 对已存在表**报错而非替换**
    /// （`The table ... already exists`，register_table_idempotent 测试实锤——
    /// 原注释「注册即替换」为事实性错误），故此处先 deregister 再 register：
    /// 重复调用幂等，且总是用最新 `entity` 重建 provider。
    pub fn register_table(
        &self,
        table: &str,
        entity: Arc<EntityDef>,
    ) -> datafusion::common::Result<()> {
        // 已存在先摘除（不存在时忽略——deregister 对缺失表是 no-op）
        let _ = self.ctx.deregister_table(table);
        let provider = PksTableProvider::new(Arc::clone(&self.storage), table, entity);
        self.ctx.register_table(
            table.to_string(),
            Arc::new(provider) as Arc<dyn TableProvider>,
        )?;
        Ok(())
    }

    /// 注册 `entity_graph` 中全部表（已注册的跳过）。幂等，可反复调用。
    ///
    /// Phase 4 优化：先查 `table_exist` 再 clone，避免热路径（每次 `sql()` 都调用）上
    /// 对已注册表的冗余 clone。
    /// BATCH-49：BIT 算术文本桥（实例侧薄封装——Bytes 列集来自
    /// entity_graph catalog，纯文本变换委托 mysql_type_bridge）。
    /// BATCH-49：BIT 算术文本桥（实例侧薄封装——列型来自 entity_graph
    /// catalog，纯文本变换委托 mysql_type_bridge）。
    /// 49R-🟠-17 升级：**语句级消歧**——按语句 FROM 子句引用的表解析
    /// 列型（全库并集 + 同名跳过对 varbinary.slt 这类"同文件内 a 列
    /// 既是 VARBINARY 又是 INT"的场景过保守，9 条 Bytes 位运算漏桥）。
    /// FROM 解析在文本层近似（最后一个 FROM 后的裸词/逗号表清单），
    /// 多表 JOIN 取并集、解析失败回退全库消歧口径。
    pub(crate) fn rewrite_bit_arith_text(&self, sql: &str) -> String {
        // 1. 全库列型映射：表名 → (bytes 列集, 非 bytes 列集)
        let mut table_cols: std::collections::HashMap<String, (Vec<String>, Vec<String>)> =
            std::collections::HashMap::new();
        for e in self.entity_graph.iter() {
            let entry = table_cols
                .entry(e.key().to_ascii_lowercase())
                .or_insert_with(|| (Vec::new(), Vec::new()));
            for f in e.value().fields.iter() {
                if matches!(f.field_type, crate::entity::FieldType::Bytes) {
                    entry.0.push(f.name.clone());
                } else {
                    entry.1.push(f.name.clone());
                }
            }
        }
        // 2. 语句 FROM 表名提取（近似：全部 FROM 后首个词，含反引号剥离）
        let mut tables: Vec<String> = Vec::new();
        let bytes = sql.as_bytes();
        let n = bytes.len();
        let mut i = 0usize;
        while i + 4 <= n {
            if bytes[i..i + 4].eq_ignore_ascii_case(b"from ") {
                let before_ok = i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if before_ok {
                    let mut j = i + 4;
                    while j < n && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let s = j;
                    while j < n
                        && (bytes[j].is_ascii_alphanumeric()
                            || bytes[j] == b'_'
                            || bytes[j] == b'`')
                    {
                        j += 1;
                    }
                    if j > s {
                        let t = sql[s..j].trim_matches('`').to_ascii_lowercase();
                        if !t.is_empty() && t != "dual" {
                            tables.push(t);
                        }
                    }
                }
            }
            i += 1;
        }
        // 3. 语句级列集：引用表的 Bytes 列并集 − 引用表的非 Bytes 列；
        //    无引用表/表不在 catalog → 回退全库消歧口径
        let bytes_cols: Vec<String> = if tables.is_empty() {
            Self::all_disambiguated(&table_cols)
        } else {
            let mut bytes_all: Vec<String> = Vec::new();
            let mut non_all: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut known = false;
            for t in &tables {
                if let Some((b, nb)) = table_cols.get(t) {
                    known = true;
                    bytes_all.extend(b.iter().cloned());
                    non_all.extend(nb.iter().cloned());
                }
            }
            if !known {
                Self::all_disambiguated(&table_cols)
            } else {
                bytes_all.retain(|c| !non_all.contains(c));
                bytes_all.sort();
                bytes_all.dedup();
                bytes_all
            }
        };
        crate::datafusion::mysql_type_bridge::rewrite_bit_arith_text_sql(sql, &bytes_cols)
    }

    /// 全库消歧口径（语句级解析失败时回退）：Bytes 列并集 − 非 Bytes 列。
    fn all_disambiguated(
        table_cols: &std::collections::HashMap<String, (Vec<String>, Vec<String>)>,
    ) -> Vec<String> {
        let mut bytes_all: Vec<String> = Vec::new();
        let mut non_all: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (_, (b, nb)) in table_cols.iter() {
            bytes_all.extend(b.iter().cloned());
            non_all.extend(nb.iter().cloned());
        }
        bytes_all.retain(|c| !non_all.contains(c));
        bytes_all.sort();
        bytes_all.dedup();
        bytes_all
    }
}
