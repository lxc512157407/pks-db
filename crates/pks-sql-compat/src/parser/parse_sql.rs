//! parse_sql 主入口（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::dialect::{depth_guard, PksDialect};
use super::rewrite_partition::{rewrite_order_by_all_in_stmts, strip_partition_clause};
use super::rewrite_partition::{matching_paren, split_top_level_commas};

/// 解析 SQL 为 Vec<Statement>
pub fn parse_sql(sql: &str) -> Result<Vec<Statement>, String> {
    // 深度/规模防护（DoS，2026-09-08 黄金曲率实锤）：超深/超长表达式在文本级
    // 拒绝——递归下降解析器爆栈是进程级不可恢复故障，必须前置拦截。
    if let Err(e) = depth_guard(sql) {
        return Err(e);
    }
    // plan64 时钟二刀：PG 时间特殊字面量（today/yesterday/tomorrow/now/epoch）
    // 在 typed-string / postfix cast 语境下规范化为 ISO 文本——DSQP 路径与 DF
    // path 同源（DF 侧另有 session.rs 同款接线；两入口都须过此层）。
    let sql = super::rewrite_temporal_special::rewrite_temporal_special_literals(sql);
    let sql: &str = &sql;
    // 文本规范化前置（parse 前，让三方言与 DF fallback 同源）：
    // ① pgvector 独占距离操作符（`<#>`/`<+>`/`<~>`/`<%>` 无 Token 映射）
    // ② ARRAY[a,b] 构造器（sqlparser 按下标切片解析报错）
    // ③ FROM unnest() 别名 + avg/sum 聚合改写（DF 表函数列名面）
    // 三者引号/注释感知、未命中零扰动（rewrite_pgvector_ops.rs）。
    let sql = super::rewrite_pgvector_ops::rewrite_pgvector_ops(sql);
    // ⑤ 顶层  → （BATCH-103；sqlparser 仅支持
    // 查询体内 TABLE，顶层语句拒收）。
    let sql = super::rewrite_files::rewrite_bare_table(&sql);
    let sql = super::rewrite_pgvector_ops::rewrite_array_constructor(&sql);
    let sql = super::rewrite_pgvector_ops::rewrite_unnest_agg(&sql);
    // ④-b PG 全文检索 SQL 表面 → BM25 内核兼容层（批次 B，2026-10-21）：
    // to_tsvector/to_tsquery/@@/ts_rank 等翻译到 match_against UDF（BM25 倒排内核）。
    let sql = super::rewrite_pg_fulltext::rewrite_pg_fulltext(&sql);
    // ④-c LATERAL 兜底改写（批次 A，2026-10-21）：剥 LATERAL 关键字，复用 PKS 已有
    // 派生表连接 / FROM 列表 SRF 支持；相关列彻底解等 DF 上游（审计 §七）。
    let sql = super::rewrite_lateral::rewrite_lateral(&sql);
    // ④-d UPDATE 的 jsonb 下标赋值（plan65 S8b）：sqlparser 的 SET 目标
    // 不接受下标（`set col['k'] = v` 报 Expected: =, found: [）——文本层
    // 改写为 `col = pks_jsonb_subscript_set(col, sub, v)`；下标**读**仍由
    // router/df_jsonop 的 AST 改写处理。
    let sql = super::rewrite_jsonb_subscript::rewrite_jsonb_subscript_assign(&sql);
    // ④-e `json[b]_build_array/object(VARIADIC …)` 展开（plan65 S10）：
    // sqlparser 不认 VARIADIC 前缀；按 PG 数组文本拍平/类型化后逐元素展开。
    let sql = super::rewrite_variadic::rewrite_variadic(&sql);
    // ④-f 表函数别名列定义（plan65 S17）：`FROM f(...) AS (x int, y int)` →
    // `AS __pks_srf (x, y)`（sqlparser 的 TableAlias 只收列名，带类型的列
    // 定义落 ParserError → 整句进不了 AST，列名提示注入也无从发生）。
    // 必须置于 rewrite_variadic **之后**：VARIADIC 展开会改变括号结构。
    let sql = super::rewrite_srf_alias::rewrite_srf_alias_columns(&sql);
    // ④-f2 `?|/ ?& '…'::text[]` 数组字面量 cast（BATCH-120）：PksDialect 对
    // text[] 的 `[` 报 No infix parser（探针实锚）→ 语句进不了 AST，
    // df_jsonop 的 QuestionPipe 改写无从发生。转 make_array(…)（与
    // rewrite_array_constructor 的 ARRAY[..] 形态同宿）。引号感知、未命中零扰动。
    let sql = super::rewrite_pg_array_cast::rewrite_pg_array_cast(&sql);
    // ④-g `CREATE PROCEDURE … AS $$…$$` 体剥壳（plan71 ㉙）：sqlparser 要求
    // AS 后是语句序列，PG dollar-quote 体是单 token → ParserError（probe
    // 实锚）。剥 $tag$ 外壳（同刀剥 `BEGIN ATOMIC` 的 ATOMIC 词），body 进
    // CreateProcedure AST 供 handle_create_procedure 登记。窄化：仅语句头
    // CREATE [OR REPLACE] PROCEDURE；未命中零扰动。
    let sql = super::rewrite_dollar_procedure::rewrite_dollar_procedure(&sql);
    // ④-h FETCH 方向词无 count 补全（plan71 ㉘）：sqlparser 0.62 的
    // BACKWARD/FORWARD 后必跟数字，PG 省略形态（`FETCH BACKWARD FROM c`）
    // ParserError → 语句进不了 AST，router 的 handle_fetch 分发无从发生。
    // 必须在 parse 链（此处置于 route_inner 文本链之前生效）；补 ` 1`
    // 与 PG 缺省语义一致。
    let sql = super::rewrite_fetch_direction::rewrite_fetch_direction(&sql);
    // ④-i PG uuid SQL 面（plan71 三十）：`expr::uuid` / `CAST(.. AS uuid)`
    // 在 DF 55 not_impl（"Unsupported SQL type UUID"），FSB(16) 列与
    // '…-…' 字面量比较 type_coercion 拒。改写为
    // arrow_cast(decode(replace(...),'hex'),'FixedSizeBinary(16)') 链
    //（tuplesort INSERT..SELECT 13 条 / uuid.slt 比较 6 条实锚）。
    let sql = super::rewrite_uuid_ops::rewrite_uuid_ops(&sql);
    // ④-j 批次二：含反向引用 / lookaround 的 ~ 族正则表达式改写到 pks_regex_match
    // UDF（fancy-regex 引擎）。仅命中此类模式，其余走 DF 内建 regex 快路径。
    let sql = super::rewrite_backref_regex::rewrite_backref_regex(&sql);
    // ④-f4 批次三：PG SIMILAR 子串 / `SIMILAR TO` 运算符改写到 pks_substring_similar /
    // pks_substring_regex / pks_similar_to UDF（DF 原生不识别 SIMILAR 语法）。
    // 仅命中 SUBSTRING(...SIMILAR.../FROM...FOR.../FROM <str>) 与 `x SIMILAR TO y`，
    // 整数形态 SUBSTRING(x FROM n FOR n) 与无法识别形态保持原样（零回归）。
    let sql = super::rewrite_substring_similar::rewrite_substring_similar(&sql);
    // ④-f3 `array(<subquery>)` 构造器（BATCH-120）：sqlparser 解析成普通函数
    // 调用 `array(..)`，DF 无同名函数 → Invalid function 'array'（json.slt:205
    // 实锚）。窄化为纯投影 SELECT → `(select array_agg(__c) from (…) __pks_arrx(__c))`
    // （派生表列别名免静态列名解析）；含 FROM/WHERE/… 或多列时原样放过。
    let sql = super::rewrite_array_subquery::rewrite_array_subquery(&sql);
    // ④-f4 `FROM repeat(<v>, <n>) <alias>` 行生成形态（BATCH-123）：PG 的
    // SRF 行生成、DF 只认标量 repeat → FROM 位报 table function not found
    // （jsonb.slt:4306 实锚，INSERT 断供级联下游断言）。转单列派生表
    // `(SELECT repeat(<v>, 1) AS value FROM generate_series(1, <n>)) <alias>`
    // ——别名标量折叠由 S14 的 df_aliasrow tf_aliases 无缝衔接。
    // 窄化：仅 FROM 位置 + 后随别名 + 实参无嵌套括号；标量位 repeat 不触碰。
    let sql = super::rewrite_from_repeat::rewrite_from_repeat(&sql);
    // ④ GENERATED ... AS IDENTITY (opts) 括号内选项顺序归一（BATCH-99）：
    // sqlparser 的 sequence 选项解析是单遍顺序匹配，`start with 7 increment
    // by 5` 因 START 在前报 "Expected: ), found: increment"——重排为解析器
    // 期望序（increment 最前），引号感知、非纯选项块零扰动。
    let sql = super::rewrite_identity_options::rewrite_identity_options_order(&sql);
    // ④-g CREATE [UNLOGGED] SEQUENCE 归一（plan65 序列批）：选项按 sqlparser
    // 单遍期望序重排（MAXVALUE 在 INCREMENT 前 → ParserError），UNLOGGED 剥除
    // （单机无 WAL，语义等价）。未命中/选项区不纯零扰动。
    let sql = super::rewrite_sequence_options::rewrite_sequence_syntax(&sql);
    // ④-h CREATE DOMAIN 的 NOT NULL 约束折叠（plan65 S22）：sqlparser 0.62 域
    // 约束只收 CHECK（NOT NULL 是列选项无 AST 落点，json.slt:988 实锚
    // ParserError）。depth-0 `NOT NULL` → `CHECK (VALUE IS NOT NULL)`
    // （语义严格等价，走既有域 CHECK 管线；router 侧另回填 not_null）。
    let sql = super::rewrite_domain_not_null::rewrite_domain_not_null(&sql);
    // ⑤ INSERT OVERRIDING SYSTEM|USER VALUE 前缀剥除（BATCH-101）：sqlparser
    // 不支持该 PG 前缀；PKS serial 列不拒绝显式值，两种前缀均无操作语义，
    // 剥除等价。窄化：INSERT 语句 + VALUES/SELECT/( 前的三词序列。
    let sql = super::rewrite_insert_overriding::strip_insert_overriding(&sql);
    // plan70 ③：RESET TIME ZONE 两词形态归一并段（sqlparser 三方言均不解析该
    // 形态；详见 rewrite_reset_time_zone 文档）。必须置于 parse 前，使归一后的
    // `RESET timezone` 走 route.rs Reset AST 分支（只复位 pks-common 会话时区，
    // 不动 DF 配置），避免 execution.time_zone 被打落 None 致 ::timestamptz 退化。
    let sql = rewrite_reset_time_zone(&sql);
    let sql: &str = &sql;
    // 注意：MySQL 分区 DDL 语义校验（mysql_partition_violation）不在此层——
    // parse_sql 失败会让 route 落 DataFusion 兜底，而 DF 方言同样接受分区
    // 语法（建表照样成功，校验形同虚设，BATCH-20 首轮实证 ok -7）。校验改在
    // 建表执行点（router CreateTable 分支）调用。
    // 三级方言 fallback（plan55 外部语料兼容，2026-09-21 修正 fallback 结构）：
    // PksDialect → MySQL → Generic。
    // 🔴 原缺陷：fallback 只在 `try_with_sql`（tokenize）失败时触发——tokenize
    // 成功但 `parse_statements`（语法）失败时 `?` 直接传播，MySQL 级从未真正
    // 生效过。MySQL `CREATE TABLE ... PARTITION BY KEY (a)` 等形态 tokenize
    // 正常、语法拒收 → 整条 parse_sql 失败 → stmt=None 落 DF 兜底 → DF 自己
    // 的 parser 同样拒收 → 表建不出 → 后续语句 table not found 级联
    // （partition_datatype 等 MySQL 语料实锤）。现改为：任一级"tokenize 或
    // 语法"失败都落下一级；Generic 能解析分区 DDL 进 CreateTable AST（分区
    // 子句由 router 建表时降级——PKS 无分区存储，行为=单表语义）。
    fn parse_with(
        dialect: &dyn sqlparser::dialect::Dialect,
        sql: &str,
    ) -> Result<Vec<Statement>, String> {
        let mut parser = Parser::new(dialect)
            .try_with_sql(sql)
            .map_err(|e| e.to_string())?;
        parser.parse_statements().map_err(|e| e.to_string())
    }

    // DuckDB ORDER BY ALL 改写（AST 层，2026-09-13）：所有 parse_sql 调用方
    // （translator/DF 文本渲染）统一拿到改写后的逐列序号形态。
    let mut stmts = match parse_with(&PksDialect, sql) {
        Ok(stmts) => stmts,
        Err(pg_err) => match parse_with(&MySqlDialect {}, sql) {
            Ok(stmts) => stmts,
            Err(mysql_err) => match parse_with(&sqlparser::dialect::GenericDialect {}, sql) {
                Ok(stmts) => stmts,
                Err(generic_err) => {
                    // 第四级：CREATE TABLE 分区子句剥离降级（plan55 外部语料兼容）。
                    // MySQL `PARTITION BY RANGE (a) (PARTITION p0 VALUES LESS THAN ...)`
                    // 带分区定义列表的形态三方言全拒。CREATE TABLE 语句剥掉分区
                    // 子句（PARTITION BY 起到语句尾，括号平衡扫描确认不撕破列定义）
                    // 后重 parse——列定义部分是标准 SQL，可正常建表；分区语义
                    // 降级为单表（PKS 无分区存储）。非 CREATE TABLE 语句不适用。
                    if let Some(stripped) = strip_partition_clause(sql) {
                        match parse_with(&sqlparser::dialect::GenericDialect {}, &stripped) {
                            Ok(stmts) => stmts,
                            Err(e) => {
                                return Err(format!(
                                    "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err}, Generic-partition-stripped: {e})"
                                ));
                            }
                        }
                    } else {
                        // 第四级-b：窗口帧 EXCLUDE 文本手术（gap-map §仍缺-1）。
                        // sqlparser 0.62 的 parse_window_frame 不认 EXCLUDE 尾段
                        // → 含 EXCLUDE 的语句三方言必败落此。可改写形态（NO
                        // OTHERS 剥段 / SUM·COUNT·AVG 差分）改写后重 parse；
                        // ROWS 帧等其余形态原样返回 → 保留三方言原始报错
                        // （诚实拒绝，零扰动）。
                        let rewritten =
                            super::rewrite_frame_exclude::rewrite_frame_exclude(sql);
                        if rewritten != sql {
                            match parse_with(&sqlparser::dialect::GenericDialect {}, &rewritten)
                            {
                                Ok(stmts) => stmts,
                                Err(e) => {
                                    return Err(format!(
                                        "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err}, Generic-frame-exclude: {e})"
                                    ));
                                }
                            }
                        } else if let Some(stripped) = strip_unlogged_keyword(sql) {
                            // 第四级-c：CREATE UNLOGGED TABLE 剥除（pgvector 语料
                            // hnsw_vector.slt:161 等）。sqlparser 0.62 的 CREATE
                            // 分派链不认 UNLOGGED（只有 SELECT INTO 认）→ 三方言
                            // 必败落此。PG 语义 = 不写 WAL；PKS 单机形态无引擎层
                            // WAL（WAL 唯一在分布式入口），UNLOGGED 前缀是无差别
                            // no-op，文本剥除后语义保真。
                            match parse_with(&sqlparser::dialect::GenericDialect {}, &stripped) {
                                Ok(stmts) => stmts,
                                Err(e) => {
                                    return Err(format!(
                                        "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err}, Generic-unlogged-stripped: {e})"
                                    ));
                                }
                            }
                        } else {
                            // 第四级-d：pgvector 距离操作符文本手术（plan60 §9.3.8）。
                            // `<#>`/`<+>`/`<~>`/`<%>` 任何方言无 Token 映射 →
                            // 三方言必败落此。改写为已注册 UDF 调用后重 parse；
                            // 不含这些形态时原样返回 → 诚实拒绝。
                            let rewritten =
                                super::rewrite_pgvector_ops::rewrite_pgvector_ops(sql);
                            if rewritten != sql {
                                match parse_with(&sqlparser::dialect::GenericDialect {}, &rewritten)
                                {
                                    Ok(stmts) => stmts,
                                    Err(e) => {
                                        return Err(format!(
                                            "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err}, Generic-pgvector-ops: {e})"
                                        ));
                                    }
                                }
                            } else {
                                return Err(format!(
                                    "SQL parsing failed (PostgreSQL: {pg_err}, MySQL: {mysql_err}, Generic: {generic_err})"
                                ));
                            }
                        }
                    }
                }
            },
        },
    };
    rewrite_order_by_all_in_stmts(&mut stmts);
    Ok(stmts)
}

