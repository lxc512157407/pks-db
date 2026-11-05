//! 会话执行面（自 context.rs 1:1 下沉）：register_all / sql / sql_dataframe / session_context 访问。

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

use super::PksSessionContext;

impl PksSessionContext {

    pub fn register_all(&self) -> datafusion::common::Result<()> {
        // pg_catalog 目录表（plan63 批 B，2026-10-12）：裸名注册、每 SQL 前
        // 从 entity_graph 现算重建（register_table 替换语义强制新鲜；共享
        // catalog 下 DDL 后目录自动对齐）。用户表注册路径零变化。
        super::pg_catalog_ext::register_pg_catalog(&self.ctx, &self.entity_graph, &self.sequences);
        for entry in self.entity_graph.iter() {
            if self.ctx.table_exist(entry.key())? {
                continue;
            }
            let entity = Arc::new(entry.value().clone());
            // plan64 切片5：带 ANALYZE 统计注册表构造（statistics() 列级填充）。
            // plan64 切片3b：接入会话事务 overlay 通道（JOIN 读己写——
            // provider scan 合并本事务 pending 行）。
            let mut provider = PksTableProvider::with_stats(
                Arc::clone(&self.storage),
                entry.key(),
                entity,
                Some(Arc::clone(&self.table_stats)),
            );
            if let Some(exec) = self.executor() {
                let overlay_fn: Arc<dyn Fn() -> Option<String> + Send + Sync> = {
                    let lock = Arc::clone(&self.txn_overlay_arc());
                    Arc::new(move || lock.read().clone())
                };
                provider = provider.with_txn_overlay(overlay_fn, Arc::clone(exec));
            }
            let provider = provider;
            let _replaced = self.ctx.register_table(
                entry.key().to_string(),
                Arc::new(provider) as Arc<dyn TableProvider>,
            )?;
        }
        // BATCH-93：序列注册进 DF catalog——PG 语义下序列是可查询关系
        // （last_value/log_cnt/is_called 三列），视图可基于序列创建
        // （updatable_views.slt ro_view19 实锚：此前 `SELECT * FROM uv_seq`
        // 报 table not found，连带同语句块的 ro_view20 创建也不执行）。
        // 每 SQL 前重建（nextval 后 last_value 新鲜）；与实体表同名时让位
        // （PG 同 schema 不允许表/序列重名）。
        for entry in self.sequences.iter() {
            self.register_sequence_relation(entry.key())?;
        }
        Ok(())
    }

