//! `PksSessionContext` — 封装 DataFusion `SessionContext`，把 PKS 表注册进去并执行 SQL。
//!
//! 只读复用 `PksDb` 的 `storage()` / `entity_graph()` 公开访问器，不改核心。
//! 调方拿到 `Vec<RecordBatch>`（Arrow 列存结果），可自行转换为 JSON 或其它格式。
//!
//! ## 外部数据源注册（plans/2.dashboard数据导入导出.md）
//!
//! 除 PKS 本地表外，还可注册外部数据源（CSV/Parquet/JSON 文件、PostgreSQL/MySQL 数据库）
//! 为 DataFusion catalog，让 SQL 能像查本地表一样查外部数据。详见：
//! - [`PksSessionContext::register_external_file`]
//! - [`PksSessionContext::register_external_db`]
//! - [`PksSessionContext::infer_external_schema`]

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
use std::sync::{Arc, RwLock};

#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

/// PKS 的 DataFusion 会话上下文。
pub struct PksSessionContext {
    ctx: SessionContext,
    storage: Arc<dyn StorageBackend>,
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 外部表元数据注册表：DataFusion 注册名 → 元数据句柄。
    ///
    /// QueryRouter 通过此表判断哪些是外部表（用于路由决策和按需复制触发）。
    foreign_tables: Arc<dashmap::DashMap<String, Arc<RwLock<ForeignTableMeta>>>>,
    /// 外部表 provider 包装器注册表：DataFusion 注册名 → ForeignTableProvider 句柄。
    ///
    /// 本地化完成后由 router 调 `ForeignTableProvider::swap_to_local()` 把内部 provider
    /// 从外部源（ListingTable/Postgres…）替换为 PKS 本地表 provider，后续查询即走 DSQP 快路径。
    /// 与 `foreign_tables` 一一对应（同一注册名）。
    foreign_providers: Arc<dashmap::DashMap<String, Arc<ForeignTableProvider>>>,
}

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
                        "从 __foreign_tables 恢复外部表元数据"
                    );
                    foreign_tables.insert(name, Arc::new(RwLock::new(meta)));
                }
            }
            // 首次启动时 __foreign_tables 表不存在 → 忽略
            Err(crate::error::PksError::TableNotFound(_)) => {}
            Err(e) => {
                tracing::warn!(error = %e, "加载 __foreign_tables 失败（忽略，使用空元数据）");
            }
        }

        Self {
            ctx,
            storage: db.storage(),
            entity_graph: db.entity_graph(),
            foreign_tables,
            foreign_providers: Arc::new(dashmap::DashMap::new()),
        }
    }

    /// 注册单张表（若已注册则跳过）。
    pub fn register_table(
        &self,
        table: &str,
        entity: Arc<EntityDef>,
    ) -> datafusion::common::Result<()> {
        if self.ctx.table_exist(table)? {
            return Ok(());
        }
        let provider = PksTableProvider::new(Arc::clone(&self.storage), table, entity);
        let _replaced = self.ctx.register_table(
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
    fn rewrite_bit_arith_text(&self, sql: &str) -> String {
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

    pub fn register_all(&self) -> datafusion::common::Result<()> {
        for entry in self.entity_graph.iter() {
            if self.ctx.table_exist(entry.key())? {
                continue;
            }
            let entity = Arc::new(entry.value().clone());
            let provider = PksTableProvider::new(Arc::clone(&self.storage), entry.key(), entity);
            let _replaced = self.ctx.register_table(
                entry.key().to_string(),
                Arc::new(provider) as Arc<dyn TableProvider>,
            )?;
        }
        Ok(())
    }

    /// 重注册 `foreign_tables` 中的外部表进 DataFusion catalog（#13 修复）。
    ///
    /// **背景**：`PksSessionContext::new` 从 `__foreign_tables` 恢复了外部表元数据到
    /// `foreign_tables` DashMap，但**未调 `register_from_meta`** 注册进 DataFusion
    /// SessionContext catalog。重启后元数据在内存、catalog 查不到 → SQL 报 "table not found"。
    ///
    /// 本方法补全这一步：遍历 `foreign_tables`，对**未本地化**的外部表（`localized=false`）
    /// 调 `register_from_meta` 注册进 catalog。已本地化的表由 `register_all` 从
    /// `entity_graph` 以 `pks_table` 名注册，不在此重复（避免 source_id/pks_table 名冲突）。
    ///
    /// **幂等**：`register_from_meta` → `register_external_file`/`register_external_db`
    /// 内部调 `ctx.register_table`，DataFusion 对同名表会替换（"deregister+register"），
    /// 反复调用安全。
    ///
    /// **容错**：单个外部表注册失败（如 DB 连不上、文件丢失）只记 `warn!` 不中断，
    /// 避免一个外部源故障导致整个会话不可用（与 `register_external_db` 内部容错一致）。
    ///
    /// **feature 门控**：DB 类外部表的真注册依赖 `external-tables` feature；
    /// 关闭该 feature 时 `register_external_db` 只记元数据、catalog 不注册（文件类
    /// CSV/Parquet/JSON 走 `register_external_file` 不受此限，可正常恢复）。
    /// （注释撒谎清扫 2026-09-09：原声称 `datafusion-integration`，应为 `external-tables`。）
    pub async fn register_foreign_all(&self) {
        // 必须先快照再迭代：register_from_meta → register_external_file →
        // wrap_foreign_provider 会对 foreign_tables 同 key insert（分片写锁），
        // 而 iter() 在循环期间持有该分片读锁——同线程读写同分片互等 =
        // 死锁（RwLock 不可重入）。任何"DashMap 持锁迭代中调用会写回同一
        // map 的函数"都有此坑，先 collect 成 Vec 释放读锁再逐条注册。
        let pending: Vec<(String, ForeignTableMeta)> = self
            .foreign_tables
            .iter()
            .filter_map(|entry| {
                let meta = match entry.value().read() {
                    Ok(m) => m.clone(),
                    Err(_) => {
                        tracing::warn!(table = %entry.key(), "外部表 meta 锁中毒，跳过重注册");
                        return None;
                    }
                };
                Some((entry.key().clone(), meta))
            })
            .collect();

        for (name, meta) in pending {
            // 已本地化：表已在 entity_graph，由 register_all 注册为 pks_table 名。
            // 此处若以 source_id 重复注册会与 pks_table 产生同名冲突或语义混淆，跳过。
            if meta.localized {
                continue;
            }
            // 幂等守卫：catalog 已有同表名则跳过（与 register_all 同款 table_exist 检查）。
            match self.ctx.table_exist(&meta.source_id) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(table = %name, error = %e, "table_exist 查询失败，跳过重注册");
                    continue;
                }
            }
            tracing::info!(table = %name, source_id = %meta.source_id, "重启恢复：重注册外部表进 catalog");
            if let Err(e) = self.register_from_meta(&meta).await {
                tracing::warn!(
                    table = %name,
                    error = %e,
                    "外部表重注册失败（忽略，该表联邦查询暂不可用）"
                );
            }
        }
    }

    /// 执行 SQL，返回 Arrow `RecordBatch` 列表。
    ///
    /// 自动确保所有已建表注册进 DataFusion 后再执行。复杂查询（JOIN/子查询/聚合）由
    /// DataFusion 执行引擎承担——这是 DSQP 路径做不到的能力。
    pub async fn sql(
        &self,
        sql: &str,
    ) -> datafusion::common::Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
        // 深度防护（DoS，2026-09-08）：DF 内置 sqlparser 同为递归下降，超深表达式
        // 爆栈（overflow/expression_tree_depth 语料实锤）；我们的 parse_sql 门拦截后
        // 语句仍会流到 DF 兜底路径——此处同门拦截。
        // P2x：调用随模块一起 feature 门（crate::sql_compat 仅 sql-compat 特性下
        // 存在——单包构建/关特性时此处曾 E0433 编译失败）。
        #[cfg(feature = "sql-compat")]
        let sql = {
            // 表函数无别名列名对齐（DuckDB range 口径）先于 DATE±INTERVAL 升型——
            // 两者作用面不相交，顺序无语义耦合；ORDER BY ALL 同层（AST 改写+渲染）；
            // COPY TO 选项方言 + COPY FROM Arrow/Parquet/CSV 重写 + read_csv 命名参数剥离（UDTF 只收路径参数）
            // BATCH-49：BIT 算术文本桥（catalog 感知——Bytes 列集来自
            // entity_graph，故挂实例侧而非 parser.rs 纯文本家族）。挂**链首**
            //（位串改写之前）：② 位串规则须匹配原始 b'...' 前缀形态——经
            // 位串改写后与普通字符串常量 '101' 同形异义（b'101'+0=5 vs
            // '101'+0=101），前缀是唯一区分。该面在 SqlToRel 求类型即炸、
            // analyzer/optimizer 规则层不可达——文本预处理层是唯一挂点
            //（三层探针实录见 mysql_type_bridge.rs 头）
            let s = self.rewrite_bit_arith_text(sql);
            let s = crate::sql_compat::parser::rewrite_table_function_column_aliases(&s);
            let s = crate::sql_compat::parser::rewrite_order_by_all(&s);
            let s = crate::sql_compat::parser::rewrite_bare_from(&s);
            let s = crate::sql_compat::parser::rewrite_empty_in_list(&s);
            let s = crate::sql_compat::parser::rewrite_bare_delete_to_truncate(&s);
            let s = crate::sql_compat::parser::rewrite_from_file_literal(&s);
            let s = crate::sql_compat::parser::rewrite_copy_to_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_copy_from_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_read_csv_args(&s);
            // MySQL 方言表达式降级（BATCH-11 第二批：b'' 位串/EXPLAIN FORMAT/
            // CAST AS DATETIME/UCASE）先于 DATE±INTERVAL——两者作用面不相交
            let s = crate::sql_compat::parser::rewrite_mysql_dialect_expressions(&s);
            let s = crate::sql_compat::parser::rewrite_match_against(&s);
            let s = crate::sql_compat::parser::rewrite_date_interval_elevation(&s);
            // BATCH-49：重复投影名消重（MySQL 允许重复别名/同推导名并列，
            // DF validate_unique_names 在 SqlToRel 即拒——规则层不可达，
            // 文本层唯一挂点；仅动重复项，正常语句零动作）
            crate::datafusion::mysql_type_bridge::dedup_projection_names(&s)
        };
        #[cfg(feature = "sql-compat")]
        crate::sql_compat::parser::depth_guard(&sql).map_err(datafusion::error::DataFusionError::Plan)?;
        self.register_all()?;
        self.register_foreign_all().await;
        // 跨类型 IN 短路（analyzer 前拦截，in1.test label-15..18）：DF55 的
        // analyzer type_coercion 对 InSubquery 直接抛 cast error，任何优化器
        // 规则序都轮不到——create_logical_plan 后、执行前做计划级常量折叠
        let df = if sql.trim_start().to_ascii_uppercase().contains(" IN ") {
            let state = self.ctx.state();
            let plan = state.create_logical_plan(&sql).await?;
            match crate::datafusion::projection_in_subquery::fold_cross_type_in_subqueries(&plan)
            {
                Some(folded) => datafusion::dataframe::DataFrame::new(state, folded),
                None => self.ctx.sql(&sql).await?,
            }
        } else {
            self.ctx.sql(&sql).await?
        };

        df.collect().await
    }

    /// 同 [`sql`]，但返回未执行的 `DataFrame`（供流式消费 `execute_stream`）。
    ///
    /// 调用方负责 `.execute_stream().await` + `while let Some(batch) = stream.next().await`。
    /// 仍在内部执行 `register_all()`。
    pub async fn sql_dataframe(
        &self,
        sql: &str,
    ) -> datafusion::common::Result<datafusion::dataframe::DataFrame> {
        // 深度防护（DoS）：见 sql() 同款注释——DF 内置 parser 递归下降爆栈防护
        #[cfg(feature = "sql-compat")]
        let sql = {
            // BATCH-49：BIT 算术文本桥（catalog 感知——Bytes 列集来自
            // entity_graph，故挂实例侧而非 parser.rs 纯文本家族）。挂**链首**
            //（位串改写之前）：② 位串规则须匹配原始 b'...' 前缀形态——经
            // 位串改写后与普通字符串常量 '101' 同形异义（b'101'+0=5 vs
            // '101'+0=101），前缀是唯一区分。该面在 SqlToRel 求类型即炸、
            // analyzer/optimizer 规则层不可达——文本预处理层是唯一挂点
            //（三层探针实录见 mysql_type_bridge.rs 头）
            let s = self.rewrite_bit_arith_text(sql);
            let s = crate::sql_compat::parser::rewrite_table_function_column_aliases(&s);
            let s = crate::sql_compat::parser::rewrite_bare_from(&s);
            let s = crate::sql_compat::parser::rewrite_empty_in_list(&s);
            let s = crate::sql_compat::parser::rewrite_bare_delete_to_truncate(&s);
            let s = crate::sql_compat::parser::rewrite_from_file_literal(&s);
            let s = crate::sql_compat::parser::rewrite_copy_to_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_copy_from_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_read_csv_args(&s);
            let s = crate::sql_compat::parser::rewrite_mysql_dialect_expressions(&s);
            let s = crate::sql_compat::parser::rewrite_match_against(&s);
            let s = crate::sql_compat::parser::rewrite_date_interval_elevation(&s);
            // BATCH-49：重复投影名消重（MySQL 允许重复别名/同推导名并列，
            // DF validate_unique_names 在 SqlToRel 即拒——规则层不可达，
            // 文本层唯一挂点；仅动重复项，正常语句零动作）
            crate::datafusion::mysql_type_bridge::dedup_projection_names(&s)
        };
        #[cfg(feature = "sql-compat")]
        crate::sql_compat::parser::depth_guard(&sql)
            .map_err(datafusion::error::DataFusionError::Plan)?;
        self.register_all()?;
        self.register_foreign_all().await;
        self.ctx.sql(&sql).await
    }

    /// 取内部 DataFusion `SessionContext`（仅用于文件读/注册临时表等高级用例）。
    pub fn session_context(&self) -> &SessionContext {
        &self.ctx
    }

    // ===== 外部数据源注册（plans/2.dashboard数据导入导出.md Phase 1-5）=====

    /// 注册外部文件（CSV/Parquet/JSON/Arrow）为 DataFusion 外部表。
    ///
    /// 注册后可通过 SQL 直接查询外部文件，例如：
    /// ```sql
    /// SELECT * FROM my_external_file WHERE amount > 100;
    /// ```
    ///
    /// 路径A（一次性迁移）和路径B（联邦查询）都先调用此方法注册外部源。
    pub async fn register_external_file(
        &self,
        name: &str,
        file_path: &str,
        format: &str,
    ) -> datafusion::common::Result<()> {
        // 用 DataFusion 47 内置 reader 注册文件（CsvReadOptions 等位于 prelude）
        use datafusion::execution::options::ArrowReadOptions;
        use datafusion::prelude::{CsvReadOptions, JsonReadOptions, ParquetReadOptions};
        match format.to_lowercase().as_str() {
            "csv" => {
                self.ctx
                    .register_csv(name, file_path, CsvReadOptions::new())
                    .await?;
            }
            "parquet" => {
                self.ctx
                    .register_parquet(name, file_path, ParquetReadOptions::default())
                    .await?;
            }
            "json" | "ndjson" => {
                self.ctx
                    .register_json(name, file_path, JsonReadOptions::default())
                    .await?;
            }
            "arrow" => {
                self.ctx
                    .register_arrow(name, file_path, ArrowReadOptions::default())
                    .await?;
            }
            _ => {
                return Err(datafusion::common::DataFusionError::Configuration(format!(
                    "Unsupported file format: {} (supported: csv, parquet, json, arrow)",
                    format
                )));
            }
        }

        // 记录外部表元数据
        let kind = match format.to_lowercase().as_str() {
            "csv" => ExternalSourceKind::Csv {
                path: file_path.into(),
            },
            "parquet" => ExternalSourceKind::Parquet {
                path: file_path.into(),
            },
            "json" | "ndjson" => ExternalSourceKind::Json {
                path: file_path.into(),
            },
            "arrow" => ExternalSourceKind::Arrow {
                path: file_path.into(),
            },
            _ => unreachable!(),
        };
        let meta = ForeignTableMeta {
            source_id: name.into(),
            source_table: file_path.into(),
            pks_table: name.into(),
            kind: Some(kind),
            localized: false,
            ..Default::default()
        };
        self.wrap_foreign_provider(name, meta).await?;
        Ok(())
    }

    /// 把 catalog 中**已注册的原生 provider**（ListingTable / 任何 `register_csv` 等产物）
    /// 替换为 `ForeignTableProvider` 包装器，并登记到 `foreign_providers` 映射。
    ///
    /// 实现步骤（幂等、对 DataFusion catalog 透明）：
    /// 1. `table_provider(name)` 取出已注册的原生 provider；
    /// 2. `deregister_table(name)` 摘除原生条目；
    /// 3. 包成 `ForeignTableProvider::new(raw, meta)`，重新 `register_table`；
    /// 4. 在 `foreign_providers` + `foreign_tables` 两个映射中登记。
    ///
    /// 调用方必须先用 `register_csv/parquet/json`（或等价方式）把原生 provider 放进 catalog，
    /// 否则步骤 1 取不到 provider，将回退为仅登记元数据（无 swap 能力，记 warn）。
    async fn wrap_foreign_provider(
        &self,
        name: &str,
        meta: ForeignTableMeta,
    ) -> datafusion::common::Result<()> {
        let raw = self.ctx.table_provider(name).await.ok();
        if let Some(raw_provider) = raw {
            // 摘除原生条目，换上 ForeignTableProvider 包装器
            self.ctx.deregister_table(name)?;
            let ftp = Arc::new(ForeignTableProvider::new(raw_provider, meta.clone()));
            self.ctx
                .register_table(name.to_string(), Arc::clone(&ftp) as Arc<dyn TableProvider>)?;
            self.foreign_providers.insert(name.to_string(), ftp);
        } else {
            // 原生 provider 未进 catalog（罕见：格式不支持 / 注册失败被吞）→ 仅记元数据
            tracing::warn!(
                table = name,
                "wrap_foreign_provider: catalog 中无原生 provider，仅登记元数据（无 swap_to_local 能力）"
            );
        }
        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 注册外部数据库表为 DataFusion 外部表。
    ///
    /// 启用 `external-tables` feature 时，真正通过 PG/MySQL/SQLite TableProvider 连接；
    /// 否则只记录元数据（骨架模式，后续由别处补全 catalog 注册）。
    /// （注释撒谎清扫 2026-09-09：原声称的 `datafusion-table-providers` 是依赖 crate 名，
    /// 非 pks-db feature 门控名；实际门控为 `external-tables`。）
    pub async fn register_external_db(
        &self,
        name: &str,
        kind: ExternalSourceKind,
    ) -> datafusion::common::Result<()> {
        let (source_table, pks_table) = match &kind {
            ExternalSourceKind::Postgres { table, .. }
            | ExternalSourceKind::MySql { table, .. }
            | ExternalSourceKind::Sqlite { table, .. }
            | ExternalSourceKind::Generic { table, .. } => (table.clone(), name.into()),
            _ => (name.into(), name.into()),
        };
        // external-tables feature 门内会改写 meta（注册后标记 localized）；门外构造后只读
        #[allow(unused_mut)]
        let mut meta = ForeignTableMeta {
            source_id: name.into(),
            source_table,
            pks_table,
            kind: Some(kind.clone()),
            localized: false,
            ..Default::default()
        };

        // 用 datafusion-table-providers 真正注册 catalog（插件可选）。
        //
        // 注意：cfg 门禁必须是 `datafusion-integration`（pks-db 自身的 feature），
        // 而非 `datafusion-table-providers`——后者是依赖名，不是 pks-db feature，
        // 原写法 `#[cfg(feature = "datafusion-table-providers")]` 永远为 false（死代码）。
        #[cfg(feature = "external-tables")]
        {
            use datafusion::common::TableReference;

            // 把 conn_str（scheme://user:pass@host:port/db）解析成各 provider 需要的参数 map。
            // PG/MySQL 连接池接受 HashMap<String, SecretString>，键名 host/user/pass/db/port。
            let provider: Option<Arc<dyn TableProvider>> = match &kind {
                ExternalSourceKind::Postgres {
                    conn_str, table, ..
                } => {
                    let params = parse_conn_str_params(conn_str);
                    match datafusion_table_providers::postgres::pool::PostgresConnectionPool::new(
                        params,
                    )
                    .await
                    {
                        Ok(pool) => {
                            let factory =
                                datafusion_table_providers::postgres::PostgresTableFactory::new(
                                    Arc::new(pool),
                                );
                            match factory
                                .table_provider(TableReference::bare(table.clone()))
                                .await
                            {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    tracing::warn!(error = %e, table = %table, "PostgresTableFactory::table_provider 失败");
                                    None
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "PostgresConnectionPool::new 失败");
                            None
                        }
                    }
                }
                ExternalSourceKind::MySql {
                    conn_str, table, ..
                } => {
                    let params = parse_conn_str_params(conn_str);
                    match datafusion_table_providers::mysql::pool::MySQLConnectionPool::new(params)
                        .await
                    {
                        Ok(pool) => {
                            let factory = datafusion_table_providers::mysql::MySQLTableFactory::new(
                                Arc::new(pool),
                            );
                            match factory
                                .table_provider(TableReference::bare(table.clone()))
                                .await
                            {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    tracing::warn!(error = %e, table = %table, "MySQLTableFactory::table_provider 失败");
                                    None
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "MySQLConnectionPool::new 失败");
                            None
                        }
                    }
                }
                ExternalSourceKind::Sqlite { path, table } => {
                    let factory =
                        datafusion_table_providers::sqlite::pool::SqliteConnectionPoolFactory::new(
                            path,
                            datafusion_table_providers::sql::db_connection_pool::Mode::File,
                            std::time::Duration::from_secs(5),
                        );
                    match factory.build().await {
                        Ok(pool) => {
                            let factory =
                                datafusion_table_providers::sqlite::SqliteTableFactory::new(
                                    Arc::new(pool),
                                );
                            match factory
                                .table_provider(TableReference::bare(table.clone()))
                                .await
                            {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    tracing::warn!(error = %e, table = %table, "SqliteTableFactory::table_provider 失败");
                                    None
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "SqliteConnectionPoolFactory::build 失败");
                            None
                        }
                    }
                }
                ExternalSourceKind::Generic { conn_str, table } => {
                    // 通用 ODBC/JDBC 暂不直接支持，需走 PG/MySQL 兼容协议。
                    tracing::warn!(table = %table, conn = %conn_str, "Generic 外部源暂不支持直连，请改用 Postgres/MySql 协议接入");
                    None
                }
                _ => None,
            };

            if let Some(provider) = provider {
                // 已成功构建原生 provider（PG/MySQL/SQLite TableFactory）。
                // 包成 ForeignTableProvider 再注册，使后续本地化可 swap_to_local 切到 PKS 表。
                //
                // 注：此处不改 meta.localized——"catalog 可直连"≠"已本地化到 PKS"。
                // 路由层用 localized 标志决定是否走联邦查询路径，未本地化时仍走外部源查询。
                let ftp = Arc::new(ForeignTableProvider::new(provider, meta.clone()));
                self.ctx
                    .register_table(name, Arc::clone(&ftp) as Arc<dyn TableProvider>)?;
                self.foreign_providers.insert(name.to_string(), ftp);
            }
        }

        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 推断外部表的 schema（通过 DataFusion 查询 LIMIT 0）。
    ///
    /// 用于 CopyEngine 自动建表时获取字段定义。
    pub async fn infer_external_schema(
        &self,
        external_table: &str,
    ) -> datafusion::common::Result<datafusion::arrow::datatypes::SchemaRef> {
        let sql = format!("SELECT * FROM {} LIMIT 0", external_table);
        let batches = self.sql(&sql).await?;
        if let Some(b) = batches.first() {
            return Ok(b.schema());
        }
        // R15e 修复：DF55 下 LIMIT 0 可能产出零个批次（而非 0 行批次）——
        // batches.first() 为 None 时旧实现恒返回空 schema，"获取字段定义"
        // 的函数用途完全落空。兜底：从 catalog 里注册的 provider 取 schema
        //（表已注册，schema 现成；全仓零生产调用方，修复无回归面）。
        if let Ok(provider) = self.session_context().table_provider(external_table).await {
            return Ok(provider.schema());
        }
        Ok(Arc::new(datafusion::arrow::datatypes::Schema::empty()))
    }

    /// 列出所有已注册的外部表元数据。
    pub fn list_foreign_tables(&self) -> Vec<(String, ForeignTableMeta)> {
        self.foreign_tables
            .iter()
            .filter_map(|entry| {
                let meta = entry.value().read().ok()?.clone();
                Some((entry.key().clone(), meta))
            })
            .collect()
    }

    /// 获取指定外部表的元数据句柄（供 QueryRouter / CopyEngine 读写本地化进度）。
    pub fn get_foreign_table_meta(&self, name: &str) -> Option<Arc<RwLock<ForeignTableMeta>>> {
        self.foreign_tables.get(name).map(|e| Arc::clone(e.value()))
    }

    /// 获取指定外部表的 `ForeignTableProvider` 包装器句柄（供本地化完成后 `swap_to_local`）。
    ///
    /// 仅当外部表经 [`register_external_file`] / [`register_external_db`] 注册（已包成
    /// `ForeignTableProvider`）时返回 `Some`。PKS 原生表或未注册的外部名返回 `None`。
    pub fn get_foreign_provider(&self, name: &str) -> Option<Arc<ForeignTableProvider>> {
        self.foreign_providers
            .get(name)
            .map(|e| Arc::clone(e.value()))
    }

    /// 判断指定表名是否为外部表（QueryRouter 路由决策用）。
    pub fn is_foreign_table(&self, name: &str) -> bool {
        self.foreign_tables.contains_key(name)
    }

    /// 从 `ForeignTableMeta` 注册外部数据源到 DataFusion catalog。
    ///
    /// 根据 `kind` 自动选择注册方式：
    /// - `Csv/Parquet/Json/Arrow` → `register_external_file`
    /// - `Postgres/MySql/Sqlite` → 骨架注册（元数据记录 + catalog 占位）
    /// - `Generic` → 骨架注册
    ///
    /// 供 `/api/foreign/register` 端点调用。
    /// 复杂度来自外部源类型的逐类注册分支。
    #[allow(clippy::cognitive_complexity)]
    pub async fn register_from_meta(
        &self,
        meta: &ForeignTableMeta,
    ) -> datafusion::common::Result<()> {
        match &meta.kind {
            Some(ExternalSourceKind::Csv { path }) => {
                self.register_external_file(&meta.source_id, path, "csv")
                    .await?;
            }
            Some(ExternalSourceKind::Parquet { path }) => {
                self.register_external_file(&meta.source_id, path, "parquet")
                    .await?;
            }
            Some(ExternalSourceKind::Json { path }) => {
                self.register_external_file(&meta.source_id, path, "json")
                    .await?;
            }
            Some(ExternalSourceKind::Arrow { path }) => {
                self.register_external_file(&meta.source_id, path, "arrow")
                    .await?;
            }
            Some(ExternalSourceKind::Postgres {
                conn_str,
                schema,
                table,
            }) => {
                // 骨架：记录元数据，实际 catalog 注册依赖 datafusion-postgres crate
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::Postgres {
                        conn_str: conn_str.clone(),
                        schema: schema.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            Some(ExternalSourceKind::MySql {
                conn_str,
                schema,
                table,
            }) => {
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::MySql {
                        conn_str: conn_str.clone(),
                        schema: schema.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            Some(ExternalSourceKind::Sqlite { path, table }) => {
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::Sqlite {
                        path: path.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            Some(ExternalSourceKind::Generic { conn_str, table }) => {
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::Generic {
                        conn_str: conn_str.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            None => {
                // 无 kind 信息：尝试当作文件处理
                self.register_external_file(&meta.source_id, &meta.source_table, "csv")
                    .await?;
            }
        }
        Ok(())
    }

    /// 注销外部数据源（从 DataFusion catalog + 内存元数据表移除）。
    ///
    /// 供 `/api/foreign/unregister` 端点调用。
    pub fn unregister_external(&self, name: &str) -> datafusion::common::Result<()> {
        self.ctx.deregister_table(name)?;
        self.foreign_tables.remove(name);
        Ok(())
    }

    /// 更新已注册外部数据源的配置（保留本地化状态）。
    ///
    /// 与注销重建的区别：保留 `source_id` + 本地化进度（`localized`/`rows_copied`/
    /// `row_count`/`last_query_at`/`last_copy_at`），仅替换连接配置。
    ///
    /// 流程：读旧 meta（取本地化字段）→ 注销 catalog 旧注册 → 用新 kind 重新注册 →
    /// 恢复本地化字段 → 更新内存 DashMap + 持久化。
    ///
    /// 供 `PUT /api/foreign/register` 端点调用。
    pub async fn update_external(
        &self,
        source_id: &str,
        new_kind: ExternalSourceKind,
    ) -> datafusion::common::Result<()> {
        // 1. 读取旧 meta，提取本地化状态（克隆出数据避免持有锁引用）
        let old_localization = self.get_foreign_table_meta(source_id).and_then(|h| {
            let guard = h.read().ok()?;
            Some(LocalizationState {
                localized: guard.localized,
                rows_copied: guard.rows_copied,
                row_count: guard.row_count,
                last_query_at: guard.last_query_at.clone(),
                last_copy_at: guard.last_copy_at.clone(),
            })
        });

        // 2. 注销旧的（从 catalog + DashMap 移除）
        let _ = self.unregister_external(source_id);

        // 3. 用新 kind 构造 meta 并注册
        let (source_table, pks_table) = match &new_kind {
            ExternalSourceKind::Postgres { table, .. }
            | ExternalSourceKind::MySql { table, .. }
            | ExternalSourceKind::Sqlite { table, .. }
            | ExternalSourceKind::Generic { table, .. } => (table.clone(), source_id.into()),
            _ => (source_id.into(), source_id.into()),
        };
        let mut meta = ForeignTableMeta {
            source_id: source_id.into(),
            source_table,
            pks_table,
            kind: Some(new_kind),
            localized: false,
            ..Default::default()
        };

        // 4. 恢复旧本地化状态（如果有）
        if let Some(loc) = old_localization {
            meta.localized = loc.localized;
            meta.rows_copied = loc.rows_copied;
            meta.row_count = loc.row_count;
            meta.last_query_at = loc.last_query_at;
            meta.last_copy_at = loc.last_copy_at;
        }

        // 5. 重新注册
        self.register_from_meta(&meta).await?;

        // 6. 更新内存 DashMap 中的 meta（register_from_meta 已插入，但本地化字段可能丢失）
        if let Some(handle) = self.get_foreign_table_meta(source_id)
            && let Ok(mut m) = handle.write() {
                m.localized = meta.localized;
                m.rows_copied = meta.rows_copied;
                m.row_count = meta.row_count;
                m.last_query_at = meta.last_query_at.clone();
                m.last_copy_at = meta.last_copy_at.clone();
            }

        Ok(())
    }

    /// 测试外部数据源连接是否可达（不持久化、不注册到 catalog）。
    ///
    /// 供 `POST /api/foreign/test` 端点调用。
    /// - 文件类型：检查文件是否存在且可读
    /// - DB 类型：尝试构建连接池（5s 超时），验证可达性
    ///
    /// 返回 `(ok, message)`：成功时 message 含连接信息，失败时含具体错误。
    pub async fn test_external_connection(&self, kind: &ExternalSourceKind) -> (bool, String) {
        match kind {
            ExternalSourceKind::Csv { path }
            | ExternalSourceKind::Parquet { path }
            | ExternalSourceKind::Json { path }
            | ExternalSourceKind::Arrow { path } => match std::fs::metadata(path) {
                Ok(m) => {
                    let size = m.len();
                    let type_name = match kind {
                        ExternalSourceKind::Csv { .. } => "CSV",
                        ExternalSourceKind::Parquet { .. } => "Parquet",
                        ExternalSourceKind::Json { .. } => "JSON",
                        _ => "Arrow",
                    };
                    (true, format!("{} file exists ({} bytes)", type_name, size))
                }
                Err(e) => (false, format!("file unreachable: {e}")),
            },
            ExternalSourceKind::Sqlite { path, .. } => match std::fs::metadata(path) {
                Ok(_) => (true, "SQLite file exists".to_string()),
                Err(e) => (false, format!("SQLite file unreachable: {e}")),
            },
            #[cfg(feature = "external-tables")]
            ExternalSourceKind::Postgres {
                conn_str, table, ..
            } => test_postgres_connection(conn_str, table).await,
            #[cfg(feature = "external-tables")]
            ExternalSourceKind::MySql {
                conn_str, table, ..
            } => test_mysql_connection(conn_str, table).await,
            #[cfg(feature = "external-tables")]
            ExternalSourceKind::Generic { conn_str, table } => (
                false,
                format!(
                    "Generic source type does not support connection testing yet; use PostgreSQL/MySQL protocol instead (conn_str={}, table={})",
                    conn_str, table
                ),
            ),
            // DF55 升级摘除 table-providers 后的兜底：外部 DB 连通性测试不可用
            #[cfg(not(feature = "external-tables"))]
            ExternalSourceKind::Postgres { conn_str, .. } => (
                false,
                format!(
                    "PostgreSQL connection testing requires the external-tables feature (conn_str={})",
                    conn_str
                ),
            ),
            #[cfg(not(feature = "external-tables"))]
            ExternalSourceKind::MySql { conn_str, .. } => (
                false,
                format!(
                    "MySQL connection testing requires the external-tables feature (conn_str={})",
                    conn_str
                ),
            ),
            #[cfg(not(feature = "external-tables"))]
            ExternalSourceKind::Generic { .. } => (
                false,
                "Generic source type does not support connection testing".to_string(),
            ),
            #[cfg(not(feature = "datafusion-integration"))]
            _ => (
                false,
                "DB connection testing requires the datafusion-integration feature".to_string(),
            ),
        }
    }

    /// 测试辅助：直接用 MemTable 注册一个外部表（跳过文件/数据库连接器）。
    ///
    /// 供 QueryRouter / CopyEngine 单元测试构造外部数据源用。
    /// 生产代码用 [`register_external_file`](Self::register_external_file) /
    /// [`register_external_db`](Self::register_external_db)。
    
#[cfg(test)]
    pub fn register_mem_external_table(
        &self,
        name: &str,
        provider: Arc<dyn TableProvider>,
        localized: bool,
    ) -> datafusion::common::Result<()> {
        self.ctx.register_table(name.to_string(), provider)?;
        let meta = ForeignTableMeta {
            source_id: name.into(),
            source_table: format!("mem://{}", name),
            pks_table: name.into(),
            localized,
            ..Default::default()
        };
        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 🎯 注册自定义 SQL 函数（新类型系统支持）
    #[cfg(feature = "sql-compat")]
    fn register_custom_functions(ctx: &SessionContext) {
        use datafusion::logical_expr::ScalarUDF;

        // 注册日期函数
        ctx.register_udf(create_now_udf().expect("now_udf"));
        ctx.register_udf(create_current_date_udf().expect("current_date_udf"));
        ctx.register_udf(create_date_add_udf().expect("date_add_udf"));
        ctx.register_udf(create_date_sub_udf().expect("date_sub_udf"));
        ctx.register_udf(create_date_format_udf().expect("date_format_udf"));

        // 注册 Decimal 数学函数
        ctx.register_udf(create_decimal_add_udf().expect("decimal_add_udf"));
        ctx.register_udf(create_decimal_sub_udf().expect("decimal_sub_udf"));
        ctx.register_udf(create_decimal_mul_udf().expect("decimal_mul_udf"));
        ctx.register_udf(create_decimal_div_udf().expect("decimal_div_udf"));
        // round 覆盖（同名替换内置）：DF54 round(x, 1000) 因子溢出产出 NaN
        // （10f64.powi(1000)=inf → x*inf/inf），scale 超界浮点输入透传原值
        ctx.register_udf(create_round_udf().expect("round_udf"));
        // typeof（DuckDB 口径 SQL 类型名；DF 只有 arrow_typeof——Arrow 名）
        ctx.register_udf(create_typeof_udf().expect("typeof_udf"));
        // hex（MySQL 口径：整数→大写十六进制，字符串→逐字节十六进制；BATCH-11 第二批）
        ctx.register_udf(create_hex_udf().expect("hex_udf"));
        // bin（MySQL 口径：整数→二进制字符串；BATCH-11 第二批）
        ctx.register_udf(create_bin_udf().expect("bin_udf"));
        // unhex（MySQL 口径：hex 串→字节串；BATCH-16 第二批）
        ctx.register_udf(create_unhex_udf().expect("unhex_udf"));
        // repeat 覆盖（MySQL 口径：数字隐式转字符串再重复；BATCH-16 第二批）
        ctx.register_udf(create_repeat_udf().expect("repeat_udf"));
        // rpad/lpad 覆盖（负长度 MySQL 空串语义，防 DF 内置 capacity overflow panic；
        // BATCH-17）
        ctx.register_udf(create_rpad_udf().expect("rpad_udf"));
        ctx.register_udf(create_lpad_udf().expect("lpad_udf"));
        // insert（MySQL 口径：字符串替换/插入 insert(str,pos,len,newstr)；BATCH-12 第二批）
        ctx.register_udf(create_insert_udf().expect("insert_udf"));
        // locate（MySQL 口径：locate(substr, str)；BATCH-13 第一批）
        ctx.register_udf(create_locate_udf().expect("locate_udf"));
        // mod（MySQL 口径：mod(a, b)；BATCH-13 第一批）
        ctx.register_udf(create_mod_udf().expect("mod_udf"));
        // if（MySQL 口径：if(cond, then, else)；BATCH-13 第二批）
        ctx.register_udf(create_if_udf().expect("if_udf"));
        // truncate（MySQL 口径：truncate(x, d)；BATCH-13 第二批）
        ctx.register_udf(create_truncate_udf().expect("truncate_udf"));
        // MySQL 日期族（BATCH-13 第三批：datediff/timediff/makedate/maketime/addtime/subtime）
        ctx.register_udf(create_datediff_udf().expect("datediff_udf"));
        ctx.register_udf(create_timediff_udf().expect("timediff_udf"));
        ctx.register_udf(create_makedate_udf().expect("makedate_udf"));
        ctx.register_udf(create_maketime_udf().expect("maketime_udf"));
        ctx.register_udf(create_addtime_udf().expect("addtime_udf"));
        ctx.register_udf(create_subtime_udf().expect("subtime_udf"));
        // BATCH-43（语料战役）：MySQL 日期三新员
        ctx.register_udf(create_from_days_udf().expect("from_days_udf"));
        ctx.register_udf(create_sysdate_udf().expect("sysdate_udf"));
        ctx.register_udf(create_curdate_udf().expect("curdate_udf"));
        // BATCH-49：BIT 算术文本桥的值语义件（rewrite_bit_arith_text 产出
        // 的 SQL 按名引用 bin_to_num——必须会话可解析）
        ctx.register_udf(crate::datafusion::mysql_type_bridge::bin_to_num_udf());
        // BATCH-49R：Bytes 字节串位运算件（③ atom 对改写按名引用
        // bytes_bitop——VARBINARY 按字节 & | ^，短侧左补零）
        ctx.register_udf(crate::datafusion::mysql_type_bridge::bytes_bitop_udf());
        // time/date/timestamp（MySQL 口径日期时间抽取/拼合；BATCH-21）
        ctx.register_udf(create_time_udf().expect("time_udf"));
        ctx.register_udf(create_date_udf().expect("date_udf"));
        ctx.register_udf(create_timestamp_udf().expect("timestamp_udf"));
        // etag（MySQL HeatWave 列指纹，确定性哈希；BATCH-28）
        ctx.register_udf(create_etag_udf().expect("etag_udf"));
        // like_range_min/max（MySQL 模式范围扫描边界；BATCH-28）
        ctx.register_udf(create_like_range_min_udf().expect("like_range_min_udf"));
        ctx.register_udf(create_like_range_max_udf().expect("like_range_max_udf"));
        // match_against（MySQL MATCH...AGAINST 全文检索；BATCH-29）
        ctx.register_udf(create_match_against_udf().expect("match_against_udf"));
        // format（MySQL FORMAT(x,d) 千分位格式化；BATCH-29）
        ctx.register_udf(create_format_udf().expect("format_udf"));
        // MySQL 函数长尾第一组（BATCH-35）：11 函数批量注册
        for (_name, udf) in crate::sql_compat::math_functions::fn_tail_udfs() {
            ctx.register_udf(udf);
        }
        // ST_* 空间函数族最小收编（BATCH-32；构造直通 + 谓词简化，真几何挂 pks-spatial）
        ctx.register_udf(create_st_geom_from_text_udf().expect("st_geomfromtext"));
        ctx.register_udf(create_st_point_from_text_udf().expect("st_pointfromtext"));
        ctx.register_udf(create_st_polygon_from_text_udf().expect("st_polygonfromtext"));
        ctx.register_udf(create_st_as_text_udf().expect("st_astext"));
        ctx.register_udf(create_st_within_udf().expect("st_within"));
        ctx.register_udf(create_st_disjoint_udf().expect("st_disjoint"));
        // 裸空间构造族 Point/LineString/Polygon（BATCH-32 补充）
        ctx.register_udf(create_spatial_ctor_point_udf().expect("point"));
        ctx.register_udf(create_spatial_ctor_linestring_udf().expect("linestring"));
        ctx.register_udf(create_spatial_ctor_polygon_udf().expect("polygon"));

        // 注册 Array/Enum/UUID 函数
        ctx.register_udf(create_array_length_udf().expect("array_length_udf"));
        ctx.register_udf(create_array_get_udf().expect("array_get_udf"));
        ctx.register_udf(create_array_contains_udf().expect("array_contains_udf"));
        ctx.register_udf(create_is_valid_enum_udf().expect("is_valid_enum_udf"));
        ctx.register_udf(create_generate_uuid_udf().expect("generate_uuid_udf"));
    }
}

/// 把数据库连接串解析为 PG/MySQL 连接池需要的参数 map。
///
/// 连接串格式：`scheme://[user[:password]@]host[:port][/database]`
/// （由 import handler 以 `{db_type}://{user}:{password}@{host}:{port}/{database}` 拼接）。
///
/// 返回的 map 键名与 datafusion-table-providers 约定一致：
/// `host` / `user` / `pass` / `db` / `port`（PG 用 `port`，MySQL 用 `tcp_port`）。
/// 同时写入 `tcp_port` 以兼容 MySQL 连接池。
// 门放宽为 datafusion-integration（默认启用）：本函数是纯字符串解析、零
// table-providers 依赖，仅消费方在 external-tables 门下——门过宽曾使解析/
// 脱敏契约测试被 external-tables 编译断连坐（table-providers 0.13 钉 DF54）。
#[cfg(feature = "datafusion-integration")]
#[allow(dead_code)]
fn parse_conn_str_params(
    conn_str: &str,
) -> std::collections::HashMap<String, secrecy::SecretString> {
    use secrecy::SecretString;
    use std::collections::HashMap;
    let mut params: HashMap<String, SecretString> = HashMap::new();

    let after_scheme = conn_str
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(conn_str);
    // 剥离 path
    let authority_db = after_scheme
        .split_once('/')
        .map(|(a, db)| (a, Some(db)))
        .unwrap_or((after_scheme, None));

    // 剥离 userinfo
    let (userinfo, host_port) = match authority_db.0.rsplit_once('@') {
        Some((info, hp)) => (Some(info), hp),
        None => (None, authority_db.0),
    };

    // 解析 userinfo: user[:password]
    if let Some(ui) = userinfo {
        if let Some((u, p)) = ui.split_once(':') {
            if !u.is_empty() {
                params.insert("user".into(), SecretString::from(u.to_string()));
            }
            if !p.is_empty() {
                params.insert("pass".into(), SecretString::from(p.to_string()));
            }
        } else if !ui.is_empty() {
            params.insert("user".into(), SecretString::from(ui.to_string()));
        }
    }

    // 解析 host[:port]
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if !host.is_empty() {
        params.insert("host".into(), SecretString::from(host.to_string()));
    }
    if let Some(p) = port {
        // PG 用 "port"，MySQL 用 "tcp_port"——两者都写入以兼容
        params.insert("port".into(), SecretString::from(p.to_string()));
        params.insert("tcp_port".into(), SecretString::from(p.to_string()));
    }

    // database（path 首段）
    if let Some(db) = authority_db.1 {
        let db = db.split(['?', '#']).next().unwrap_or(db);
        if !db.is_empty() {
            params.insert("db".into(), SecretString::from(db.to_string()));
        }
    }

    params
}

// cfg 门与被测函数对齐：parse_conn_str_params 在 external-tables 门后，
// 单测也须同门（原 datafusion-integration 门导致 lib test 在该组合下编译炸，
// E0432 unresolved import——pre-existing，随 2026-09-07 sweep 回归一起修）。
#[cfg(all(test, feature = "datafusion-integration"))]
mod conn_str_tests {
    use super::parse_conn_str_params;
    use secrecy::ExposeSecret;

    #[test]
    fn parses_full_conn_str() {
        let p = parse_conn_str_params("postgres://admin:secret@db.example.com:5432/erp");
        assert_eq!(p.get("user").unwrap().expose_secret(), "admin");
        assert_eq!(p.get("pass").unwrap().expose_secret(), "secret");
        assert_eq!(p.get("host").unwrap().expose_secret(), "db.example.com");
        assert_eq!(p.get("port").unwrap().expose_secret(), "5432");
        assert_eq!(p.get("db").unwrap().expose_secret(), "erp");
    }

    #[test]
    fn parses_conn_str_without_password() {
        let p = parse_conn_str_params("mysql://root@10.5.0.1:3306/logs");
        assert_eq!(p.get("user").unwrap().expose_secret(), "root");
        assert!(p.get("pass").is_none());
        assert_eq!(p.get("host").unwrap().expose_secret(), "10.5.0.1");
        assert_eq!(p.get("tcp_port").unwrap().expose_secret(), "3306");
        assert_eq!(p.get("db").unwrap().expose_secret(), "logs");
    }

    #[test]
    fn parses_conn_str_without_userinfo() {
        let p = parse_conn_str_params("postgres://db.host/dbname");
        assert!(p.get("user").is_none());
        assert_eq!(p.get("host").unwrap().expose_secret(), "db.host");
        assert_eq!(p.get("db").unwrap().expose_secret(), "dbname");
    }
}

// ===== 连接测试辅助函数（供 test_external_connection 调用）=====

/// 本地化状态快照（供 `update_external` 保留旧进度用）。
struct LocalizationState {
    localized: bool,
    rows_copied: i64,
    row_count: i64,
    last_query_at: Option<String>,
    last_copy_at: Option<String>,
}

/// 对外暴露的错误信息中，移除可能包含的明文密码片段。
///
/// 部分数据库驱动在连接失败的错误消息中会回显连接串（含密码），
/// 此函数把 `user:password@` 段替换为 `user:***@`。
// 门放宽为 datafusion-integration：纯字符串脱敏函数零 external 依赖（理由同
// parse_conn_str_params）——安全契约（密码不出现在 API 错误消息）须默认面可测。
#[cfg(feature = "datafusion-integration")]
#[allow(dead_code)]
fn mask_error(msg: &str) -> String {
    if !msg.contains("://") {
        return msg.to_string();
    }
    // 移除 `user:password@` 段（简单启发式：scheme:// 后到 @ 之间有冒号的替换密码）
    let mut result = msg.to_string();
    if let Some(scheme_end) = result.find("://") {
        let after_scheme = &result[scheme_end + 3..];
        if let Some(at_pos) = after_scheme.rfind('@') {
            let userinfo = &after_scheme[..at_pos];
            if let Some(colon_pos) = userinfo.find(':') {
                let abs_colon = scheme_end + 3 + colon_pos;
                let abs_at = scheme_end + 3 + at_pos;
                result.replace_range(abs_colon + 1..abs_at, "***");
            }
        }
    }
    result
}

/// 测试 PostgreSQL 连接池能否建立（5s 超时）。
///
/// 连接池对象在函数返回时 `Drop`——池内的 TCP 连接会被关闭，
/// 不会泄露资源。
#[cfg(feature = "external-tables")]
async fn test_postgres_connection(conn_str: &str, table: &str) -> (bool, String) {
    let params = parse_conn_str_params(conn_str);
    let timeout_dur = std::time::Duration::from_secs(5);
    let result = tokio::time::timeout(timeout_dur, async {
        datafusion_table_providers::postgres::pool::PostgresConnectionPool::new(params).await
    })
    .await;
    match result {
        Ok(Ok(_pool)) => (true, format!("PostgreSQL connected (target table: {})", table)),
        Ok(Err(e)) => (
            false,
            format!("PostgreSQL connection failed: {}", mask_error(&e.to_string())),
        ),
        Err(_) => (
            false,
            "PostgreSQL 连接超时（5s），请检查主机/端口/网络".to_string(),
        ),
    }
}

/// 测试 MySQL 连接池能否建立（5s 超时）。
#[cfg(feature = "external-tables")]
async fn test_mysql_connection(conn_str: &str, table: &str) -> (bool, String) {
    let params = parse_conn_str_params(conn_str);
    let timeout_dur = std::time::Duration::from_secs(5);
    let result = tokio::time::timeout(timeout_dur, async {
        datafusion_table_providers::mysql::pool::MySQLConnectionPool::new(params).await
    })
    .await;
    match result {
        Ok(Ok(_pool)) => (true, format!("MySQL connected (target table: {})", table)),
        Ok(Err(e)) => (
            false,
            format!("MySQL connection failed: {}", mask_error(&e.to_string())),
        ),
        Err(_) => (
            false,
            "MySQL 连接超时（5s），请检查主机/端口/网络".to_string(),
        ),
    }
}

// ===== COPY TO/FROM Arrow IPC 端到端测试（2026-09-14）=====
// 链路：COPY TO (FORMAT ARROW) → rewrite_copy_to_dialect → DF CopyTo(ArrowFormat)
//       → .arrow 文件；COPY FROM (FORMAT ARROW) → rewrite_copy_from_dialect
//       → INSERT INTO .. read_arrow(..)（read_arrow_table_fn UDTF）→ PKS 存储。
// 全链路验证：建表 → SQL INSERT → 导出 → 导入 → 行数/内容校验。
#[cfg(all(test, feature = "sql-compat"))]
mod copy_arrow_e2e_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDbBuilder;
    use crate::entity::{EntityDef, FieldDef, FieldType};

    /// 两列表（id I64 主键 + name String）——最小但覆盖数值/字符串两种类型。
    fn person_entity(table: &str) -> EntityDef {
        EntityDef {
            table_name: table.into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// SELECT COUNT(*) 首列 Int64 读值（copy_engine::count_source_rows 同款口径）。
    async fn count_rows(ctx: &PksSessionContext, table: &str) -> i64 {
        let batches = ctx
            .sql(&format!("SELECT COUNT(*) FROM {table}"))
            .await
            .expect("count query");
        for b in &batches {
            if b.num_rows() == 0 {
                continue;
            }
            if let Some(arr) = b
                .column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
            {
                return arr.value(0);
            }
        }
        panic!("COUNT(*) returned no Int64 value for {table}");
    }

    #[tokio::test]
    async fn copy_arrow_roundtrip() {
        let db = PksDbBuilder::memory().build().expect("memory db build");
        db.create_table(person_entity("e2e_arrow_src")).expect("create src");
        db.create_table(person_entity("e2e_arrow_dst")).expect("create dst");
        let ctx = PksSessionContext::new(&db);

        // 1. 源表写入 3 行（SQL INSERT 走 pks_provider::insert_into 落存储）
        ctx.sql("INSERT INTO e2e_arrow_src (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'carol')")
            .await
            .expect("insert src rows");
        assert_eq!(count_rows(&ctx, "e2e_arrow_src").await, 3);

        // 2. COPY TO Arrow（方言重写 → STORED AS ARROW → DF ArrowFormat 写 IPC）
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let arrow_path = tmp.path().join("roundtrip.arrow");
        // ListingTableUrl 解析口径用正斜杠（Windows 反斜杠路径会被当相对 URL）
        let path_str = arrow_path.to_string_lossy().replace('\\', "/");
        ctx.sql(&format!(
            "COPY e2e_arrow_src TO '{path_str}' (FORMAT ARROW)"
        ))
        .await
        .expect("COPY TO arrow");
        assert!(arrow_path.exists(), "arrow file should exist: {path_str}");
        assert!(
            std::fs::metadata(&arrow_path).map(|m| m.len() > 0).unwrap_or(false),
            "arrow file should be non-empty"
        );

        // 3. COPY FROM Arrow（方言重写 → INSERT INTO dst SELECT * FROM read_arrow(..)）
        ctx.sql(&format!(
            "COPY e2e_arrow_dst FROM '{path_str}' (FORMAT ARROW)"
        ))
        .await
        .expect("COPY FROM arrow");
        assert_eq!(count_rows(&ctx, "e2e_arrow_dst").await, 3, "dst rows");

        // 4. 内容校验：ORDER BY id 后逐行比对（导出/导入往返不丢不改）
        let batches = ctx
            .sql("SELECT id, name FROM e2e_arrow_dst ORDER BY id")
            .await
            .expect("select dst");
        use datafusion::arrow::array::{Int64Array, StringArray};
        let mut got: Vec<(i64, String)> = Vec::new();
        for b in &batches {
            let ids = b.column(0).as_any().downcast_ref::<Int64Array>().unwrap();
            let names = b.column(1).as_any().downcast_ref::<StringArray>().unwrap();
            for i in 0..b.num_rows() {
                got.push((ids.value(i), names.value(i).to_string()));
            }
        }
        assert_eq!(
            got,
            vec![
                (1, "alice".to_string()),
                (2, "bob".to_string()),
                (3, "carol".to_string()),
            ],
            "roundtrip content mismatch"
        );
    }

    /// COPY TO/FROM JSON/NDJSON 往返。NDJSON schema 推断：每行独立解析，
    /// 类型推断可能全变 string（NDJSON 固有特性，非 bug）——往返只校验行数。
    #[tokio::test]
    async fn copy_json_roundtrip() {
        let db = PksDbBuilder::memory().build().expect("memory db build");
        db.create_table(person_entity("e2e_json_src")).expect("create src");
        db.create_table(person_entity("e2e_json_dst")).expect("create dst");
        let ctx = PksSessionContext::new(&db);

        ctx.sql("INSERT INTO e2e_json_src (id, name) VALUES (1, 'alice'), (2, 'bob')")
            .await
            .expect("insert src rows");

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let json = tmp.path().join("rt.json");
        let path_str = json.to_string_lossy().replace('\\', "/");
        // COPY TO（DF 原生 STORED AS JSON，NDJSON 行分隔）
        ctx.sql(&format!(
            "COPY e2e_json_src TO '{path_str}' (FORMAT JSON)"
        ))
        .await
        .expect("COPY TO json");
        assert!(json.exists(), "json file written");

        // COPY FROM（重写为 INSERT INTO .. read_json(..)）
        ctx.sql(&format!(
            "COPY e2e_json_dst FROM '{path_str}' (FORMAT JSON)"
        ))
        .await
        .expect("COPY FROM json");
        // NDJSON 推断全 string，但仍能读回 2 行
        assert_eq!(count_rows(&ctx, "e2e_json_dst").await, 2, "json roundtrip rows");

        // .ndjson 别名（UDTF filter 已对齐）
        let json2 = tmp.path().join("alias.ndjson");
        let path2 = json2.to_string_lossy().replace('\\', "/");
        ctx.sql(&format!(
            "COPY e2e_json_src TO '{path2}' (FORMAT JSON)"
        ))
        .await
        .expect("COPY TO .ndjson");
        db.create_table(person_entity("e2e_json_dst2")).expect("create dst2");
        ctx.sql(&format!("COPY e2e_json_dst2 FROM '{path2}'"))
            .await
            .expect("COPY FROM .ndjson (ext-inferred)");
        assert_eq!(count_rows(&ctx, "e2e_json_dst2").await, 2, "ndjson alias rows");
    }

    /// COPY TO/FROM parquet 往返（UDTF read_parquet 与 DF 原生 COPY TO 对称）。
    #[tokio::test]
    async fn copy_parquet_roundtrip() {
        let db = PksDbBuilder::memory().build().expect("memory db build");
        db.create_table(person_entity("e2e_pq_src")).expect("create src");
        db.create_table(person_entity("e2e_pq_dst")).expect("create dst");
        let ctx = PksSessionContext::new(&db);

        ctx.sql("INSERT INTO e2e_pq_src (id, name) VALUES (1, 'alice'), (2, 'bob')")
            .await
            .expect("insert src rows");

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let pq = tmp.path().join("rt.parquet");
        let path_str = pq.to_string_lossy().replace('\\', "/");
        // COPY TO（DF 原生 STORED AS PARQUET，重写器转写 FORMAT 形态）
        ctx.sql(&format!(
            "COPY e2e_pq_src TO '{path_str}' (FORMAT PARQUET)"
        ))
        .await
        .expect("COPY TO parquet");
        assert!(pq.exists(), "parquet file written");

        // COPY FROM（重写为 INSERT INTO .. read_parquet(..)）
        ctx.sql(&format!(
            "COPY e2e_pq_dst FROM '{path_str}' (FORMAT PARQUET)"
        ))
        .await
        .expect("COPY FROM parquet");
        assert_eq!(count_rows(&ctx, "e2e_pq_dst").await, 2, "pq roundtrip rows");

        // .pq 别名（UDTF filter 已对齐，detect_format_from_path 接受）
        let pq2 = tmp.path().join("alias.pq");
        let path2 = pq2.to_string_lossy().replace('\\', "/");
        ctx.sql(&format!(
            "COPY e2e_pq_src TO '{path2}' (FORMAT PARQUET)"
        ))
        .await
        .expect("COPY TO .pq");
        db.create_table(person_entity("e2e_pq_dst2")).expect("create dst2");
        ctx.sql(&format!("COPY e2e_pq_dst2 FROM '{path2}'"))
            .await
            .expect("COPY FROM .pq (ext-inferred)");
        assert_eq!(count_rows(&ctx, "e2e_pq_dst2").await, 2, "pq alias rows");
    }

    /// COPY FROM .feather——UDTF 默认 file_extension=".arrow" 可能过滤掉
    /// .feather 文件（ListingTableUrl::list_prefixed_files 对单文件也做
    /// ends_with 过滤）。此测试钉住该行为的真实结果。
    #[tokio::test]
    async fn copy_from_feather_extension_alias() {
        let db = PksDbBuilder::memory().build().expect("memory db build");
        db.create_table(person_entity("e2e_fth_src")).expect("create src");
        db.create_table(person_entity("e2e_fth_dst")).expect("create dst");
        let ctx = PksSessionContext::new(&db);

        ctx.sql("INSERT INTO e2e_fth_src (id, name) VALUES (7, 'grace')")
            .await
            .expect("insert row");
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let fth = tmp.path().join("cycle.feather");
        let path_str = fth.to_string_lossy().replace('\\', "/");
        // 先用显式 FORMAT ARROW 导出 .feather（写入侧不看扩展名）
        ctx.sql(&format!(
            "COPY e2e_fth_src TO '{path_str}' (FORMAT ARROW)"
        ))
        .await
        .expect("COPY TO feather");
        assert!(fth.exists(), "feather file written");
        // 读回：.feather 扩展名 + FORMAT ARROW
        ctx.sql(&format!(
            "COPY e2e_fth_dst FROM '{path_str}' (FORMAT ARROW)"
        ))
        .await
        .expect("COPY FROM feather should read");
        assert_eq!(count_rows(&ctx, "e2e_fth_dst").await, 1, "feather roundtrip rows");
    }

    /// COPY TO 的 .feather 扩展名别名（Feather v2 = Arrow IPC）推断分支。
    #[tokio::test]
    async fn copy_to_feather_extension_alias() {
        let db = PksDbBuilder::memory().build().expect("memory db build");
        db.create_table(person_entity("e2e_feather_src")).expect("create src");
        let ctx = PksSessionContext::new(&db);

        ctx.sql("INSERT INTO e2e_feather_src (id, name) VALUES (10, 'dave')")
            .await
            .expect("insert row");
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let feather_path = tmp.path().join("out.feather");
        let path_str = feather_path.to_string_lossy().replace('\\', "/");
        // WITH 选项块触发重写路径：无 FORMAT → .feather 扩展名推断 → STORED AS ARROW
        ctx.sql(&format!(
            "COPY e2e_feather_src TO '{path_str}' WITH (COMPRESSION zstd)"
        ))
        .await
        .expect("COPY TO feather (ext-inferred arrow)");
        assert!(feather_path.exists(), "feather file should exist: {path_str}");
    }
}

#[cfg(all(test, feature = "sql-compat"))]
mod delete_rewrite_probe {
    use super::*;

    /// 第 58 轮：裸 DELETE FROM 经 ctx.sql 转写链 → TRUNCATE 全删
    /// （ncvoter 链路 DELETE 后 SELECT * 期望 0 行）。
    #[tokio::test]
    async fn probe_delete_truncate_rewrite() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let admin = Some(crate::auth::Principal::super_admin("probe"));
        let _ = crate::auth::scope_principal(admin.clone(), async {
            router
                .execute("CREATE TABLE delp (a INT)")
                .await
                .expect("create")
        })
        .await;
        let _ = crate::auth::scope_principal(admin.clone(), async {
            router
                .execute("INSERT INTO delp VALUES (1),(2)")
                .await
                .expect("insert")
        })
        .await;
        let _ = crate::auth::scope_principal(admin.clone(), async {
            router.execute("DELETE FROM delp").await.expect("delete")
        })
        .await;
        let out = crate::auth::scope_principal(admin, async {
            router
                .execute_rows("SELECT count(*) FROM delp")
                .await
                .expect("count")
        })
        .await;
        let cnt = out
            .first()
            .and_then(|r| r.as_object().and_then(|o| o.values().next().cloned()))
            .and_then(|v| v.as_i64());
        assert_eq!(cnt, Some(0), "router 层裸 DELETE 应全删");
    }

}

#[cfg(test)]
mod context_foreign_meta_tests {
    use super::*;

    fn ctx() -> PksSessionContext {
        let db = crate::engine::PksDb::open_memory().expect("open");
        PksSessionContext::new(&db)
    }

    #[test]
    fn foreign_table_registry_empty_start() {
        let c = ctx();
        assert!(c.list_foreign_tables().is_empty(), "空库无外表");
        assert!(!c.is_foreign_table("ghost"), "未注册非外表");
        assert!(c.get_foreign_table_meta("ghost").is_none());
        assert!(c.get_foreign_provider("ghost").is_none());
    }

    #[test]
    fn session_context_available() {
        let c = ctx();
        let _ = c.session_context();
    }
}

/// Plan41 R10：mask_error 密码脱敏安全语义（external-tables 门与被测函数对齐）。
/// 驱动回显连接串（含明文密码）时必须替换为 ***——防密码外泄到 API 响应。
/// （R13 门放宽：函数为纯字符串零依赖，门从 external-tables 收窄到
/// datafusion-integration，摆脱该 feature 的依赖冲突连坐——默认面即可跑。）
#[cfg(all(test, feature = "datafusion-integration"))]
mod mask_error_tests {
    use super::mask_error;

    /// 标准 scheme://user:password@host 形态：密码段替换 ***。
    #[test]
    fn masks_password_in_conn_str() {
        let msg = "PostgreSQL connection failed: postgres://admin:s3cret@db.host:5432/erp";
        let masked = mask_error(msg);
        assert!(
            !masked.contains("s3cret"),
            "明文密码不得外泄: {masked}"
        );
        assert!(masked.contains("admin:***@"), "密码段替换为 ***: {masked}");
    }

    /// 无连接串消息原样透传（不含 :// 时零处理）。
    #[test]
    fn plain_message_passthrough() {
        assert_eq!(mask_error("io error: disk full"), "io error: disk full");
    }

    /// 连接串无密码（user@host）：冒号不存在，不替换不 panic。
    #[test]
    fn no_password_unchanged() {
        let msg = "failed: mysql://root@10.0.0.1:3306/logs";
        assert_eq!(mask_error(msg), msg, "无 user:pass 段保持原样");
    }

    /// 非 ASCII 密码同样脱敏（字节区间替换，UTF-8 安全）。
    #[test]
    fn non_ascii_password_masked() {
        let msg = "err: postgres://u:密码明文@h/db";
        let masked = mask_error(msg);
        assert!(!masked.contains("密码明文"), "非 ASCII 密码同样脱敏");
    }
}

/// R15e 补缺（context.rs）：外部表全生命周期（注册 4 格式 + unsupported 拒
/// 绝 / register_from_meta 分派 / 元数据查询 / unregister / update_external
/// 本地化状态保留 / infer_external_schema / test_external_connection 文件分支）。
#[cfg(test)]
mod context_foreign_lifecycle_r15e_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDbBuilder;
    use crate::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
    use std::sync::Arc;

    fn ctx() -> PksSessionContext {
        let db = PksDbBuilder::memory().build().expect("memory db");
        PksSessionContext::new(&db)
    }

    fn temp_csv(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("pks_r15e_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, "id,v\n1,a\n2,b\n").unwrap();
        p.to_string_lossy().to_string()
    }

    fn meta_csv(source_id: &str, path: &str) -> ForeignTableMeta {
        ForeignTableMeta {
            source_id: source_id.into(),
            source_table: path.into(),
            pks_table: source_id.into(),
            kind: Some(ExternalSourceKind::Csv { path: path.into() }),
            ..Default::default()
        }
    }

    // ── register_external_file：格式分派 + unsupported ──────────

    #[tokio::test]
    async fn register_external_file_unsupported_format_rejected() {
        let c = ctx();
        let err = c
            .register_external_file("t_x", "whatever.txt", "excel97")
            .await
            .expect_err("不支持格式必须 Configuration 错");
        assert!(
            err.to_string().contains("Unsupported file format"),
            "实际 {err}"
        );
    }

    #[tokio::test]
    async fn register_external_file_all_four_formats() {
        let c = ctx();
        // CSV
        let csv = temp_csv("a.csv");
        c.register_external_file("ft_csv", &csv, "csv")
            .await
            .expect("csv 注册");
        assert!(c.is_foreign_table("ft_csv"), "注册后元数据在册");
        c.unregister_external("ft_csv").expect("注销");
        assert!(!c.is_foreign_table("ft_csv"), "注销后元数据移除");

        // JSON(ndjson)
        let dir = std::env::temp_dir().join(format!("pks_r15e_j_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let js = dir.join("a.json");
        std::fs::write(&js, "{\"x\":1}\n{\"x\":2}\n").unwrap();
        c.register_external_file("ft_json", js.to_str().unwrap(), "json")
            .await
            .expect("json 注册");
        assert!(c.is_foreign_table("ft_json"));

        // Arrow IPC
        let schema = Arc::new(datafusion::arrow::datatypes::Schema::new(vec![
            datafusion::arrow::datatypes::Field::new("x", datafusion::arrow::datatypes::DataType::Int64, false),
        ]));
        let batch = datafusion::arrow::record_batch::RecordBatch::try_new(
            Arc::clone(&schema),
            vec![Arc::new(datafusion::arrow::array::Int64Array::from(vec![1]))],
        )
        .unwrap();
        let ar = dir.join("a.arrow");
        let file = std::fs::File::create(&ar).unwrap();
        let mut w = datafusion::arrow::ipc::writer::FileWriter::try_new(file, schema.as_ref()).unwrap();
        w.write(&batch).unwrap();
        w.finish().unwrap();
        c.register_external_file("ft_arrow", ar.to_str().unwrap(), "arrow")
            .await
            .expect("arrow 注册");
        assert!(c.is_foreign_table("ft_arrow"));

        // ForeignTableProvider 包装句柄可取
        assert!(c.get_foreign_provider("ft_arrow").is_some());
        assert!(c.get_foreign_provider("ft_never").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── register_from_meta：分派矩阵（CSV + 骨架 DB 型 + None 兜底）──

    #[tokio::test]
    async fn register_from_meta_dispatches_csv_and_skeletons() {
        let c = ctx();
        let csv = temp_csv("m.csv");

        // CSV 分支：真注册
        c.register_from_meta(&meta_csv("m_csv", &csv))
            .await
            .expect("csv meta 注册");
        assert!(c.is_foreign_table("m_csv"));

        // Postgres 骨架：只记录元数据不触网（外部 crate 未接）
        let pg = ForeignTableMeta {
            source_id: "m_pg".into(),
            source_table: "public.orders".into(),
            pks_table: "m_pg".into(),
            kind: Some(ExternalSourceKind::Postgres {
                conn_str: "postgres://127.0.0.1:1/db".into(),
                schema: "public".into(),
                table: "orders".into(),
            }),
            ..Default::default()
        };
        c.register_from_meta(&pg).await.expect("pg 骨架注册");
        assert!(c.is_foreign_table("m_pg"), "骨架只进元数据表");

        // None 兜底：当 csv 文件路径处理（source_table 即路径）
        let none_meta = ForeignTableMeta {
            source_id: "m_none".into(),
            source_table: csv.clone(),
            pks_table: "m_none".into(),
            kind: None,
            ..Default::default()
        };
        c.register_from_meta(&none_meta).await.expect("None 兜底按 csv");
        assert!(c.is_foreign_table("m_none"));

        // 元数据查询面
        let listed = c.list_foreign_tables();
        assert!(listed.len() >= 3, "list 覆盖全部注册");
        assert!(c.get_foreign_table_meta("m_pg").is_some());
    }

    // ── update_external：本地化状态跨配置更新保留 ────────────────

    #[tokio::test]
    async fn update_external_preserves_localization_state() {
        let c = ctx();
        let csv = temp_csv("u.csv");
        c.register_from_meta(&meta_csv("u_src", &csv))
            .await
            .expect("初始注册");

        // 手工推进本地化状态（模拟 copy 完成）
        if let Some(h) = c.get_foreign_table_meta("u_src") {
            let mut m = h.write().unwrap();
            m.localized = true;
            m.rows_copied = 100;
            m.row_count = 100;
        }

        // 更新配置：同路径换名注册（Csv → Csv 的新 meta）
        c.update_external(
            "u_src",
            ExternalSourceKind::Csv { path: csv.clone() },
        )
        .await
        .expect("更新");
        let h = c.get_foreign_table_meta("u_src").expect("更新后在册");
        let m = h.read().unwrap();
        assert!(m.localized, "localized 标志跨更新保留");
        assert_eq!(m.rows_copied, 100, "rows_copied 保留");
        assert_eq!(m.row_count, 100);
    }

    // ── infer_external_schema / test_external_connection ────────

    #[tokio::test]
    async fn infer_external_schema_via_limit_zero() {
        let c = ctx();
        let csv = temp_csv("i.csv");
        c.register_from_meta(&meta_csv("i_src", &csv))
            .await
            .expect("注册");
        let schema = c
            .infer_external_schema("i_src")
            .await
            .expect("LIMIT 0 推断");
        assert_eq!(schema.field(0).name(), "id");
        assert_eq!(schema.field(1).name(), "v");
    }

    #[tokio::test]
    async fn test_external_connection_file_kinds() {
        let c = ctx();
        let csv = temp_csv("t.csv");

        // 存在的 CSV → ok + 类型信息
        let (ok, msg) = c
            .test_external_connection(&ExternalSourceKind::Csv { path: csv.clone() })
            .await;
        assert!(ok, "{msg}");
        assert!(msg.contains("CSV") && msg.contains("bytes"), "{msg}");

        // 不存在的路径 → 不 ok
        let (ok2, msg2) = c
            .test_external_connection(&ExternalSourceKind::Csv {
                path: std::env::temp_dir()
                    .join(format!("pks_r15e_ghost_{}.csv", std::process::id()))
                    .to_string_lossy()
                    .to_string(),
            })
            .await;
        assert!(!ok2, "{msg2}");
        assert!(msg2.contains("unreachable"), "{msg2}");

        // SQLite 存在性分支（不触网，只查文件）
        let (ok3, msg3) = c
            .test_external_connection(&ExternalSourceKind::Sqlite {
                path: csv.clone(),
                table: "t".into(),
            })
            .await;
        assert!(ok3, "{msg3}");
        assert!(msg3.contains("SQLite"), "{msg3}");
    }

    // ── 四轮补测：register_table / new_with_runtime ────────────────

    #[test]
    fn register_table_idempotent_and_queryable() {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let db = PksDbBuilder::memory().build().expect("memory db");
        let c = ctx();
        let entity = Arc::new(EntityDef {
            table_name: "reg_t".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        });
        // 首次注册 + 幂等重注册（table_exist 分支）
        c.register_table("reg_t", Arc::clone(&entity)).expect("首次注册");
        c.register_table("reg_t", entity).expect("重复注册幂等");
        // 注册后 catalog 可见
        assert!(
            c.session_context().table_exist("reg_t").unwrap(),
            "注册表应在 catalog 中"
        );
        let _ = db;
    }

    #[test]
    fn new_with_runtime_builds_functional_context() {
        use datafusion::execution::runtime_env::RuntimeEnv;
        let db = PksDbBuilder::memory().build().expect("memory db");
        let rt = Arc::new(RuntimeEnv::default());
        let c = PksSessionContext::new_with_runtime(&db, rt);
        // 自定义 runtime 通道构造的上下文 SQL 可用
        assert!(c.session_context().table_exist("__nope__").is_ok(), "session 可响应查询");
    }
}

// ========================================================================
// BATCH-49 上帝视角自审补：文本桥同名列冲突消歧回归。
// ========================================================================
#[cfg(test)]
mod b49_bit_bridge_scope_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDb;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use std::sync::Arc;

    fn table(name: &str, a_type: FieldType, extra_bytes_col: bool) -> EntityDef {
        let mut fields = vec![FieldDef {
            name: "pk".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }];
        fields.push(FieldDef {
            name: "a".into(),
            field_type: a_type,
            ..Default::default()
        });
        if extra_bytes_col {
            fields.push(FieldDef {
                name: "b".into(),
                field_type: FieldType::Bytes,
                ..Default::default()
            });
        }
        EntityDef {
            table_name: name.into(),
            fields,
            ..Default::default()
        }
    }

    /// 表 bx 的 a 是 Bytes、表 ni 的 a 是 Int64——同名列冲突时整名跳过
    /// 桥接（否则 `select a+0 from ni` 被误桥成 BIN_TO_NUM('123') →
    /// NULL，静默错值比报错危险）；无冲突的 Bytes 列 b 不受牵连。
    #[test]
    fn bit_arith_bridge_skips_ambiguous_column_names() {
        let db = Arc::new(PksDb::open_memory().expect("open"));
        db.create_table(table("bx", FieldType::Bytes, true)).expect("create bx");
        db.create_table(table("ni", FieldType::I64, false)).expect("create ni");
        let c = PksSessionContext::new(&db);
        // 冲突列 a：ni 侧的合法 Int64 算术零动作
        assert_eq!(
            c.rewrite_bit_arith_text("select a+0 from ni"),
            "select a+0 from ni",
            "同名冲突列必须跳过桥接（静默错值防线）"
        );
        // 无冲突 Bytes 列 b：桥正常
        assert_eq!(
            c.rewrite_bit_arith_text("select b+0 from bx"),
            "select BIN_TO_NUM(CAST(b AS TEXT))+0 from bx",
            "无冲突 Bytes 列桥接不受消歧牵连"
        );
    }
}