/// `CREATE UNLOGGED TABLE` → `CREATE TABLE` 文本剥除（第四级-c 降级用）。
/// 仅命中语句开头的 UNLOGGED 关键词（大小写不敏感），其余文本原样。
fn strip_unlogged_keyword(sql: &str) -> Option<String> {
    // 字节扫描定位（首版 slice 长度算术在混合大小写/前导空白下 usize 下溢
    // panic——hnsw_vector.slt 实锤）。语句首（跳过前导空白）依次吞
    // CREATE / UNLOGGED / TABLE 关键词（大小写不敏感），命中后输出
    // "CREATE TABLE..."（UNLOGGED 段替换为单个空格，语义 no-op）。
    let b = sql.as_bytes();
    let mut i = 0usize;
    while i < b.len() && (b[i] as char).is_whitespace() {
        i += 1;
    }
    let create_start = i;
    let mut ends = Vec::new(); // 各关键词结束位置
    for kw in ["CREATE", "UNLOGGED", "TABLE"] {
        let kw_b = kw.as_bytes();
        if i + kw_b.len() > b.len() {
            return None;
        }
        if !b[i..i + kw_b.len()].eq_ignore_ascii_case(kw_b) {
            return None;
        }
        i += kw_b.len();
        ends.push(i);
        while i < b.len() && (b[i] as char).is_whitespace() {
            i += 1;
        }
    }
    let _ = ends;
    let unlogged_start = create_start + 6; // CREATE 后
    Some(format!(
        "{}{}",
        &sql[..unlogged_start],
        &sql[ends[1]..] // UNLOGGED 词尾起（含其后空白）= TABLE...
    ))
}