    /// 把单个序列注册进 DF catalog（可查询关系：last_value/log_cnt/is_called）。
    /// 与实体表同名时让位。`register_all` 全量重建与 ALTER SEQUENCE 改名后
    /// 单点重注册共用此方法（同一注册形态，避免两处漂移）。
    pub(crate) fn register_sequence_relation(
        &self,
        name: &str,
    ) -> datafusion::common::Result<()> {
        if self.entity_graph.contains_key(name) {
            return Ok(());
        }
        let Some(def) = self.sequences.get(name).map(|e| e.value().clone()) else {
            return Ok(());
        };
        use datafusion::arrow::array::{BooleanArray, Int64Array};
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use datafusion::arrow::record_batch::RecordBatch;
        use datafusion::catalog::MemTable;
        // PG 语义：last_value = 最近返回的值（未取过则为 START）；
        // is_called = 是否已返回过 last_value；log_cnt 为 WAL 预写计数
        // （PKS 无对应内核，诚实零值）。
        let last_value = def.last.unwrap_or(def.start);
        let is_called = def.last.is_some();
        let schema = Arc::new(Schema::new(vec![
            Field::new("last_value", DataType::Int64, false),
            Field::new("log_cnt", DataType::Int64, false),
            Field::new("is_called", DataType::Boolean, false),
        ]));
        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![
                Arc::new(Int64Array::from(vec![last_value])),
                Arc::new(Int64Array::from(vec![0i64])),
                Arc::new(BooleanArray::from(vec![is_called])),
            ],
        )?;
        let table = MemTable::try_new(schema, vec![vec![batch]])?;
        let _ = self.ctx.deregister_table(name);
        self.ctx
            .register_table(name, Arc::new(table) as Arc<dyn TableProvider>)?;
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
                        tracing::warn!(table = %entry.key(), "foreign table meta lock poisoned, skip re-register");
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
                    tracing::warn!(table = %name, error = %e, "table_exist check failed, skip re-register");
                    continue;
                }
            }
            tracing::info!(table = %name, source_id = %meta.source_id, "restart recovery: re-register foreign table into catalog");
            if let Err(e) = self.register_from_meta(&meta).await {
                tracing::warn!(
                    table = %name,
                    error = %e,
                    "foreign table re-register failed (ignored, federation unavailable for this table)"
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
            // 批次三：PG SIMILAR 子串 / `SIMILAR TO` 运算符改写到 pks_substring_similar /
            // pks_substring_regex / pks_similar_to UDF（DF 原生不识别 SIMILAR 语法）。
            // 必须挂链首——其下的 rewrite_from_file_literal / copy_*_dialect /
            // read_csv_args 会把 `FROM '字面量'` 误识为文件读改写为 read_csv(...)，
            // 若不先抽走 SUBSTRING(... FROM 'p' FOR 'e') / `x SIMILAR TO y`，这些
            // FROM-文件改写会把 SUBSTRING 的 FROM 字面量一并劫持成 read_csv（语料
            // strings.slt:311/374/379/384 实锤）。与 parse_sql 第四级-f4 同源。
            let s = crate::sql_compat::parser::rewrite_substring_similar::rewrite_substring_similar(&s);
            // 批次二：含反向引用 / lookaround 的 ~ 族正则表达式改写到 pks_regex_match
            // UDF（fancy-regex 引擎）。必须与 parse_sql 第四级-④j 同源挂入执行链——
            // 此前只挂 parse_sql 路由链，执行态（ctx.sql 重解析原串）不重放 → 带
            // 反向引用的 `~`（语料 regex.slt:5/10/15..55、342、399-475）撞 DF 原生
            // regex::Regex 报 "Regular expression did not compile"。仅命中此类模式，
            // 其余 `~` 保持原样走 DF 内建快路径（零回归）。
            let s = crate::sql_compat::parser::rewrite_backref_regex::rewrite_backref_regex(&s);
            let s = crate::sql_compat::parser::rewrite_table_function_column_aliases(&s);
            // 窗口帧 EXCLUDE 手术（gap-map §仍缺-1）：sqlparser 0.62/DF 54 均不认
            // EXCLUDE 尾段——不解除则本管道内依赖 parse 的后续改写（order_by_all
            // 等）连同 DF 兜底解析全部失败。可改写形态差分改写（NO OTHERS 剥段 /
            // SUM·COUNT·AVG full−peer(+self)），ROWS 帧等其余形态原样返回零扰动
            // （诚实拒绝 = DF 报真实 ParserError）。挂在 order_by_all 之前：后者
            // 内嵌 parse_sql 往返，EXCLUDE 在场时其 parse 必败改写失效
            let s = crate::sql_compat::parser::rewrite_frame_exclude(&s);
            // 剥聚合内 ORDER BY（2026-10-14，duckdb group_by.test panic 根修）：
            // DF 55.1 把 count(x ORDER BY y) 的 ORDER BY 表达式作为附加参数传
            // count → GroupsAccumulator 断言 panic（进程级不可 catch）。挂在
            // order_by_all 之前：后者内嵌 parse_sql 往返，须先剥干净。
            let s = crate::sql_compat::parser::rewrite_strip_agg_order_by(&s);
            let s = crate::sql_compat::parser::rewrite_order_by_all(&s);
            let s = crate::sql_compat::parser::rewrite_bare_from(&s);
            // 顶层 TABLE t → SELECT * FROM t（BATCH-103，与 parse_sql 同源）
            let s = crate::sql_compat::parser::rewrite_bare_table(&s);
            let s = crate::sql_compat::parser::rewrite_empty_in_list(&s);
            let s = crate::sql_compat::parser::rewrite_bare_delete_to_truncate(&s);
            let s = crate::sql_compat::parser::rewrite_from_file_literal(&s);
            let s = crate::sql_compat::parser::rewrite_copy_to_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_copy_from_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_read_csv_args(&s);
            // MySQL 方言表达式降级（BATCH-11 第二批：b'' 位串/EXPLAIN FORMAT/
            // CAST AS DATETIME/UCASE）先于 DATE±INTERVAL——两者作用面不相交
            let s = crate::sql_compat::parser::rewrite_mysql_dialect_expressions(&s);
            // MySQL `LIMIT o, c` 逗号分页 → `LIMIT c OFFSET o`（BATCH-114）：
            // Generic/PG 方言静默丢 limit 子句 → 全表返回。先于其它改写：
            // 文本形态匹配，与后续规则零耦合。
            let s = crate::sql_compat::parser::rewrite_mysql_limit_comma(&s);
            // pgvector 独占距离操作符（plan60 §9.3.8 二波）：<#>/<+>/<~>/<%>
            // sqlparser 无 Token 映射，DF parser 同拒 → UDF 调用改写。
            // 与 parse_sql 第四级-d 同源（DF 直连路径不经该入口）。
            let s = crate::sql_compat::parser::rewrite_pgvector_ops(&s);
            // ARRAY[a,b,c] → make_array(a,b,c)（pgvector/cast 语料 ARRAY 构
            // 造器；sqlparser 按下标切片解析报 ParserError）
            let s = crate::sql_compat::parser::rewrite_array_constructor(&s);
            // 双链审计（2026-11-04）：曾在此补挂 rewrite_lateral / variadic /
            // srf_alias / pg_array_cast / array_subquery / from_repeat /
            // fetch_direction / jsonb_subscript_assign 共 8 项查询级改写。实测
            // 撤销——json.slt+jsonb.slt 开关对照 890/863/22/2 逐项全等，定向探针
            // （INSERT..SELECT 承载 VARIADIC / array(subquery) / FROM repeat /
            // `?| '{}'::text[]`）也全等：这些语句的改写随 AST 重渲染
            // （insert.source.to_string()）+ route 的 query.to_string() 存活，
            // 不存在 backref 那种死改写。留此记录，避免重复"补挂"。
            let s = crate::sql_compat::parser::rewrite_match_against(&s);
            // numeric ±Infinity/NaN 降级（pg-olap-gap-map §修复路线②）：
            // Decimal128 无法表示 inf/nan，字面量 cast 折叠/执行双失败
            // （pg-regress 580+）。语义论证：特殊值无数字精度可言，降级
            // Float64 不丢有效数字且 inf/NaN 算术与 PG numeric 特殊值一致。
            let s = crate::sql_compat::parser::rewrite_numeric_special_literals(&s);
            // BATCH-136：DECIMAL(38) 超域整数字面量显式 cast 化（plan54 §4.2④
            // 纠正候选）——防 DF coercion 静默提升 Float64 丢尾数；域外值在
            // 常量折叠期响亮报错（PG「超精度报错」语义）。
            let s = crate::sql_compat::parser::rewrite_decimal_overflow_literals(&s);
            // plan64 时钟二刀：查询侧 PG 时间特殊字面量（today/yesterday/
            // tomorrow/'now'/epoch）在 typed-string / postfix cast 语境下规范化
            // 为 ISO——DF 的 Arrow cast 不认识这些词。放在 numeric 特殊字面量之后：
            // 两者作用面不相交（时间 vs 数字），顺序无耦合。
            let s = crate::sql_compat::parser::rewrite_temporal_special_literals(&s);
            // OLAP 追评 gap1：mode() 无参 WITHIN GROUP 形态改写为带参（DF 55
            // 的 builtin ordered-set 名单拦无参形态，见 rewrite_mode_within_group.rs）
            let s = crate::sql_compat::parser::rewrite_mode_within_group(&s);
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
            // 批次三：PG SIMILAR 子串 / `SIMILAR TO` 运算符改写到 pks_substring_similar /
            // pks_substring_regex / pks_similar_to UDF（DF 原生不识别 SIMILAR 语法）。
            // 必须挂链首——其下的 rewrite_from_file_literal / copy_*_dialect /
            // read_csv_args 会把 `FROM '字面量'` 误识为文件读改写为 read_csv(...)，
            // 若不先抽走 SUBSTRING(... FROM 'p' FOR 'e') / `x SIMILAR TO y`，这些
            // FROM-文件改写会把 SUBSTRING 的 FROM 字面量一并劫持成 read_csv（语料
            // strings.slt:311/374/379/384 实锤）。与 parse_sql 第四级-f4 同源。
            let s = crate::sql_compat::parser::rewrite_substring_similar::rewrite_substring_similar(&s);
            // 批次二：含反向引用 / lookaround 的 ~ 族正则表达式改写到 pks_regex_match
            // UDF（fancy-regex 引擎）。必须与 parse_sql 第四级-④j 同源挂入执行链——
            // 此前只挂 parse_sql 路由链，执行态（ctx.sql 重解析原串）不重放 → 带
            // 反向引用的 `~`（语料 regex.slt:5/10/15..55、342、399-475）撞 DF 原生
            // regex::Regex 报 "Regular expression did not compile"。仅命中此类模式，
            // 其余 `~` 保持原样走 DF 内建快路径（零回归）。
            let s = crate::sql_compat::parser::rewrite_backref_regex::rewrite_backref_regex(&s);
            let s = crate::sql_compat::parser::rewrite_table_function_column_aliases(&s);
            // 窗口帧 EXCLUDE 手术：见 sql() 同款注释（gap-map §仍缺-1）
            let s = crate::sql_compat::parser::rewrite_frame_exclude(&s);
            // 剥聚合内 ORDER BY：见 sql() 同款注释（count.rs:655 panic 根修）
            let s = crate::sql_compat::parser::rewrite_strip_agg_order_by(&s);
            let s = crate::sql_compat::parser::rewrite_bare_from(&s);
            // 顶层 TABLE t → SELECT * FROM t（BATCH-103，与 parse_sql 同源）
            let s = crate::sql_compat::parser::rewrite_bare_table(&s);
            let s = crate::sql_compat::parser::rewrite_empty_in_list(&s);
            let s = crate::sql_compat::parser::rewrite_bare_delete_to_truncate(&s);
            let s = crate::sql_compat::parser::rewrite_from_file_literal(&s);
            let s = crate::sql_compat::parser::rewrite_copy_to_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_copy_from_dialect(&s);
            let s = crate::sql_compat::parser::rewrite_read_csv_args(&s);
            let s = crate::sql_compat::parser::rewrite_mysql_dialect_expressions(&s);
            // MySQL `LIMIT o, c` 逗号分页 → `LIMIT c OFFSET o`（BATCH-114）：
            // Generic/PG 方言静默丢 limit 子句 → 全表返回。先于其它改写：
            // 文本形态匹配，与后续规则零耦合。
            let s = crate::sql_compat::parser::rewrite_mysql_limit_comma(&s);
            // pgvector 独占距离操作符（plan60 §9.3.8 二波）：<#>/<+>/<~>/<%>
            // sqlparser 无 Token 映射，DF parser 同拒 → UDF 调用改写。
            // 与 parse_sql 第四级-d 同源（DF 直连路径不经该入口）。
            let s = crate::sql_compat::parser::rewrite_pgvector_ops(&s);
            // ARRAY[a,b,c] → make_array(a,b,c)（pgvector/cast 语料 ARRAY 构
            // 造器；sqlparser 按下标切片解析报 ParserError）
            let s = crate::sql_compat::parser::rewrite_array_constructor(&s);
            // 双链审计（2026-11-04）：曾在此补挂 rewrite_lateral / variadic /
            // srf_alias / pg_array_cast / array_subquery / from_repeat /
            // fetch_direction / jsonb_subscript_assign 共 8 项查询级改写。实测
            // 撤销——json.slt+jsonb.slt 开关对照 890/863/22/2 逐项全等，定向探针
            // （INSERT..SELECT 承载 VARIADIC / array(subquery) / FROM repeat /
            // `?| '{}'::text[]`）也全等：这些语句的改写随 AST 重渲染
            // （insert.source.to_string()）+ route 的 query.to_string() 存活，
            // 不存在 backref 那种死改写。留此记录，避免重复"补挂"。
            let s = crate::sql_compat::parser::rewrite_match_against(&s);
            // OLAP 追评 gap1：mode() 无参 WITHIN GROUP 形态改写为带参（DF 55
            // 的 builtin ordered-set 名单拦无参形态，见 rewrite_mode_within_group.rs）
            let s = crate::sql_compat::parser::rewrite_mode_within_group(&s);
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
}