/// `RESET TIME ZONE`（两词形态）→ `RESET timezone` 文本归一
/// （plan70 ③，2026-10-25）。
///
/// sqlparser 0.62 的 `parse_reset` 只收 `RESET ALL` 或 `parse_object_name`
/// 单段——两词形态吞掉 "TIME" 后遇 "ZONE" 报 `Expected: end of statement,
/// found: ZONE`，PksDialect/MySQL/Generic 三方言全败 → parse_sql 失败 → router
/// 落 DF 兜底 → DF 原生 reset 把 `execution.time_zone` 打落 **None** →
/// `::timestamptz` cast 退化为 naive `Timestamp(ns, None)` → BC/远年日期踩 i64
/// 纳秒域溢出（horology.slt L2137 实锚）。PG 的 `RESET TIME ZONE` 与
/// `RESET timezone` 同为 TimeZone GUC 复位、完全等价；归一后走 route.rs
/// `Statement::Reset` 分支（只复位 pks-common 会话时区、不动 DF 配置），
/// `execution.time_zone` 恒保 `Some("+00:00")`。
///
/// 窄化：仅语句首（跳过前导空白）RESET + 空白 + TIME + 空白 + ZONE，且尾段为
/// 空白 / `;` / 行注释；其余文本原样返回（未命中零扰动）。嵌入多语句串内的形态
/// 不走本改写（保持 DF 兜底既有行为）。
fn rewrite_reset_time_zone(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut i = 0usize;
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(3);
    for expected in ["RESET", "TIME", "ZONE"] {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b';' {
            i += 1;
        }
        if !sql[start..i].eq_ignore_ascii_case(expected) {
            return sql.to_string();
        }
        spans.push((start, i));
    }
    // 尾段守卫：空白 / ';' / 行注释之外的内容视为非本形态，诚实放过。
    let tail = sql[i..].trim_start();
    if !(tail.is_empty() || tail.starts_with(';') || tail.starts_with("--")) {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len());
    out.push_str(&sql[..spans[0].0]); // 前导空白原样
    out.push_str("RESET timezone");
    out.push_str(&sql[spans[2].1..]); // ZONE 词尾起的原样尾部（空白/;/注释）
    out
}

#[cfg(test)]
mod tests {
    use super::parse_sql;

    /// 第四级-b：窗口帧 EXCLUDE 手术（gap-map §仍缺-1）。sqlparser 0.62 三方言
    /// 均不认 EXCLUDE 尾段 → 落第四级差分改写后可 parse，AST 不含 EXCLUDE。
    #[test]
    fn frame_exclude_fourth_level_rewrite() {
        let stmts = parse_sql(
            "SELECT SUM(v) OVER (PARTITION BY g ORDER BY d RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE GROUP) FROM t",
        )
        .expect("frame-exclude 差分改写后必须可 parse");
        let rendered = stmts[0].to_string();
        assert!(
            !rendered.to_ascii_uppercase().contains("EXCLUDE"),
            "AST 不得残留 EXCLUDE: {rendered}"
        );
        assert!(rendered.contains("RANGE BETWEEN CURRENT ROW AND CURRENT ROW"), "{rendered}");
    }

    #[test]
    fn frame_exclude_no_others_fourth_level() {
        let stmts = parse_sql("SELECT count(*) OVER (ORDER BY d EXCLUDE NO OTHERS) FROM t")
            .expect("NO OTHERS 剥段后必须可 parse");
        assert!(!stmts[0].to_string().to_ascii_uppercase().contains("EXCLUDE"));
    }

    /// 诚实拒绝：ROWS 帧 + GROUP 不可文本表达 → 原样落三方言报错（错误消息保
    /// 持既有格式，不带 frame-exclude 层）。
    #[test]
    fn frame_exclude_rows_honest_reject() {
        let err = parse_sql(
            "SELECT sum(v) OVER (ORDER BY d ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE GROUP) FROM t",
        )
        .unwrap_err();
        assert!(!err.contains("Generic-frame-exclude"), "{err}");
        assert!(err.contains("Generic:"), "{err}");
    }

    /// 诊断钉（2026-10-14，duckdb group_by.test panic 复盘）：
    /// `count(bar ORDER BY foo)` 在 sqlparser AST 里的 order_by 归属与
    /// Display 渲染形态——确认它保留在 FunctionArgumentList.order_by
    /// （不进 args），渲染回文本后 DF 侧解析的形态。
    #[test]
    fn agg_order_by_ast_shape_probe() {
        let stmts = parse_sql(
            "SELECT count(bar order by foo desc), count(bar) FROM t GROUP BY bar",
        )
        .expect("聚合内 ORDER BY 必须可 parse");
        let rendered = stmts[0].to_string();
        eprintln!("AGG_ORDER_BY_RENDERED: {rendered}");
        // 不变量：渲染文本里 count 的参数个数必须是 1（ORDER BY 不进 args）
        assert!(
            !rendered.to_uppercase().contains("COUNT(BAR,"),
            "ORDER BY 不得渗入参数位: {rendered}"
        );
    }
}
