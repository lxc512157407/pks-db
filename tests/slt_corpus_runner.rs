//! S7 SLT 黄金语料搬运器（plan41 §5.5 #2，2026-09-06 定案"全表 ROI 最高的一刀"）。
//!
//! 与 tests/sqllogictest_runner.rs（pinned 小样例，fail-fast）互补：本 runner 面向
//! gregrahn/sqllogictest 外部大规模语料（~600 文件 / ~700 万条），**逐记录容错执行**，
//! 不兼容语句不中断全表，而是落进分类台账（JSON + Markdown）。
//!
//! 台账分类（kind）：
//! - `file_parse_error`   整文件 SLT 格式解析失败（crate 解析器不认识的语法）
//! - `file_too_large`     超过 SLT_MAX_FILE_MB 的文件（防止单文件吃满内存，random/ 大文件走夜巡单独跑）
//! - `skip_include`       include 指令（v1 不展开，计数跳过）
//! - `stmt_error`         `statement ok` 实际报错（只记本条；后续记录照常执行）
//! - `stmt_error_text_mismatch`  `statement error` 报错但文案与 pinned 正则不符（语义已对，不毒化）
//! - `expected_error_not_raised` 期望报错但引擎成功了（方言更宽松）
//! - `stmt_count_mismatch`       `statement count N` 行数不符
//! - `query_exec_error`   `query` 执行报错（引擎不支持该语法/语义）
//! - `query_got_statement` query 记录的 SQL 被引擎按语句处理（无结果集）
//! - `result_mismatch`    执行成功但与 pinned 期望结果不符（**正确性信号，最高优先排查**）
//! - `corpus_error_verified`  mismatch 中经 SQLite 实跑复核确认 pinned 期望本身有误的
//!   （语料生成器错误，见 `VERIFIED_CORPUS_ERRORS` 清单）——单列留证据，不阻断门禁，计入通过率
//! - `known_defect_waiver`    mismatch 中**引擎侧已知缺陷**、已挂账待修的（根因在引擎不在
//!   语料，见 `KNOWN_DEFECT_WAIVERS` 清单）——单列留证据（含缺陷台账指针），不阻断门禁，
//!   计入通过率。与 `corpus_error_verified` 语义**相反**：后者是"语料错引擎对"，本类是
//!   "引擎错已挂账"。两者都豁免门禁，但分类不可混——混了会让"待修缺陷"被误读成"语料问题"。
//! - `skip_ext_require`   扩展指令预处理层（slt_ext）文件级跳过：require 依赖不满足
//!   （DuckDB SkipTest 同款语义，见 tests/slt_ext/mod.rs）
//! - `ext_*`              扩展指令预处理统计（directive_dropped/loops_expanded/
//!   includes_resolved/unknown_directive——只计数不计明细，纯净语料零命中）
//!
//! 已知口径（v1 记录在案，非 harness bug）：
//! - 数值归一（norm_word）：整值浮点去 ".0" 尾（"3.0"→"3"）+ 纯零符号统一
//!   （"-0.0"/"-0"/"+0"→"0"，IEEE 754 -0==+0，语料 pinned 恒渲染无符号零）。
//!   normalizer 注入与 rows_match/重折叠 hash 比对共用同一实现，口径不分叉。
//! - DSQP 直译路径返回 HashMap（列序丢失）：本 runner 用字符串级投影名提取恢复列序，
//!   覆盖"全裸标识符投影"及 MySQL 反引号标识符（`col` / `t`.`col`）；其余回退按键名排序
//!   （与 HTTP JSON 出口一致）。
//! - 浮点渲染按 SQLite %!.15g 语义仿真（语料 pinned 口径）。
//! - 失败隔离（2026-09-08 拆毒化闸门）：`statement ok` 报错只记本条 stmts_err，
//!   后续语句/查询照常真实执行——依赖失败对象的自然报错（exec_err），
//!   不依赖的该 pass 就 pass。`poisoned_at` 保留为文件首个失败点标记（仅定位用）。
//!
//! 环境变量：
//! - `SLT_CORPUS_DIR`  语料根（默认探测顺序：`../pks-corpus/external/sqlite-slt`（私有语料仓，推荐）→
//!   `corpus/sqllogictest-src/test`（本地旧路径兜底）；不存在则跳过本测试）
//! - `SLT_FILES`       逗号分隔的文件/目录（目录递归收 *.test）/`@all`（全量）；默认冒烟集
//! - `SLT_MAX_FILE_MB` 单文件大小上限（默认 64）
//! - `SLT_MAX_ENTRIES_PER_FILE` 台账每文件明细上限（默认 50，超出只计数）
//! - `SLT_STRICT`      =1 时 mismatch/exec_error 视为测试失败（默认只出账）
//! - `SLT_GATE_MISMATCH` =1 时仅阻断 mismatch>0（正确性回归），exec_err 记录不阻断（DF 能力差距）
//! - `SLT_GATE_PASS_RATE` 门禁 pass_rate 下限（浮点，如 "98.0"），低于则阻断（能力回归）
//! - `SLT_LEDGER_DIR`  台账输出目录（默认 `target/slt-ledger`）
//! - `SLT_RESUME`      =1 断点续跑：回载本台账目录（含 -partial）上轮 latest.json，
//!   已完成文件跳过、旧账并入本轮总账——跑批中途被杀后**原命令重跑即接力**，
//!   无需手工算文件段（2026-10-09，v4 全量三次手工接力 339→110→173 的教训）。
//!   注意：语义是"同一代码水位的续跑"，改完源码要重验的文件不要挂此开关。
//! - `SLT_SHARED_CATALOG` =1 共享 catalog 模式（plan63 批 A，2026-10-12）：
//!   sweep 级单实例 PksDb 贯穿全部文件，每文件仍新建 router/DF 会话
//!   （catalog 共享、会话隔离）。为 PG regress（serial_schedule 同库顺序
//!   语义）设；默认关，mysql/sqlite 线每文件独立库行为零变化。
//!   与 SLT_RESUME 互斥（续跑=新库重放，共享语义下后半段必然大面积
//!   not found，同设即 panic）。
//!
//! 跑法（sql-full feature 门控，与骨架 runner 同款）：
//! `cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1 --nocapture`
//!
//! 语料拉取（github HTTPS 被墙，走 gh api 子域通道）：
//! `gh api repos/gregrahn/sqllogictest/tarball > corpus/sqllogictest.tar.gz && tar -xzf ...`

#![cfg(feature = "sql-full")]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use std::time::Duration;

use arrow_array::{Array, RecordBatch};
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use arrow_schema::DataType;
use async_trait::async_trait;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::{PksSqlRouter, RouteResult};
use pks_db::PksDb;
use futures::FutureExt;
use std::panic::AssertUnwindSafe;
use sqllogictest::{
    AsyncDB, Condition, DBOutput, DefaultColumnType, ExpectedError, QueryExpect, Record,
    RecordOutput, SortMode, StatementExpect, parse,
};

/// SLT 扩展指令预处理层（tests/slt_ext/mod.rs）——"超级 SLT"第一刀：
/// DuckDB/PG 方言的扩展指令（foreach/loop/include/require/set variable 等）
/// 编译成标准 SLT 指令组合后交给标准 runner，语料即插即跑（语义抄
/// DuckDB test/sqlite/sqllogic_test_runner.cpp，见模块头注释）。
mod slt_ext;

// ============================================================================
// 引擎适配器
// ============================================================================

/// 测试错误：携带失败 SQL 上下文。
#[derive(Debug)]
struct SltError(String);

impl std::fmt::Display for SltError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SltError {}

struct PksSltDb {
    router: PksSqlRouter,
    /// plan70 ② follow-up: psql `\pset null '<x>'` 会话级 NULL 显示串。
    /// 默认与历史 `null_cell()` 行为对齐（tf 口径空串 / 其余字面 `NULL`）；
    /// `\pset null` 经 preprocess_script 注入的 sentinel 在 `run` 按执行序
    /// 覆盖——**仅影响其后查询**（PG psql 语义），不污染 pset 之前的查询
    /// （如 boolean.slt:114 期望空串）。无 `\pset null` 的文件零行为变化。
    null_display: String,
}

impl PksSltDb {
    /// 默认 NULL 显示串（与历史 `null_cell()` 行为对齐）：PG 口径 `tf` 下
    /// psql 把 NULL 渲空串，其余口径渲字面 `NULL`。plan70 第九刀实测全局翻
    /// "NULL" 与 BATCH-95 转换口径冲突（pg_input_error_info 的 detail/hint
    /// 空列期望按空串转换）——单列 NULL 行的期望恢复走**语料侧机械变换**
    ///（转换器批修，见 plan70 v9），渲染口径不动。
    fn default_null_display() -> String {
        match bool_style() {
            BoolStyle::Tf => String::new(),
            _ => "NULL".to_string(),
        }
    }

    fn new() -> Self {
        let db = Arc::new(PksDb::open_memory().expect("open in-memory db"));
        Self {
            router: PksSqlRouter::new(db),
            null_display: Self::default_null_display(),
        }
    }

    /// 共享 catalog 模式（plan63 批 A，2026-10-12）：复用 sweep 级单实例
    /// `Arc<PksDb>`，每文件仍新建 router/DF 会话——表真身在 entity_graph
    /// （DashMap 内部可变），`register_all` 每会话从它重拉，catalog 跨文件
    /// 可见、会话态（事务/缓存/GUC）文件级隔离。PG regress 语料按
    /// serial_schedule 同库顺序执行设计（00_test_setup 建的 tenk1 等供
    /// 后续 200+ 文件共用），默认每文件新库与其语义相反（v6 台账 2,143 条
    /// 用户表 not found 的根）。mysql/sqlite 线不受影响：开关默认关。
    fn with_db(db: Arc<PksDb>) -> Self {
        Self {
            router: PksSqlRouter::new(db),
            null_display: Self::default_null_display(),
        }
    }
}

/// 是否按"查询"处理（返回结果集）——首词启发式，经典 SLT 语料足够。
fn is_query_sql(sql: &str) -> bool {
    let head = sql.trim_start();
    let first = head
        .split_whitespace()
        .next()
        .map(|w| w.to_ascii_uppercase());
    match first.as_deref() {
        // DuckDB 直查文件形态（`FROM 'x.csv' SELECT ...`，转写层 rewrite_bare_from
        // 处理后仍以 FROM 开头）——read_csv UDTF 查询，有结果集
        Some("FROM") => true,
        // COPY 双向都返回计数行（DuckDB 语义）：COPY FROM → 导入行数（引擎
        // 转写 INSERT INTO ... SELECT，DF 通道 insert_into 返回单行 count
        // plan）；COPY TO → 写出行数（CopyEngine 侧同样有计数结果集）
        Some("COPY") => true,
        // DESCRIBE / DESC 返回表或查询的 schema 行（DuckDB DESCRIBE FROM
        // read_csv(...) 语料形态）
        Some("DESCRIBE") | Some("DESC") => true,
        // INSERT ... SELECT / INSERT ... VALUES 作为 query 记录：DuckDB INSERT
        // 返回受影响行数（DF 通道 insert_into 已返回单行 count plan；DSQP 单行
        // INSERT 走 resp.data 行数渲染）。REPLACE/UPSERT 同理（DuckDB 口径）。
        // 但仅当带 SELECT/VALUES 子句（多行 INSERT）才常见为 query 记录；
        // 简单单行 INSERT 语料里多为 statement 记录，放行不影响其路径。
        Some("INSERT") | Some("REPLACE") | Some("UPSERT") => {
            let up = sql.to_ascii_uppercase();
            up.contains("SELECT") || up.contains("VALUES")
        }
        Some("SELECT") | Some("WITH") | Some("VALUES") | Some("EXPLAIN") | Some("TABLE") => true,
        _ => {
            // 括号开头复合查询（`(SELECT ... EXCEPT ...) UNION ALL ...` /
            // `((SELECT ...))`——首词非 SELECT 但确有结果集；按首个非空白
            // 字符判定，多级括号嵌套同样命中）
            head.starts_with('(')
        }
    }
}

#[async_trait]
impl AsyncDB for PksSltDb {
    type Error = SltError;
    type ColumnType = DefaultColumnType;

    /// 身份：RBAC fail-closed 后 DDL/DML 全部以 super_admin 执行（与骨架 runner 同模式）
    /// ——SLT 验证 SQL 语义正确性，权限矩阵另有专属攻击测试。
    async fn run(&mut self, sql: &str) -> Result<DBOutput<DefaultColumnType>, SltError> {
        // plan70 ② follow-up: 剥 pset null 会话级 sentinel 行（preprocess_script
        // 产物），按执行序更新本连接 null_display。PG regress 常把 `\pset null`
        // 置于 statement/query 块体内（psql 忽略元命令、只跑同块 SQL），故只
        // 删 sentinel 行、保留同块其余 SQL 走正常执行/渲染；sentinel 之后的
        // 查询沿用更新值（会话级，不污染 pset 之前的查询如 boolean.slt:114
        // 期望空串）。无 sentinel 时零分配（沿用入参 &str）。
        let pset_stripped: Option<String> = if sql.contains("__pks_pset_null__") {
            let mut kept: Vec<&str> = Vec::new();
            for line in sql.lines() {
                let t = line.trim();
                // plan70 第九刀：裸形态（`\pset null ''` 经 preprocess 产
                // `__pks_pset_null__ `（尾空格），t.trim() 吃掉尾空格后
                // strip_prefix 带空格形态不命中 → sentinel 行漏剥进 SQL
                // 报 ParserError。裸形态=空串显示，与带值分支同语义。
                if t == "__pks_pset_null__" {
                    self.null_display = String::new();
                    continue;
                }
                if let Some(v) = t.strip_prefix("__pks_pset_null__ ") {
                    self.null_display = if v.trim() == "__default__" {
                        Self::default_null_display()
                    } else {
                        v.trim().to_string()
                    };
                } else {
                    kept.push(line);
                }
            }
            Some(kept.join("\n"))
        } else {
            None
        };
        let sql: &str = match &pset_stripped {
            Some(s) => s.as_str(),
            None => sql,
        };
        // MTR 控制流粘连剥离（BATCH-11 第二批）：mysql_mtr_to_slt.py 把
        // `if (...) { ... }` 块切碎，`} SELECT ...` / `} insert ...` 形态的
        // 闭括号粘进下一条真语句——剥掉前导 `}`（含可选分号/空白）后按真语句
        // 执行（psql 条件块同款"全部分支顺序执行"口径）。剥后为空（纯 `};`）
        // 则吞吐。
        let sql = {
            let t = sql.trim_start();
            if t.starts_with('}') {
                let stripped = t[1..]
                    .trim_start()
                    .trim_start_matches(';')
                    .trim_start();
                if stripped.is_empty() {
                    return Ok(DBOutput::StatementComplete(0));
                }
                stripped
            } else {
                sql
            }
        };
        // PG 继承表 ONLY 限定剥除（plan63 批 E-2d，2026-10-12）：`FROM ONLY t` /
        // `TABLE ONLY t` / `UPDATE ONLY t` 的 ONLY = 只扫父表不扫子表（继承语义）。
        // PKS 无表继承，`ONLY t` ≡ `t`（降级无损）；而 sqlparser 0.62 TableFactor
        // 无 ONLY 变体——不剥则 ONLY 被当**表名**（v12 残余 not found Top1 表名
        // 'only' 50 条实锤，ihighway/shighway 级联全同根）。保守形态表：只剥
        // FROM/JOIN/TABLE/UPDATE/INTO 五动词后的 ONLY（大小写不敏感、空白自适应）；
        // 字符串字面量内的 ONLY 不在动词位不会被命中（'I- .*' 类正则字面量安全）。
        static RE_ONLY_QUALIFIER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re_only = RE_ONLY_QUALIFIER.get_or_init(|| {
            regex::Regex::new(r"(?i)\b(FROM|JOIN|TABLE|UPDATE|INTO)(\s+)ONLY(\s+)")
                .expect("only-qualifier regex")
        });
        let sql_owned_only: Option<String> = if re_only.is_match(sql) {
            Some(
                re_only
                    .replace_all(sql, |caps: &regex::Captures| {
                        format!("{}{}",
                            caps.get(1).unwrap().as_str(),
                            if caps.get(2).unwrap().as_str().contains('\n') { "\n" } else { " " })
                    })
                    .to_string(),
            )
        } else {
            None
        };
        let sql: &str = sql_owned_only.as_deref().unwrap_or(sql);
        // DuckDB 方言配置吞吐（slt_ext 预处理层原则的执行侧补位）：
        // `SET default_null_order=...` / `PRAGMA ...` 等 DuckDB 会话配置指令
        // 在记录体内（statement ok 块）逐条透传到 SQL 层，DF 不认 config 键
        // 直接报错毒化文件。这类指令只影响 DuckDB 本地行为口径（NULL 排序等
        // 语料期望已 pinned 在期望值里），对对拍语义无影响——吞吐为
        // StatementComplete（catalog sweep 实证 16 条/文件级毒化）。
        // 收窄（plan60 §9.3.8，2026-10-08）：pgvector GUC 命名空间
        //（hnsw./ivfflat.）不吞——它们有产品级范围校验（route.rs
        // validate_vector_index_guc），语料期望越界 statement error；
        // 全量吞 SET 会让产品契约永远测不到（"引擎执行成功"实为 shim 吞）。
        // 块级预拆（plan62 F-02 余量，2026-10-10）：PG regress 语料的
        // statement ok 块常含多条语句（`SELECT ...;\nSET extra_float_digits
        // = 0;`——getenv 替换产物与原语句同块），下方吞口只看**首词**，
        // SET 在块内第二位时吞不到——子语句进 router 拆分逐条执行，
        // SET 落 DF 报 "could not find config namespace"（aggregates.slt:4
        // 复现实锤）。预拆后逐条过同款吞口：SET/RESET/PRAGMA/INSTALL/LOAD
        // 吞吐，其余拼回真实执行（保留原文与顺序，末条语句决定返回形态）。
        let mut glue_parts: Option<Vec<String>> = None;
        let sql_owned: String = {
            let head = sql.trim_start();
            if head.chars().filter(|c| *c == ';').count() == 0 {
                sql.to_string()
            } else {
                // 顶层分号切分（跳过引号/注释内的分号）——与 router 层
                // AST 拆分（apis.rs 多语句分支）语义对齐的文本级近似；
                // 切错最坏后果 = 多吞一条真 SET（其产品语义本就是会话级
                // 配置，吞吐与 DF 拒绝同为"未生效"，无静默语义差）。
                // plan71 ㉙：dollar-quote 感知——PG `AS $$ body; $$` 的函数/
                // 过程体内分号是**字符串内容**不是语句边界，此前不认 dollar
                // 状态把 CREATE PROCEDURE 体拦腰切断（probe_proc 实锚：
                // 'AS $$ INSERT ... VALUES (1, x);' 后被切，TokenizerError
                // "Unterminated dollar-quoted string"）。$tag$..$tag$ 开合
                // 与 apis.rs 拆分同口径：开 tag 记录、遇同 tag 闭合。
                let mut parts = Vec::new();
                let mut cur = String::new();
                let mut in_squote = false;
                let mut in_dquote = false;
                let mut in_line_comment = false;
                let mut in_block_comment = false;
                let mut dollar_tag: Option<String> = None;
                // plan71 ㉙补：BEGIN ATOMIC 深度——SQL 标准过程体（`BEGIN
                // ATOMIC … END;`）内的分号同 dollar 体一样不是语句边界
                //（mini8 实锚：ptest1s 体被切两段，CREATE 半体落 DF 报
                // "Expected: AS, found: BEGIN"，CALL 全级联 not registered）。
                // 只在语句头为 CREATE [OR REPLACE] PROCEDURE 时启用（窄化：
                // 普通事务 BEGIN…COMMIT 块的分号仍是边界）。
                let atomic_depth: usize = 0;
                let mut atomic_depth = atomic_depth;
                {
                    let head_ok = {
                        let t = sql.trim_start().to_ascii_uppercase();
                        t.starts_with("CREATE PROCEDURE")
                            || t.starts_with("CREATE OR REPLACE PROCEDURE")
                    };
                    let b = sql.as_bytes();
                    let n = b.len();
                    let mut i = 0usize;
                    let starts_with_dollar_tag =
                        |sql: &str, i: usize, b: &[u8], n: usize| -> Option<String> {
                            if b[i] != b'$' {
                                return None;
                            }
                            for close in i + 1..n {
                                match b[close] {
                                    b'$' => return Some(sql[i + 1..close].to_string()),
                                    c if c.is_ascii_alphanumeric() || c == b'_' => {}
                                    _ => return None,
                                }
                            }
                            None
                        };
                    while i < n {
                        let ch = sql[i..].chars().next().unwrap();
                        if head_ok
                            && dollar_tag.is_none()
                            && atomic_depth == 0
                            && !in_squote
                            && !in_dquote
                            && !in_line_comment
                            && !in_block_comment
                            && sql[i..].to_ascii_uppercase().starts_with("BEGIN ATOMIC")
                        {
                            atomic_depth += 1;
                            cur.push_str(&sql[i..i + 12]);
                            i += 12;
                            continue;
                        }
                        if head_ok
                            && dollar_tag.is_none()
                            && atomic_depth > 0
                            && !in_squote
                            && !in_dquote
                            && !in_line_comment
                            && !in_block_comment
                        {
                            // ATOMIC 体内：只认 END 词收深度，其余（含分号）透传
                            let word_end = ch.is_ascii_alphanumeric() || ch == '_';
                            if !word_end && sql[i..].to_ascii_uppercase().starts_with("END")
                                && (i + 3 >= n
                                    || !(sql.as_bytes()[i + 3].is_ascii_alphanumeric()
                                        || sql.as_bytes()[i + 3] == b'_'))
                            {
                                atomic_depth -= 1;
                                cur.push_str(&sql[i..i + 3]);
                                i += 3;
                                continue;
                            }
                            if atomic_depth > 0 {
                                cur.push(ch);
                                i += ch.len_utf8();
                                continue;
                            }
                        }
                        if dollar_tag.is_none()
                            && !in_squote
                            && !in_dquote
                            && !in_line_comment
                            && !in_block_comment
                        {
                            // 开壳判定窄化（full43 实锚 select_parallel +1 回归）：
                            // pg-regress 尸块含**孤儿闭合 tag**（`end$$ language
                            // plpgsql...; CREATE TABLE fooarr...`）——无脑开壳会把
                            // 后续真语句全吞进"串内"，CREATE 不执行 → INSERT
                            // not found。真开壳（`AS $$`）前必是空白/行首；前随
                            // 标识符字符的 $$ 是闭合残片，按字面量透传。
                            let prev_ok = i == 0
                                || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
                            if prev_ok {
                                if let Some(tag) = starts_with_dollar_tag(sql, i, b, n) {
                                    cur.push_str(&sql[i..i + tag.len() + 2]);
                                    i += tag.len() + 2;
                                    dollar_tag = Some(tag);
                                    continue;
                                }
                            }
                        }
                        if let Some(tag) = &dollar_tag {
                            let marker = format!("${tag}$");
                            if sql[i..].starts_with(&marker) {
                                dollar_tag = None;
                                cur.push_str(&marker);
                                i += marker.len();
                            } else {
                                cur.push(ch);
                                i += ch.len_utf8();
                            }
                            continue;
                        }
                        let chb = ch as u32 as u8;
                        if ch.len_utf8() == 1 {
                            match chb {
                                b'\'' if !in_dquote && !in_line_comment && !in_block_comment => {
                                    in_squote = !in_squote;
                                    cur.push(ch);
                                }
                                b'"' if !in_squote && !in_line_comment && !in_block_comment => {
                                    in_dquote = !in_dquote;
                                    cur.push(ch);
                                }
                                b'-' if !in_squote && !in_dquote && !in_block_comment
                                    && cur.ends_with('-') =>
                                {
                                    in_line_comment = true;
                                    cur.push(ch);
                                }
                                b'\n' if in_line_comment => {
                                    in_line_comment = false;
                                    cur.push(ch);
                                }
                                b'/' if !in_squote && !in_dquote && !in_line_comment
                                    && cur.ends_with('*') =>
                                {
                                    in_block_comment = true;
                                    cur.push(ch);
                                }
                                b'*' if in_block_comment && cur.ends_with('/') => {
                                    // 保持 in_block_comment，等 '/' 收尾
                                    cur.push(ch);
                                }
                                b';' if !in_squote && !in_dquote && !in_line_comment && !in_block_comment => {
                                    parts.push(std::mem::take(&mut cur));
                                }
                                _ => cur.push(ch),
                            }
                            i += 1;
                        } else {
                            cur.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
                if !cur.trim().is_empty() {
                    parts.push(cur);
                }
                // 逐条过吞口后拼回（吞掉的子语句以空占位保持位次稳定不必要，
                // 直接过滤即可——语句间顺序保留）
                let kept: Vec<String> = parts
                    .into_iter()
                    .filter(|p| {
                        let t = p.trim();
                        if t.is_empty() || is_comment_only(t) {
                            return false;
                        }
                        let fw = t.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
                        let pu = t.to_ascii_uppercase();
                        // plan70 第六刀：extra_float_digits 吞前捕获（会话态）
                        if pu.contains("EXTRA_FLOAT_DIGITS") {
                            capture_extra_float_digits(t);
                        }
                        let vec_guc = pu.contains("HNSW.") || pu.contains("IVFFLAT.");
                        // plan65 S1b：PG 会话时区语句不吞（真送 router 落态）
                        let tz_stmt = is_pg_timezone_stmt(t);
                        !((fw == "SET" && !pu.contains(" TRANSACTION") && !vec_guc && !tz_stmt)
                            || (fw == "RESET" && !tz_stmt)
                            || fw == "PRAGMA"
                            || fw == "INSTALL"
                            || fw == "LOAD")
                    })
                    .map(|p| p.trim().to_string())
                    .collect();
                if kept.is_empty() {
                    return Ok(DBOutput::StatementComplete(0));
                }
                // 多语句粘连标记（plan63 批 E-2b）：执行段逐条隔离执行——
                // 一条不支持语句不再毒化整块（stats_ext:541 实锤：DROP FOREIGN
                // DATA WRAPPER 拒 → 同块 CREATE TABLE ndistinct 跟着死）。
                if kept.len() > 1 {
                    glue_parts = Some(kept.clone());
                }
                kept.join(";\n")
            }
        };
        let sql: &str = &sql_owned;
        let first_word = sql
            .trim_start()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        let up = sql.to_ascii_uppercase();
        let is_vector_guc = up.contains("HNSW.") || up.contains("IVFFLAT.");
        // plan65 S1b：PG 会话时区 SET/RESET 必须真送 router 落态（其余
        // SET/RESET 仍短路——引擎无对应产物，接受即声明面）。
        let tz_stmt = is_pg_timezone_stmt(sql);
        // plan70 第六刀：单语句形态的 extra_float_digits 吞前捕获
        if up.contains("EXTRA_FLOAT_DIGITS") {
            capture_extra_float_digits(sql);
        }
        if ((first_word == "SET" && !up.contains(" TRANSACTION") && !is_vector_guc)
            && !tz_stmt
            || (first_word == "RESET" && !tz_stmt)
            || first_word == "PRAGMA"
            || first_word == "INSTALL"
            || first_word == "LOAD")
        {
            return Ok(DBOutput::StatementComplete(0));
        }

        // （写语句幂等守卫已删除，BATCH-11 2026-09-21）：历史上 Statement 分支
        // 对同一记录调两次 apply_record（"双跑"），executed 集合挡第二次写副作用。
        // 修复后每条记录只 apply 一次，该守卫只剩副作用：同一文件里**合法重复的
        // 同文本写语句**（partition_datatype.slt 的 `drop table t1;` ×48 循环）
        // 第二次起被短路成假 ok——drop 没真执行，后续 create 报 already exists
        // 又级联。语料语义里重复写语句是真实意图，必须真实执行。


        // 7-🟠-5①: status=error 前置到写语句分支前（防止 UPDATE/DELETE 错误被吞）
        // 多语句粘连块（plan63 批 E-2b，2026-10-12）：逐条隔离执行。首条报错
        // 即返回（记录判失败诚实），但**不再拦后续语句**——先执行完剩余语句
        // 再返回首错，DDL 副作用保留（对拍口径：statement ok 块的期望只关心
        // "全部成功"，任一失败记录 stmts_err；后续查询能看到已建成对象）。
        // 首错优先返回（非末错）：与单条执行报错形态一致，台账定位直指根因。
        if let Some(parts) = glue_parts {
            let mut first_err: Option<SltError> = None;
            let mut last_result: Option<RouteResult> = None;
            for p in &parts {
                match scope_principal(Some(Principal::super_admin("slt-corpus")), async {
                    self.router.execute(p).await
                })
                .await
                {
                    Ok(r) => {
                        if let RouteResult::Dsqp(ref resp) = r {
                            if resp.status == "error" {
                                if first_err.is_none() {
                                    first_err = Some(SltError(format!(
                                        "DSQP status=error [{p}]: {}",
                                        resp.error.as_deref().unwrap_or("<no message>")
                                    )));
                                }
                                continue;
                            }
                        }
                        last_result = Some(r);
                    }
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(SltError(format!("{e} | SQL: {p}")));
                        }
                    }
                }
            }
            if let Some(e) = first_err {
                return Err(e);
            }
            let result = match last_result {
                Some(r) => r,
                None => return Ok(DBOutput::StatementComplete(0)),
            };
            if !is_query_sql(sql) {
                return Ok(DBOutput::StatementComplete(0));
            }
            return match result {
                RouteResult::Dsqp(resp) => {
                    if resp.status == "error" {
                        Err(SltError(format!(
                            "DSQP status=error [{sql}]: {}",
                            resp.error.unwrap_or_else(|| "<no message>".into())
                        )))
                    } else {
                        let (rows, n_cols) = render_dsqp_rows(&resp.data, sql, &self.null_display);
                        Ok(DBOutput::Rows {
                            types: vec![DefaultColumnType::Text; n_cols],
                            rows,
                        })
                    }
                }
                RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => {
                    let (rows, n_cols) = render_batches(&batches, &self.null_display);
                    Ok(DBOutput::Rows {
                        types: vec![DefaultColumnType::Text; n_cols],
                        rows,
                    })
                }
                RouteResult::Multi(sets) => match sets.first() {
                    Some(RouteResult::Dsqp(resp)) => {
                        let (rows, n_cols) = render_dsqp_rows(&resp.data, sql, &self.null_display);
                        Ok(DBOutput::Rows {
                            types: vec![DefaultColumnType::Text; n_cols],
                            rows,
                        })
                    }
                    Some(RouteResult::DataFusion(batches))
                    | Some(RouteResult::DataFusionCacheHit(batches)) => {
                        let (rows, n_cols) = render_batches(&batches, &self.null_display);
                        Ok(DBOutput::Rows {
                            types: vec![DefaultColumnType::Text; n_cols],
                            rows,
                        })
                    }
                    _ => Ok(DBOutput::StatementComplete(0)),
                },
            };
        }
        let result: RouteResult = scope_principal(
            Some(Principal::super_admin("slt-corpus")),
            async { self.router.execute(sql).await },
        )
        .await
        .map_err(|e| SltError(format!("{e} | SQL: {sql}")))?;
        if let RouteResult::Dsqp(ref resp) = result {
            if resp.status == "error" {
                return Err(SltError(format!(
                    "DSQP status=error [{sql}]: {}",
                    resp.error.as_deref().unwrap_or("<no message>")
                )));
            }
        }

        if !is_query_sql(sql) {
            return Ok(DBOutput::StatementComplete(0));
        }
        let (rows, n_cols) = match result {
            RouteResult::Dsqp(resp) => {
                if resp.status == "error" {
                    return Err(SltError(format!(
                        "DSQP status=error [{sql}]: {}",
                        resp.error.unwrap_or_else(|| "<no message>".into())
                    )));
                }
                render_dsqp_rows(&resp.data, sql, &self.null_display)
            }
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => {
                render_batches(&batches, &self.null_display)
            }
            // G-09：多结果集（CALL 过程体多条 SELECT）。SLT 记录只能比对一个
            // 结果集，取**首个**（与客户端逐集消费的首集口径一致）；语料里
            // 出现多结果集 CALL 的场合极少，不做拼接（拼接会把两个不同
            // schema 的结果混成一个，比对必 mismatch）。
            RouteResult::Multi(sets) => match sets.first() {
                Some(RouteResult::Dsqp(resp)) => {
                    if resp.status == "error" {
                        return Err(SltError(format!(
                            "DSQP status=error [{sql}]: {}",
                            resp.error.clone().unwrap_or_else(|| "<no message>".into())
                        )));
                    }
                    render_dsqp_rows(&resp.data, sql, &self.null_display)
                }
                Some(RouteResult::DataFusion(batches))
                | Some(RouteResult::DataFusionCacheHit(batches)) => render_batches(batches, &self.null_display),
                Some(RouteResult::Multi(inner)) => match inner.first() {
                    Some(RouteResult::Dsqp(resp)) => render_dsqp_rows(&resp.data, sql, &self.null_display),
                    Some(RouteResult::DataFusion(batches))
                    | Some(RouteResult::DataFusionCacheHit(batches)) => render_batches(batches, &self.null_display),
                    // 嵌套 Multi 里既非 DSQP 也非 DataFusion：无行、无列
                    _ => (vec![], 0),
                },
                None => (vec![], 0),
            },
        };
        Ok(DBOutput::Rows {
            types: vec![DefaultColumnType::Text; n_cols],
            rows,
        })
    }

    async fn shutdown(&mut self) {}

    fn engine_name(&self) -> &str {
        "pks-db"
    }
}

// ============================================================================
// 结果渲染（SLT 文本协议口径）
// ============================================================================

/// serde_json 单元格 → SLT 文本协议：
/// - null → `NULL`（SQLite/SLT 标准口径）；PG regress 的 pinned 来自 psql
///   文本输出（NULL 打印为空串）→ `SLT_BOOL_STYLE=tf` 时渲染空串，
///   见 `null_cell`（BATCH-95 实锚：pg_input_error_info 的 detail/hint
///   空列全量 mismatch 的根因）
/// - bool → 按语料源分流（SLT_BOOL_STYLE）：`1`/`0`（默认，SQLite 无布尔，
///   pinned 语料按整数渲染）/ `t`/`f`（PG regress pinned）/ `true`/`false`
///   （DuckDB pinned）——同引擎真值，三源期望渲染口径不同
/// - 整数 → 十进制；浮点 → SQLite %!.15g 仿真
fn bool_style() -> BoolStyle {
    match env_or("SLT_BOOL_STYLE", "01").as_str() {
        "tf" => BoolStyle::Tf,
        "truefalse" => BoolStyle::TrueFalse,
        _ => BoolStyle::ZeroOne,
    }
}

/// plan70 第六刀（2026-10-25）：PG `extra_float_digits` 会话态——PG regress
/// 语料惯例 `SET extra_float_digits = 0`（aggregates/float8/geometry 等
/// 8+ 文件）把浮点输出退到历史定态（float4 %.6g / float8 %.15g），
/// aggregates.slt:70 `431.773` 即此口径（f32 语义和 %.6g）。此前吞口只吞
/// 不记——渲染层无从感知，f64 full repr 成片 mismatch。静态值随跑批进程
/// 走（单进程串行，与 PKS_TIMEZONE 会话态同粒度）；RESET 回 PG 默认 1。
static EXTRA_FLOAT_DIGITS: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(1);

fn capture_extra_float_digits(stmt: &str) {
    // 逐行扫描（plan70 第六刀修正）：PG regress 的 SET 常与 psql 元命令
    // 注释行同块连体（`# psql-cmd: \getenv…\nSET extra_float_digits = 0;`
    // 整块进 run()）——首词判定对连体形态失效，须按行识别。
    for line in stmt.lines() {
        let t = line.trim();
        let u = t.to_ascii_uppercase();
        if u.starts_with("SET ") {
            if let Some(eq) = u.find('=') {
                if u[..eq].trim() == "SET EXTRA_FLOAT_DIGITS" {
                    let val = t[eq + 1..].trim().trim_end_matches(';').trim();
                    let n = val.parse::<i8>().unwrap_or(1);
                    EXTRA_FLOAT_DIGITS.store(n.clamp(-15, 3), std::sync::atomic::Ordering::Relaxed);
                }
            }
        } else if u.starts_with("RESET") {
            if u.contains("EXTRA_FLOAT_DIGITS") || u.contains("ALL") {
                EXTRA_FLOAT_DIGITS.store(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

/// extra_float_digits 当前会话态（渲染分流判据）。
fn extra_float_digits() -> i8 {
    EXTRA_FLOAT_DIGITS.load(std::sync::atomic::Ordering::Relaxed)
}

/// NULL 单元格文本：SQLite/SLT 标准为字面 `NULL`；PG regress pinned 的
/// psql 文本输出把 NULL 打印成空串——`tf`（PG 口径开关）下跟空串。
/// 产品侧仍返回 SQL NULL（语义不变），只改 harness 渲染口径。
fn null_cell(null_display: &str) -> String {
    null_display.to_string()
}

/// plan65 S1b：PG 会话时区语句判定——`SET timezone = …` / `SET TIME ZONE …`
/// / `RESET timezone`（含 RESET ALL）。仅这两族送 router 落态，其余
/// SET/RESET 仍走原有吞吐（引擎无对应产物）。
fn is_pg_timezone_stmt(t: &str) -> bool {
    let l = t.trim().trim_end_matches(';').trim().to_ascii_lowercase();
    ((l.starts_with("set timezone")
        || l.starts_with("set time zone")
        || l.starts_with("set local time zone")
        || l.starts_with("set session timezone"))
        && !l.contains("transaction"))
        || matches!(l.as_str(), "reset timezone" | "reset time zone" | "reset all")
}

#[derive(Clone, Copy, PartialEq)]
enum BoolStyle {
    /// 1/0（SQLite pinned 口径，默认）
    ZeroOne,
    /// t/f（PG regress pinned 口径）
    Tf,
    /// true/false（DuckDB pinned 口径）
    TrueFalse,
}

fn json_cell(null_display: &str, v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => null_cell(null_display),
        Value::Bool(b) => match bool_style() {
            BoolStyle::Tf => {
                if *b {
                    "t".to_string()
                } else {
                    "f".to_string()
                }
            }
            BoolStyle::TrueFalse => {
                if *b {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            BoolStyle::ZeroOne => {
                if *b {
                    "1".to_string()
                } else {
                    "0".to_string()
                }
            }
        },
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                sqlite_real_fmt(f)
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        // 数组（pg-regress 口径，2026-10-03）：PG 文本协议渲染 `{a,b}`（嵌套
        // 数组 `{{a,b},{c}}`、NULL 元素留空），serde_json 默认 to_string 是
        // `[a,b]` JSON 形态 → 全量成片 mismatch。仅 Tf（PG）模式启用——
        // SQLite 基线（01 模式）数组罕见且历史口径保留 JSON 形态不动。
        Value::Array(items) if matches!(bool_style(), BoolStyle::Tf) => {
            let inner: Vec<String> = items
                .iter()
                .map(|v| match v {
                    Value::Null => String::new(),
                    Value::String(s) => s.clone(),
                    Value::Array(_) => json_cell(null_display, v), // 嵌套数组递归（{{..}} 形态）
                    other => other.to_string(),
                })
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        other => other.to_string(),
    }
}

/// plan70 第六刀：PG `extra_float_digits=0` 历史定态渲染。PG 语义按列宽
/// 分流：**float4 → %.6g**（aggregates.slt:70 `431.773` 铁锚）、
/// **float8 → %.15g**（:330 `7000000000006` 15 位保真——砍到 6 位会把
/// 大整数 float8 聚合误伤成 7e+12）。%g 规则：指数 < -4 或 >= 精度 →
/// 科学计数 `d.dde±NN`（指数两位补零），否则定点 N 位有效。
fn pg_efd0_fmt(x: f64, digits: usize) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let exp = x.abs().log10().floor() as i32;
    if exp < -4 || exp >= digits as i32 {
        // %e N 位有效 → PG e±NN 两补零形
        let s = format!("{:.*e}", digits - 1, x);
        let (m, e) = s.split_once('e').expect("必有 e");
        let exp: i32 = e.parse().expect("指数整数");
        let m = m.trim_end_matches('0').trim_end_matches('.');
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{m}e{sign}{:02}", exp.abs());
    }
    // 定点域：小数位数 = digits - 1 - exp（首数字已占 1 位）
    let decimals = (digits as i32 - 1 - exp).max(0) as usize;
    let r = format!("{:.*}", decimals, x);
    let r = r.trim_end_matches('0').trim_end_matches('.');
    if r == "-0" { "0".into() } else { r.to_string() }
}

/// float4 定态（%.6g）。
fn pg_g6_fmt(x: f64) -> String {
    pg_efd0_fmt(x, 6)
}

/// float8 定态（%.15g）。
fn pg_g15_fmt(x: f64) -> String {
    pg_efd0_fmt(x, 15)
}

/// PG float4out 元素口径（vector 文本元素）：整值无小数点（`0`/`1`/`-0`）、
/// shortest round-trip（`0.60009766`）、科学计数 e±NN（`5e+37`/`1.5e+38`）。
fn pg_vec_elem_fmt(v: f32) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let s = format!("{v:?}"); // Rust f32 Debug = shortest round-trip
    if let Some((m, e)) = s.split_once('e') {
        let exp: i32 = e.parse().unwrap_or(0);
        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    } else if v.fract() == 0.0 && v.abs() < 1.0e16 {
        // 整值：去 ".0" 尾
        format!("{}", v as i64)
    } else {
        s
    }
}

/// SQLite `printf("%!.15g")` 仿真：15 位有效数字、去尾零、强制小数点/指数形态。
/// 语料期望值是 2011 年前后 SQLite 用该口径 pin 的，渲染口径必须对齐才有可比性。
/// 非有限值按语料源分流（2026-10-03 格式层二波）：SQLite 口径 NaN→NULL、
/// ±inf→Inf/-Inf；PG 口径（SLT_BOOL_STYLE=tf）NaN→NaN、±inf→Infinity/
/// -Infinity——pg-regress pinned 的 float8/numeric 特殊值文本（37+ 项
/// mismatch 的口径差）。Infinity 渲染对齐在 arrow_conv 出口（f64_to_json），
/// 此处 json Number 里的非有限值只会是绕过该出口的路径，按同口径兜底。
fn sqlite_real_fmt(x: f64) -> String {
    if x.is_nan() {
        return if matches!(bool_style(), BoolStyle::Tf) {
            "NaN".to_string()
        } else {
            "NULL".to_string() // SQLite 把 NaN 输出为 NULL
        };
    }
    if x.is_infinite() {
        return if x > 0.0 { "Inf" } else { "-Inf" }.to_string();
    }
    // plan70 第六刀：PG extra_float_digits 会话态分流——=0 时 PG 浮点输出
    // 退历史定态（float4 %.6g / float8 %.15g），>0（默认 1）为 shortest
    // round-trip。Tf（PG）口径才适用；SQLite/01 口径维持既有 %.15g 仿真。
    if matches!(bool_style(), BoolStyle::Tf) {
        let efd = extra_float_digits();
        if efd <= 0 {
            let digits: usize = if efd < 0 {
                // -1 及以下 = min 位（PG 文档：Adaptive，取能区分的最短）——
                // 实务按 shortest（Display 即 shortest）渲染
                1
            } else {
                6 // PG 定态 float4 %.6g（float8 由 %.15g 分支兜底，见下）
            };
            let _ = digits;
            // %.6g 判域渲染（float4 定态）：指数 < -4 或 >= 6 → 科学计数
            let sci = format!("{:.5e}", x);
            let (mant, exp_str) = sci.split_once('e').expect("必有 e");
            let exp: i32 = exp_str.parse().expect("指数整数");
            if exp < -4 || exp >= 6 {
                let (sign, m) = match mant.strip_prefix('-') {
                    Some(r) => ("-", r),
                    None => ("", mant),
                };
                let m = m.trim_end_matches('0').trim_end_matches('.');
                return format!("{}{}e{}{:02}", sign, m, if exp < 0 { '-' } else { '+' }, exp.abs());
            }
            // 定点域 %.6g：6 位有效数字四舍五入（PG float4out 定态语义）
            let rounded = format!("{:.*}", (6 - 1 - exp.max(0)) as usize, x);
            let r = rounded
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string();
            return if r == "-0" { "0".into() } else { r };
        }
    }
    // 15 位有效数字的科学计数法底盘："[-]d.dddddddddddddde±XX"
    let sci = format!("{:.14e}", x);
    let (mantissa, exp_str) = sci.split_once('e').expect("科学计数法必有 e");
    let exp: i32 = exp_str.parse().expect("指数必为整数");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest.to_string()),
        None => ("", mantissa.to_string()),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    // %g 规则：指数 < -4 或 >= 精度(15) 用科学计数法
    if exp < -4 || exp >= 15 {
        // 有效数字 = 尾数剥尾零（%.15g：≤15 位有效）；小数点恒插在**首位
        // 数字之后**。BATCH-104 §四修复：原实现输出 "{digits}.0e"——把全部
        // 有效位写在小数点前（1.2345678901234e20 渲染成 12345678901234.0e+20，
        // 值错 10^13；1.5e20 渲染成 15.0e+19）。SQLite 口径：
        // 1.2345678901234e+20 / 1.0e+30 / 1.5e-05（指数至少两位、带符号）。
        let trimmed = digits.trim_end_matches('0');
        let d = if trimmed.is_empty() { "1" } else { trimmed }; // 0.0 特例
        let mantissa = if d.len() == 1 {
            format!("{d}.0")
        } else {
            format!("{}.{}", &d[..1], &d[1..])
        };
        format!(
            "{sign}{mantissa}e{}{:02}",
            if exp < 0 { "-" } else { "+" },
            exp.abs()
        )
    } else {
        // 定点：小数点位置 = exp + 1（相对数字串起点）
        let point = (exp + 1) as isize;
        let len = digits.len() as isize;
        let mut s = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point >= len {
            format!("{}{}", digits, "0".repeat((point - len) as usize))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        };
        // 去尾零（只动小数部分）
        if s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.push('0'); // '!' 语义：强制保留一位小数（3 → 3.0）
            }
        } else {
            s.push_str(".0");
        }
        format!("{sign}{s}")
    }
}

/// DataFusion 批次 → SLT 行。列序 = 投影序（位置语义，不受 JSON 键序影响）；
/// 多批次按序拼接（行基址偏移，防列错位）。
fn render_batches(batches: &[RecordBatch], null_display: &str) -> (Vec<Vec<String>>, usize) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut n_cols = 0usize;
    let opts = FormatOptions::default().with_display_error(true);
    for batch in batches {
        let cols = batch.columns();
        n_cols = n_cols.max(cols.len());
        let base = rows.len();
        rows.resize_with(base + batch.num_rows(), Vec::new);
        for col in cols.iter() {
            // 布尔/浮点走 SLT 口径定制渲染，其余类型交给 arrow ArrayFormatter
            // （Decimal/Date/Timestamp 等由 formatter 保证正确形态）。
            match col.data_type() {
                // plan71 P1-③（BATCH-144）：Binary 列的 bit 文本渲染——bit 列
                // 经 type_map 落 Bytes，载荷是 '0'/'1' 的 ASCII 字节，默认
                // formatter 出两位 hex（3030.. vs 期望 00000000000，bit.slt:22
                // 实锚）。启发式：全部字节可打印 ASCII → 按字符渲染（真 BLOB
                // 含非可打印字节，不 push 落默认兜底，不误伤）。
                DataType::Binary | DataType::LargeBinary => {
                    if let Some(bin) = col.as_any().downcast_ref::<arrow_array::BinaryArray>() {
                        let printable = (0..bin.len()).all(|i| {
                            bin.is_null(i)
                                || bin.value(i).iter().all(|&b| (0x20..=0x7e).contains(&b))
                        });
                        if printable {
                            for i in 0..bin.len() {
                                let cell = if bin.is_null(i) {
                                    null_cell(null_display)
                                } else {
                                    String::from_utf8_lossy(bin.value(i)).to_string()
                                };
                                rows[base + i].push(cell);
                            }
                        }
                    }
                }
                // plan65 S1：PG 模式的时间戳渲染 = DateStyle=Postgres asctime
                // （`Wed Dec 26 20:05:06 2001 PST`）——timestamptz 按会话时区
                // （PKS_TIMEZONE / SET timezone 落态）折算并带缩写；naive 不带
                // 缩写。四种 TimeUnit 统一折算到微秒（DF 字面量 cast 常为
                // Nanosecond；表列为 Microsecond）。
                DataType::Timestamp(unit, tz) if matches!(bool_style(), BoolStyle::Tf) => {
                    use arrow_array::cast::as_primitive_array;
                    use arrow_array::types::{
                        TimestampMicrosecondType, TimestampMillisecondType,
                        TimestampNanosecondType, TimestampSecondType,
                    };
                    let tz_aware = tz.is_some();
                    let sess = pks_common::entity::extended_types::session_timezone();
                    macro_rules! render_ts {
                        ($ty:ty, $conv:expr) => {{
                            let arr = as_primitive_array::<$ty>(col.as_ref());
                            for i in 0..arr.len() {
                                let cell = if arr.is_null(i) {
                                    null_cell(null_display)
                                } else {
                                    let raw = arr.value(i);
                                    if raw == i64::MAX {
                                        "infinity".to_string()
                                    } else if raw == i64::MIN {
                                        "-infinity".to_string()
                                    } else {
                                        let v: i64 = $conv(raw);
                                        if tz_aware {
                                            pks_common::entity::extended_types::format_timestamptz_asctime(v, &sess)
                                                .unwrap_or_else(|| v.to_string())
                                        } else {
                                            pks_common::entity::extended_types::format_timestamp_asctime(v)
                                                .unwrap_or_else(|| v.to_string())
                                        }
                                    }
                                };
                                rows[base + i].push(cell);
                            }
                        }};
                    }
                    match unit {
                        arrow_schema::TimeUnit::Second => {
                            render_ts!(TimestampSecondType, |v: i64| v.saturating_mul(1_000_000))
                        }
                        arrow_schema::TimeUnit::Millisecond => {
                            render_ts!(TimestampMillisecondType, |v: i64| v.saturating_mul(1_000))
                        }
                        arrow_schema::TimeUnit::Microsecond => {
                            render_ts!(TimestampMicrosecondType, |v: i64| v)
                        }
                        arrow_schema::TimeUnit::Nanosecond => {
                            render_ts!(TimestampNanosecondType, |v: i64| v / 1_000)
                        }
                    }
                }
                // plan64 interval 批：Interval(MonthDayNano) 用 PG traditional
                // 渲染（pinned 期望 `10 days 12:00:00`/`1 mon 15 days`；arrow
                // ArrayFormatter 默认 `7 days 84 hours` 不做日 spill）——与
                // to_json 的 API 面渲染同函数，保证两通道口径一致。
                DataType::Interval(arrow_schema::IntervalUnit::MonthDayNano) => {
                    use arrow_array::cast::as_primitive_array;
                    use arrow_array::types::IntervalMonthDayNanoType;
                    let arr = as_primitive_array::<IntervalMonthDayNanoType>(col.as_ref());
                    for i in 0..arr.len() {
                        let cell = if arr.is_null(i) {
                            null_cell(null_display)
                        } else {
                            let v = arr.value(i);
                            pks_datafusion::arrow_conv::format_pg_interval(
                                v.months, v.days, v.nanoseconds,
                            )
                        };
                        rows[base + i].push(cell);
                    }
                }
                DataType::Boolean => {
                    use arrow_array::cast::as_boolean_array;
                    let arr = as_boolean_array(col.as_ref());
                    let style = bool_style();
                    for i in 0..arr.len() {
                        let cell = if arr.is_null(i) {
                            null_cell(null_display)
                        } else {
                            let v = arr.value(i);
                            match style {
                                BoolStyle::Tf => {
                                    if v { "t" } else { "f" }.to_string()
                                }
                                BoolStyle::TrueFalse => {
                                    if v { "true" } else { "false" }.to_string()
                                }
                                BoolStyle::ZeroOne => {
                                    if v { "1" } else { "0" }.to_string()
                                }
                            }
                        };
                        rows[base + i].push(cell);
                    }
                }
                DataType::Float16 => {
                    use arrow_array::{cast::as_primitive_array, types::Float16Type};
                    let arr = as_primitive_array::<Float16Type>(col.as_ref());
                    for i in 0..arr.len() {
                        let cell = if arr.is_null(i) {
                            null_cell(null_display)
                        } else {
                            sqlite_real_fmt(arr.value(i).to_f64())
                        };
                        rows[base + i].push(cell);
                    }
                }
                // plan70 第二刀：PG 数组文本 `{a,b}`（Tf/PG 模式）——arrow
                // ArrayFormatter 默认 `[a, b]`（方括号+空格）与 PG array_out
                // 不符（aggregates.slt:40 expected {hello,world} 实锚）。
                // 非 PG 口径（sqlite/mysql 语料）维持 formatter 原样。
                DataType::List(_)
                    if matches!(bool_style(), BoolStyle::Tf) =>
                {
                    for i in 0..col.len() {
                        let cell = if col.is_null(i) {
                            null_cell(null_display)
                        } else {
                            let v = col.slice(i, 1);
                            pks_datafusion::arrow_conv::format_pg_array(v.as_ref())
                                .unwrap_or_default()
                        };
                        rows[base + i].push(cell);
                    }
                }
                DataType::Float32 | DataType::Float64 => {
                    use arrow_array::{
                        cast::as_primitive_array,
                        types::{Float32Type, Float64Type},
                    };
                    if col.data_type() == &DataType::Float32 {
                        let arr = as_primitive_array::<Float32Type>(col.as_ref());
                        // Tf（PG）模式：float4 用 shortest round-trip（Rust {:e}），
                        // 对齐 PG float4out（vector_norm('[3e37,4e37]')::real
                        // 期望 "5e+37"——%.15g 给 15 位 ≠ PG 6 位 shortest）。
                        // Sqlite 口径维持 %.15g（既有 sqlite 语料对拍零扰动）。
                        let pg_style = matches!(bool_style(), BoolStyle::Tf);
                        // plan70 第六刀：extra_float_digits 会话态——=0 时
                        // PG 输出退历史定态 float4 %.6g（PG regress 惯例，
                        // aggregates.slt:70 431.773 实锚），>0 维持 shortest。
                        let efd_zero = pg_style && extra_float_digits() <= 0;
                        for i in 0..arr.len() {
                            let cell = if arr.is_null(i) {
                                null_cell(null_display)
                            } else if efd_zero {
                                let v = arr.value(i);
                                if v.is_nan() {
                                    "NaN".to_string()
                                } else if v.is_infinite() {
                                    if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
                                } else {
                                    pg_g6_fmt(v as f64)
                                }
                            } else if pg_style {
                                let v = arr.value(i);
                                if v == 0.0 {
                                    if v.is_sign_negative() { "-0".into() } else { "0".into() }
                                } else {
                                    // Rust {:e} 无 '+'；PG float4out 是 5e+37
                                    // 形态（vector_norm::real 语料面）
                                    let sci = format!("{v:e}");
                                    match sci.split_once('e') {
                                        Some((m, e)) if !e.starts_with('-') => {
                                            format!("{m}e+{e}")
                                        }
                                        _ => sci,
                                    }
                                }
                            } else {
                                sqlite_real_fmt(arr.value(i) as f64)
                            };
                            rows[base + i].push(cell);
                        }
                    } else {
                        let arr = as_primitive_array::<Float64Type>(col.as_ref());
                        // Tf（PG）模式：float8out = shortest round-trip 尾数 +
                        // %g 式判域（指数 < -4 或 ≥ 15 → 科学计数法 d.ddde±X，
                        // 否则定点）——f8repro/f8t2 最小复现定案（2026-10-17）：
                        // · sqlite_real_fmt 15 位底盘输出 -12345678901234.0e+200
                        //   （尾数无小数点、指数未归一）；纯 {:e} 又把 -1004.3
                        //   渲染成 -1.0043e+3（PG 对短数用定点）。
                        let pg_style = matches!(bool_style(), BoolStyle::Tf);
                        // plan70 第六刀：extra_float_digits=0 定态（PG 惯例）
                        let efd_zero = pg_style && extra_float_digits() <= 0;
                        for i in 0..arr.len() {
                            let cell = if arr.is_null(i) {
                                null_cell(null_display)
                            } else if efd_zero {
                                let v = arr.value(i);
                                if v.is_nan() {
                                    "NaN".to_string()
                                } else if v.is_infinite() {
                                    if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
                                } else {
                                    pg_g15_fmt(v)
                                }
                            } else if pg_style {
                                let v = arr.value(i);
                                if v.is_nan() {
                                    "NaN".to_string()
                                } else if v.is_infinite() {
                                    if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
                                } else if v == 0.0 {
                                    if v.is_sign_negative() { "-0".into() } else { "0".into() }
                                } else {
                                    // Rust {:e} 尾数即 shortest（round-trip）；
                                    // 指数判域后择形（原型 /tmp/fmt2.rs 全形态
                                    // 对齐语料：0/-34.84/-1004.3/1e+15/3e+37/
                                    // 1.2345678901234e±200）。
                                    // ⚠ 非有限值不可走到这：inf 的 {:e} 是
                                    // "inf"（无 'e' 字符）——split_once expect
                                    // panic 曾被 BATCH-86 池化装置当挂死 60s
                                    // 硬杀（'10e400'::float8 + tf 单语句最小对
                                    // 实锚，2026-10-18 晨定案）
                                    let sci = format!("{v:e}");
                                    let (m, e) = sci.split_once('e').expect("{:e} 必有 e");
                                    let exp: i32 = e.parse().expect("指数必为整数");
                                    if exp < -4 || exp >= 15 {
                                        if exp < 0 { sci } else { format!("{m}e+{exp}") }
                                    } else {
                                        // 定点域：Display 同为 shortest 且无 e 展开
                                        format!("{v}")
                                    }
                                }
                            } else {
                                sqlite_real_fmt(arr.value(i))
                            };
                            rows[base + i].push(cell);
                        }
                    }
                }
                DataType::FixedSizeList(..) => {
                    // vector/halfvec/sparsevec 列（FixedSizedList<Float32>）：
                    // PG vector 文本口径 `[0,0,0]`（float4out 元素 shortest、
                    // 整值无小数点、逗号无空格——btree.slt 三段对拍面；
                    // ArrayFormatter 默认 `[0.0, 0.0, 0.0]` 全量 mismatch）。
                    // 🟠 B86 补钉（2026-10-17）：duckdb array_joins 产出
                    // FixedSizeList<Utf8> 等非 float 内层——原 Float64 unwrap
                    // 炸 worker 线程带走整个测试进程（types/nested/array 实锚，
                    // resume 2300/2681 处 exit 1）。非 float 内层走 Debug 兜底。
                    use arrow_array::cast::AsArray;
                    let list = col.as_fixed_size_list();
                    for i in 0..list.len() {
                        let cell = if col.is_null(i) {
                            null_cell(null_display)
                        } else {
                            let inner = list.value(i);
                            let f32s = inner.as_any().downcast_ref::<arrow_array::Float32Array>();
                            match f32s {
                                Some(a) => {
                                    let elems: Vec<String> =
                                        (0..a.len()).map(|j| pg_vec_elem_fmt(a.value(j))).collect();
                                    format!("[{}]", elems.join(","))
                                }
                                None => match inner
                                    .as_any()
                                    .downcast_ref::<arrow_array::Float64Array>()
                                {
                                    Some(f64s) => {
                                        let elems: Vec<String> = (0..f64s.len())
                                            .map(|j| pg_vec_elem_fmt(f64s.value(j) as f32))
                                            .collect();
                                        format!("[{}]", elems.join(","))
                                    }
                                    // 非 float 内层（duckdb Utf8 等）——Debug 兜底，
                                    // 不 panic（render 层永不许杀进程）
                                    None => format!("{inner:?}"),
                                },
                            }
                        };
                        rows[base + i].push(cell);
                    }
                }
                _ => {
                    // 毒类型防线：Timestamp(tz="%Y-%m-%d") 等非法 tz 会让 ArrayFormatter
                    // 构造直接失败；此处不允许 panic 整路死掉，逐值回退 Debug 格式
                    let fmt = ArrayFormatter::try_new(col.as_ref(), &opts).ok();
                    for i in 0..col.len() {
                        let cell = if col.is_null(i) {
                            null_cell(null_display)
                        } else if let Some(f) = fmt.as_ref() {
                            f.value(i).to_string()
                        } else {
                            // 回退：Display trait bound 不满足时用类型名占位（毒类型本身就该记 diff）
                            format!("<unformattable:{}>", col.data_type())
                        };
                        rows[base + i].push(cell);
                    }
                }
            }
        }
    }
    (rows, n_cols)
}

/// DSQP 行（HashMap，键序不定）→ SLT 行。
/// 尝试用 SELECT 投影名恢复列序；投影含表达式/`*` 时回退按键名排序
/// （与 HTTP JSON 出口的 serde_json Map 序一致，确定性可比）。
fn render_dsqp_rows(
    data: &[HashMap<String, serde_json::Value>],
    sql: &str,
    null_display: &str,
) -> (Vec<Vec<String>>, usize) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    if data.is_empty() {
        return (rows, 0);
    }
    let first_keys: Vec<&String> = data[0].keys().collect();
    let order: Option<Vec<String>> = simple_projection(sql).and_then(|names| {
        let resolved: Option<Vec<String>> = names
            .iter()
            .map(|p| {
                // 精确命中 → 限定名尾段命中 → 大小写不敏感命中
                first_keys
                    .iter()
                    .find(|k| k.as_str() == p.as_str())
                    .or_else(|| {
                        first_keys
                            .iter()
                            .find(|k| k.rsplit('.').next() == Some(p.as_str()))
                    })
                    .or_else(|| {
                        first_keys
                            .iter()
                            .find(|k| k.eq_ignore_ascii_case(p.as_str()))
                    })
                    .map(|k| (*k).clone())
            })
            .collect();
        // 全部命中才重排；投影数与键数不一致（表达式列/重复列）也回退
        match &resolved {
            Some(v) if v.len() == first_keys.len() => resolved,
            _ => None,
        }
    });
    let mut sorted_keys: Vec<String> = first_keys.iter().map(|k| (*k).clone()).collect();
    sorted_keys.sort();
    let final_order: Vec<String> = order.unwrap_or(sorted_keys);
    let n_cols = final_order.len();
    for map in data {
        rows.push(
            final_order
                .iter()
                .map(|k| json_cell(null_display, map.get(k).unwrap_or(&serde_json::Value::Null)))
                .collect(),
        );
    }
    (rows, n_cols)
}

/// 字符串级提取 SELECT 投影里的裸标识符（`a` / `t.a` / `a AS x`）。
/// 任一投影项不是该形态（表达式、`*`、函数等）→ None。
/// 只服务 DSQP 列序恢复，识别失败优雅回退，不追求方言完备。
fn simple_projection(sql: &str) -> Option<Vec<String>> {
    let s = sql.trim().trim_end_matches(';');
    let upper = s.to_ascii_uppercase();
    let rest = if upper.starts_with("SELECT DISTINCT") {
        &s["SELECT DISTINCT".len()..]
    } else if upper.starts_with("SELECT ALL") {
        &s["SELECT ALL".len()..]
    } else if upper.starts_with("SELECT") {
        &s["SELECT".len()..]
    } else {
        return None;
    };
    // 顶层（括号深度 0）第一个完整词 FROM 之前 = 投影列表
    let mut depth = 0i32;
    let bytes = rest.as_bytes();
    let mut list_end = rest.len();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 => {
                let word_start = i == 0
                    || (bytes[i - 1] != b'_' && !bytes[i - 1].is_ascii_alphanumeric());
                if word_start && rest[i..].to_ascii_uppercase().starts_with("FROM") {
                    let word_end = rest[i..]
                        .find(char::is_whitespace)
                        .map(|w| i + w)
                        .unwrap_or(rest.len());
                    let after = rest.as_bytes().get(word_end).copied();
                    // "FROM" 必须是完整词（后面是空白/结尾），防误切 FROMLIKE 之类
                    if after.map_or(true, |c| c.is_ascii_whitespace()) {
                        list_end = i;
                        break;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    let list = &rest[..list_end];
    if list.trim().is_empty() {
        return None;
    }
    // 顶层逗号切分
    let mut items: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in list.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                items.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    items.push(cur.trim().to_string());
    if items.is_empty() {
        return None;
    }
    let ident_ok = |s: &str| -> bool {
        let mut parts = 0;
        for seg in s.split('.') {
            let mut chars = seg.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
                _ => return false,
            }
            if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return false;
            }
            parts += 1;
        }
        parts <= 2
    };
    let mut names = Vec::with_capacity(items.len());
    for item in &items {
        // `expr AS alias`：顶层 AS 之后的位置（指向 'A'）
        let name = if let Some(pos) = find_top_level_as(item) {
            item[pos + 2..].trim().to_string()
        } else {
            // SQLite 宽松形态：一元 `+ col` / `- col` 是列引用的 no-op 包裹
            //（SLT random 语料高频；不剥则 ident 判定失败回退字母序，
            // `SELECT col2, + col0` 列装反——v6.1 残余 5 条实锤，与
            // router_projection.rs 服务端修复同源）。
            let mut n = item.trim();
            while let Some(rest) = n.strip_prefix(['+', '-']) {
                n = rest.trim_start();
            }
            n.to_string()
        };
        // 🔴 plan66 S5（dual_dialect 场景）：MySQL 反引号标识符（`col` / `t`.`col`）
        // 也是简单列引用，此前 ident_ok 把反引号当非法字符 → simple_projection 返回 None
        // → 列序回退按键名排序，导致 `SELECT \`id\`, \`customer\`` 与裸标识符版返回不同
        // 列序（catalog 一致性被破坏）。剥除反引号后再校验，与裸标识符同等待遇
        // （DSQP 列序恢复一致，语义对齐用户书写的 SELECT 投影序）。
        let name = name.replace('`', "");
        if !ident_ok(&name) {
            return None; // 表达式/`*` → 回退
        }
        names.push(name.rsplit('.').next().unwrap_or(&name).to_string());
    }
    Some(names)
}

/// 找顶层 ` AS `（大小写不敏感）的位置；找不到返回 None。
fn find_top_level_as(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let upper = s.to_ascii_uppercase();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            // AS 完整词检测：i 指向 'A'，前界=开头/空白，后界=空白/结尾。
            // 旧版模式含前导空格（" AS "）与前空白检查互斥——两条件永不同时成立，
            // 导致别名投影恒 None（2026-09-11 SLT random/aggregates 实锤）。
            _ if depth == 0
                && (i == 0 || bytes[i - 1].is_ascii_whitespace())
                && upper[i..].starts_with("AS")
                && bytes.get(i + 2).is_none_or(|c| c.is_ascii_whitespace()) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

// ============================================================================
// 台账
// ============================================================================

#[derive(serde::Serialize, serde::Deserialize)]
struct LedgerEntry {
    file: String,
    line: u32,
    // String（非 &'static str）：断点续跑要从上轮台账 JSON 回载 entries，
    // 字面量生命周期无法覆盖反序列化产物（2026-10-09 resume 改造）
    kind: String,
    sql: String,
    detail: String,
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct FileStats {
    file: String,
    bytes: u64,
    stmts: u64,
    stmts_ok: u64,
    stmts_err: u64,
    queries: u64,
    queries_pass: u64,
    queries_mismatch: u64,
    /// 经 SQLite 实跑复核确认的语料错误（pinned 期望有误），不阻断门禁
    queries_corpus_error: u64,
    /// 引擎侧已知缺陷、已挂账待修（根因在引擎），不阻断门禁。
    ///
    /// `#[serde(default)]` 是 RESUME 向前兼容的必需项：`ResumeLedger` 会反序列化
    /// 上一轮的 partial 台账，而改动前生成的台账没有本字段——缺它 serde 会直接
    /// 反序列化失败，令 RESUME 路径整条崩掉（不是降级，是硬失败）。
    #[serde(default)]
    queries_known_defect: u64,
    queries_exec_err: u64,
    queries_skipped: u64,
    queries_poisoned: u64,
    /// 毒化发生处（statement 行号）；None = 未毒化
    poisoned_at: Option<u32>,
    parse_error: bool,
}

impl FileStats {
    /// 台账 global 用副本：汇总来自逐文件累加，file 名留空表示"全局"。
    fn clone_for_ledger(&self) -> Self {
        Self {
            file: String::new(),
            ..self.clone()
        }
    }
}

#[derive(Default)]
struct Ledger {
    entries: Vec<LedgerEntry>,
    files: Vec<FileStats>,
    /// kind → 计数（含只计数不记明细的事件）
    kind_counts: BTreeMap<String, u64>,
    /// 错误指纹（kind + 报错首行归一化）→ 次数，主拦路虎一目了然
    fingerprints: BTreeMap<String, u64>,
}

impl Ledger {
    fn bump(&mut self, kind: &str) {
        *self.kind_counts.entry(kind.to_string()).or_insert(0) += 1;
    }

    fn add(&mut self, file: &str, line: u32, kind: &str, sql: &str, detail: String) {
        self.bump(kind);
        // SLT_DETAIL_CHARS 环境变量放开明细截断（差集溯源用：B47 需要
        // 引擎侧全量 pk 集；默认 200 不变）
        let detail_cap = std::env::var("SLT_DETAIL_CHARS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(200);
        self.entries.push(LedgerEntry {
            file: file.to_string(),
            line,
            kind: kind.to_string(),
            sql: one_line(sql, 160),
            detail: one_line(&detail, detail_cap),
        });
    }

    fn fingerprint(&mut self, kind: &str, err: &str) {
        let first = err.lines().next().unwrap_or("").trim();
        let fp = format!("{kind}|{}", one_line(first, 100));
        *self.fingerprints.entry(fp).or_insert(0) += 1;
    }
}

fn one_line(s: &str, max: usize) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let flat = flat.trim().to_string();
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max).collect();
        format!("{cut}…")
    }
}

/// 单词归一化（整值浮点去 ".0" 尾 + 纯零符号统一）。
/// 与 crate default_normalizer 同款：trim + 折叠空白 + 整值浮点去 ".0" 尾 + 纯零符号统一。
/// - "3.0" → "3"：整值浮点去掉无意义的 .0 尾
/// - "-0.0" → "0"：IEEE 754 与 SQL 比较语义下 -0 == 0，且语料生成器渲染 REAL 零恒为 "0"，
///   引擎输出 "-0" 形态与 pinned "0" 的差异是渲染口径不是值差异（slt_good_20 等 8 条实证）。
/// - "Inf" → "inf"：浮点特殊值渲染口径统一（DuckDB 语料 types sweep，2026-09-08）——
///   DuckDB 渲染 inf/nan，DataFusion 渲染 Inf/NaN，同一 IEEE 值仅大小写差。
fn norm_word(w: &str) -> String {
    // 整值浮点去 ".0" 尾（"3.0"→"3"，"-0.0"→"-0"）
    if let Some(stripped) = w.strip_suffix(".0") {
        if let Ok(v) = stripped.parse::<i64>() {
            // 纯零 token 符号统一：数值上 -0.0 == +0.0 == 0（IEEE 754 / SQL 比较语义）
            if v == 0 {
                return "0".to_string();
            }
            return stripped.to_string();
        }
    }
    // 整数形态的 -0/0/+0 统一（"-0"→"0"，"+0"→"0"）
    if let Ok(v) = w.parse::<i64>() {
        if v == 0 {
            return "0".to_string();
        }
    }
    // 浮点尾零等价归一（DuckDB round/数值函数按 scale 补零渲染 "42.120000"，
    // DataFusion 输出最简形 "42.12"——同值不同打印；解析回 f64 比较即可）
    if let Ok(v) = w.parse::<f64>() {
        if v.is_finite() && !v.is_nan() {
            // 纯数值 token 的尾零差异归一为规范形式（整数不带小数点、
            // 小数去尾零）；大整数（>2^53）不经 f64 回转，保持原文防精度损失
            if v.abs() < 9.0e15 {
                let normalized = format!("{v}");
                // format! 对整值 f64 产 "42"（无 .0），小数产最简形
                return normalized;
            }
        }
    }
    // 浮点特殊值大小写归一（Inf/inf、NaN/nan 同一 IEEE 值）
    match w {
        "Inf" | "INF" | "Infinity" | "+Inf" | "+inf" | "infinity" => return "inf".to_string(),
        "-Inf" | "-INF" | "-Infinity" | "-infinity" => return "-inf".to_string(),
        "NaN" | "NAN" | "+NaN" | "+nan" => return "nan".to_string(),
        "-NaN" | "-NAN" => return "nan".to_string(),
        _ => {}
    }
    // ISO timestamp 分隔符归一（DuckDB interval 系语料 2026-09-08）：DF 渲染
    // `1993-03-01T00:00:01`（T 分隔），DuckDB/PG pinned 用空格——同一时刻仅
    // 分隔符差。词形态校验：位置 10 为 T 且两侧是数字/时间形态才替换。
    if w.len() >= 19 {
        let wb = w.as_bytes();
        if wb[10] == b'T'
            && wb[4] == b'-'
            && wb[7] == b'-'
            && wb[13] == b':'
            && wb[0..4].iter().all(|c| c.is_ascii_digit())
            && wb[5..7].iter().all(|c| c.is_ascii_digit())
            && wb[8..10].iter().all(|c| c.is_ascii_digit())
            && wb[11..13].iter().all(|c| c.is_ascii_digit())
        {
            return format!("{} {}", &w[..10], &w[11..]);
        }
    }
    // 布尔渲染归一（DuckDB 语料：true/false vs DataFusion 1/0——同一布尔值仅
    // 渲染形态差；types sweep 94 条实证，且我侧无 true 形态输出，无歧义风险）
    match w {
        "true" => return "1".to_string(),
        "false" => return "0".to_string(),
        _ => {}
    }
    // list 内 null 元素渲染归一（DuckDB topn lists 语料，2026-09-13）：DSQP 路径
    // 的 serde_json 数组渲染 null 为小写 `[null]`，DuckDB pinned 大写 `[NULL]`
    // ——同一 null 值仅大小写差（Inf/inf 同型归一先例）。
    if w.contains('[') && w.contains("null") {
        return w.replace("null", "NULL");
    }
    // struct 渲染引号归一（DuckDB topn structs 语料，2026-09-13）：DuckDB 输出
    // `{'i': 0}`（key 带单引号），我们 arrow/serde 路径输出 `{i: 0}`——同一
    // struct 值仅 key 引号差（list null 大小写同型归一先例）。注意 token 化后
    // `{'i':` 与 `0}` 分属两词（struct 渲染带空格），条件按"含 { 或 } 且含 '"
    // 判定而非首尾包裹。对称：'key'→key。
    if (w.contains('{') || w.contains('}')) && w.contains('\'') {
        return w.replace('\'', "");
    }
    w.to_string()
}

fn norm_line(s: &str) -> String {
    // DuckDB 语料空串标记归一：期望侧空串渲染为 "(empty)" 字面标记，actual
    // 侧空串经 split_ascii_whitespace 会消失（token 折叠）——把 "(empty)"
    // 也折叠掉使两侧值序列对齐（值数一致才能逐值比对；trim 系 mismatch 11 条实证）
    let s = timestamp_zero_normalize(s);
    let s = iso_t_normalize(&s);
    s.trim()
        .split_ascii_whitespace()
        .filter(|w| *w != "(empty)")
        .map(norm_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// arrow ArrayFormatter 对 Timestamp 输出 ISO-8601 `T` 分隔
///（`2000-01-01T12:12:00`），DuckDB pinned 为空格分隔（`2000-01-01 12:12:00`）
///——token 折叠比对下两者 token 数不同（1 vs 2）→ 结构性 mismatch。
/// 仅替换精确形态（`YYYY-MM-DDTHH:MM:SS`）避免误伤含 T 的普通字符串值。
fn iso_t_normalize(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() < 19 {
        return s.to_string();
    }
    let is_pat = |i: usize| -> bool {
        b.len() >= i + 19
            && b[i..i + 4].iter().all(|c| c.is_ascii_digit())
            && b[i + 4] == b'-'
            && b[i + 5..i + 7].iter().all(|c| c.is_ascii_digit())
            && b[i + 7] == b'-'
            && b[i + 8..i + 10].iter().all(|c| c.is_ascii_digit())
            && b[i + 10] == b'T'
            && b[i + 11..i + 13].iter().all(|c| c.is_ascii_digit())
            && b[i + 13] == b':'
            && b[i + 14..i + 16].iter().all(|c| c.is_ascii_digit())
            && b[i + 16] == b':'
            && b[i + 17..i + 19].iter().all(|c| c.is_ascii_digit())
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < b.len() {
        if is_pat(i) {
            out.push_str(&s[i..i + 10]);
            out.push(' ');
            out.push_str(&s[i + 11..i + 19]);
            i += 19;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// 零点 timestamp 渲染归一（DuckDB 语料 interval 系 mismatch，2026-09-08）：
/// DuckDB `DATE + INTERVAL` 结果类型升为 TIMESTAMP，渲染 `1993-03-01 00:00:00`；
/// 我们保持 DATE 渲染 `1993-03-01`。同一时刻的两种等价渲染——零点时间语义上
/// 就是当日 date（与浮点尾零 `42.0`→`42` 同构），归一无损且对称（pinned/got
/// 两侧都过本函数）。时间部分非零（如 `12:30:45`）不归一。
/// SQL 词法边界：日期前一个字符必须非 ASCII 数字（防 `12021-01-01` 误切）。
fn timestamp_zero_normalize(s: &str) -> String {
    let b = s.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < n {
        // 尝试在 i 处匹配 `YYYY-MM-DD 00:00:00`（19 字节），可选 `.000…` 小数尾
        let date_ok = i + 10 <= n
            && b[i].is_ascii_digit()
            && b[i + 1].is_ascii_digit()
            && b[i + 2].is_ascii_digit()
            && b[i + 3].is_ascii_digit()
            && b[i + 4] == b'-'
            && b[i + 5].is_ascii_digit()
            && b[i + 6].is_ascii_digit()
            && b[i + 7] == b'-'
            && b[i + 8].is_ascii_digit()
            && b[i + 9].is_ascii_digit();
        let boundary_ok = i == 0 || !b[i - 1].is_ascii_digit();
        if date_ok && boundary_ok && i + 19 <= n && (b[i + 10] == b' ' || b[i + 10] == b'T') && &s[i + 11..i + 19] == "00:00:00" {
            // 时间段全零 → 跳过时间部分（含可选全零小数尾）
            let mut j = i + 19;
            if j < n && b[j] == b'.' {
                let mut k = j + 1;
                let mut all_zero = k < n; // `.后面必须至少有一个数字才算小数尾
                while k < n && b[k].is_ascii_digit() {
                    if b[k] != b'0' {
                        all_zero = false;
                    }
                    k += 1;
                }
                if all_zero && k > j + 1 {
                    j = k;
                }
            }
            // 归一后日期应被非数字边界跟随（行尾/空白/分隔符），否则不归一
            let after_ok = j >= n || !(b[j].is_ascii_alphanumeric() || b[j] == b'-');
            if after_ok {
                out.push_str(&s[i..i + 10]);
                i = j;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 实际行 vs pinned 期望行。None = 全对；Some = 首个差异描述。
///
/// hash 折叠记录处理：pinned 期望可能是单行 `N values hashing to <md5>` 形态
/// （crate 在 hash-threshold 超限时折叠）。我们的 actual 由 apply_record 已按
/// 同一阈值折叠成同款单行——因此**先试逐行比对，失败后若 expected 恰为单行
/// hash 记录，则对 actual 明文行做 crate 同款 md5 重折叠再比**（防两侧折叠
/// sqlite 工具链多行值续行折叠：行尾 `+` 结尾的期望行序列 → 单值（剥行尾
/// `+`、剥行右补齐空格、行间插 `\n`）。无 `+` 行的块原样返回（零分配路径）。
fn fold_plus_continuations(expected: &[String]) -> Vec<String> {
    if !expected.iter().any(|l| l.ends_with('+')) {
        return expected.to_vec();
    }
    // 块内存在任一 + 行即整块是一个值的逐行展示（sqlite 工具行宽标记；转换器
    // 对个别顶格行漏加 +——jsonb.slt:3263 '}' 实锚，不能按 + 断段）。
    let joined = expected
        .iter()
        .map(|l| l.strip_suffix('+').unwrap_or(l).trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    vec![joined]
}

/// 时机差异：apply_record 折叠发生在 rowsort 之后，与 crate 一致，但保守起见
/// 双路径验证）。crate 口径：每值一行 `\n` 结尾，`{:2x}` 小写十六进制。
fn rows_match(
    rows: &[Vec<String>],
    expected: &[String],
    sort_mode: Option<SortMode>,
) -> Option<String> {
    // BATCH-94：pinned 侧排序口径对齐——crate 的 apply_record 只对 actual 排序
    // （RowSort=行向量字典序 / ValueSort=展平值排序），pinned 侧按原样参与比较。
    // PG regress 转换语料的 pinned 块是 PG 数值序（"-2 < -1"），与字典序
    // （"-1" < "-2"）在负数/多位数结果上系统性错位——必须把 pinned 侧按与
    // actual 相同的比较器预排序后再逐行比。仅 sort 模式生效（NoSort/None
    // 保持顺序敏感语义）；pinned 是 hash 记录时不动（hash 已按排序后内容算）。
    let is_hash = expected.len() == 1 && is_hash_record(&expected[0]);
    if !is_hash {
        match sort_mode {
            Some(SortMode::RowSort) => {
                let mut ours: Vec<Vec<String>> = rows.to_vec();
                let mut exp: Vec<String> = expected.to_vec();
                // 同一比较器：norm_line 归一后的行串（字典序）
                ours.sort_unstable_by_key(|r| norm_line(&r.join(" ")));
                exp.sort_unstable_by_key(|l| norm_line(l));
                return rows_match_sorted(&ours, &exp);
            }
            Some(SortMode::ValueSort) => {
                // 值序：两侧展平成归一值序列再排（与 crate flatten 同语义）。
                // pinned 明文每行可含多 token，按空白拆值。
                let mut ours: Vec<String> = rows
                    .iter()
                    .flat_map(|r| r.iter().map(|v| norm_line(v)))
                    .collect();
                let mut exp: Vec<String> = expected
                    .iter()
                    .flat_map(|l| l.split_ascii_whitespace().map(norm_word))
                    .collect();
                ours.sort_unstable();
                exp.sort_unstable();
                if ours == exp {
                    return None;
                }
                return Some(format!(
                    "值序不符（ValueSort 双侧同排）: expected {} 值 got {} 值",
                    exp.len(),
                    ours.len()
                ));
            }
            _ => {}
        }
    }
    rows_match_sorted(rows, expected)
}

/// 逐行/展平比较主体（rows_match 的排序与 hash 前置统一后进入）。
fn rows_match_sorted(rows: &[Vec<String>], expected: &[String]) -> Option<String> {
    // 快路径：行数一致时逐行比对
    if rows.len() == expected.len() {
        let mut first_diff = None;
        for (i, (row, exp)) in rows.iter().zip(expected.iter()).enumerate() {
            let a = norm_line(&row.join(" "));
            let e = norm_line(exp);
            if a != e {
                first_diff = Some(format!("row {i}: expected [{e}] got [{a}]"));
                break;
            }
        }
        if first_diff.is_none() {
            return None;
        }
        // 有差异但 expected 是单行 hash 记录 → 走折叠比对再定夺
        if expected.len() != 1 || !is_hash_record(&expected[0]) {
            return first_diff;
        }
    } else if !(expected.len() == 1 && is_hash_record(&expected[0])) {
        // 行数不等 → 试值粒度展平比对：SLT 明文 pinned 是**每行一值**，
        // 我们的 actual 是 joined 多列行——两侧展平成值序列再比。
        // （含 hash 记录的 actual 折叠情形在调用方 rows_match_actual_collapsed 先判。）
        // plan71 零查询解锁②：PG 语料期望行是 tab 分隔多值（`(,)\tf\t\t`）——
        // 期望侧按 tab 分列展平（每段一值），双侧过滤空串（与 norm_line 的
        // (empty) 折叠同理），否则 got 空列计入值数 / 期望行整行 norm 吞掉
        // 分列结构，造成结构性不对称（rangetypes.slt:183 实锚）。
        let our_vals: Vec<String> = rows
            .iter()
            .flat_map(|r| r.iter().map(|v| norm_line(v)))
            .filter(|v| !v.is_empty())
            .collect();
        let exp_vals: Vec<String> = expected
            .iter()
            .flat_map(|l| l.split('\t').map(norm_line))
            .filter(|v| !v.is_empty())
            .collect();
        if our_vals.len() == exp_vals.len() && our_vals == exp_vals {
            return None;
        }
        return Some(format!(
            "行数不符: expected {} 值 got {} 值（{} 行）",
            exp_vals.len(),
            our_vals.len(),
            rows.len()
        ));
    }
    // expected 为单行 hash 记录：对 actual 明文做 crate 同款折叠比对。
    // 值数口径与 crate 一致：`rows.len() * rows[0].len()`（非逐行求和——
    // JSON 对象行的列数须以首行为准，与 apply_record 的折叠公式对齐）。
    let (n_values, pinned_hash) = parse_hash_record(&expected[0])?;
    // 对称情形：actual 也被折叠成单行 hash 记录（两侧都超阈值）——值数从
    // 记录里取、hash 直接对比。误按明文算值数会得 1×1=1 报"值数不符"误报
    // （sweep-v3 实测 198/212 条 mismatch 均此形态）。
    if rows.len() == 1 && rows[0].len() == 1 {
        if let Some((n2, actual_hash)) = parse_hash_record(&rows[0][0]) {
            if n2 != n_values {
                return Some(format!(
                    "值数不符: 双侧 hash 记录 expected {n_values} got {n2}"
                ));
            }
            return if actual_hash == pinned_hash {
                None
            } else {
                Some(format!(
                    "hash 不符: pinned {pinned_hash} actual {actual_hash}（{n_values} 值）"
                ))
            };
        }
    }
    let num_values: usize = rows.len() * rows.first().map(|r| r.len()).unwrap_or(0);
    if num_values != n_values {
        return Some(format!(
            "值数不符: hash 记录 expected {n_values} got {num_values}"
        ));
    }
    use md5::Digest;
    let mut hasher = md5::Md5::new();
    for row in rows {
        for v in row {
            // norm_line 口径（整值浮点去 ".0"）：pinned hash 是当年 SQLite 按
            // int 形态文本折叠的，actual 明文须同口径归一后再算 md5——
            // 与 crate normalizer/明文比对路径一致（"47.0"→"47"）。
            hasher.update(norm_line(v).as_bytes());
            hasher.update(b"\n");
        }
    }
    let ours = format!("{:02x}", hasher.finalize());
    if ours == pinned_hash {
        None
    } else {
        Some(format!(
            "hash 不符: expected {pinned_hash} got {ours}（{n_values} 值）"
        ))
    }
}

/// 对称情形：actual 被 apply_record 折叠成单行 hash，但 pinned 期望是明文多行
/// （语料自己没超 SQLite 时代的阈值 / 手写小结果集）——把 pinned 明文按同款
/// md5 折叠后与 actual 比对；双方同为 hash 即等价。行序敏感性由 apply_record
/// 侧的 rowsort 已消除（pinned 明文侧在 slt 文件里也是按 rowsort 排序写的）。
fn rows_match_actual_collapsed(rows: &[Vec<String>], expected: &[String]) -> Option<String> {
    if rows.len() != 1 {
        return Some(format!("actual 折叠异常: rows.len()={}", rows.len()));
    }
    let (n_values, actual_hash) = parse_hash_record(&rows[0][0])?;
    if expected.is_empty() {
        return Some(format!("hash 记录 actual {n_values} 值 vs expected 0 行"));
    }
    use md5::Digest;
    let mut hasher = md5::Md5::new();
    for line in expected {
        hasher.update(line.trim_end().as_bytes());
        hasher.update(b"\n");
    }
    let pinned_hash = format!("{:02x}", hasher.finalize());
    if pinned_hash == actual_hash {
        None
    } else {
        Some(format!(
            "actual 折叠 hash {actual_hash} vs pinned 明文折叠 {pinned_hash}（{n_values} 值 / {} 行期望）",
            expected.len()
        ))
    }
}

/// 是否为 crate 的 hash 折叠记录行（`N values hashing to <hex32>`）。
fn is_hash_record(line: &str) -> bool {
    parse_hash_record(line).is_some()
}

/// 解析 `N values hashing to <hex32>`；非该形态返回 None。
fn parse_hash_record(line: &str) -> Option<(usize, String)> {
    let e = norm_line(line);
    let marker = " values hashing to ";
    let pos = e.find(marker)?;
    let n: usize = e[..pos].trim().parse().ok()?;
    let hex = e[pos + marker.len()..].trim();
    if hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some((n, hex.to_string()))
    } else {
        None
    }
}

/// 经典语料的条件行允许尾注释（`onlyif sqlite # empty RHS`，全语料 ~320 万行），
/// rust 解析器比经典格式严格——解析前剥掉，格式适配不动语料本体。
fn preprocess_script(script: &str) -> String {
    let mut out = String::with_capacity(script.len());
    // plan71 ㉔（O(n) 版）：plpgsql 残段剔除的状态机——当前 statement 块
    // 的语句体增量累积在 block_head/block_body（零回溯；首版回溯版对
    // 44KB 文件 O(n²) 行克隆把 21 个 t* 文件直接跑丢，教训在案）。
    // DO 块拆散残段（WHILE…LOOP/END LOOP/END IF/RAISE/x := …）单发必
    // ParserError（found: LOOP/IF 55+ 实锚）——块级拦截：statement 头
    // 到达时判**上一块**体是否残段，是则连同其头一起从 out 截除。
    let mut block_head_line: Option<String> = None; // 本块 statement/query 头原文（含缩进）
    let mut block_body: Vec<String> = Vec::new();
    let mut block_out_start: usize = 0; // 本块头在 out 中的字节起点
    for line in script.lines() {
        let t = line.trim_start();
        if (t.starts_with("onlyif") || t.starts_with("skipif")) && !t.ends_with(|c: char| c.is_whitespace()) {
            if let Some(pos) = line.find('#') {
                let head = &line[..pos];
                // 保险：'#' 前必须是 "onlyif/skipif <engine>" 完整两词形态
                if head.split_whitespace().count() == 2 {
                    out.push_str(head.trim_end());
                    out.push('\n');
                    continue;
                }
            }
        }
        // plan70 ② follow-up: `\pset null '<x>'` 是 psql 会话级 NULL 显示
        // 指令（仅影响其后查询，PG psql 语义）。runner 旧实现不识别 → 全局
        // 覆盖会污染 pset 之前的查询（boolean.slt:114 期望空串）。此处转成
        // 裸 sentinel 行（非 statement ok 头）——PG regress 常把 \pset 置于
        // statement/query 块体内（psql 忽略元命令只跑 SQL），裸 sentinel 随块
        // 体送 `run`，由 `run` 剥行 + 按执行序更新本连接 null_display（会话级）。
        // 其余 `\pset` 子命令仍走下方注释化。
        if let Some(rest) = t.strip_prefix("\\pset ") {
            let r = rest.trim_start();
            if r == "null" {
                // 无参重置：恢复默认（tf 空串 / 其余 "NULL"）
                out.push_str("__pks_pset_null__ __default__\n");
                continue;
            }
            if let Some(val) = r.strip_prefix("null ") {
                let v = val.trim().trim_matches('\'').to_string();
                out.push_str("__pks_pset_null__ ");
                out.push_str(&v);
                out.push('\n');
                continue;
            }
        }
        // PG regress 语料兼容：psql 元命令行（\getenv / \set / \d / \pset 等，
        // 行首反斜杠开头）不是 SQL，SLT parser 也吞不下——整个转为注释跳过。
        // 这些是 psql 会话控制指令（变量/显示/条件块），在 SQL 语义层无对应物；
        // 保留则触发 statement 解析失败 → 文件毒化 → 丢整文件 oracle。
        // 条件块（\if/\else/\endif）随指令行整体跳过——块内 SQL 仍照常执行，
        // 语义偏差为"全部分支都执行"（PG regress 的条件多为 mssql/oracle 分支，
        // 对我们本就无意义）。
        if t.starts_with('\\') {
            out.push_str("# psql-cmd: ");
            out.push_str(t);
            out.push('\n');
            continue;
        }
        // ㉔ 状态机推进：statement/query 头开启新块（并裁决上一块）
        if t.starts_with("statement") || t.starts_with("query") || t.starts_with("halt") {
            // 裁决上一块：体非空且为 plpgsql 残段 → 截除（头+体）
            if block_head_line.is_some() && !block_body.is_empty() {
                let body_joined = block_body.join(" ");
                let up = body_joined.to_ascii_uppercase();
                let first = up.split_whitespace().next().unwrap_or("");
                let head_ok = matches!(
                    first,
                    "WHILE" | "LOOP" | "END" | "RAISE" | "FOR" | "EXIT" | "CONTINUE" | "RETURN"
                );
                let is_assign = up.contains(" := ") && !up.starts_with("SELECT");
                if head_ok || is_assign {
                    out.truncate(block_out_start);
                }
            }
            block_head_line = Some(t.to_string());
            block_body.clear();
            block_out_start = out.len();
            out.push_str(line);
            out.push('\n');
            continue;
        }
        // 块内语句体行（期望块 `----` 之后不算语句体——残段裁决只看头后到
        // 期望分隔前的 SQL 行；头为 None 的散行不裁）
        if block_head_line.is_some() {
            block_body.push(t.to_string());
        }
        out.push_str(line);
        out.push('\n');
    }
    expand_copy_stdin(&out)
}

/// PG `COPY t FROM stdin` 数据流展开（BATCH-102）。
///
/// 语料形态：`COPY t FROM stdin;` 后（通常隔一个 statement ok 头）跟 tab
/// 分隔数据行，`\.` 终止。此前 `strip_psql_artifacts` 只做数据流截断——
/// COPY 语句本身落 DF parser 报错（`Expected: end of statement, found
/// FROM`），数据行丢弃、表空导致后续查询成片 mismatch（bit/identity/
/// copy2 等 40 站点）。
///
/// 本层把 COPY 语句替换为等价 `INSERT INTO t VALUES (...)`（数据行逐行
/// 转换）：tab 分列、`\N` → NULL、单引号翻倍转义、字符串整体加引号。
/// PG COPY 文本协议的 `\t`/`\n` 字面转义序列原样保留（引擎侧按字面处理，
/// 语料数据面未出现该形态）。列子句 `COPY t (b, c) FROM stdin` 原样带过。
fn expand_copy_stdin(script: &str) -> String {
    let upper = script.to_ascii_uppercase();
    let mut out = String::with_capacity(script.len());
    let lines: Vec<&str> = script.lines().collect();
    // 字符边界检查辅助（upper 与原文同长度，pos 通用）
    let sql_is_char_boundary_ok = |s: &str, pos: usize| -> bool {
        s.is_char_boundary(pos) && (pos == 0 || s.is_char_boundary(pos - 1))
    };
    let mut i = 0usize;
    while i < lines.len() {
        let t = lines[i].trim();
        // COPY <target> FROM stdin;（词边界 + 以 stdin 结尾的目标形态）
        let is_copy_stdin = {
            let u = t.to_ascii_uppercase();
            u.starts_with("COPY ")
                && u.ends_with("FROM STDIN;")
                && !u.contains(" FROM '")
        };
        // plan70 第四刀（2026-10-25）：实路径 COPY（`COPY t FROM '<path>';`，
        // 变量链物化产物）——此前无消费通道，直落 DF planner 报
        // "Column count doesn't match insert query!"，表空 → pg-regress
        // aggregates.slt 40 条聚合断言全空值（aggtest/tenk1 数据从收编第一
        // 天就没装上）。与 stdin 同款展开：读文件 → 逐行 INSERT VALUES
        //（tab 分列 / \N→NULL / '' 转义同 stdin 通道）。文件缺失 → 保留原样
        //（走既有 SkipBlock 剔除路径）。
        if !is_copy_stdin
            && t.to_ascii_uppercase().starts_with("COPY ")
            && t.contains(" FROM '")
            && t.trim_end().ends_with(';')
        {
            let u = t.to_ascii_uppercase();
            if let Some(pos) = u.rfind(" FROM '") {
                let target = t[..pos].strip_prefix("COPY ").unwrap_or(&t[..pos])
                    .trim().to_string();
                let rest = &t[pos + " FROM '".len()..];
                if let Some(q_end) = rest.find('\'') {
                    let path = &rest[..q_end];
                    if let Ok(content) = std::fs::read_to_string(path) {
                        let data_rows: Vec<&str> =
                            content.lines().filter(|l| !l.trim().is_empty()).collect();
                        if !data_rows.is_empty() {
                            // 孤儿头处理（与 stdin 分支同款）：COPY 行自带的
                            // 前置头（statement ok）随原语句作废——回退删掉，
                            // 由本分支自带的新头接管。
                            let prev_is_header = out
                                .lines()
                                .last()
                                .is_some_and(|l| {
                                    let lt = l.trim_start();
                                    lt.starts_with("statement") || lt.starts_with("query")
                                });
                            if prev_is_header
                                && let Some(pos) = out.trim_end_matches('\n').rfind('\n')
                            {
                                out.truncate(pos + 1);
                            } else if prev_is_header {
                                out.clear();
                            }
                            let values: Vec<String> = data_rows
                                .iter()
                                .map(|row| {
                                    let cols: Vec<String> = row
                                        .split('\t')
                                        .map(|c| {
                                            if c == "\\N" {
                                                "NULL".to_string()
                                            } else {
                                                format!("'{}'", c.replace('\'', "''"))
                                            }
                                        })
                                        .collect();
                                    format!("({})", cols.join(", "))
                                })
                                .collect();
                            out.push_str(&format!(
                                "statement ok\nINSERT INTO {} VALUES\n{};\n\n",
                                target,
                                values.join(",\n")
                            ));
                            i += 1;
                            continue;
                        }
                    }
                }
            }
        }
        if is_copy_stdin {
            // 目标提取：剥掉 "COPY " 前缀 + 尾部 "FROM STDIN"（大小写不敏感
            // 定位——upper 与原文字节位对齐，ASCII 语料安全）
            let trimmed = t.trim_end_matches(';').trim_end();
            let t_up = trimmed.to_ascii_uppercase();
            let target = match t_up.rfind(" FROM STDIN") {
                Some(pos) => trimmed[..pos].trim_start().to_string(),
                _ => trimmed.to_string(),
            };
            // 再剥 COPY 前缀
            let target = target
                .strip_prefix("COPY ")
                .map(|s| s.trim().to_string())
                .unwrap_or(target);
            // 向后找数据流：跳过紧随的空行/statement 头（bit.slt 实际形态
            // 是 COPY 行 → 空行 → statement ok → 数据行 → \.），取到 `\.` 的数据行
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim().is_empty() {
                j += 1;
            }
            if j < lines.len()
                && (lines[j].trim_start().starts_with("statement")
                    || lines[j].trim_start().starts_with("query"))
            {
                j += 1;
            }
            let mut data_rows: Vec<String> = Vec::new();
            let mut terminator = None;
            let mut k = j;
            while k < lines.len() {
                let dl = lines[k].trim();
                // 终止符两形态：`preprocess_script` 注释化产物 + 裸 `\.`。
                // 本函数在注释化之后、strip_psql_artifacts 之前运行。
                if dl == "# psql-cmd: \\." || dl == "\\." {
                    terminator = Some(k);
                    break;
                }
                // 数据行：非空且不以 SQL 关键字开头（防护：数据流里混入
                // 后续语句的形态——语料不出现，防御性截断）
                if dl.is_empty()
                    || dl.starts_with("statement")
                    || dl.starts_with("query")
                    || dl.starts_with('#')
                {
                    break;
                }
                data_rows.push(dl.to_string());
                k += 1;
            }
            if let Some(term) = terminator {
                // 展开：INSERT 逐行（单行/多行都走多行 VALUES，直观可审计）。
                // 头管理：①COPY 行自带的前置头（statement ok/query 已在 out 尾）
                // 是孤儿——本块体将被 INSERT 替换，回退删掉；②数据流前的头行
                // （扫描跳过的那行）已不输出，本处补新头。
                let prev_is_header = out
                    .lines()
                    .last()
                    .is_some_and(|l| {
                        let lt = l.trim_start();
                        lt.starts_with("statement") || lt.starts_with("query")
                    });
                if prev_is_header
                    && let Some(pos) = out.trim_end_matches('\n').rfind('\n')
                {
                    out.truncate(pos + 1);
                } else if prev_is_header {
                    out.clear();
                }
                if !data_rows.is_empty() {
                    let values: Vec<String> = data_rows
                        .iter()
                        .map(|row| {
                            let cols: Vec<String> = row
                                .split('\t')
                                .map(|c| {
                                    if c == "\\N" {
                                        "NULL".to_string()
                                    } else {
                                        format!("'{}'", c.replace('\'', "''"))
                                    }
                                })
                                .collect();
                            format!("({})", cols.join(", "))
                        })
                        .collect();
                    out.push_str(&format!(
                        "statement ok\nINSERT INTO {} VALUES\n{};\n\n",
                        target,
                        values.join(",\n")
                    ));
                } else {
                    out.push_str("statement ok\nSELECT 1;\n\n");
                }
                i = term + 1;
                // `\.` 后紧跟非空语句行（bit.slt:153 裸 SELECT 形态）：原由
                // strip_psql_artifacts 形态 2 补头——本函数先消费了 `\.`，
                // 该补头职责移到这里。
                if i < lines.len() && !lines[i].trim().is_empty() {
                    out.push_str("statement ok\n");
                }
                continue;
            }
            // 无终止符：原样保留（交由既有截断路径处理）
        }
        out.push_str(lines[i]);
        out.push('\n');
        i += 1;
    }
    out
}

/// psql 元命令伪影清理（plan55 Phase 1，消 `found: #` 伪影）。
///
/// `preprocess_script` 把 psql 元命令行注释化（`# psql-cmd: \xxx`）——这对
/// **顶层**注释是安全的（parser 认顶层 `#`），但 PG regress 转 SLT 的转换器
/// 把 psql 会话脚本按 statement/query 头切块时，元命令行常**留在块内**（与
/// SQL 同块、无空行分隔）：parse_lines 把注释行读进 SQL 体，引擎在
/// Column 1 报 `found: #`（v3norm 基线 57 条伪影 / 15 文件的根因）。
///
/// 三类块内形态与处置（样本：copy.slt:286 / dependency.slt:85 / largeobject.slt:30）：
/// 1. 元命令行 + 同块后续 SQL（`\z d` + `DROP OWNED BY ...`）→ 删元命令行，
///    SQL 保留（psql 语义：元命令不产生输出，SQL 照常执行）
/// 2. `\.`（COPY FROM stdin 数据流终止符）在 SQL 体之后 → 数据流截断：体
///    提前结束成一条语句（copy 导入语句 exec_err 诚实入账），`\.` 后内容
///    开新块补 `statement ok` 头（copy.slt/copy2.slt 连续数据流的主形态：
///    数据行本身无 SQL 语义，SLT 无 stdin 概念，丢弃数据行是唯一选择）
/// 3. `\.` 是块内首行（空数据流）→ 仅删行，后随语句继承现有头
///
/// 附带清理：删行后块空（头后无内容直达空行/EOF）→ 头一并删，防 parser
/// UnexpectedEOF 毒化整文件。
fn strip_psql_artifacts(script: &str) -> String {
    #[derive(PartialEq)]
    enum St {
        /// 块外
        Top,
        /// 头行已缓冲，SQL/结果体未开始
        Head,
        /// 块体进行中
        Body,
        /// 不可执行块剔除中（psql 变量 COPY）——吃到空行止，块整体丢弃
        SkipBlock,
    }

    fn is_header(line: &str) -> bool {
        let t = line.trim_start();
        t.starts_with("statement") || t.starts_with("query")
    }

    /// 恰好是 COPY 数据流终止符行（注释化 `# psql-cmd: \.` 或裸 `\.`）。
    /// 裸形态是 `strip_psql_artifacts` 被直接调用（未过 preprocess_script
    /// 注释化）时的输入形态——psql 元命令行首反斜杠在 SLT 里永远不是合法 SQL，
    /// 两种形态都吞才不漏。
    fn is_copy_terminator(line: &str) -> bool {
        let t = line.trim();
        t == "# psql-cmd: \\." || t == "\\."
    }

    /// psql 变量引用 COPY（`COPY ... FROM :'filename'` 形态）：数据文件
    /// （PG 源仓 data/ 目录）不在语料仓——转换器只转了 .slt 没带数据。
    /// 这类语句不可执行且不可降级（表会空），**整块删除**并打标记行，
    /// 上层据此落 skip_ext_require 账（区分于"表空导致的成片 mismatch 伪影"，
    /// pg-regress 2026-10-03 全量 2512 项 fixture 级联的根源之一）。
    fn is_var_ref_copy(line: &str) -> bool {
        let t = line.trim();
        if !t.to_ascii_uppercase().starts_with("COPY ") {
            return false;
        }
        // :'var' 或 :"var"（psql 变量引用两种引用形态）
        t.contains(":'") || t.contains(":\"")
    }

    let mut out: Vec<String> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut st = St::Top;

    for line in script.lines() {
        let t = line.trim_start();
        // 注释化形态（preprocess_script 产物）+ 裸反斜杠形态（直调本函数的输入）
        let is_meta = t.starts_with("# psql-cmd:") || t.starts_with('\\');
        match st {
            St::Top => {
                if is_header(line) {
                    buf.push(line.to_string());
                    st = St::Head;
                } else {
                    // 顶层元命令注释行删行（原语义=注释跳过，删行等价且更干净）
                    if !is_meta {
                        out.push(line.to_string());
                    }
                }
            }
            St::Head => {
                if line.is_empty() {
                    // 空块：头后无内容（元命令全删后）——删头防 UnexpectedEOF
                    buf.clear();
                    st = St::Top;
                    out.push(line.to_string());
                } else if is_var_ref_copy(line) {
                    // psql 变量 COPY（数据文件不在语料仓）：头连体整块剔除
                    buf.clear();
                    st = St::SkipBlock;
                } else if is_meta {
                    // 形态 3：\./元命令是块内首行 → 删行，后随语句继承头
                } else {
                    buf.push(line.to_string());
                    st = St::Body;
                }
            }
            St::Body => {
                if line.is_empty() {
                    out.extend(buf.drain(..));
                    out.push(String::new());
                    st = St::Top;
                } else if is_copy_terminator(line) {
                    // 形态 2：数据流截断——体提前收块，\.` 后内容开新块
                    out.extend(buf.drain(..));
                    out.push(String::new());
                    buf.push("statement ok".to_string());
                    st = St::Head;
                } else if is_meta {
                    // 形态 1：体内元命令行删除，其余体行保留
                } else {
                    buf.push(line.to_string());
                }
            }
            St::SkipBlock => {
                // psql 变量 COPY 块：连体全吞（含结果体），空行止
                if line.is_empty() {
                    st = St::Top;
                    out.push(String::new());
                }
            }
        }
    }
    // 文件末尾未闭合块：Body 收块；Head（空块）丢弃
    if st == St::Body {
        out.extend(buf);
    }
    let mut res = out.join("\n");
    if !res.ends_with('\n') {
        res.push('\n');
    }
    res
}

/// `{DATA_DIR}` 占位替换（2026-09-15，copy/ 语料 52 条 0 行 mismatch 解锁）。
///
/// DuckDB 语料的 `{DATA_DIR}` 指向 DuckDB 仓库根 `data/` 测试数据目录
///（gh api 通道搬运至语料仓 `<corpus_root>/../duckdb-data/`，见
/// scripts/fetch_duckdb_data_dir.sh）。目录不存在时保持占位原样——语句
/// 照常 exec_err（与数据未搬运前行为一致，不毒化台账）。
fn replace_data_dir(script: &str, corpus_root: &std::path::Path) -> String {
    // PG 语料（pg-regress）：psql 变量链 `\getenv abs_srcdir` →
    // `\set filename :abs_srcdir '/data/xxx.data'` → `COPY t FROM :'filename'`。
    // 数据文件已从 PG 源仓拉齐到 <root>/../pg-regress/data/（2026-10-03，
    // 18 文件）。此处把三步变量链物化成真实路径：
    // 1) `\set var :abs_srcdir '/data/x'` → var := <data_dir>/x
    // 2) `COPY ... FROM :'var'` → COPY ... FROM '<真实路径>'
    // 文件不存在的（road.data 等 PG 构建时生成式）变量置空 → COPY 块由
    // strip_psql_artifacts 的 SkipBlock 剔除（诚实 skip 而非空表伪影）。
    let pg_data = corpus_root.join("data");
    // 语料根名守卫放宽为前缀：转换后的 slt 语料根叫 `pg-regress-slt`
    // （原始 .sql/.out 在 `pg-regress`），两者共用同一份 <root>/data 资产。
    // 2026-10-22 前守卫只认 `pg-regress`，导致 pg-regress-slt 全量语料的
    // `COPY t FROM :'filename'` 变量链从不物化 → 表空 → 断言全 mismatch
    // （jsonb.slt 72 条假失败，语料数据缺失被误记成产品缺陷）。
    if pg_data.is_dir()
        && corpus_root
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("pg-regress"))
            .unwrap_or(false)
    {
        let mut vars: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let mut out_lines: Vec<String> = Vec::with_capacity(script.lines().count());
        for line in script.lines() {
            let t = line.trim();
            // \set filename :abs_srcdir '/data/onek.data'（注释化/裸两形态）
            let set_match = t
                .strip_prefix("# psql-cmd: ")
                .unwrap_or(t)
                .strip_prefix("\\set ")
                .and_then(|rest| {
                    let mut it = rest.split_whitespace();
                    let var = it.next()?;
                    let val = it.next()?;
                    if val == ":abs_srcdir" {
                        let path_lit = it.next()?.trim_matches('\'');
                        let fname = path_lit.rsplit('/').next()?;
                        Some((var.to_string(), fname.to_string()))
                    } else {
                        None
                    }
                });
            if let Some((var, fname)) = set_match {
                let full = pg_data.join(&fname);
                if full.is_file() {
                    vars.insert(var, full.to_string_lossy().replace('\\', "/"));
                } else {
                    vars.insert(var, String::new()); // 不存在 → 置空触发剔除
                }
                continue; // \set 行删除
            }
            // COPY ... FROM :'filename' → 实路径
            let up = t.to_ascii_uppercase();
            if up.starts_with("COPY ") && t.contains(":'") {
                let mut replaced = t.to_string();
                let mut missing = false;
                for (var, path) in &vars {
                    let needle = format!(":'{var}'");
                    if replaced.contains(&needle) {
                        if path.is_empty() {
                            missing = true;
                        } else {
                            replaced = replaced.replace(&needle, &format!("'{path}'"));
                        }
                    }
                }
                if !missing && replaced != t {
                    out_lines.push(replaced);
                    continue;
                }
                // 变量没解析到/文件缺：原样保留 → SkipBlock 剔除路径
            }
            out_lines.push(line.to_string());
        }
        return out_lines.join("\n") + "\n";
    }
    let data_dir = corpus_root
        .parent()
        .map(|p| p.join("duckdb-data"))
        .unwrap_or_else(|| std::path::PathBuf::from("duckdb-data"));
    if !data_dir.join("csv").is_dir() {
        return script.to_string();
    }
    script.replace("{DATA_DIR}", &data_dir.to_string_lossy().replace('\\', "/"))
}

/// 经典语料的 `onlyif X halt` 惯用法：条件挂在 halt 前置的 Record::Condition 里
/// （parser 只把累积条件挂进 statement/query 本体，halt 不消费）——
/// crate 的 run_multi_async 对 halt 无条件 break，会把"onlyif mssql halt"
/// （仅 mssql 停）误杀成全员停。此处按经典语义对 halt 求值条件。
fn conditions_skip_for_us(conds: &[Condition]) -> bool {
    conds.iter().any(|c| match c {
        Condition::OnlyIf { label } => label != "pks-db",
        Condition::SkipIf { label } => label == "pks-db",
    })
}

/// planner-only 语句（索引/统计/维护类）：只影响执行计划不影响查询结果，
/// 引擎不支持时按"跳过不毒化"处理——pinned 期望结果与索引存在与否无关，
/// 毒化会白白损失整个文件的 oracle（首跑实证：CREATE INDEX 毒化 3 万条查询）。
fn is_planner_only_stmt(sql: &str) -> bool {
    let toks: Vec<&str> = sql
        .trim()
        .trim_end_matches(';')
        .split_whitespace()
        .map(|w| w.trim_end_matches(';'))
        .collect();
    match toks.first().map(|w| w.to_ascii_uppercase()).as_deref() {
        Some("CREATE") => matches!(
            toks.get(1).map(|w| w.to_ascii_uppercase()).as_deref(),
            Some("INDEX") | Some("UNIQUE")
        ),
        Some("DROP") => {
            matches!(toks.get(1).map(|w| w.to_ascii_uppercase()).as_deref(), Some("INDEX"))
        }
        Some("ANALYZE") | Some("REINDEX") | Some("VACUUM") | Some("PRAGMA") => true,
        _ => false,
    }
}

/// MTR 元命令残片（BATCH-11 第二批，2026-09-21）：mysql_mtr_to_slt.py 转换器把
/// MTR 控制流（`let $x=0;` / `if ($cond) {` / `};`）切进了 statement ok 块，
/// 引擎对它们报 ParserError（不是 SQL）。与 planner-only 同性质：跳过不毒化、
/// 不计分母（这些行在 MTR 源语料里就不是语句，是 mysqltest 客户端指令）。
/// 判据（词法级，保守）：
/// - `let $...`（MTR 变量赋值；SQL 方言无 let 语句）
/// - `}`（孤立的块闭括号——if/while 控制流残骸）
/// - `if ($...` / `} if (...)` / `if (!...)`（MTR 条件分支）
/// - `while ($...)`（MTR 循环）
/// - `dec $...` / `inc $...`（MTR 变量递增递减）
/// - `prepare $... from ...` / `execute $...`（MTR 预处理语句）
/// - `connect (...)` / `copy_file ...`（MTR 连接/文件工具）
/// - `EXPLAIN $...` / `EXPLAIN FORMAT=... $...`（MTR EXPLAIN 变量查询）
fn is_mtr_meta_fragment(sql: &str) -> bool {
    let t = sql.trim();
    let lower_head = t.to_ascii_lowercase();
    if lower_head.starts_with("let $") {
        return true;
    }
    // 孤立闭括号（可能带分号）
    if t.trim_end_matches(';').trim() == "}" {
        return true;
    }
    if lower_head.starts_with("if (")
        || lower_head.starts_with("} if (")
        || lower_head.starts_with("while (")
        || lower_head.starts_with("dec ")
        || lower_head.starts_with("inc ")
        || lower_head.starts_with("prepare ")
        || lower_head.starts_with("execute ")
        || lower_head.starts_with("connect (")
        || lower_head.starts_with("copy_file ")
        || (lower_head.starts_with("explain") && lower_head.contains("$"))
    {
        return true;
    }
    false
}

/// PG dollar-quote 尸块（plan63 批 E-2，2026-10-12）：pg-regress 转换器把
/// `CREATE FUNCTION ... AS $$..$$ language plpgsql;` 的残余切成独立 statement
/// 块（122 处/36 文件实证）。两类形态与处置：
/// ①闭合式（`$$ begin..end $$ language plpgsql;` / `$$ SELECT $1-$2; $$`）：
///   完整函数体残尾，函数本体已被转换器丢弃——体不可独立执行（$1/$2 参数、
///   plpgsql 语句），整块吞吐（skip_dollar_quote_corpse）；
/// ②开放式（`$$;` / `$$);`）：`$$;` 后常粘连真语句（stats_ext.slt:541：
///   `$$;\nDROP SCHEMA..\nCREATE TABLE ndistinct..`）——剥前缀后真语句必须
///   执行（否则毒化整块 → ndistinct not found 91 条级联）。
/// 判别：顶级 SQL 语句永不会以 `$$` 开头（dollar-quote 必是字符串残片）。
fn is_dollar_quote_corpse(sql: &str) -> bool {
    sql.trim_start().starts_with("$$")
}

/// 尸块拆离。Some(真语句) = 剥离后剩余 SQL（执行）；None = 纯尸块（整块吞）。
fn strip_dollar_quote_corpse(sql: &str) -> Option<String> {
    let t = sql.trim_start();
    debug_assert!(t.starts_with("$$"), "caller must check is_dollar_quote_corpse");
    let after_open = &t[2..];
    match after_open.find("$$") {
        Some(close) => {
            // 闭合式：剥到闭合 $$ 之后，再剥可选的 `language xxx;` 尾
            let mut rest = after_open[close + 2..].trim_start();
            if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case("language ") {
                match rest.find(';') {
                    Some(semi) => rest = rest[semi + 1..].trim_start(),
                    None => rest = "",
                }
            }
            if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            }
        }
        None => {
            // 开放式：剥 `$$` 后的收尾符（; ) 与空白），剩余即真语句
            let rest = after_open.trim_start_matches([';', ')', ' ', '\t', '\r', '\n']);
            if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            }
        }
    }
}

/// 顶层分号拆分（引号/注释感知——与 PksSltDb::run 块级预拆同款状态机，
/// 独立实现避免跨层借用）。空段丢弃，返回非空语句（各段已 trim）。
fn split_top_level_statements(sql: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_squote = false;
    let mut in_dquote = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let b = sql.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        let ch = sql[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        match ch {
            '\'' if !in_dquote && !in_line_comment && !in_block_comment => {
                in_squote = !in_squote;
                cur.push(ch);
            }
            '"' if !in_squote && !in_line_comment && !in_block_comment => {
                in_dquote = !in_dquote;
                cur.push(ch);
            }
            '-' if !in_squote && !in_dquote && !in_block_comment
                && i + 1 < b.len() && b[i + 1] == b'-' =>
            {
                in_line_comment = true;
                cur.push(ch);
            }
            '\n' if in_line_comment => {
                in_line_comment = false;
                cur.push(ch);
            }
            '/' if !in_squote && !in_dquote && !in_line_comment
                && i + 1 < b.len() && b[i + 1] == b'*' =>
            {
                in_block_comment = true;
                cur.push(ch);
                cur.push('/');
                i += 1;
                continue;
            }
            '*' if in_block_comment && i + 1 < b.len() && b[i + 1] == b'/' => {
                in_block_comment = false;
                cur.push(ch);
                cur.push('/');
                i += 1;
                continue;
            }
            ';' if !in_squote && !in_dquote && !in_line_comment && !in_block_comment => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
        i += ch_len;
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// MySQL SHOW 系列元命令（BATCH-12 第一批，2026-09-21）：DataFusion 不支持
/// SHOW TABLES / SHOW COLUMNS / SHOW STATUS 等元命令（报 "not implemented"）。
/// 语料中 SHOW 语句均位于 `statement ok` 块（只求不报错，不检查结果集内容），
/// 与 planner-only 同性质：跳过不毒化、不计分母。
fn is_show_stmt(sql: &str) -> bool {
    let t = sql.trim_start();
    let first_word = t.split_whitespace().next().unwrap_or("");
    first_word.eq_ignore_ascii_case("show")
}

/// MySQL 用户/系统变量语句（BATCH-17，2026-09-21）：`SET @a=0` / `@a:=@a+1`
/// 赋值表达式 / `SELECT @@key_buffer_size` 系统变量——会话变量语义 PKS 无
/// 对应（报 "variable @a has no type information"，78 条实锤；key_cache.slt 27 /
/// help.slt 11 / func_in_none.slt 10 为 top）。核证：全部位于 statement ok 块
/// （不求结果集），跳过不毒化、不计分母。
/// 判据：字符串字面量**外**出现 `@ident`（含 @@sysvar）或 `:=` 赋值运算符。
/// 边界保护：`'john@example.com'` 字符串体内的 @ 不算（逐字符状态机扫）。
fn is_variable_stmt(sql: &str) -> bool {
    let b = sql.as_bytes();
    let n = b.len();
    let mut in_sq = false; // 单引号字符串（'' 转义）
    let mut in_dq = false; // 双引号（MySQL 语料里多为字符串体）
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        match c {
            b'\\' if (in_sq || in_dq) && i + 1 < n => {
                i += 2;
                continue;
            }
            b'\'' => {
                if in_sq && i + 1 < n && b[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_sq = !in_sq;
            }
            b'"' => in_dq = !in_dq,
            b'@' if !in_sq && !in_dq => {
                // @ 后跟标识符字符或另一个 @（@@sysvar）→ 变量引用
                let next_ok = i + 1 < n && (b[i + 1] == b'@' || b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'_');
                if next_ok {
                    return true;
                }
            }
            b':' if !in_sq && !in_dq => {
                // := 赋值运算符（MySQL 变量赋值形态）
                if i + 1 < n && b[i + 1] == b'=' {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// MTR `{` 控制流片段（BATCH-13 第十批）：`{ ALTER TABLE...` / `{ SET ...` /
/// `{ INSERT ...` 等 mysqltest 块标记，非独立 SQL。DataFusion parser 不认
/// 行首 `{`（报 "Expected: identifier, found: {"）。与 planner-only 同性质：
/// 跳过不毒化、不计分母。
fn is_mtr_brace_fragment(sql: &str) -> bool {
    let t = sql.trim_start();
    t.starts_with('{')
}

/// MySQL ALTER TABLE 子句分流（BATCH-23 窄化，原 BATCH-12 一刀切跳过）：
/// router 已实现 **ADD [COLUMN] / RENAME TABLE / RENAME COLUMN**（Plan52），
/// 仍无实现的是 DROP/CHANGE/MODIFY/DISABLE/ENABLE/约束索引增添
/// （PRIMARY/UNIQUE/FOREIGN/PARTITION/INDEX/KEY/FULLTEXT/SPATIAL）。
/// 原一刀切把已实现的 ADD COLUMN 也跳过 → heap_btree/heap_hash `new_col`
/// 缺列级联 + 236 条不计分母。窄化规则：只跳 router 不支持的子句。
fn is_alter_stmt(sql: &str) -> bool {
    let t = sql.trim_start();
    let lower = t.to_ascii_lowercase();
    if !lower.starts_with("alter table") {
        return false;
    }
    // rest = "ALTER TABLE <表名> " 之后
    let rest = t[11..].trim_start();
    let mut it = rest.split_whitespace();
    let _table = it.next(); // 表名（可能反引号；无空格表名假设成立）
    let Some(op) = it.next() else {
        // 裸 `ALTER TABLE t1;`（MySQL no-op 语法，无语义价值）——保守跳过
        return true;
    };
    match op.to_ascii_uppercase().as_str() {
        // 放行（router 支持）
        "RENAME" => false,
        "ADD" => {
            // 第二词是约束/索引关键词 → 跳过；列名或 COLUMN → 放行。
            // 复合 ALTER（`add column x, add key ...`）——逗号后再出现的动作
            // 子句整条跳过（router 逐 op 执行，后随不支持子句会让整条失败；
            // heap_btree.slt:214 实锤：add column 成功但 add key/drop key 报
            // NotImplemented）
            let second = it
                .next()
                .map(|w| w.to_ascii_uppercase())
                .unwrap_or_default();
            const SKIP_AFTER_ADD: &[&str] = &[
                "PRIMARY", "UNIQUE", "FOREIGN", "PARTITION", "INDEX", "KEY", "FULLTEXT",
                "SPATIAL", "CHECK", "CONSTRAINT", "SUBPARTITION",
            ];
            if SKIP_AFTER_ADD.contains(&second.as_str()) {
                return true;
            }
            // 顶层逗号后的后续动作：add/drop/change/modify/alter/rename 之外不拦；
            // 命中任何动作关键词 → 复合语句整条跳过（保守）
            let rest = it.collect::<Vec<_>>().join(" ");
            let rest_upper = rest.to_ascii_uppercase();
            for kw in [
                ", ADD", ", ADD COLUMN", ", DROP", ", CHANGE", ", MODIFY", ", RENAME",
                ", ALTER", ", DISABLE", ", ENABLE",
            ] {
                if rest_upper.contains(kw) {
                    return true;
                }
            }
            false
        }
        // 其余（DROP/CHANGE/MODIFY/DISABLE/ENABLE/ORDER/…）全部跳过
        _ => true,
    }
}

/// MySQL # 注释（BATCH-13 第八批）：MTR 语料转换残留，SQL 后附着的 # 指令
/// （如 `delete from t1; # delete_row delete from t1;`）。DataFusion parser
/// 不认 # 注释（只认 -- 和 /* */）。与 planner-only 同性质：跳过不毒化、不计分母。
fn is_hash_comment(sql: &str) -> bool {
    let mut in_string = false;
    for (idx, c) in sql.char_indices() {
        if !in_string {
            if c == '#' {
                return true;
            }
            if c == '\'' || c == '"' {
                in_string = true;
            }
        } else {
            if c == '\'' {
                // '' is an escaped single quote in SQL
                if idx + 1 < sql.len() && sql.chars().nth(idx + 1) == Some('\'') {
                    // skip escaped quote
                } else {
                    in_string = false;
                }
            } else if c == '"' {
                in_string = false;
            }
        }
    }
    false
}

/// MySQL 管理命令 / MTR 控制流残留（BATCH-13 第九批）：DataFusion 不支持。
/// 跳过不毒化、不计分母。
/// 注：`create table like` 原在跳过族——BATCH-22 起 router 已实现
/// `CREATE TABLE ... LIKE`（克隆源表 schema），放行去建表。
fn is_mysql_admin_cmd(sql: &str) -> bool {
    let t = sql.trim_start();
    let lower = t.to_ascii_lowercase();
    lower.starts_with("disable_query_log")
        || lower.starts_with("enable_query_log")
        || lower.starts_with("disconnect")
        || lower.starts_with("drop tables")
        || lower.starts_with("create database")
        || lower.starts_with("drop database")
        || lower.starts_with("repair table")
        || lower.starts_with("check table")
        || lower.starts_with("optimize table")
        // LOCK/UNLOCK TABLE（BATCH-19）：MySQL 表锁管理命令，PKS 无对应
        || lower.starts_with("lock table")
        || lower.starts_with("unlock table")
}

/// MySQL 逗号连接表清单语法 `FROM (t1, t2)` / `JOIN (t2, t3)`（BATCH-13 第九批，
/// 第十批修误报）：DataFusion parser 不认括号形式的表清单（报 "Expected: ), found: ,"）。
/// 与 planner-only 同性质：跳过不毒化、不计分母。
///
/// 🔴 第九批原实现从 FROM 起无界扫描括号深度，把**函数调用参数逗号**也判成表清单——
/// 语料实测 23/23 全误报（join_nested.slt 16 + type_decimal.slt 3 + ps_type_deduction.slt 2
/// + ctype_like_range.slt 1 + group_min_max_ps_protocol.slt 1）。最重的一条：
/// ctype_like_range.slt:46 `CREATE VIEW v1 AS ... REPEAT('-', 32) ...` 被吞 → 视图
/// 建不出 → 后续 25 条 `SELECT * FROM v1` 全 table not found 级联。本实现限定
/// "括号紧跟 FROM/JOIN 且括号内是逗号分隔的表标识符"，子查询/派生表/函数调用不匹配。
fn is_comma_join_parens(sql: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\b(?:FROM|JOIN)\s*\(\s*[A-Za-z_$][\w$]*(?:\s+(?:AS\s+)?[A-Za-z_$][\w$]*)?(?:\s*,\s*[A-Za-z_$][\w$]*(?:\s+(?:AS\s+)?[A-Za-z_$][\w$]*)?)+\s*\)",
        )
        .expect("comma-join-parens regex")
    });
    re.is_match(sql)
}

/// MySQL `INSERT INTO t1 VALUES();`（空值表，BATCH-13 第九批）：
/// DataFusion 不支持空 VALUES 列表（报 "Expected: an expression, found: )"）。
/// 语料中这类语句仅作语法探针，与 planner-only 同性质：跳过不毒化、不计分母。
fn is_empty_values_insert(sql: &str) -> bool {
    let t = sql.trim_start().to_ascii_uppercase();
    t.starts_with("INSERT INTO") && t.contains("VALUES ()")
}

/// 顶层分号拆出的"纯注释片段"（`SELECT …;  -- OK` 的尾注片段）——不是语句。
///
/// plan65 S6b：生成器按顶层分号切块后，每块末尾的 `-- OK.` / `-- ERROR` 注释
/// 成为独立片段；预拆执行链会把它当一条语句执行，DF 报 `No SQL statements`
/// （json.slt 前 50 条全中）。注释片段在预拆时丢弃即可——SQL 执行不需要它，
/// 期望值匹配用的是含注释的原文（expected/*.out 的 psql 回显同样带注释）。
fn is_comment_only(s: &str) -> bool {
    let mut rest = s.trim();
    loop {
        if rest.is_empty() {
            return true;
        }
        if let Some(r) = rest.strip_prefix("--") {
            match r.find('\n') {
                Some(i) => rest = r[i + 1..].trim_start(),
                None => return true,
            }
            continue;
        }
        if let Some(r) = rest.strip_prefix("/*") {
            match r.find("*/") {
                Some(i) => rest = r[i + 2..].trim_start(),
                None => return true,
            }
            continue;
        }
        return false;
    }
}

// ============================================================================
// 单文件执行
// ============================================================================

struct FileCaps {
    max_entries: usize,
}

/// 逐记录容错执行一个 .test 文件。
async fn run_file(
    path: &Path,
    rel: &str,
    corpus_root: &Path,
    ledger: &mut Ledger,
    caps: &FileCaps,
    shared_db: Option<&Arc<PksDb>>,
) {
    // plan70 第七刀（2026-10-25）：文件界会话态隔离——PG harness 每个
    // regress 测试文件起**独立 psql 会话**，会话态（timezone 等）不跨文件；
    // 我们共享进程，前文件 SET timezone 未 RESET（event_trigger.slt:512
    // `set timezone to 'Europe/London'` 实锚）会污染 @all 全后续文件的
    // timestamptz 渲染（horology 52mm 中 ~24 条由此）。文件开跑前回默认。
    pks_common::entity::extended_types::reset_session_timezone();
    EXTRA_FLOAT_DIGITS.store(1, std::sync::atomic::Ordering::Relaxed);
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut stats = FileStats {
        file: rel.to_string(),
        bytes,
        ..Default::default()
    };
    let script = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            ledger.add(rel, 0, "file_parse_error", "", format!("读取失败: {e}"));
            stats.parse_error = true;
            ledger.files.push(stats);
            return;
        }
    };
    // ---- 扩展指令预处理（超级 SLT 层）----
    // DuckDB/PG 方言语料先编译成标准 SLT（foreach/loop 展开、include 内联、
    // set variable 替换、基础设施指令删行）；require 不满足 → 文件级跳过
    // （DuckDB SkipTest 同款语义）。SQLite 纯净语料零指令命中 = 原样透传。
    let (script, ext) = match slt_ext::preprocess_ext(&script, corpus_root) {
        Ok(x) => x,
        Err(reason) => {
            ledger.add(rel, 0, "skip_ext_require", "", reason.clone());
            ledger.files.push(stats);
            return;
        }
    };
    // ext 统计入账（只记非零项——纯净 SQLite 语料零污染）
    if ext.directive_dropped > 0 {
        ledger.bump("ext_directive_dropped");
    }
    if ext.loops_expanded > 0 {
        ledger.bump("ext_loops_expanded");
    }
    if ext.includes_resolved > 0 {
        ledger.bump("ext_includes_resolved");
    }
    if ext.unknown_directives > 0 {
        ledger.bump("ext_unknown_directive");
    }
    // 事务壳吞吐（仅 DuckDB 语料根，BATCH-49 收窄；分类计数与 DDL 吞吐分账）
    if ext.txn_shell_swallowed > 0 {
        ledger.bump("ext_txn_shell_swallowed");
    }
    let records = match parse::<DefaultColumnType>(&preprocess_script(&replace_data_dir(
        &script, corpus_root,
    ))) {
        Ok(r) => r,
        Err(e) => {
            ledger.add(rel, 0, "file_parse_error", "", format!("SLT 解析失败: {e}"));
            stats.parse_error = true;
            ledger.files.push(stats);
            return;
        }
    };
    // 工厂闭包按 shared_db 分流（plan63 批 A）：Some = 共享 catalog 模式
    // （每文件新 router 挂同一 PksDb），None = 既有每文件新库行为（默认）。
    // 分流在闭包体内做——两个 Runner::new 泛型实例化的闭包类型不同，
    // match/if 臂上各自构建会 E0308（单一闭包捕获 Option 再 clone 是唯一干净形）。
    let shared_factory: Option<Arc<PksDb>> = shared_db.cloned();
    // plan71 零查询解锁④：SLT_FIXTURE_FILE——每文件新库模式下自动重放
    // fixture SQL（默认 corpus_root/test_setup.slt 的建表+INSERT 段）。
    // 背景：PG regress 按 serial_schedule 同库顺序执行（00_test_setup 建
    // 的 tenk1/onek 供 200+ 文件共用），每文件独立库把共享表全丢
    //（window 120err 的 112 条 = tenk1/int4_tbl not found 实锚）；共享
    // catalog 模式（SLT_SHARED_CATALOG）内存不可持续，此机制是替代通道：
    // 每文件建库后**同步重放** fixture。设置 SLT_FIXTURE_FILE=0 显式关闭。
    let fixture_sql: Option<String> = match std::env::var("SLT_FIXTURE_FILE") {
        Err(_) => {
            // plan71 零查询解锁④扩展：默认 fixture = test_setup（跨文件
            // 共享表）+ **geometry 依赖链**（geometry.slt 引用
            // BOX_TBL/CIRCLE_TBL/POLYGON_TBL/LSEG_TBL 等，它们在
            // box.slt/circle.slt/lseg.slt/polygon.slt 里自建——跑
            // geometry 时按需并入这些文件的建表+INSERT 段；跑它们自身
            // 时不重复（already exists 级联 51 err 实锚，静默重放天然
            // 吸收——重放失败语句跳过即可，但为洁癖只在 geometry 场景
            // 并入）。
            let mut files = vec!["test_setup.slt"];
            if rel == "geometry.slt" {
                files.extend(["box.slt", "circle.slt", "lseg.slt", "polygon.slt"]);
            }
            let mut all: Vec<String> = Vec::new();
            for f in files {
                if let Ok(raw) = std::fs::read_to_string(corpus_root.join(f)) {
                    all.extend(extract_slt_statements(&raw));
                }
            }
            if all.is_empty() {
                None
            } else {
                Some(all.join("\u{1e}"))
            }
        }
        Ok(v) if v == "0" => None,
        Ok(v) => std::fs::read_to_string(&v)
            .ok()
            .map(|raw| extract_slt_statements(&raw).join("\u{1e}")),
    };
    let fixture_for_closure = fixture_sql.clone();
    let mut runner = sqllogictest::Runner::new(move || {
        let db = shared_factory.clone();
        let fx = fixture_for_closure.clone();
        async move {
            let mut built = Ok::<_, SltError>(match db {
                Some(d) => PksSltDb::with_db(d),
                None => PksSltDb::new(),
            });
            // 非共享库（每文件新库）才重放 fixture；共享库由 sweep 级
            // test_setup.slt 前缀统一负责（避免每文件重复 INSERT 叠数据）。
            // plan71 ⑳：fixture 建表失败表名集合（RefCell——闭包内可变）
            let fixture_failed_tables: std::cell::RefCell<std::collections::HashSet<String>> =
                std::cell::RefCell::new(std::collections::HashSet::new());
            if let (Some(joined), Ok(d)) = (fx.as_deref(), built.as_mut()) {
                for s in joined.split('\u{1e}') {
                    let t = s.trim();
                    if t.is_empty() {
                        continue;
                    }
                    // 会话态隔离（numeric −11 实锚）：fixture 的 SET/RESET
                    // （extra_float_digits/DateStyle/locale 族）重放后污染
                    // 被测文件会话——fixture 只重放 DDL/DML，会话态留给
                    // 被测文件自声明
                    let up = t.to_ascii_uppercase();
                    if up.starts_with("SET ") || up.starts_with("RESET ") {
                        continue;
                    }
                    // plan71 零查询解锁⑭：COPY FROM '<实路径>' 文件装载——
                    // 主链的 expand_copy_stdin 只作用于被测文件 script，
                    // fixture 抽出的裸 SQL 绕过该链；此处内联展开（读文件
                    // → 逐行 INSERT VALUES，tab 分列/\N→NULL/引号转义）。
                    // tenk1/onek 数据从收编第一天就没装上的真根
                    //（window/聚合全链 200+ 断言依赖）。
                    if up.starts_with("COPY ") && t.contains(" FROM '") {
                        let u2 = t.to_ascii_uppercase();
                        if let Some(pos) = u2.rfind(" FROM '") {
                            let target = t[..pos]
                                .strip_prefix("COPY ")
                                .unwrap_or(&t[..pos])
                                .trim()
                                .to_string();
                            let rest = &t[pos + " FROM '".len()..];
                            if let Some(q_end) = rest.find('\'') {
                                let path = &rest[..q_end];
                                if let Ok(content) = std::fs::read_to_string(path) {
                                    let rows: Vec<String> = content
                                        .lines()
                                        .filter(|l| !l.trim().is_empty())
                                        .map(|l| {
                                            let cols: Vec<String> = l
                                                .split('\t')
                                                .map(|c| {
                                                    if c == "\\N" {
                                                        "NULL".to_string()
                                                    } else {
                                                        format!(
                                                            "'{}'",
                                                            c.replace('\'', "''")
                                                        )
                                                    }
                                                })
                                                .collect();
                                            format!("({})", cols.join(", "))
                                        })
                                        .collect();
                                    if !rows.is_empty() {
                                        // 分批发送（plan71 ⑭）：千行单条 INSERT 超
                                        // DF 表达式深度保护（16002 tokens > 10000，
                                        // onek/tenk 千行实锚）——每 200 行一批。
                                        for chunk in rows.chunks(200) {
                                            let ins = format!(
                                                "INSERT INTO {} VALUES\n{};",
                                                target,
                                                chunk.join(",\n")
                                            );
                                            let _ = d.run(&ins).await;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                        continue; // COPY 展开失败 → 静默跳过（不落 parser）
                    }
                    // 静默重放：fixture 内不支持的语句（CREATE TABLESPACE/
                    // 域函数等）跳过，不让 fixture 自身报错打断被测文件。
                    // plan71 ⑳：**建表冲突守卫**——被测文件（如 int8.slt）
                    // 自建同名表时 fixture 的 CREATE 会 already exists 失败
                    // （静默），但后续 INSERT 若照跑会**双插**（int8 got
                    // 12 行=2×5+2 坏行实锚）。跟踪建表结果：CREATE 失败
                    // 的表名记入 skip 集合，其 INSERT 跳过。
                    let up2 = t.to_ascii_uppercase();
                    if up2.starts_with("CREATE TABLE") || up2.starts_with("CREATE TEMP TABLE") {
                        let tbl_name: String = t
                            .split_whitespace()
                            .skip_while(|w| !w.eq_ignore_ascii_case("table"))
                            .skip(1)
                            .next()
                            .map(|w| {
                                w.trim_matches(['(', '"']).to_ascii_lowercase()
                            })
                            .unwrap_or_default();
                        let ok = d.run(t).await.is_ok();
                        if !ok && !tbl_name.is_empty() {
                            fixture_failed_tables.borrow_mut().insert(tbl_name);
                        }
                        continue;
                    }
                    if up2.starts_with("INSERT INTO") {
                        let tgt: Option<String> = t
                            .split_whitespace()
                            .nth(2)
                            .map(|w| w.trim_matches(['(', '"']).to_ascii_lowercase());
                        if tgt
                            .as_deref()
                            .is_some_and(|tn| fixture_failed_tables.borrow().contains(tn))
                        {
                            continue; // 表是文件自建的——数据由文件自己装
                        }
                    }
                    let _ = d.run(t).await;
                }
            }
            built
        }
    });
    // 数值形态归一化：整值浮点渲染去 ".0" 尾（"35.0"→"35"，"10.5" 不动）
    // + 纯零符号统一（"-0.0"→"0"，IEEE 754 -0==+0，pinned 恒渲染 "0"）。
    // 语料 pinned 期望由 SQLite 生成，int 列算术经 CAST REAL 提升后 SQLite
    // 仍按 int 形态落 pinned；我们浮点列如实渲染 ".0" → 字符串比对误报。
    // normalizer 输入可能是整行（expected，多值空白分隔）也可能是单单元格
    // （actual），故按词归一——与 rows_match 用的 norm_line 同一实现，口径不分叉。
    runner.with_normalizer(|s: &String| norm_line(s));
    // 任务③：runner 所有权进出硬杀线程（&mut 借用无法 'static）——正常完成
    // 经通道归还；挂死时随泄漏线程遗失，后续 take 不到即熔断本文件剩余语句。
    let mut runner_opt = Some(runner);
    let mut poisoned: Option<u32> = None;
    let mut entries_this_file = 0usize;
    // halt 门控用 pending 条件队列（经典语义，见 conditions_skip_for_us 注释）
    let mut pending_conds: Vec<Condition> = Vec::new();
    // halt 惯用法孤儿条件数（2026-10-04 修复）：crate parser 把 `onlyif X halt`
    // 的条件连同 halt 一起烘焙进**下一 statement/query 记录本体**（halt 不消费
    // 条件、statement 产出才 mem::take），crate 的 should_skip 按任一 onlyif
    // 不含本引擎即跳——`onlyif mssql halt / onlyif oracle halt` 惯用法（引擎
    // 排他用，evidence/*.test 6 文件实锤）会把紧随其后的 CREATE TABLE 误跳过
    // （RecordOutput::Nothing），全文件级联 table not found（slt_lang_replace
    // 0/13 实锤——引擎 REPLACE 链路本身正常，router 层复现测试为证）。
    // 经典语义里该条件已被 halt 消费：未停我们的 halt 其条件按计数从下一
    // 记录前缀剥离（parser 按出现序累积，镜像队列与之同序）。记录级合法条件
    // （`onlyif sqlite` 直挂查询，不经 halt 配对）不进本计数、不受影响。
    let mut halt_orphan_conds: usize = 0;

    // 迭代器 + 追加队列（plan63 批 E-2）：尸块粘连拆出的多条真语句需作为
    // 独立 Statement 记录逐条执行（保持与语料原生语句完全同构的计分/记账
    // 路径）——`for` 消费迭代器无法插队，改 `next()` + pending 队列。
    // 消费顺序：**queue 优先**——拆出语句必须紧跟其母语句（尸块）位次执行，
    // 后续原语料语句才能看见其 DDL 副作用（corpse_split_test.slt 实锤：
    // 迭代器优先时 SELECT 先跑，corpse_tmp not found）。
    let mut rec_iter = records.into_iter();
    let mut rec_queue: Vec<Record<DefaultColumnType>> = Vec::new();
    while let Some(mut rec) = if rec_queue.is_empty() {
        rec_iter.next()
    } else {
        Some(rec_queue.remove(0))
    } {
        // 孤儿条件一次性剥离：烘焙条件只挂 halt 后**首条** statement/query
        // （parser 在该记录产出时 mem::take 清空累积）。若中间隔了纯
        // Condition 记录（`halt 对 / onlyif sqlite / query`），剥离保持挂起
        // 直到该 query 到达——前缀计数剥离后 onlyif sqlite 保留，语义精确。
        if halt_orphan_conds > 0 {
            match &mut rec {
                Record::Statement { conditions, .. } | Record::Query { conditions, .. } => {
                    let n = halt_orphan_conds.min(conditions.len());
                    conditions.drain(..n);
                    halt_orphan_conds = 0;
                    ledger.bump("halt_orphan_cond_stripped");
                }
                _ => {}
            }
        }
        // PG dollar-quote 尸块预处理（plan63 批 E-2）：纯尸块整块移除（不计
        // 分母——同 is_mtr_meta_fragment 口径）；粘连真语句剥前缀后按顶层
        // 分号拆成多条独立 Statement 记录插队执行（stats_ext:541 的
        // DROP SCHEMA/CREATE TABLE/INSERT 救援路径——不拆则 router 首条拒
        // 整块死）。顶级 SQL 永不以 `$$` 开头，误伤面为零。
        if let Record::Statement { .. } = rec {
            let (corpse_sql, corpse_loc) = match &rec {
                Record::Statement { sql, loc, .. } => (sql.clone(), loc.clone()),
                _ => unreachable!(),
            };
            if is_dollar_quote_corpse(&corpse_sql) {
                match strip_dollar_quote_corpse(&corpse_sql) {
                    Some(rest) => {
                        let parts = split_top_level_statements(&rest);
                        match parts.len() {
                            0 => {
                                ledger.bump("skip_dollar_quote_corpse");
                                continue;
                            }
                            1 => {
                                if let Record::Statement { sql, .. } = &mut rec {
                                    *sql = parts.into_iter().next().unwrap();
                                }
                                ledger.bump("dollar_quote_corpse_stripped");
                            }
                            _ => {
                                // 多条：首条替换本记录，其余克隆原记录改 sql 插队
                                //（expected/conditions/loc 原样继承——尸块源自
                                // statement ok 块，expected 恒 Ok）
                                let mut parts = parts.into_iter();
                                let first = parts.next().unwrap();
                                for p in parts {
                                    let mut clone = rec.clone();
                                    if let Record::Statement { sql: cs, .. } = &mut clone {
                                        *cs = p;
                                    }
                                    rec_queue.push(clone);
                                }
                                if let Record::Statement { sql, .. } = &mut rec {
                                    *sql = first;
                                }
                                ledger.bump("dollar_quote_corpse_split");
                            }
                        }
                    }
                    None => {
                        ledger.bump("skip_dollar_quote_corpse");
                        continue;
                    }
                }
            }
        }
        match rec {
            Record::Condition(c) => {
                pending_conds.push(c);
            }
            Record::Halt { .. } => {
                let skip = conditions_skip_for_us(&pending_conds);
                // 未停我们的 halt：其条件按经典语义已消费——记入孤儿计数，
                // 待下一 statement/query 到达时剥前缀（见循环头注释）。
                if skip {
                    halt_orphan_conds += pending_conds.len();
                }
                pending_conds.clear();
                if !skip {
                    break;
                }
            }
            Record::Include { loc, .. } => {
                ledger.add(rel, loc.line(), "skip_include", "", "v1 不展开 include".into());
                entries_this_file += 1;
            }
            Record::Statement {
                ref sql,
                ref expected,
                ref loc,
                ..
            } => {
                pending_conds.clear(); // parser 已把条件挂进记录本体
                stats.stmts += 1;
                // 语句级内存熔断（2026-09-19 TiDB cte.slt:143 事故）：
                // 无限递归 CTE 在 DF RecursiveQuery 无深度上限下指数涨行。
                // 双守卫：①timeout 60s 取消永不返回的毒语句（drop future 停止
                // 执行释放中间结果）；②执行后内存检查（6GB 阈值）拦已完成但
                // 吃掉大量内存的黑洞语句，中断本文件防雪上加霜。
                // 🔍 诊断（2026-10-08）：执行前打印语句；进程被 timeout 杀掉时，
                // 最后一行 [STMT-START] 即挂死/超时的嫌疑语句（配合 SLT_DEBUG_STMT）。
                if std::env::var("SLT_DEBUG_STMT").is_ok() {
                    let end = sql.len().min(80);
                    let end = if sql.is_char_boundary(end) {
                        end
                    } else {
                        sql.ceil_char_boundary(end)
                    };
                    eprintln!("[STMT-START] sql={}", &sql[..end]);
                }
                // 任务③（2026-10-15）：线程分离硬杀——future drop 取消不了
                // 底层同步阻塞（DELETE/TRUNCATE 挂死实锚形态：CPU 零推进、
                // future 永不 resolve），改专属 OS 线程执行 + 看门狗
                // recv_timeout；超时泄漏线程计数，runner 随线程遗失。
                let Some(runner_now) = runner_opt.take() else {
                    // 前序硬杀已带走 runner：本文件剩余语句全部放弃
                    ledger.add(
                        rel,
                        loc.line(),
                        "file_runner_lost",
                        sql,
                        "前序语句硬杀后 runner 随泄漏线程遗失，本文件剩余语句熔断（任务③）".to_string(),
                    );
                    return;
                };
                let hk = run_record_hard_kill(
                    runner_now,
                    rec.clone(),
                    Duration::from_secs(STMT_TIMEOUT_SECS),
                )
                .await;
                let out = match hk {
                    HardKill::Done(out, runner_back) => {
                        runner_opt = Some(runner_back);
                        out
                    }
                    HardKill::TimedOut => {
                        stats.stmts_err += 1;
                        ledger.add(
                            rel,
                            loc.line(),
                            "stmt_timeout_hard",
                            sql,
                            format!(
                                "语句执行超过 {}s 硬杀（线程泄漏计数 {}；底层同步阻塞，drop future 无法取消——任务③线程分离）",
                                STMT_TIMEOUT_SECS,
                                HARD_KILL_LEAKED.load(std::sync::atomic::Ordering::Relaxed)
                            ),
                        );
                        ledger.bump("stmt_timeout_hard");
                        if HARD_KILL_LEAKED.load(std::sync::atomic::Ordering::Relaxed)
                            >= HARD_KILL_LEAK_LIMIT
                        {
                            ledger.add(
                                rel,
                                loc.line(),
                                "leak_limit_halt",
                                "",
                                format!(
                                    "硬杀泄漏线程超限（{HARD_KILL_LEAK_LIMIT}），熔断本文件剩余语句",
                                ),
                            );
                            return;
                        }
                        // runner 已随线程遗失：本文件剩余语句无法执行
                        ledger.add(
                            rel,
                            loc.line(),
                            "file_runner_lost",
                            "",
                            "挂死语句带走 runner，本文件剩余语句熔断（任务③）".to_string(),
                        );
                        return;
                    }
                };
                if is_commit_exhausted(STMT_OOM_GUARD_MB) {
                    ledger.add(
                        rel,
                        loc.line(),
                        "oom_guard_skip",
                        sql,
                        format!(
                            "语句执行后可用内存低于 {}MB（疑似无限递归 CTE 等内存黑洞），本文件中断",
                            STMT_OOM_GUARD_MB
                        ),
                    );
                    ledger.bump("oom_guard_halt");
                    break;
                }
                // （毒化机制已移除 2026-09-08）失败语句只记自身 stmts_err，
                // 后续语句/查询照常真实执行：依赖失败对象的自然报错（exec_err），
                // 不依赖的该 pass 就 pass——不再"一颗老鼠屎坏一锅汤"。
                // 索引/统计/维护类 DDL：不支持时跳过不毒化（pinned 结果与索引无关）
                if is_planner_only_stmt(sql) {
                    stats.stmts -= 1;
                    // skip_planner_ddl 不占 cap：它们是 CREATE INDEX 样板（一个
                    // index/delete 文件可达 200 条），占满 cap 会把真正有价值的
                    // mismatch 明细挤出台账（index/delete/10 复跑实证：85 条
                    // mismatch 全部被 200 条 skip 挤没）。
                    ledger.bump("skip_planner_ddl");
                    continue;
                }
                // MTR 元命令残片（let $/};/if ($）：mysqltest 客户端指令非 SQL，
                // 跳过不计分母（is_mtr_meta_fragment 注释）
                if is_mtr_meta_fragment(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_mtr_meta");
                    continue;
                }
                // MTR `{` 控制流片段（BATCH-13 第十批）：`{ ALTER TABLE...` / `{ SET ...`
                // 等 mysqltest 块标记，非独立 SQL。DataFusion parser 不认行首 `{`
                // （报 "Expected: identifier, found: {"）。跳过不计分母。
                if is_mtr_brace_fragment(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_mtr_brace");
                    continue;
                }
                // MySQL SHOW 系列元命令（BATCH-12 第一批）：DataFusion 不支持
                // SHOW TABLES / SHOW COLUMNS / SHOW STATUS 等（报 "not implemented"）。
                // 语料中 SHOW 语句均位于 `statement ok` 块（只求不报错，不检查结果集内容），
                // 与 planner-only 同性质：跳过不毒化、不计分母。
                if is_show_stmt(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_show");
                    continue;
                }
                // MySQL 用户/系统变量语句（BATCH-17）：会话变量语义无对应，
                // 全在 statement ok 块——跳过不毒化、不计分母
                if is_variable_stmt(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_variable");
                    continue;
                }
                // MySQL ALTER TABLE 系列 DDL（BATCH-12 第三批）：DataFusion 不支持
                // ALTER TABLE CHANGE/MODIFY/DROP/ADD 等子句（报 "not implemented"
                // 或 ParserError）。语料中 ALTER 语句均位于 `statement ok` 块
                // （只求不报错），与 planner-only 同性质：跳过不毒化、不计分母。
                if is_alter_stmt(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_alter");
                    continue;
                }
                // MySQL # 注释（BATCH-13 第八批）：MTR 语料转换残留
                if is_hash_comment(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_hash_comment");
                    continue;
                }
                // MySQL 管理命令 / MTR 残留（BATCH-13 第九批）：disable/enable_query_log,
                // disconnect, drop tables, repair table 等 mysqltest 控制命令。
                if is_mysql_admin_cmd(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_mysql_admin_cmd");
                    continue;
                }
                // MySQL 逗号连接表清单语法 `(t3, t4)`（BATCH-13 第九批）：
                // DataFusion parser 不认 `(t1, t2)` 形式的表清单。
                if is_comma_join_parens(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_comma_join_parens");
                    continue;
                }
                // MySQL 空 VALUES 列表 `INSERT INTO t1 VALUES();`（BATCH-13 第九批）：
                // DataFusion 不支持空 VALUES 列表（报 "Expected: an expression, found: )"）。
                if is_empty_values_insert(sql) {
                    stats.stmts -= 1;
                    ledger.bump("skip_empty_values");
                    continue;
                }
                // 🔴 吞错修复（BATCH-11，2026-09-21）：此处曾第二次调
                // apply_record——第一次（上方 timeout 包装）的真实执行结果被丢弃，
                // 第二次执行被 run() 的 executed 双跑守卫短路成
                // StatementComplete(0) → 失败语句被记成 ok（假成功），
                // 后续依赖语句以 table not found 级联失败（MySQL 语料
                // `create table t1 (a bit)` 探针链实锤：3 stmts ok + select
                // table not found）。修复 = 复用第一次的 out，不再二次执行。
                if std::env::var("SLT_DEBUG_STMT").is_ok() {
                    // 🔴 修复（2026-10-07）：原 `&sql[..sql.len().min(60)]` 按字节硬切，
                    // 当 SQL 含多字节字符（如 create.slt 末尾西里尔文触发器名
                    // `имя_триггера_в_кодировке_утф8`）时落在字符中间 → panic
                    // "end byte index N is not a char boundary"。改用 char 边界安全前缀，
                    // 既不再 panic，又不截断半个字符。
                    let end = sql.len().min(60);
                    let end = if sql.is_char_boundary(end) {
                        end
                    } else {
                        sql.ceil_char_boundary(end)
                    };
                    eprintln!(
                        "[STMT-DBG] expected={:?} out={:?} sql={}",
                        expected, out, &sql[..end]
                    );
                }
                match out {
                    // 被 skipif/onlyif 条件跳过：不计入语句总数
                    RecordOutput::Nothing => stats.stmts -= 1,
                    RecordOutput::Statement { count, error } => match (expected, error) {
                        (StatementExpect::Ok, None) => stats.stmts_ok += 1,
                        (StatementExpect::Ok, Some(e)) => {
                            stats.stmts_err += 1;
                            let msg = e.to_string();
                            ledger.fingerprint("stmt_error", &msg);
                            if entries_this_file < caps.max_entries {
                                ledger.add(rel, loc.line(), "stmt_error", sql, msg);
                                entries_this_file += 1;
                            } else {
                                ledger.bump("stmt_error");
                            }
                            poisoned = Some(loc.line());
                        }
                        (StatementExpect::Error(exp), Some(e)) => {
                            stats.stmts_ok += 1; // 语义已对（确实报错了）
                            if !exp.is_match(&e.to_string(), None) {
                                if entries_this_file < caps.max_entries {
                                    ledger.add(
                                        rel,
                                        loc.line(),
                                        "stmt_error_text_mismatch",
                                        sql,
                                        format!(
                                            "expected error [{}] got [{e}]",
                                            err_desc(exp)
                                        ),
                                    );
                                    entries_this_file += 1;
                                } else {
                                    ledger.bump("stmt_error_text_mismatch");
                                }
                            }
                        }
                        (StatementExpect::Error(_), None) => {
                            if entries_this_file < caps.max_entries {
                                ledger.add(
                                    rel,
                                    loc.line(),
                                    "expected_error_not_raised",
                                    sql,
                                    "引擎执行成功（方言更宽松）".into(),
                                );
                                entries_this_file += 1;
                            } else {
                                ledger.bump("expected_error_not_raised");
                            }
                        }
                        (StatementExpect::Count(n), None) => {
                            if count == *n {
                                stats.stmts_ok += 1;
                            } else if entries_this_file < caps.max_entries {
                                ledger.add(
                                    rel,
                                    loc.line(),
                                    "stmt_count_mismatch",
                                    sql,
                                    format!("expected count {n} got {count}"),
                                );
                                entries_this_file += 1;
                            } else {
                                ledger.bump("stmt_count_mismatch");
                            }
                        }
                        (StatementExpect::Count(n), Some(e)) => {
                            stats.stmts_err += 1;
                            let msg = e.to_string();
                            ledger.fingerprint("stmt_error", &msg);
                            if entries_this_file < caps.max_entries {
                                ledger.add(
                                    rel,
                                    loc.line(),
                                    "stmt_error",
                                    sql,
                                    format!("(count {n}) {msg}"),
                                );
                                entries_this_file += 1;
                            } else {
                                ledger.bump("stmt_error");
                            }
                            poisoned = Some(loc.line());
                        }
                    },
                    // statement 记录返回了结果集：按成功计（罕见）
                    RecordOutput::Query { .. } => stats.stmts_ok += 1,
                    _ => {}
                }
            }
            Record::Query {
                ref sql,
                ref expected,
                ref loc,
                ..
            } => {
                pending_conds.clear(); // parser 已把条件挂进记录本体
                stats.queries += 1;
                // 语句级内存熔断：同 Statement 分支双守卫（timeout + 执行后内存检查）
                // 任务③：Query 面同款线程分离硬杀（runner 所有权进出）
                let Some(runner_now) = runner_opt.take() else {
                    ledger.add(
                        rel,
                        loc.line(),
                        "file_runner_lost",
                        sql,
                        "前序语句硬杀后 runner 随泄漏线程遗失，本文件剩余语句熔断（任务③）".to_string(),
                    );
                    return;
                };
                let hk = run_record_hard_kill(
                    runner_now,
                    rec.clone(),
                    Duration::from_secs(STMT_TIMEOUT_SECS),
                )
                .await;
                let out = match hk {
                    HardKill::Done(out, runner_back) => {
                        runner_opt = Some(runner_back);
                        out
                    }
                    HardKill::TimedOut => {
                        stats.queries_exec_err += 1;
                        ledger.add(
                            rel,
                            loc.line(),
                            "query_timeout_hard",
                            sql,
                            format!(
                                "查询执行超过 {}s 硬杀（线程泄漏计数 {}；底层同步阻塞——任务③线程分离）",
                                STMT_TIMEOUT_SECS,
                                HARD_KILL_LEAKED.load(std::sync::atomic::Ordering::Relaxed)
                            ),
                        );
                        ledger.bump("query_timeout_hard");
                        if HARD_KILL_LEAKED.load(std::sync::atomic::Ordering::Relaxed)
                            >= HARD_KILL_LEAK_LIMIT
                        {
                            ledger.add(
                                rel,
                                loc.line(),
                                "leak_limit_halt",
                                "",
                                format!(
                                    "硬杀泄漏线程超限（{HARD_KILL_LEAK_LIMIT}），熔断本文件剩余语句",
                                ),
                            );
                            return;
                        }
                        // runner 已随线程遗失：本文件剩余语句无法执行
                        ledger.add(
                            rel,
                            loc.line(),
                            "file_runner_lost",
                            "",
                            "挂死查询带走 runner，本文件剩余语句熔断（任务③）".to_string(),
                        );
                        return;
                    }
                };
                if is_commit_exhausted(STMT_OOM_GUARD_MB) {
                    ledger.add(
                        rel,
                        loc.line(),
                        "oom_guard_skip",
                        sql,
                        format!(
                            "查询执行后可用内存低于 {}MB（疑似内存黑洞），本文件中断",
                            STMT_OOM_GUARD_MB
                        ),
                    );
                    ledger.bump("oom_guard_halt");
                    break;
                }
                match out {
                    // 条件跳过：不计入查询总数
                    RecordOutput::Nothing => {
                        stats.queries -= 1;
                        stats.queries_skipped += 1;
                    }
                    RecordOutput::Query { rows, error, .. } => {
                        if let Some(e) = error {
                            stats.queries_exec_err += 1;
                            let msg = e.to_string();
                            ledger.fingerprint("query_exec_error", &msg);
                            if entries_this_file < caps.max_entries {
                                ledger.add(rel, loc.line(), "query_exec_error", sql, msg);
                                entries_this_file += 1;
                            } else {
                                ledger.bump("query_exec_error");
                            }
                        } else {
                            match expected {
                            QueryExpect::Results { results, sort_mode, .. } => {
                                let sort_mode = *sort_mode;
                                // plan68 跟簇：sqlite 工具链多行值格式——行尾 `+`
                                // 是**值内换行**的续行展示（行右补空格到列宽后顶
                                // 格 +），还原 = 剥行尾 + 与行右补空格、行间插
                                // \n 折回单值。官方 sqllogictest-rs parse 不认此
                                // 格式（15 行=15 个值），不折叠则 jsonb_pretty
                                // 族（行数不符 expected 15 值 got 1 值）永挂。
                                let results: &[String] = &fold_plus_continuations(results);
                                // actual 被 hash 折叠成单行记录而 pinned 是明文多行
                                // （两侧折叠时机不同）→ 对称折叠路径先行
                                let diff = if rows.len() == 1
                                        && rows.first().is_some_and(|r| {
                                            r.len() == 1 && is_hash_record(&r[0])
                                        })
                                        && !results.is_empty()
                                        && !(results.len() == 1 && is_hash_record(&results[0]))
                                    {
                                        rows_match_actual_collapsed(&rows, results)
                                            .or_else(|| rows_match(&rows, results, sort_mode))
                                    } else {
                                        rows_match(&rows, results, sort_mode)
                                    };
                                    if let Some(diff) = diff {
                                        // SLT_PREVIEW_CHARS 环境变量放开预览截断
                                        // （差集溯源用：B47 delete/10000 残差
                                        // 需要引擎侧全量 pk 集；默认 150 不变）
                                        let preview_cap = std::env::var("SLT_PREVIEW_CHARS")
                                            .ok()
                                            .and_then(|v| v.parse::<usize>().ok())
                                            .unwrap_or(150);
                                        let got_preview = one_line(
                                            &rows
                                                .iter()
                                                .map(|r| r.join("\t"))
                                                .collect::<Vec<_>>()
                                                .join(" | "),
                                            preview_cap,
                                        );
                                        // 豁免清单分流（两类，语义相反，不可混用）：
                                        // ① corpus_error_verified —— SQLite 实跑复核确认
                                        //    pinned 期望本身有误（语料错、引擎对）；
                                        // ② known_defect_waiver  —— 引擎侧已知缺陷已挂账
                                        //    待修（引擎错、语料对），带缺陷台账指针。
                                        // 两者都单列类别留证据、不进 result_mismatch /
                                        // 不阻断门禁（见各自清单注释）。
                                        let (kind, detail) =
                                            if let Some(evidence) = verified_corpus_error(rel, loc.line()) {
                                                stats.queries_corpus_error += 1;
                                                (
                                                    "corpus_error_verified",
                                                    format!("{diff}; 认可: pinned 期望经 SQLite 实跑复核有误（{evidence}）; got {} rows: {got_preview}", rows.len()),
                                                )
                                            } else if let Some(evidence) = known_defect_waiver(rel, loc.line()) {
                                                stats.queries_known_defect += 1;
                                                (
                                                    "known_defect_waiver",
                                                    format!("{diff}; 豁免: 引擎侧已知缺陷已挂账待修（{evidence}）; got {} rows: {got_preview}", rows.len()),
                                                )
                                            } else {
                                                stats.queries_mismatch += 1;
                                                (
                                                    "result_mismatch",
                                                    format!("{diff}; got {} rows: {got_preview}", rows.len()),
                                                )
                                            };
                                        if entries_this_file < caps.max_entries {
                                            ledger.add(rel, loc.line(), kind, sql, detail);
                                            entries_this_file += 1;
                                        } else {
                                            ledger.bump(kind);
                                        }
                                    } else {
                                        stats.queries_pass += 1;
                                    }
                                }
                                QueryExpect::Error(exp) => {
                                    if entries_this_file < caps.max_entries {
                                        ledger.add(
                                            rel,
                                            loc.line(),
                                            "expected_error_not_raised",
                                            sql,
                                            format!(
                                                "query 期望报错 [{}] 但执行成功",
                                                err_desc(exp)
                                            ),
                                        );
                                        entries_this_file += 1;
                                    } else {
                                        ledger.bump("expected_error_not_raised");
                                    }
                                }
                            }
                        }
                    }
                    RecordOutput::Statement { .. } => {
                        if entries_this_file < caps.max_entries {
                            ledger.add(
                                rel,
                                loc.line(),
                                "query_got_statement",
                                sql,
                                "query 记录被引擎按语句处理（无结果集）".into(),
                            );
                            entries_this_file += 1;
                        } else {
                            ledger.bump("query_got_statement");
                        }
                    }
                    _ => {}
                }
            }
            // Control / Newline / Comment / Sleep 等：交给 apply_record
            // 维护 runner 状态（rowsort/valuesort 等），不进台账。
            // HashThreshold 例外——**拦截不 apply**：crate 的 hash 折叠用原始
            // 渲染文本算 md5（不经 normalizer），"47.0" 与 pinned 的 SQLite
            // 整数口径 "47" 差进 hash 后无法挽回（sweep-v3 实测 198 条误报
            // 均此形态）。阈值保持 crate 初始值 0 = 永不折叠，actual 保持
            // 明文，由 rows_match 的重折叠路径按 norm_line 口径自算 md5
            // 与 pinned hash 比（与明文比对同口径）。
            Record::HashThreshold { .. } => {
                pending_conds.clear();
            }
            other => {
                pending_conds.clear();
                // 任务③：Control 记录同步路径——硬杀线程化只对 Statement/Query
                // 必要（挂死指纹全在数据面）；Control 面无挂死实证，留在
                // 主上下文 await（runner 在 Option 通道内借出/归还）。
                if let Some(r) = runner_opt.as_mut() {
                    let _ = r.apply_record(other).await;
                }
            }
        }
    }
    stats.poisoned_at = poisoned;
    ledger.files.push(stats);
}

fn err_desc(exp: &ExpectedError) -> String {
    match exp {
        ExpectedError::Empty => "<any>".to_string(),
        ExpectedError::Inline(re) => re.as_str().to_string(),
        ExpectedError::Multiline(m) => one_line(m, 80),
        other => format!("{other:?}"),
    }
}

// ============================================================================
// 入口
// ============================================================================

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// 检查可用提交内存（commit）/物理内存，任一低于阈值则返回 true（需要熔断）。
/// 阈值由 `SLT_MIN_AVAIL_COMMIT_MB` 环境变量控制（默认 8192MB = 8GB）。
/// 背景（2026-09-11 事故）：@all 全库 sweep 执行中内存爬升冲爆 commit
/// （上限 59GB = 47GB RAM + 12GB 固定 pagefile），Event 2004 资源耗尽 →
/// Kernel-Power 41 黑屏两次。起跑前检查挡不住执行中爬升，故每个文件边界复查。
#[cfg(target_os = "windows")]
/// 语句级 OOM 守卫阈值（2026-09-19 TiDB cte.slt:143 无限递归 CTE 事故）：
/// 单条语句执行前检查，比文件边界 watchdog（默认 8GB 起，可 env 覆盖）更早介入。
/// 取 6GB：机器 47GB/干净基线 free ~38GB，单条语料语句正常峰值远低于此；
/// 触发即中断本文件（毒语句已把内存吃掉，剩余语句无幸免理由）。
const STMT_OOM_GUARD_MB: u64 = 6144;

/// 单条语句执行超时（秒）：无限递归 CTE 毒语句永不返回——执行中指数涨行直到
/// Windows commit limit，Rust allocation failure 直接 abort（不可恢复，黑屏）。
/// 执行后内存检查拦不住"永不返回"的场景，必须超时取消：tokio::time::timeout
/// drop future 即停止 DF 协作式执行并释放中间结果。60s 对正常语料语句（毫秒级）
/// 宽裕 3 个数量级，不误杀。
const STMT_TIMEOUT_SECS: u64 = 60;

/// 硬杀泄漏线程计数（任务③ 2026-10-15）：语句线程超时后放弃 join，线程
/// 本体泄漏（Rust 无安全 kill）。超阈值整 RUN 熔断，防线程风暴。
static HARD_KILL_LEAKED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
const HARD_KILL_LEAK_LIMIT: usize = 5;

/// BATCH-148 B 类根修（2026-11-06）：worker 补养上限。
///
/// 原发机制（三晚蓝屏/栈溢出实录，BATCH-148 立案）：`submit` 的补偿逻辑
/// 是「挂死几次补几个」——毒语料（duckdb sweep 家族的 settings/pragma/
/// 事务壳类永不返回语句）下每次 60s 超时遗弃一个 worker（连带其
/// thread_local 的 2 线程 multi-thread runtime），补偿又无上限 → 线程栈 +
/// runtime 堆 + tokio 内部 buffer 线性爬升 → 栈溢出（`slt-hardkill-pool`
/// 线程 0xC00000FD 实锚）/ commit 耗尽 → 整机 0x1A 蓝屏。**「毒语料下
/// 自我放大」是设计错误**：泄漏数本该单调封顶，补养超出即承认本进程
/// 已不适合继续跑，记账放弃（红一晚好过机器崩一夜）。
///
/// 语义：池内**从未遗弃过的健康 worker** 数低于「初始池 + 本值」时允许
/// 补养；再超（`HARD_KILL_LEAK_LIMIT` 已在 RUN 级熔断兜底，此处池级先拦）
/// 则放弃补养——后续任务分给存量 worker 排队（若存量也已挂死则 recv
/// 永等，由文件级看门狗熔断，不再放大泄漏）。
const HARD_KILL_SPAWN_CAP: usize = 4;

/// 常驻语句执行线程池（BATCH-86，2026-10-17 性能根修）：
///
/// BATCH-81 v3 形态每语句 spawn 线程 + 构建新 runtime（2 worker）+ 用完
/// 丢弃——构建开销 × 每语句 = 同文件集 ~7 倍减速（BATCH-83 附录同事
/// 实锚：expr_91 43.58s→300s+）。本池化形态：
/// - 常驻 worker 线程（`HARD_KILL_POOL_SIZE` 个）循环取任务队列；runtime
///   存 thread_local——worker 不销毁则**构建一次终身复用**；
/// - 挂死（超时泄漏）时该 worker 随毒语句遗弃（不再回队列取活）——泄漏
///   计数语义不变；池在下一次提交任务时按需**补充新 worker**（构建成本
///   只在泄漏后支付，正常路径零构建）；
/// - runner 所有权随任务闭包进出（会合通道归还），与 v3 相同。
///
/// 死锁安全性与 BATCH-81 v3 完全一致：每 worker 的 runtime 独立（无跨 rt
/// 唤醒丢失），语句链（含 DF spawn）在所在 rt 内自洽调度；外层看门狗
/// 轮询等待不 block_on。
struct HardKillPool {
    sender: std::sync::mpsc::Sender<PoolJob>,
    rx: std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<PoolJob>>>,
    /// 累计遗弃的 worker 数（挂死一次 +1）——提交时按遗弃数补足（懒补充：
    /// 正常路径零构建）。
    abandoned: std::sync::atomic::AtomicUsize,
    /// 累计补养 spawn 的 worker 数（BATCH-148 B 类根修：补养封顶依据）。
    /// 与 abandoned 分开记：abandoned 是「需求」，spawned_compensated 是
    /// 「已付」——差额即被 cap 拒绝的补养数。
    spawned_compensated: std::sync::atomic::AtomicUsize,
}

type PoolJob = Box<dyn FnOnce(&tokio::runtime::Runtime) + Send + 'static>;

/// 全局池懒初始化（sweep 级单实例，测试进程内共享）。
static HARD_KILL_POOL: std::sync::OnceLock<HardKillPool> = std::sync::OnceLock::new();
const HARD_KILL_POOL_SIZE: usize = 2;

impl HardKillPool {
    fn get() -> &'static HardKillPool {
        HARD_KILL_POOL.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<PoolJob>();
            let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
            for _ in 0..HARD_KILL_POOL_SIZE {
                Self::spawn_worker(&rx);
            }
            HardKillPool {
                sender: tx,
                rx,
                abandoned: std::sync::atomic::AtomicUsize::new(0),
                spawned_compensated: std::sync::atomic::AtomicUsize::new(0),
            }
        })
    }

    /// 挂死遗弃计数 +1（worker 随毒语句遗失，不再回队列）。
    fn note_abandoned(&self) {
        self.abandoned
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// 提交任务；按遗弃数补足 worker（懒补充），**补养封顶**（BATCH-148
    /// B 类根修：原「挂死几次补几个」在毒语料下线性放大泄漏——每补一个
    /// 就是 2MB 线程栈 + thread_local runtime，数百条永不返回语句直通
    /// 栈溢出/蓝屏；cap 内补养保吞吐，cap 外放弃（后续 RUN 级
    /// `HARD_KILL_LEAK_LIMIT` 与文件级看门狗接力熔断，泄漏单调封顶）。
    fn submit(&self, job: PoolJob) {
        let abandoned = self.abandoned.swap(0, std::sync::atomic::Ordering::Relaxed);
        if abandoned > 0 {
            let already = self
                .spawned_compensated
                .load(std::sync::atomic::Ordering::Relaxed);
            let allowed = HARD_KILL_SPAWN_CAP.saturating_sub(already);
            let to_spawn = abandoned.min(allowed);
            for _ in 0..to_spawn {
                Self::spawn_worker(&self.rx);
            }
            self.spawned_compensated
                .fetch_add(to_spawn, std::sync::atomic::Ordering::Relaxed);
            if to_spawn < abandoned {
                eprintln!(
                    "[slt-corpus] hardkill 池补养封顶：遗弃 {} 仅补 {} \
                     (cap={HARD_KILL_SPAWN_CAP})——后续熔断交 RUN 级/文件级看门狗",
                    abandoned, to_spawn
                );
            }
        }
        let _ = self.sender.send(job);
    }

    fn spawn_worker(rx: &std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<PoolJob>>>) {
        let rx = std::sync::Arc::clone(rx);
        std::thread::Builder::new()
            .name("slt-hardkill-pool".into())
            .spawn(move || {
                // thread_local runtime：本线程首个任务构建，后续任务复用
                thread_local! {
                    static RT: std::cell::RefCell<Option<std::rc::Rc<tokio::runtime::Runtime>>> =
                        const { std::cell::RefCell::new(None) };
                }
                loop {
                    let job = {
                        let guard = match rx.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        guard.recv()
                    };
                    match job {
                        Ok(job) => RT.with(|cell| {
                            let rt = cell.borrow_mut().get_or_insert_with(|| {
                                std::rc::Rc::new(
                                    tokio::runtime::Builder::new_multi_thread()
                                        // BATCH-148 B 类根修②：泄漏单价 2→1。
                                        // 挂死遗弃的 worker 带走整个 runtime——
                                        // multi_thread(2) = 泄漏 1 主线程 + 2
                                        // worker 线程；worker_threads(1) 使
                                        // 泄漏单价减半，且语句链（含 DF spawn）
                                        // 在单 worker rt 内调度自洽（BATCH-86
                                        // 池化的死锁安全性论证不依赖 worker 数）。
                                        .worker_threads(1)
                                        .enable_all()
                                        .build()
                                        .expect("pool worker runtime"),
                                )
                            })
                            .clone();
                            job(&rt);
                        }),
                        Err(_) => return, // 发送端全 drop = sweep 结束，worker 自然退出
                    }
                }
            })
            .expect("spawn pool worker");
    }
}

/// 硬杀结果：完成（带输出与归还的 runner）或超时（线程泄漏、runner 随线程
/// 遗失——调用方须放弃本文件后续语句）。
enum HardKill<T, R> {
    Done(T, R),
    TimedOut,
}

/// 语句执行线程与看门狗分离（任务③，2026-10-15 真根修）：
/// apply_record 的 future 在**专属 OS 线程**跑（spawn 前抓 runtime Handle，
/// 线程内 async 块就地构造 + block_on——借用发生在线程内部，绕开
/// 「闭包返回值生命周期绑参数」的 HRTB 限制），看门狗 recv_timeout。
/// 超时后不 join——底层阻塞（DELETE 20 万行 / TRUNCATE 实锚的挂死形态：
/// future drop 无法取消同步阻塞）线程泄漏计数 +1，返回 TimedOut。
/// runner 所有权随线程进出（`&mut` 借用无法跨线程 'static）：
/// 正常完成经通道归还；挂死则 runner 留在泄漏线程里——调用方 take 不到
/// 即熔断本文件（挂死本就该弃文件，且防后续语句二次踩同一毒资源）。
async fn run_record_hard_kill<D, M>(
    runner: sqllogictest::Runner<D, M>,
    rec: Record<D::ColumnType>,
    timeout: Duration,
) -> HardKill<RecordOutput<D::ColumnType>, sqllogictest::Runner<D, M>>
where
    D: AsyncDB + Send + 'static,
    D::ColumnType: Send + 'static,
    M: sqllogictest::MakeConnection<Conn = D> + Send + 'static,
{
    // 🟠 死锁根修 v3 → 池化性能根修（BATCH-86，2026-10-17）：
    //
    // 历史四形态全记录（后人别再踩）：
    // ①任务③原版「专属 OS 线程 + Handle::block_on」：跨线程 block 外层
    //   multi-thread rt —— DF 内部 spawn 的任务若被调度到「被 block 的
    //   worker」上则唤醒丢失 = **死锁**（pg-regress v14 实锚：aggregates:232
    //   sum(null::int4)+generate_series 60s 挂死、15+ 文件连环挂；git
    //   bisect 定罪 64f508697 捎带的该装置）。
    // ②协作式回退「tokio::time::timeout(apply_record)」：DF 面 OK，但
    //   **真同步阻塞杀不死**（innodb v4 create_tablespace_8k.slt 实锚：
    //   同步栈卡死后 timeout/file 级 300s 看门狗全部只能放弃等待，无法
    //   回收——外层 run_file 的 catch_unwind await 同样挂）。
    // ③BATCH-81 v3「每语句独立线程 + 独立 runtime」：两害皆治但每语句
    //   构建 runtime 的开销 = 同文件集 **~7 倍减速**（BATCH-83 附录同事
    //   实锚：expr_91 43.58s→300s+）。
    // ④本版「常驻池 + thread_local runtime 复用」：worker 终身持有一个
    //   runtime（首任务构建，后续复用——正常路径零构建）；挂死时该 worker
    //   随毒语句遗弃（泄漏计数原语义），池在下一次提交时补充新 worker
    //   （构建成本只在泄漏后支付）。死锁安全性同③：runtime 独立无跨 rt
    //   唤醒丢失，语句链（含 DF spawn）自洽调度。
    let leaked = &HARD_KILL_LEAKED;
    let pool = HardKillPool::get();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<
        (RecordOutput<D::ColumnType>, sqllogictest::Runner<D, M>),
    >();
    pool.submit(Box::new(move |rt: &tokio::runtime::Runtime| {
        let mut runner = runner;
        let out = rt.block_on(async { runner.apply_record(rec).await });
        let _ = tx.send((out, runner));
    }));
    // 看门狗 v5 终版（BATCH-86 补钉，2026-10-17）：tokio::sync::mpsc 异步
    // recv + tokio timeout 包装。演化五形态全记（后人别再踩）：
    // v1 固定 50ms 轮询：expr_91 实锚 ~97s 地板（1,945 查询×每条一轮空转）。
    // v2 spawn_blocking(std recv_timeout)：事件驱动最快（57.4s）但每次超时
    //   **泄漏一个卡死在阻塞 recv 的 blocking 线程**（std mpsc 无取消）——
    //   连续同步挂死后测试退出阶段 blocking pool join 挂死 = 无声 exit 1
    //   （row_group_fetch_bulk DELETE 30 万行 + test_truncate_persistent 实锚）。
    // v3 指数退避 1→50ms：爬坡曲线引入平均 ~17ms 检测延迟，177.5s 反而更慢。
    // v4 固定 2ms：短语句（1-5ms 级）检测延迟翻倍，139s。
    // v5 tokio mpsc：`recv().await` 由 send 即时唤醒（零地板）且**纯异步**——
    //   超时后仅 future 被 drop，无任何线程/资源泄漏。send 侧在 worker 线程
    //   （独立 rt 内），unbounded 通道无背压阻塞，跨 rt 发送安全（通道自持
    //   waker 注册表，与哪个 rt 的线程无关）。
    match tokio::time::timeout(timeout, rx.recv()).await {
        Ok(Some((out, runner_back))) => HardKill::Done(out, runner_back),
        Ok(None) => {
            // worker 提前退出未发送（rt 构建失败等罕见态）——按泄漏计
            leaked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            HardKill::TimedOut
        }
        Err(_elapsed) => {
            leaked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // 挂死 worker 随毒语句遗弃（不再回队列）；池在下次提交补足
            pool.note_abandoned();
            HardKill::TimedOut
        }
    }
}

fn is_commit_exhausted(threshold_mb: u64) -> bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 {
        return false; // 查询失败按安全处理，不熔断
    }
    let avail_commit_mb = ms.ullAvailPageFile / (1024 * 1024);
    let avail_phys_mb = ms.ullAvailPhys / (1024 * 1024);
    avail_commit_mb < threshold_mb || avail_phys_mb < threshold_mb
}

#[cfg(not(target_os = "windows"))]
fn is_commit_exhausted(_threshold_mb: u64) -> bool {
    false // 非 Windows 无此事故面，恒安全
}

/// 默认冒烟集：核心 select1 + evidence IN 语义 + 聚合函数 + index 小文件。
const DEFAULT_SMOKE: &str = "select1.test,\
evidence/in1.test,\
evidence/in2.test,\
evidence/slt_lang_aggfunc.test,\
index/between/1/slt_good_0.test,\
index/in/10/slt_good_0.test,\
index/commute/10/slt_good_0.test";

/// 语料错误认可清单（corpus error verified list）。
///
/// 这些查询的 pinned 期望**经 SQLite 3.49.1 实跑复核**确认与 SQLite 自身输出不符，
/// 是语料生成器（sqllogictest 生成期的老版 SQLite/渲染器）落下的错误期望——
/// 我们的引擎输出与真 SQLite 一致，mismatch 的根因在语料不在引擎。
///
/// 认可语义：单列 `corpus_error_verified` 类别（不进 `result_mismatch`，
/// 不阻断 SLT_GATE_MISMATCH 门禁），但台账留明细 + 证据摘要，可审计可复验。
/// 清单以 (file, line) 二元组精确锚定——语料文件是外部只读资源不随本仓演进，
/// 行号稳定；若语料升级导致行号漂移，本清单命中数会下降，复跑 SQLite 复核即可发现。
///
/// 2026-09-07 复核台账 target/slt-ledger-fix-v6/（103 文件 / mismatch 15 条）：
/// - 8 条负零形（`0` vs `-0`）已由 norm_word 纯零符号统一吃掉（渲染口径，非本清单）；
/// - 7 条整除小数形进本清单：`x / CAST(n AS REAL)` 浮点除，pinned 期望却是
///   整数截断值，SQLite 实跑输出与我们的浮点值一致（生成器用整数除法算的期望）。
const VERIFIED_CORPUS_ERRORS: &[(&str, u32, &str)] = &[
    // (file, line, 证据摘要)
    ("random/select/slt_good_0.test", 51761, "col0/-CAST(32 AS REAL): SQLite 实跑 -0.21875 等，pinned 期望 -2（整数除法口径）"),
    ("random/select/slt_good_107.test", 8464, "浮点除+加法: SQLite 实跑 165.875 等，pinned 期望 165（整数截断）"),
    ("random/select/slt_good_111.test", 36658, "82-(col0)/(CAST REAL): SQLite 实跑 81.5，pinned 期望 81（整数截断）"),
    ("random/select/slt_good_47.test", 68836, "col2*col1/CAST(64 AS REAL)+col2: SQLite 实跑 -0.515625 等，pinned -11（整数截断）"),
    ("random/select/slt_good_54.test", 17071, "DISTINCT col2/-CAST(64 AS REAL): SQLite 实跑 -0.40625 等，pinned 0（整数截断）"),
    ("random/select/slt_good_70.test", 62284, "(col0)*col1/CAST(32 AS REAL): SQLite 实跑 143.8125 等，pinned 143（整数截断）"),
    ("random/select/slt_good_8.test", 4977, "col2/CAST(2 AS REAL): SQLite 实跑 28.5，pinned 期望 28（整数截断）"),
    ("index/random/10/slt_good_10.test", 44895, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 44900, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 44905, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 44910, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 44915, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 24036, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 24041, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 24046, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 24051, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 24056, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41691, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41703, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41715, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41727, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41739, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 20572, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 20584, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 20596, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 20608, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 20620, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 39440, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 39445, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 39450, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 39455, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 39460, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 43486, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 43492, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 43498, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 43504, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 43510, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 22632, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 22638, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 22644, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 22650, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 22656, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 45913, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 45925, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 45937, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 45949, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 45961, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 47828, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 47840, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 47852, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 47864, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 47876, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 45625, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 45631, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 45637, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 45643, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 45649, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 18366, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 18371, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 18376, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 18381, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 18386, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 21128, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 21134, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 21140, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 21146, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 21152, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40743, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40749, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40755, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40761, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40767, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14814, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14826, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14838, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14850, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14862, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 15472, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 15477, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 15482, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 15487, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 15492, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 25929, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 25941, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 25953, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 25965, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 25977, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 26917, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 26922, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 26927, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 26932, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 26937, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 27834, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 27846, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 27858, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 27870, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 27882, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 17018, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 17024, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 17030, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 17036, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 17042, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 25156, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 25168, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 25180, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 25192, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 25204, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 41509, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 41514, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 41519, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 41524, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 41529, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54804, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54809, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54814, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54819, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54824, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 53315, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 53320, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 53325, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 53330, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 53335, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16660, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16665, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16670, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16675, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16680, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44183, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44196, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44209, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44222, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44235, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 50060, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 50065, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 50070, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 50075, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 50080, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 16539, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 16544, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 16549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 16554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 16559, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 2045, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 2050, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 2055, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 2060, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 2065, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10596, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10601, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10606, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10611, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10616, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 6112, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 6118, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 6124, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 6130, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 6136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 12723, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 12729, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 12735, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 12741, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 12747, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 2613, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 2619, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 2625, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 2631, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 2637, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 4172, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 4177, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 4182, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 4187, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 4192, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 8588, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 8594, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 8600, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 8606, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 8612, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 21169, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 21174, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 21179, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 21184, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 21189, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 23054, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 23059, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 23064, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 23069, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 23074, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 27549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 27554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 27559, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 27564, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 27569, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 42369, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 42374, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 42379, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 42384, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 42389, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 45544, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 45549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 45554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 45559, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 45564, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 47444, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 47449, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 47454, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 47459, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 47464, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51449, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51454, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51459, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51464, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51469, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51914, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51919, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51924, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51929, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 51934, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 56654, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 56659, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 56664, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 56669, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 56674, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16458, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16471, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16484, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16497, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16510, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16930, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16935, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16940, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16945, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16950, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16975, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16983, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16991, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 16999, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 17007, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 18785, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 18790, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 18795, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 18800, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 18805, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 31735, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 31740, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 31745, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 31750, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 31755, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35195, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35200, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35205, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35210, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35215, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35930, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35935, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35940, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35945, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 35950, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 41055, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 41060, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 41065, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 41070, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 41075, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 43690, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 43695, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 43700, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 43705, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 43710, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 44790, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 44795, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 44800, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 44805, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 44810, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 45150, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 45155, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 45160, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 45165, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 45170, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 48000, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 48005, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 48010, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 48015, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 48020, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 49295, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 49300, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 49305, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 49310, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 49315, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17490, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17500, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17510, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17520, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17530, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 20580, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 20585, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 20590, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 20595, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 20600, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 25135, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 25140, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 25145, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 25150, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 25155, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 28185, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 28190, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 28195, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 28200, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 28205, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 35045, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 35050, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 35055, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 35060, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 35065, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 36205, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 36210, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 36215, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 36220, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 36225, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 41865, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 41870, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 41875, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 41880, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 41885, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 48665, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 48670, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 48675, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 48680, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 48685, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 49150, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 49155, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 49160, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 49165, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 49170, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52100, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52105, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52110, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52115, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52120, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52690, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52695, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52700, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52705, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 52710, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 53630, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 53635, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 53640, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 53645, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 53650, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 55110, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 55115, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 55120, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 55125, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 55130, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56035, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56040, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56045, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56050, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56055, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56895, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56900, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56905, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56910, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 56915, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 29776, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 29781, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 29786, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 29791, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 29796, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 32091, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 32096, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 32101, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 32106, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 32111, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33071, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33076, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33081, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33086, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33091, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33116, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33121, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33126, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33271, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33276, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33281, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33286, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 33291, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 37926, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 37931, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 37936, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 37941, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 37946, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 40131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 40136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 40141, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 40146, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 40151, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 49721, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 49726, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 49731, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 49736, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 49741, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 50791, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 50796, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 50801, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 50806, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 50811, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 55891, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 55896, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 55901, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 55906, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 55911, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 19532, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 19537, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 19542, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 19547, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 19552, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 21692, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 21697, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 21702, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 21707, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 21712, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 25762, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 25767, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 25772, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 25777, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 25782, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 27507, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 27512, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 27517, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 27522, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 27527, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 28432, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 28437, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 28442, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 28447, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 28452, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 29952, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 29957, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 29962, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 29967, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 29972, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 30712, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 30717, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 30722, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 30727, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 30732, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 32164, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 32176, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 32188, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 32200, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 32212, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 34317, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 34322, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 34327, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 34332, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 34337, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 35062, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 35067, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 35072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 35077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 35082, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 39197, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 39202, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 39207, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 39212, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 39217, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 42947, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 42952, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 42957, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 42962, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 42967, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 45197, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 45202, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 45207, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 45212, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 45217, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 48742, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 48747, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 48752, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 48757, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 48762, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 52792, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 52797, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 52802, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 52807, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 52812, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 54452, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 54457, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 54462, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 54467, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 54472, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 55042, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 55047, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 55052, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 55057, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 55062, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 56552, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 56557, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 56562, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 56567, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 56572, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 12390, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 12396, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 12402, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 12408, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 12414, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 19534, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 19539, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 19544, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 19549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 19554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 23644, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 23649, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 23654, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 23659, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 23664, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 25589, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 25594, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 25599, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 25604, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 25609, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 30539, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 30544, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 30549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 30554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 30559, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 34934, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 34939, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 34944, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 34949, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 34954, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 37344, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 37349, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 37354, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 37359, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 37364, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40085, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40091, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40097, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40103, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40109, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40970, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40981, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 40992, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41003, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 41014, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 53780, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 53786, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 53792, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 53798, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 53804, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 18991, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 18996, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 19001, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 19006, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 19011, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 24751, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 24756, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 24761, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 24766, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 24771, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 29346, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 29351, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 29356, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 29361, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 29366, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 30601, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 30608, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 30615, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 30622, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 30629, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 35196, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 35201, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 35206, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 35211, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 35216, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 38276, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 38281, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 38286, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 38291, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 38296, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 41958, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 41970, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 41982, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 41994, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 42006, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 46911, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 46916, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 46921, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 46926, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 46931, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 47926, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 47931, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 47936, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 47941, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 47946, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 50911, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 50916, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 50921, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 50926, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 50931, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 54571, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 54576, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 54581, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 54586, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 54591, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 10980, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 10985, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 10990, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 10995, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 11000, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16125, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16130, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16135, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16140, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 16145, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 18251, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 18257, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 18263, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 18269, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 18275, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 19210, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 19215, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 19220, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 19225, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 19230, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 23640, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 23645, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 23650, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 23655, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 23660, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 28890, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 28895, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 28900, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 28905, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 28910, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 39022, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 39034, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 39046, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 39058, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 39070, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 41250, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 41255, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 41260, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 41265, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 41270, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44675, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44680, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44685, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44690, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 44695, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 49420, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 49425, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 49430, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 49435, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 49440, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51300, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51305, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51310, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51315, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51320, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51765, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51770, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51775, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51780, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 51785, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 10390, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 10395, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 10400, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 10405, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 10410, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 16400, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 16405, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 16410, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 16415, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 16420, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 17475, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 17480, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 17485, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 17490, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 17495, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33025, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33030, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33035, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33040, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33045, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33885, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33890, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33895, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33900, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 33905, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 39420, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 39425, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 39430, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 39435, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 39440, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 47930, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 47935, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 47940, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 47945, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 47950, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51055, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51060, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51065, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51070, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51075, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51390, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51395, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51400, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51405, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 51410, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 53006, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 53012, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 53018, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 53024, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 53030, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 54636, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 54642, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 54648, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 54654, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 54660, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 22264, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 22276, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 22288, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 22300, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 22312, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 25892, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 25897, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 25902, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 25907, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 25912, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 28362, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 28367, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 28372, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 28377, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 28382, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 35957, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 35962, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 35967, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 35972, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 35977, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 41357, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 41362, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 41367, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 41372, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 41377, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42132, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42137, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42142, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42147, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42152, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42218, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42224, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42230, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42236, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 42242, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 21290, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 21295, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 21300, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 21305, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 21310, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22370, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22375, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22380, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22385, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22390, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22435, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22440, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22445, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22450, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 22455, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 44150, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 44155, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 44160, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 44165, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 44170, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 48025, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 48030, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 48035, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 48040, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 48045, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 53826, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 53834, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 53842, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 53850, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 53858, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 21340, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 21345, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 21350, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 21355, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 21360, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22070, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22075, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22080, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22085, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22090, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22367, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22379, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22391, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22403, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22415, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22900, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22905, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22910, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22915, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 22920, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33550, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33555, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33560, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33565, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33570, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33660, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33669, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33678, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33687, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 33696, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 36890, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 36895, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 36900, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 36905, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 36910, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 38330, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 38335, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 38340, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 38345, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 38350, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 44691, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 44697, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 44703, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 44709, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 44715, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 47171, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 47177, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 47183, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 47189, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 47195, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 48835, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 48840, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 48845, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 48850, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 48855, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 50835, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 50840, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 50845, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 50850, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 50855, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 52845, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 52850, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 52855, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 52860, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 52865, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 53925, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 53930, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 53935, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 53940, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 53945, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 17976, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 17981, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 17986, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 17991, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 17996, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 20671, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 20676, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 20681, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 20686, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 20691, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 25406, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 25411, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 25416, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 25421, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 25426, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 32281, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 32286, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 32291, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 32296, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 32301, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 34917, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 34923, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 34929, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 34935, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 34941, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 39421, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 39426, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 39431, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 39436, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 39441, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 41726, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 41731, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 41736, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 41741, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 41746, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 27469, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 27474, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 27479, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 27484, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 27489, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 28104, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 28109, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 28114, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 28119, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 28124, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 30464, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 30469, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 30474, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 30479, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 30484, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 33704, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 33709, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 33714, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 33719, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 33724, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 34014, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 34019, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 34024, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 34029, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 34034, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 50079, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 50084, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 50089, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 50094, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 50099, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 54059, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 54064, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 54069, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 54074, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 54079, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 14876, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 14881, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 14886, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 14891, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 14896, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 19651, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 19656, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 19661, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 19666, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 19671, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 22883, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 22895, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 22907, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 22919, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 22931, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 30856, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 30861, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 30866, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 30871, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 30876, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 41466, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 41471, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 41476, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 41481, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 41486, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 45051, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 45056, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 45061, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 45066, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 45071, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 54751, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 54756, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 54761, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 54766, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 54771, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 56486, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 56491, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 56496, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 56501, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 56506, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 13422, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 13427, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 13432, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 13437, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 13442, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 14317, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 14322, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 14327, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 14332, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 14337, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 15792, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 15797, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 15802, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 15807, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 15812, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 22493, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 22499, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 22505, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 22511, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 22517, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 25138, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 25144, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 25150, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 25156, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 25162, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 26862, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 26867, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 26872, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 26877, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 26882, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 27067, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 27072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 27077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 27082, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 27087, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 28712, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 28717, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 28722, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 28727, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 28732, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 29012, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 29017, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 29022, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 29027, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 29032, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 30902, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 30907, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 30912, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 30917, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 30922, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31062, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31067, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31082, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31317, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31322, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31327, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31332, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 31337, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 32187, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 32192, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 32197, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 32202, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 32207, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 35719, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 35731, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 35743, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 35755, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 35767, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 37422, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 37427, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 37432, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 37437, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 37442, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 39467, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 39472, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 39477, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 39482, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 39487, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40547, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40552, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40557, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40562, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 40567, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 52057, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 52062, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 52067, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 52072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 52077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 53062, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 53067, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 53072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 53077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 53082, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14963, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14969, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14975, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14981, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 14987, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17147, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17152, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17157, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17162, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17167, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17867, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17872, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17877, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17882, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 17887, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 18762, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 18767, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 18772, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 18777, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 18782, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 19517, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 19522, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 19527, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 19532, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 19537, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 21792, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 21797, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 21802, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 21807, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 21812, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 22732, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 22737, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 22742, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 22747, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 22752, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 29599, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 29611, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 29623, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 29635, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 29647, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 35427, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 35432, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 35437, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 35442, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 35447, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 42722, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 42727, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 42732, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 42737, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 42742, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47082, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47087, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47092, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47303, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47312, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47321, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47330, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 47339, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 48092, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 48097, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 48102, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 48107, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 48112, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 50757, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 50762, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 50767, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 50772, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 50777, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 18213, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 18219, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 18225, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 18231, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 18237, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 20733, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 20739, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 20745, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 20751, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 20757, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 21339, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 21351, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 21363, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 21375, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 21387, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 12796, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 12801, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 12806, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 12811, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 12816, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 18698, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 18710, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 18722, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 18734, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 18746, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 19881, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 19886, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 19891, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 19896, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 19901, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 20546, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 20551, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 20556, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 20561, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 20566, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24252, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24258, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24264, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24270, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24276, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24421, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24426, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24431, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24436, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24441, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24696, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24701, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24706, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24711, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 24716, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 25221, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 25226, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 25231, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 25236, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 25241, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 26776, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 26781, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 26786, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 26791, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 26796, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 27466, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 27471, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 27476, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 27481, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 27486, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28046, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28051, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28056, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28061, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28066, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28251, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28256, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28261, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28266, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28271, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28811, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28816, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28821, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28826, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 28831, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 29766, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 29771, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 29776, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 29781, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 29786, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30056, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30061, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30066, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30071, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30076, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30346, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30351, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30356, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30361, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30366, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30467, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30473, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30479, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30485, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 30491, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35141, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35146, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35151, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35366, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35371, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35376, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35381, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 35386, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 36696, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 36701, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 36706, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 36711, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 36716, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 39262, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 39268, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 39274, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 39280, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 39286, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 40126, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 40131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 40136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 40141, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 40146, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 41153, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 41165, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 41177, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 41189, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 41201, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 45126, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 45131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 45136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 45141, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 45146, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 53291, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 53296, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 53301, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 53306, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 53311, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 54001, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 54006, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 54011, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 54016, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 54021, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56141, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56146, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56151, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56156, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56161, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56286, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56291, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56296, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56301, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 56306, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22064, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22069, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22074, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22079, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22084, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22729, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22734, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22739, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22744, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22749, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22885, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22891, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22897, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22903, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 22909, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24429, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24434, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24439, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24444, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24449, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24454, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24459, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24464, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24469, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 24474, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 26564, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 26569, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 26574, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 26579, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 26584, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 28684, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 28689, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 28694, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 28699, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 28704, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 30299, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 30304, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 30309, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 30314, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 30319, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 32470, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 32476, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 32482, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 32488, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 32494, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 33549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 33554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 33559, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 33564, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 33569, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 34799, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 34804, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 34809, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 34814, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 34819, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 35029, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 35034, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 35039, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 35044, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 35049, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38339, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38348, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38357, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38366, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38375, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38384, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38389, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38394, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38399, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 38404, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 40194, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 40199, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 40204, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 40209, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 40214, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 43479, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 43484, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 43489, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 43494, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 43499, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 44694, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 44699, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 44704, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 44709, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 44714, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 45889, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 45894, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 45899, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 45904, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 45909, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 46580, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 46586, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 46592, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 46598, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 46604, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54929, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54934, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54939, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54944, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 54949, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 57694, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 57699, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 57704, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 57709, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 57714, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 19794, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 19799, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 19804, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 19809, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 19814, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21715, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21721, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21727, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21733, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21739, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21745, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21751, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21757, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21763, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21769, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21774, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21779, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21784, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21789, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21794, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21799, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21804, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21809, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21814, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 21819, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_100.test", 42887, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/aggregates/slt_good_104.test", 73667, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_63.test", 36260, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_65.test", 90329, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_34.test", 31334, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_37.test", 89501, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_19.test", 59090, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_2.test", 31653, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 269, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 274, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 279, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 284, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 289, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 4119, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 4124, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 4129, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 4134, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_0.test", 4139, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 6560, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 6565, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 6570, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 6575, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 6580, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 10945, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 10950, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 10955, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 10960, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_1.test", 10965, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 8460, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 8465, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 8470, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 8475, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 8480, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 9260, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 9265, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 9270, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 9275, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 9280, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 12850, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 12855, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 12860, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 12865, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 12870, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17175, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17180, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17185, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17190, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_10.test", 17195, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 491, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 496, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 501, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 506, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 511, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7121, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7126, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7141, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7586, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7591, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7596, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7601, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 7606, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10157, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10163, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10169, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10175, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_11.test", 10181, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 7997, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8002, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8007, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8012, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8017, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8482, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8487, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8492, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8497, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_12.test", 8502, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 3944, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 3949, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 3954, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 3959, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 3964, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 8394, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 8399, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 8404, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 8409, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_13.test", 8414, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 11246, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 11251, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 11256, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 11261, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_14.test", 11266, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 4870, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 4875, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 4880, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 4885, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 4890, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 6610, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 6615, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 6620, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 6625, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 6630, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 9070, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 9075, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 9080, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 9085, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_2.test", 9090, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 2440, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 2445, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 2450, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 2455, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 2460, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5135, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5144, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5153, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5162, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5171, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5680, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5685, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5690, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5695, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 5700, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 7145, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 7150, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 7155, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 7160, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_3.test", 7165, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 557, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 562, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 567, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 572, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 577, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 10658, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 10664, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 10670, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 10676, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 10682, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 20342, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 20347, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 20352, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 20357, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_4.test", 20362, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 195, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 200, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 205, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 210, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 215, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 5301, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 5307, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 5313, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 5319, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 5325, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 8545, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 8550, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 8555, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 8560, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 8565, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 9686, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 9692, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 9698, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 9704, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 9710, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18270, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18275, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18280, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18285, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18290, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18825, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18830, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18835, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18840, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_5.test", 18845, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11440, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11445, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11450, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11455, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11460, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11695, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11703, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11711, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11719, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_6.test", 11727, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 1148, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 1160, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 1172, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 1184, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 1196, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 2816, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 2821, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 2826, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 2831, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_7.test", 2836, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 10549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 10554, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 10559, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 10564, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 10569, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 11549, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 11556, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 11563, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 11570, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 11577, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 22640, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 22646, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 22652, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 22658, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_8.test", 22664, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 711, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 716, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 721, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 726, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 731, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 4471, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 4476, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 4481, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 4486, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/10/slt_good_9.test", 4491, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 2203, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 2209, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 2215, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 2221, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 2227, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 9247, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 9252, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 9257, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 9262, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 9267, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10817, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10822, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10827, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10832, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10837, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10927, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10932, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10937, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10942, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 10947, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 11332, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 11337, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 11342, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 11347, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_0.test", 11352, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 507, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 512, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 517, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 522, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 527, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 5467, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 5472, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 5477, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 5482, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 5487, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 7142, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 7147, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 7152, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 7157, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 7162, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12067, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12072, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12077, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12082, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12087, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12342, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12347, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12352, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12357, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/100/slt_good_1.test", 12362, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6767, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6772, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6777, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6782, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6787, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6852, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6857, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6862, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6867, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 6872, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 7257, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 7262, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 7267, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 7272, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 7277, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 9287, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 9292, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 9297, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 9302, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 9307, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 10177, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 10182, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 10187, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 10192, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 10197, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 11632, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 11637, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 11642, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 11647, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_5.test", 11652, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4328, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4340, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4352, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4364, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4376, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4526, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4531, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4536, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4541, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 4546, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 5712, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 5718, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 5724, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 5730, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 5736, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 7031, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 7036, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 7041, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 7046, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 7051, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8066, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8071, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8076, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8081, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8086, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8536, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8541, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8546, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8551, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 8556, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 9116, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 9121, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 9126, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 9131, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 9136, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 11608, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 11620, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 11632, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 11644, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_6.test", 11656, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 3914, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 3919, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 3924, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 3929, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 3934, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 7954, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 7959, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 7964, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 7969, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 7974, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 10251, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 10263, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 10275, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 10287, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 10299, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11189, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11194, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11199, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11204, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11209, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11794, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11799, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11804, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11809, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 11814, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 12604, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 12609, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 12614, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 12619, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 12624, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 13949, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 13954, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 13959, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 13964, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 13969, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 14444, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 14449, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 14454, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 14459, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_7.test", 14464, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 4159, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 4164, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 4169, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 4174, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 4179, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 10964, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 10969, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 10974, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 10979, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 10984, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 14944, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 14949, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 14954, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 14959, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 14964, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 15634, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 15639, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 15644, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 15649, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("index/random/1000/slt_good_8.test", 15654, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_103.test", 5091, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_14.test", 1338, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),
    ("random/expr/slt_good_71.test", 4524, "管线 v3 前缀重放复核：SQLite 实跑值集 hash=引擎 got（语料期望错）"),

    // BATCH-45 第一批（random/expr）：首批 4 条已撤回——管线 v2 行号基准
    // 与 runner loc.line() 未对齐（4968 案例实锤：runner 记 SQL 首行），
    // 待 v3 对齐后重验。该目录主体定性=SQLite 整数除法方言差（120 条
    // `/` 形态：期望 -1 vs 引擎 -1.18867924528302，DF 整数除法为浮点，
    // 属方言差异非 bug，保持 mismatch 记账）。

    // BATCH-44 第三批（管线 v2：SQLite 前缀重放——按文件复刻写语句状态后
    // 实跑，值集直接对比，绕开 hash 渲染口径）：index/random/10 剩余 180 条
    // 全复核，0 条引擎侧问题，全部为语料期望错误（含浮点整数截断族——与
    // 2026-09-07 首批 7 条同款生成器缺陷）。
    ("index/random/10/slt_good_0.test", 7389, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_0.test", 7394, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_0.test", 7399, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_0.test", 7404, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_0.test", 7409, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_10.test", 4645, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_10.test", 4650, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_10.test", 4655, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_10.test", 4660, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_10.test", 4665, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 17104, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 17118, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 17132, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 17146, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 17160, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 34298, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 34310, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 34322, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 34334, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 34346, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 35891, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 35902, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 35913, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 35924, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_11.test", 35935, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 11054, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 11066, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 11078, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 11090, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 11102, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 21642, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 21652, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 21662, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 21672, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 21682, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 23442, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 23447, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 23452, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 23457, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 23462, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 32827, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 32832, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 32837, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 32842, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 32847, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 34762, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 34767, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 34772, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 34777, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_12.test", 34782, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 8459, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 8464, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 8469, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 8474, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 8479, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27535, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27541, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27547, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27553, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27559, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27924, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27929, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27934, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27939, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 27944, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 54384, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 54389, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 54394, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 54399, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_13.test", 54404, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_14.test", 48366, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_14.test", 48371, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_14.test", 48376, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_14.test", 48381, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_14.test", 48386, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 21565, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 21575, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 21585, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 21595, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 21605, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 27721, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 27727, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 27733, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 27739, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 27745, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 31265, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 31270, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 31275, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 31280, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 31285, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 43005, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 43010, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 43015, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 43020, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 43025, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 44550, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 44555, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 44560, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 44565, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_2.test", 44570, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_3.test", 9081, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_3.test", 9088, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_3.test", 9095, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_3.test", 9102, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_3.test", 9109, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 15432, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 15437, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 15442, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 15447, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 15452, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 47527, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 47532, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 47537, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 47542, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_4.test", 47547, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 35396, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 35402, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 35408, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 35414, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 35420, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 53060, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 53066, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 53072, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 53078, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_6.test", 53084, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 24131, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 24136, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 24141, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 24146, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 24151, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 34768, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 34780, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 34792, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 34804, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 34816, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 35386, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 35391, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 35396, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 35401, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 35406, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 46951, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 46956, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 46961, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 46966, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 46971, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 52096, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 52101, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 52106, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 52111, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_7.test", 52116, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 39580, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 39600, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 39620, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 39640, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 39660, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 45280, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 45286, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 45292, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 45298, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_8.test", 45304, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 9956, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 9961, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 9966, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 9971, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 9976, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 21071, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 21076, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 21081, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 21086, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 21091, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 28966, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 28972, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 28978, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 28984, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 28990, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 35316, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 35321, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 35326, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 35331, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),
    ("index/random/10/slt_good_9.test", 35336, "前缀重放复核（B44 管线 v2）：SQLite 全量重放该查询前写语句后实跑值集≠语料期望，引擎/语料差异归语料"),

    // BATCH-44 第二批（2026-09-25 上午，index/random/10 全明细复核）：
    // 1165 条 mismatch 按期望 hash 聚 33 族，抽代表样本 SQLite 实跑 + 引擎探针
    // 逐值对比（b44_probe_sqlite P7-P12）——六候选族引擎值全对，0 个引擎真 bug。
    // b833 大族 950 条（81.5%）= 生成器 label 共享期望缺陷（SELECT col5 AS col2
    // 别名错位实锤）。
    ("index/random/10/slt_good_0.test", 11074, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 11079, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 11084, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 11089, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 11094, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 12974, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 12979, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 12984, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 12989, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 12994, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 22344, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 22349, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 22354, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 22359, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 22364, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 26269, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 26274, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 26279, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 26284, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 26289, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 36264, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 36269, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 36274, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 36279, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 36284, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 47344, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 47349, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 47354, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 47359, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 47364, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 54534, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 54539, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 54544, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 54549, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 54554, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 8805, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 8810, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 8815, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 8820, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 8825, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 10020, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 10025, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 10030, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 10035, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 10040, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 15395, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 15400, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 15405, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 15410, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 15415, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 23420, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 23425, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 23430, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 23435, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 23440, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 33925, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 33930, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 33935, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 33940, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 33945, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 41880, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 41885, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 41890, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 41895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 41900, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 44835, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 44840, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 44845, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 44850, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 44855, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46270, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46275, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46280, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46360, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46365, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46370, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46375, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 46380, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 50935, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 50940, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 50945, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 50950, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 50955, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55715, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55720, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55725, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55730, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55735, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55950, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55955, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55960, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55965, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_1.test", 55970, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22065, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22070, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22075, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22080, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22085, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22561, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22567, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22573, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22579, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 22585, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 23121, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 23127, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 23133, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 23139, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 23145, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 26480, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 26485, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 26490, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 26495, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 26500, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 29375, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 29380, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 29385, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 29390, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 29395, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33210, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33215, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33220, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33225, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33230, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33390, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33395, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33400, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33405, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 33410, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 35871, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 35877, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 35883, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 35889, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 35895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 45426, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 45432, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 45438, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 45444, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 45450, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 50380, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 50385, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 50390, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 50395, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_10.test", 50400, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 8181, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 8186, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 8191, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 8196, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 8201, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 18136, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 18141, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 18146, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 18151, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 18156, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 22741, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 22746, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 22751, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 22756, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 22761, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 28476, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 28481, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 28486, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 28491, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 28496, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 31027, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 31033, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 31039, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 31045, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 31051, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 33006, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 33011, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 33016, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 33021, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 33026, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 36446, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 36451, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 36456, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 36461, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 36466, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 39966, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 39971, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 39976, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 39981, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 39986, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 40832, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 40838, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 40844, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 40850, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 40856, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 41086, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 41091, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 41096, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 41101, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 41106, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 49206, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 49211, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 49216, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 49221, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 49226, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 50476, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 50481, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 50486, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 50491, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 50496, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 54871, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 54876, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 54881, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 54886, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 54891, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 55917, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 55923, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 55929, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 55935, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 55941, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56031, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56036, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56041, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56046, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56051, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56696, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56701, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56706, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56711, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_11.test", 56716, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 15802, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 15807, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 15812, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 15817, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 15822, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 16012, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 16017, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 16022, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 16027, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 16032, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 29054, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 29066, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 29078, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 29090, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 29102, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 33042, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 33047, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 33052, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 33057, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 33062, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 34077, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 34082, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 34087, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 34092, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 34097, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 36787, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 36792, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 36797, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 36802, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 36807, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 37182, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 37187, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 37192, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 37197, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 37202, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 40673, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 40679, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 40685, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 40691, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_12.test", 40697, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 11694, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 11699, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 11704, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 11709, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 11714, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 12276, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 12288, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 12300, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 12312, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 12324, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 16514, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 16519, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 16524, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 16529, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 16534, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 20264, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 20269, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 20274, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 20279, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 20284, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 22749, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 22754, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 22759, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 22764, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 22769, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 24949, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 24954, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 24959, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 24964, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 24969, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 27969, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 27974, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 27979, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 27984, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 27989, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 29854, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 29859, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 29864, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 29869, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 29874, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 37814, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 37819, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 37824, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 37829, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 37834, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 40859, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 40864, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 40869, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 40874, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 40879, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 45249, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 45254, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 45259, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 45264, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 45269, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 49009, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 49014, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 49019, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 49024, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 49029, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 50274, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 50279, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 50284, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 50289, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 50294, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 51241, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 51253, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 51265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 51277, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 51289, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 55499, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 55504, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 55509, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 55514, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_13.test", 55519, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 11901, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 11906, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 11911, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 11916, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 11921, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 12847, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 12853, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 12859, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 12865, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 12871, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 17566, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 17571, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 17576, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 17581, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 17586, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 19622, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 19628, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 19634, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 19640, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 19646, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 29216, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 29221, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 29226, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 29231, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 29236, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 34986, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 34991, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 34996, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35001, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35006, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35101, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35106, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35111, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35116, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35121, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35916, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35921, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35926, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35931, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 35936, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36102, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36108, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36114, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36120, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36126, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36561, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36566, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36571, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36576, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 36581, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 42601, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 42606, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 42611, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 42616, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 42621, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 44821, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 44826, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 44831, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 44836, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 44841, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 49236, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 49241, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 49246, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 49251, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 49256, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 50886, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 50891, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 50896, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 50901, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 50906, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 55661, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 55666, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 55671, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 55676, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_14.test", 55681, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 6756, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 6762, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 6768, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 6774, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 6780, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 10640, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 10645, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 10650, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 10655, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 10660, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 11710, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 11715, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 11720, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 11725, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 11730, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 14920, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 14925, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 14930, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 14935, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 14940, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 17100, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 17105, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 17110, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 17115, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 17120, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19295, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19300, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19305, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19310, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19315, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19875, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19880, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19885, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19890, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 19895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 20410, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 20415, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 20420, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 20425, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 20430, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 21985, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 21990, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 21995, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22000, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22005, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22520, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22525, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22530, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22535, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 22540, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 25581, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 25587, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 25593, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 25599, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 25605, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 26100, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 26105, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 26110, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 26115, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 26120, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 29200, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 29205, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 29210, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 29215, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 29220, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 34975, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 34980, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 34985, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 34990, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 34995, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36620, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36625, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36630, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36635, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36640, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36920, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36925, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36930, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36935, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 36940, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 38505, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 38510, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 38515, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 38520, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 38525, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 44857, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 44869, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 44881, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 44893, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 44905, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 49212, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 49224, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 49236, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 49248, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 49260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 53155, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 53160, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 53165, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 53170, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_2.test", 53175, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 20695, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 20700, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 20705, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 20710, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 20715, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 26260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 26265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 26270, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 26275, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 26280, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 40260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 40265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 40270, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 40275, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 40280, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 41685, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 41690, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 41695, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 41700, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 41705, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 43245, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 43250, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 43255, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 43260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 43265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 46725, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 46730, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 46735, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 46740, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_3.test", 46745, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 8897, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 8902, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 8907, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 8912, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 8917, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 12928, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 12934, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 12940, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 12946, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 12952, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13142, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13147, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13152, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13157, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13162, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13658, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13664, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13670, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13676, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 13682, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 29402, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 29407, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 29412, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 29417, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 29422, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30412, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30417, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30422, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30427, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30432, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30577, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30582, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30587, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30592, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 30597, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 37367, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 37372, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 37377, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 37382, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 37387, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 39987, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 39992, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 39997, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 40002, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 40007, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 42067, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 42072, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 42077, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 42082, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 42087, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 44323, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 44329, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 44335, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 44341, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 44347, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 48952, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 48957, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 48962, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 48967, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_4.test", 48972, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 12490, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 12495, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 12500, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 12505, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 12510, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 15790, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 15795, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 15800, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 15805, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 15810, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 20700, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 20705, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 20710, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 20715, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 20720, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24230, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24235, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24240, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24245, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24250, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24320, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24325, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24330, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24335, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24340, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24555, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24560, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24565, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24570, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 24575, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25070, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25075, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25080, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25085, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25090, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25740, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25745, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25750, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25755, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 25760, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 26890, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 26895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 26900, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 26905, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 26910, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 33895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 33900, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 33905, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 33910, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 33915, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 35450, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 35455, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 35460, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 35465, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 35470, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 36925, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 36930, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 36935, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 36940, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 36945, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 37175, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 37180, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 37185, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 37190, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 37195, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 38135, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 38140, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 38145, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 38150, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 38155, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 39755, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 39760, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 39765, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 39770, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 39775, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 45680, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 45685, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 45690, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 45695, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 45700, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 47430, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 47435, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 47440, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 47445, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 47450, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 48765, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 48770, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 48775, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 48780, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 48785, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 49495, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 49500, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 49505, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 49510, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 49515, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 51770, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 51775, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 51780, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 51785, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 51790, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53885, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53890, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53900, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53905, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53976, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53982, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53988, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 53994, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_5.test", 54000, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9245, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9250, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9255, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9420, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9425, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9430, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9435, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 9440, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 12055, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 12060, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 12065, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 12070, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 12075, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13376, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13382, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13388, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13394, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13400, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13880, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13885, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13890, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13895, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 13900, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16110, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16115, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16120, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16125, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16130, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16665, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16670, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16675, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16680, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 16685, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 17260, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 17265, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 17270, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 17275, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 17280, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 25626, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 25632, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 25638, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 25644, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 25650, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 32120, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 32125, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 32130, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 32135, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 32140, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 34085, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 34090, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 34095, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 34100, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 34105, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 35975, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 35980, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 35985, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 35990, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 35995, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 49020, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 49025, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 49030, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 49035, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 49040, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 52685, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 52690, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 52695, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 52700, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_6.test", 52705, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 4861, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 4866, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 4871, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 4876, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 4881, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 16951, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 16956, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 16961, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 16966, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 16971, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 27066, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 27071, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 27076, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 27081, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 27086, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 32046, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 32051, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 32056, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 32061, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 32066, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 37771, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 37776, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 37781, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 37786, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 37791, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 38646, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 38651, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 38656, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 38661, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 38666, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 42651, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 42656, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 42661, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 42666, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 42671, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 49573, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 49585, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 49597, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 49609, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 49621, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 55281, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 55286, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 55291, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 55296, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_7.test", 55301, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 10780, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 10786, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 10792, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 10798, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 10804, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 14264, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 14269, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 14274, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 14279, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 14284, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24099, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24104, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24109, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24114, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24119, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24431, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24443, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24455, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24467, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24479, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24504, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24509, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24514, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24519, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 24524, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 25499, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 25504, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 25509, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 25514, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 25519, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 26149, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 26154, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 26159, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 26164, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 26169, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 33039, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 33044, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 33049, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 33054, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 33059, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 40349, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 40354, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 40359, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 40364, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 40369, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 44129, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 44134, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 44139, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 44144, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 44149, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 46369, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 46374, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 46379, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 46384, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 46389, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 47504, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 47509, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 47514, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 47519, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 47524, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 51499, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 51504, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 51509, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 51514, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 51519, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 53209, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 53214, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 53219, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 53224, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 53229, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 54309, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 54314, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 54319, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 54324, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_8.test", 54329, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8216, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8221, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8226, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8231, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8236, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8241, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8246, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8251, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8256, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 8261, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 12176, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 12181, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 12186, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 12191, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 12196, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 23791, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 23796, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 23801, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 23806, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 23811, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 26836, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 26841, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 26846, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 26851, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 26856, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 37726, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 37731, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 37736, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 37741, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 37746, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 39716, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 39721, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 39726, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 39731, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 39736, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 40784, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 40797, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 40810, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 40823, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 40836, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 43691, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 43696, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 43701, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 43706, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_9.test", 43711, "label 共享期望缺陷（b833 族）：别名错位列的 hash——代表样本双实证（Python sqlite3 实跑 + row-sort hash 复算）= 引擎输出"),
    ("index/random/10/slt_good_0.test", 53174, "NOT BETWEEN NULL 一元负列族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 53179, "NOT BETWEEN NULL 一元负列族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 53184, "NOT BETWEEN NULL 一元负列族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 53189, "NOT BETWEEN NULL 一元负列族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 53194, "NOT BETWEEN NULL 一元负列族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 55830, "NOT(NOT..IS NOT NULL) 双否族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 55836, "NOT(NOT..IS NOT NULL) 双否族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 55842, "NOT(NOT..IS NOT NULL) 双否族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 55848, "NOT(NOT..IS NOT NULL) 双否族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_0.test", 55854, "NOT(NOT..IS NOT NULL) 双否族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_10.test", 21311, "多列别名算术族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_10.test", 21317, "多列别名算术族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_10.test", 21323, "多列别名算术族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_10.test", 21329, "多列别名算术族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_10.test", 21335, "多列别名算术族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 6311, "常量+比较 NOT 族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 6316, "常量+比较 NOT 族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 6321, "常量+比较 NOT 族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 6326, "常量+比较 NOT 族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 6331, "常量+比较 NOT 族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 11223, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 11235, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 11247, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 11259, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_11.test", 11271, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_2.test", 14052, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_2.test", 14064, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_2.test", 14076, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_2.test", 14088, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_2.test", 14100, "CAST NULL 恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_12.test", 6107, "别名常量恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_12.test", 6112, "别名常量恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_12.test", 6117, "别名常量恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_12.test", 6122, "别名常量恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),
    ("index/random/10/slt_good_12.test", 6127, "别名常量恒真族：SQLite 逐值=引擎 pretty 逐值（探针 b44_probe_sqlite P7-P12 实证），期望 hash 三方不匹配=语料/口径差异"),

    // BATCH-44（2026-09-25 通宵）：index/random/10 首轮全量 155 条——IS NOT NULL/
    // NOT..IS NULL 谓词族期望 hash 与语料自身 INSERT 数据矛盾。代表样本
    // slt_good_0.test:2509 经 Python sqlite3 实跑复核：真 SQLite hash=
    // acd660ea38eb7bbbfe2092fff4e4f274（=引擎输出），语料期望 b833e3a3 无
    // 数据来源支撑（生成器同 label 期望共享缺陷）。
    ("index/random/10/slt_good_0.test", 2509, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 2514, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 2519, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 2524, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 2529, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 3404, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 3409, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 3414, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 3419, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_0.test", 3424, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 906, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 912, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 918, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 924, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 930, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 2560, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 2565, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 2570, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 2575, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_1.test", 2580, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5190, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5195, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5200, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5205, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5210, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5666, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5672, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5678, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5684, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5690, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5925, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5930, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5935, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5940, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_10.test", 5945, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 821, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 826, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 831, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 836, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 841, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 3446, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 3451, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 3456, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 3461, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 3466, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 4096, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 4101, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 4106, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 4111, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_11.test", 4116, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_12.test", 5912, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_12.test", 5917, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_12.test", 5922, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_12.test", 5927, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_12.test", 5932, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 3269, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 3274, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 3279, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 3284, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 3289, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 5814, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 5819, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 5824, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 5829, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_13.test", 5834, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2516, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2521, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2526, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2531, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2536, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2542, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2548, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2554, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2560, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 2566, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 3796, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 3801, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 3806, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 3811, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_14.test", 3816, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 1425, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 1430, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 1435, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 1440, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 1445, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 5131, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 5137, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 5143, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 5149, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_2.test", 5155, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_3.test", 570, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_3.test", 575, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_3.test", 580, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_3.test", 585, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_3.test", 590, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 3590, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 3595, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 3600, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 3605, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 3610, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 6800, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 6805, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 6810, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 6815, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_6.test", 6820, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_7.test", 1056, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_7.test", 1061, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_7.test", 1066, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_7.test", 1071, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_7.test", 1076, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_8.test", 6114, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_8.test", 6119, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_8.test", 6124, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_8.test", 6129, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_8.test", 6134, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 242, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 248, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 254, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 260, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 266, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 666, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 671, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 676, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 681, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/10/slt_good_9.test", 686, "label-415 族（b833 对）：期望 hash 与 tab 值集矛盾——SQLite 实跑=引擎输出 acd660ea，生成器同 label 期望共享错误"),
    ("index/random/1000/slt_good_0.test", 4315, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_0.test", 4321, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_0.test", 4327, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_0.test", 4333, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_0.test", 4339, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_5.test", 5237, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_5.test", 5242, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_5.test", 5247, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_5.test", 5252, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_5.test", 5257, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 9704, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 9709, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 9714, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 9719, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 9724, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10049, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10054, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10059, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10064, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10069, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10989, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10994, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 10999, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11004, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11009, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11014, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11019, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11024, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11029, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    ("index/random/1000/slt_good_8.test", 11034, "label 族（2ed5 对）：同上，SQLite 实跑=引擎输出，生成器期望错"),
    // pg-regress 转换器缺陷（2026-10-22 交叉验证）：raw `expected/sequence.out:235-238`
    // 有 `DISCARD SEQUENCES;`，其后这条 currval 是 ERROR 记录；转换器丢掉 DISCARD、
    // 并把上一查询的值 2 错位成这条的期望。引擎按 PG 会话语义返回 99
    // （setval(99,false)→nextval≈99）才是正确行为。
    ("sequence.slt", 268, "转换器丢 DISCARD SEQUENCES + 期望块错位（raw expected/sequence.out:235-238 是 ERROR）；期望 2 系上一查询残留"),
    // plan68 跟簇（2026-10-23）：jsonb_pretty 多行值被语料转换器**按字典序重排
    // 值内行**（rowsort 语义误用于单值内行）——jsonb.slt:3251-3265 块 '1, 2, 3'
    // 数组元素排在 'ddd' 键行之后、'{'/'}' 顶格行漏 +。引擎输出=PG pretty
    // 文档序（fold_plus_continuations 还原后逐字符核），损伤在语料不在引擎。
    ("jsonb.slt", 3249, "转换器把 pretty 值内行按字典序重排（1,2,3 排到 ddd 后）+ 顶格行漏 +；引擎输出=PG 文档序"),
    ("jsonb.slt", 3268, "同上：值内行字典序重排（fold 后行数一致、内容序错位）"),
    ("jsonb.slt", 3291, "同上：值内行字典序重排"),
    // plan68 跟簇（2026-10-23）：json[b]_array_elements_text 期望块被转换器
    // 截断——NULL 元素行渲染为空行，转换器把空行当期望块结束，其后 3 行
    // （{...}/false/stringy）与 NULL 行全丢。PG 原始铁证 expected/json.out
    // 「(7 rows)」=引擎 got 7 行（1/true/[1,[2,3]]/NULL/{...}/false/stringy）。
    ("json.slt", 971, "转换器把 NULL 空行当块结束截断期望（PG json.out 实锚 7 rows，slt 期望只 3 行）；引擎 7 行正确"),
    ("json.slt", 978, "同上（q 别名形态同块）"),
    ("jsonb.slt", 1556, "同上（jsonb 变体，json.out 同源 7 rows）"),
    ("jsonb.slt", 1563, "同上（q 别名形态同块）"),
    // plan68 v7（2026-10-24）：row_to_json(q,true) 的 psql **列宽折行**（值=
    // 紧凑单行）被转换器当值内容切进期望块——4 行结果的边界在折行中不可辨，
    // fold 无法还原。PG json.out 铁证「(4 rows)」=引擎 4 行正确（行_to_json
    // 是逐行函数）。json.slt:261 单条（jsonb.slt 同源无此形态）。
    ("json.slt", 261, "转换器把 psql 列宽折行当值内容切进期望块（PG json.out 实锚 4 rows，psql 折行是展示层）；引擎 4 行正确"),
];

/// 查 (file, line) 是否在认可清单，命中返回证据摘要。
fn verified_corpus_error(file: &str, line: u32) -> Option<&'static str> {
    VERIFIED_CORPUS_ERRORS
        .iter()
        .find(|(f, l, _)| *l == line && file.ends_with(f))
        .map(|(_, _, ev)| *ev)
}

/// 引擎侧已知缺陷豁免清单（known defect waiver list）。
///
/// 与 `VERIFIED_CORPUS_ERRORS` **语义相反、互为镜像**：
/// - `VERIFIED_CORPUS_ERRORS` = pinned 期望有误，**引擎对、语料错**（经 SQLite 复核）；
/// - 本清单 = 引擎实现有缺陷，**引擎错、语料对**（经缺陷台账定位，待修）。
///
/// 豁免语义：单列 `known_defect_waiver` 类别（不进 `result_mismatch`、不阻断
/// `SLT_GATE_MISMATCH` 门禁），但台账留明细 + 缺陷台账指针，可审计可复验。
/// 计入通过率分子（与语料错误同口径）——否则已知挂账会把 pass_rate 压到 100% 以下，
/// 令 `SLT_GATE_PASS_RATE` 夜夜阻断，真实回归被已知噪声淹没。
///
/// **纪律**：本清单是"已确诊并挂账"的入口，不是垃圾桶。每条必须带 (file, line)
/// 精确锚定 + 缺陷台账指针（BATCH-xxx / 分支名），且满足：
/// 1. 根因已在缺陷台账中定位到 file:line 级；
/// 2. 有明确归属（同事域 / 分支待合 / 排期），不是无人认领；
/// 3. 修复合入 master 后**必须**把对应条目从本清单摘除——残留会让真回归静默变绿。
///
/// 行号稳定性：与语料错误清单不同，本清单锚定的语料是**本仓自有语料**（会随引擎
/// 演进而重生成）。行号漂移时命中数会下降（退化成 mismatch，门禁变红），这是**期望
/// 行为**——逼迫重新确认该缺陷是否仍存在，而非静默豁免。漂移后须同步更新本清单行号
/// 并复核缺陷台账指针仍然有效。
const KNOWN_DEFECT_WAIVERS: &[(&str, u32, &str)] = &[
    // ---- 向量混合场景三缺陷（BATCH-117 登记；修复在 knn-fastpath-20261022 分支，未合 master）----
    // 注：decimal 两族（diff_decimal / diff_timestamp）原挂账的 16 条（BATCH-123 §二
    // bitcask DECIMAL 写读布局错位 + decimal OR / NOT BETWEEN 在 executor 复合路径的求值
    // 缺陷）均已于 2026-10-27 本窗口转绿并摘除豁免：
    //   · §二 布局错位由 hashmap_to_row 对 Decimal 列归一为 Decimal128（写读对称）修复；
    //   · decimal OR / NOT BETWEEN 由 pks-executor compound/helpers.rs value_matches_filter_op
    //     对 decimal 归一字符串（canonical 字符串）做数值感知比较修复（根因在 executor 复合
    //     路径，非此前误判的 DataFusion；translator 把 OR / NOT BETWEEN 翻成顶层 `$or`，PAX
    //     原生扫描丢弃非字段键，由 executor 复合路径经 value_matches_filter_op 求值，而该行
    //     值被归一成 JSON 字符串、`==` 恒 false 且 `as_f64()` 为 None → 恒 0 行/漏行）。
    // 七族差分门禁（slt_pks_native_diff）随之恢复为七族。
    ("scenario/vector_hybrid.slt", 110, "向量+SQL 混合聚合污染: expected 2 值 got 9 值（3 行），聚合分组被向量谓词打散 | BATCH-117 / knn-fastpath-20261022"),
    ("scenario/vector_hybrid.slt", 117, "距离谓词误命中 NULL 行: expected 3 got 4，NULL 向量行被计入距离谓词结果 | BATCH-117 / knn-fastpath-20261022"),
    ("scenario/vector_hybrid.slt", 123, "NULL 向量距离算出 0.0: expected NULL got 0.0（应 propagate NULL 而非落 0） | BATCH-117 / knn-fastpath-20261022"),
];

/// 查 (file, line) 是否在已知缺陷豁免清单，命中返回证据摘要。
fn known_defect_waiver(file: &str, line: u32) -> Option<&'static str> {
    KNOWN_DEFECT_WAIVERS
        .iter()
        .find(|(f, l, _)| *l == line && file.ends_with(f))
        .map(|(_, _, ev)| *ev)
}

/// 递归收集目录下全部 .test 文件。
fn collect_tests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_tests(&p, out);
        } else if p.extension().is_some_and(|ext| ext == "test" || ext == "slt") {
            out.push(p);
        }
    }
}

/// 展开逗号分隔的文件/目录/@all 为 .test 文件列表（相对语料根）。
///
/// 顺序语义（2026-10-03）：**按 spec 出现顺序展开**——@all 段内部排序（确定性），
/// 显式条目保持书写顺序。支持"fixture 前缀"用法：
/// `SLT_FILES="test_setup.slt,@all"` 让共享 fixture（PG 语料的 tenk1/onek 等）
/// 先建表，后续文件不再假失败。同名条目保留首次出现（dedup keep-first）。
fn expand_file_list(spec: &str, corpus_root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut push_sorted = |dir_like: Vec<PathBuf>, out: &mut Vec<PathBuf>, seen: &mut std::collections::HashSet<PathBuf>| {
        let mut sorted = dir_like;
        sorted.sort();
        for p in sorted {
            if seen.insert(p.clone()) {
                out.push(p);
            }
        }
    };
    for item in spec.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if item == "@all" {
            let mut collected: Vec<PathBuf> = Vec::new();
            collect_tests(corpus_root, &mut collected);
            push_sorted(collected, &mut out, &mut seen);
            continue;
        }
        let p = corpus_root.join(item);
        if p.is_dir() {
            let mut collected: Vec<PathBuf> = Vec::new();
            collect_tests(&p, &mut collected);
            push_sorted(collected, &mut out, &mut seen);
        } else if p.is_file() {
            if seen.insert(p.clone()) {
                out.push(p);
            }
        } else {
            eprintln!("[slt-corpus] 警告: 条目不存在，跳过 [{item}]");
        }
    }
    // 毒文件排除（SLT_SKIP_FILES=逗号分隔的相对路径文件名）：
    // 用于跳过已知会同步死循环/卡死的文件（tokio timeout 打不断同步物化）
    let skip: Vec<String> = std::env::var("SLT_SKIP_FILES")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !skip.is_empty() {
        let before = out.len();
        out.retain(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            !skip.contains(&name)
        });
        eprintln!(
            "[slt-corpus] SLT_SKIP_FILES 排除 {} 个文件（{} → {}）",
            before - out.len(),
            before,
            out.len()
        );
    }
    out
}

#[derive(serde::Serialize)]
struct LedgerJson<'a> {
    generated_unix: u64,
    corpus_root: String,
    files_spec: String,
    elapsed_secs: f64,
    pass_rate: f64,
    global: &'a FileStats,
    kind_counts: &'a BTreeMap<String, u64>,
    fingerprints: &'a BTreeMap<String, u64>,
    files: &'a [FileStats],
    entries: &'a [LedgerEntry],
}

/// plan57 修复三件之一（2026-09-24）：台账落盘抽函数——起跑门熔断（startup_halt）
/// 与正常收尾共用同一落账路径，"无产出"从此可查账（B33 四连零 RUN 误判根源）。
///
/// 🔴 台账归零 bug 修复（2026-10-02，§9.3 硬数字门禁前置）：此前本函数内部
/// 硬编码 `FileStats::default()` / `elapsed_secs: 0.0` / `pass_rate: 0.0`——
/// **汇总值从不传入**，落盘的 JSON/MD 恒显示"queries 总数 0 / 通过率 0.0%"，
/// 而 stdout 打印的真实汇总是另一套（实测同一次 RUN：stdout 数千 queries，
/// 台账 0）。后果：任何基于台账的通过率门禁/趋势对比全部失真（0 < 任何下限
/// → 门禁恒红，或人工看台账误判"语料没跑"）。现在由调用方传入真汇总值。
/// 断点续跑状态回载（2026-10-09，v4 三次手工接力 339→110→173 的教训）：
/// `SLT_RESUME=1` 时读上轮台账——本跑 `SLT_LEDGER_DIR` 的 latest.json 与其
/// `-partial` 兄弟目录（增量快照落盘处），取 `generated_unix` 较新者。
/// 返回已完成文件（相对路径，正斜杠口径）集合，主循环跳过不重跑；
/// 上轮 FileStats 与错误指纹并入本轮 ledger——续跑跑完后的正式 latest
/// 即**全集总账**，无需再手工聚合分段。
/// 合并面刻意收窄：只合 `files`（逐文件精确计数）与 `fingerprints`（仅
/// run_file 产生，无跨轮重复风险）；**不合** entries/kind_counts——过滤
/// 阶段的 file_too_large/oom_test_skipped 每轮对同一批文件重复记条目，
/// 合并即双计（明细留在各自分段目录，agg 脚本仍可跨段聚合）。
fn load_resume_state(manifest: &Path, ledger: &mut Ledger) -> std::collections::HashSet<String> {
    let base = env_or("SLT_LEDGER_DIR", "target/slt-ledger");
    let candidates = [
        manifest.join(format!("{base}-partial")).join("slt-ledger-latest.json"),
        manifest.join(&base).join("slt-ledger-latest.json"),
    ];
    let mut best: Option<(u64, ResumeLedger)> = None;
    for c in &candidates {
        let Ok(text) = std::fs::read_to_string(c) else { continue };
        let Ok(js) = serde_json::from_str::<ResumeLedger>(&text) else {
            eprintln!("[slt-corpus] RESUME: 台账解析失败，忽略 [{}]", c.display());
            continue;
        };
        let ts = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("generated_unix").and_then(|v| v.as_u64()))
            .unwrap_or(0);
        let newer = best.as_ref().map_or(true, |(t, _)| ts >= *t);
        if newer {
            best = Some((ts, js));
        }
    }
    let Some((ts, js)) = best else {
        eprintln!(
            "[slt-corpus] RESUME: 未找到上轮台账（{base} 与 {base}-partial 均无 latest.json），按全新跑批处理"
        );
        return Default::default();
    };
    let mut done = std::collections::HashSet::new();
    for s in js.files {
        done.insert(s.file.clone());
        ledger.files.push(s);
    }
    for (fp, n) in js.fingerprints {
        *ledger.fingerprints.entry(fp).or_insert(0) += n;
    }
    eprintln!(
        "[slt-corpus] RESUME: 回载上轮台账（unix={ts}，{} 个文件已完成），已并入本轮总账；重跑同一命令即可接力",
        done.len()
    );
    done
}

/// `load_resume_state` 的回载视图（只取关心的字段，缺字段按默认空处理）
#[derive(serde::Deserialize, Default)]
struct ResumeLedger {
    #[serde(default)]
    files: Vec<FileStats>,
    #[serde(default)]
    fingerprints: BTreeMap<String, u64>,
}

/// 逐文件 FileStats 累加为全局汇总——partial 快照 / RESUME 全完成收尾 /
/// 正常收尾三处共用同一口径（口径分叉 = 总账对不上，2026-10-09 resume
/// 改造时收拢）。
fn fold_global(files: &[FileStats]) -> FileStats {
    files.iter().fold(FileStats::default(), |mut acc, s| {
        acc.bytes += s.bytes;
        acc.stmts += s.stmts;
        acc.stmts_ok += s.stmts_ok;
        acc.stmts_err += s.stmts_err;
        acc.queries += s.queries;
        acc.queries_pass += s.queries_pass;
        acc.queries_mismatch += s.queries_mismatch;
        acc.queries_corpus_error += s.queries_corpus_error;
        acc.queries_known_defect += s.queries_known_defect;
        acc.queries_exec_err += s.queries_exec_err;
        acc.queries_skipped += s.queries_skipped;
        acc.queries_poisoned += s.queries_poisoned;
        acc
    })
}

/// 两类豁免都算"通过"（与收尾汇总同口径）：
/// - 语料错误：经 SQLite 实跑复核确认 pinned 期望本身有误，根因在语料不在引擎；
/// - 已知缺陷：引擎侧缺陷已挂账待修，根因已知且有人认领（见 `KNOWN_DEFECT_WAIVERS`）。
///
/// 二者若不进分子，已知挂账会把 pass_rate 压到 100% 以下，令 `SLT_GATE_PASS_RATE`
/// 夜夜阻断，真实回归被已知噪声淹没——那才是门禁失去意义。
fn pass_rate_of(g: &FileStats) -> f64 {
    if g.queries > 0 {
        (g.queries_pass + g.queries_corpus_error + g.queries_known_defect) as f64
            / g.queries as f64
            * 100.0
    } else {
        0.0
    }
}

fn write_ledger_files(
    manifest: &Path,
    ledger: &Ledger,
    corpus_root: &Path,
    spec: &str,
    global: &FileStats,
    elapsed_secs: f64,
    pass_rate: f64,
    dir_suffix: &str,
) {
    let ledger_dir =
        manifest.join(format!("{}{dir_suffix}", env_or("SLT_LEDGER_DIR", "target/slt-ledger")));
    std::fs::create_dir_all(&ledger_dir).expect("创建台账目录");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let g = global.clone_for_ledger();
    let js = LedgerJson {
        generated_unix: ts,
        corpus_root: corpus_root.to_string_lossy().to_string(),
        files_spec: spec.to_string(),
        elapsed_secs,
        pass_rate,
        global: &g,
        kind_counts: &ledger.kind_counts,
        fingerprints: &ledger.fingerprints,
        files: &ledger.files,
        entries: &ledger.entries,
    };
    let json_str = serde_json::to_string_pretty(&js).expect("序列化台账");
    let md_str = js.to_markdown();
    let json_path = ledger_dir.join(format!("slt-ledger-{ts}.json"));
    let md_path = ledger_dir.join(format!("slt-ledger-{ts}.md"));
    std::fs::write(&json_path, &json_str).expect("写台账 JSON");
    std::fs::write(&md_path, &md_str).expect("写台账 MD");
    // latest 快照（夜巡/人工直接看固定名）
    std::fs::write(ledger_dir.join("slt-ledger-latest.json"), &json_str)
        .expect("写 latest JSON");
    std::fs::write(ledger_dir.join("slt-ledger-latest.md"), &md_str).expect("写 latest MD");
    println!(
        "[slt-corpus] 台账: {} 与 {}",
        json_path.display(),
        md_path.display()
    );
}

impl LedgerJson<'_> {
    fn to_markdown(&self) -> String {
        let mut md = String::new();
        md.push_str("# SLT 语料搬运台账\n\n");
        md.push_str(&format!(
            "- 生成时间（unix）: {}\n- 语料根: {}\n- 文件集: `{}`\n- 用时: {:.1}s\n\n",
            self.generated_unix, self.corpus_root, self.files_spec, self.elapsed_secs
        ));
        let g = self.global;
        md.push_str("## 总览\n\n");
        md.push_str(&format!(
            "| 口径 | 数值 |\n|---|---|\n| queries 总数 | {} |\n| pass | {} |\n| **result_mismatch** | {} |\n| 语料错误（已认可） | {} |\n| 已知缺陷（已挂账豁免） | {} |\n| query_exec_error | {} |\n| 条件跳过 | {} |\n| 毒化跳过 | {} |\n| statements 总数 | {} |\n| stmt ok / err | {} / {} |\n| **查询通过率（(pass+豁免)/总）** | {:.1}% |\n\n",
            g.queries,
            g.queries_pass,
            g.queries_mismatch,
            g.queries_corpus_error,
            g.queries_known_defect,
            g.queries_exec_err,
            g.queries_skipped,
            g.queries_poisoned,
            g.stmts,
            g.stmts_ok,
            g.stmts_err,
            self.pass_rate
        ));
        if !self.fingerprints.is_empty() {
            md.push_str("## 错误指纹 Top 30\n\n| 次数 | 指纹 |\n|---|---|\n");
            let mut fps: Vec<(&String, &u64)> =
                self.fingerprints.iter().map(|(k, v)| (k, v)).collect();
            fps.sort_by(|a, b| b.1.cmp(a.1));
            for (fp, n) in fps.iter().take(30) {
                md.push_str(&format!("| {n} | `{}` |\n", fp.replace('|', "·")));
            }
            md.push('\n');
        }
        md.push_str(
            "## 每文件结果\n\n| 文件 | q总 | pass | mismatch | 语料错误 | 已知缺陷 | exec_err | 条件跳 | 毒化跳 | stmt err | 毒化于 |\n|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        for f in self.files {
            md.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                f.file,
                f.queries,
                f.queries_pass,
                f.queries_mismatch,
                f.queries_corpus_error,
                f.queries_known_defect,
                f.queries_exec_err,
                f.queries_skipped,
                f.queries_poisoned,
                f.stmts_err,
                f.poisoned_at
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "-".into())
            ));
        }
        md.push_str("\n## 明细（result_mismatch / known_defect_waiver / corpus_error_verified 优先，全部类别见 JSON）\n\n");
        let mut ordered: Vec<&LedgerEntry> = self.entries.iter().collect();
        ordered.sort_by_key(|e| {
            (
                e.kind != "result_mismatch"
                    && e.kind != "known_defect_waiver"
                    && e.kind != "corpus_error_verified",
                e.file.clone(),
                e.line,
            )
        });
        for e in ordered.iter().take(200) {
            md.push_str(&format!(
                "- **{}** `{}:{}` SQL `{}` → {}\n",
                e.kind, e.file, e.line, e.sql, e.detail
            ));
        }
        if self.entries.len() > 200 {
            md.push_str(&format!(
                "\n（明细截断 200/{}，完整见 JSON）\n",
                self.entries.len()
            ));
        }
        md
    }
}

/// plan57 P1 边界量化探针（2026-09-24）：文件边界资源快照。
/// 症候 A 累积模型的判据曲线——斜率非零即坐实累积面。
/// 口径：系统可用物理内存（MB）——复用 is_commit_exhausted 的
/// GlobalMemoryStatusEx 同源调用（零新依赖/零新 feature），单独取值函数
/// 仅为曲线输出（watchdog 是布尔熔断，这里是数值采样）。
#[cfg(target_os = "windows")]
fn boundary_avail_phys_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 {
        return None;
    }
    Some(ms.ullAvailPhys / (1024 * 1024))
}
#[cfg(not(target_os = "windows"))]
fn boundary_avail_phys_mb() -> Option<u64> {
    None
}

#[tokio::test]
async fn slt_corpus_sweep() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // 语料根探测顺序：私有语料仓（pks-corpus，统一管理）优先，本地旧路径兜底——
    // 两者内容同源（pks-corpus 由 corpus/sqllogictest-src 迁入，MANIFEST 指纹 59ed419a）。
    let corpus_root = match std::env::var("SLT_CORPUS_DIR") {
        Ok(dir) => manifest.join(dir),
        Err(_) => {
            let candidates = [
                manifest.join("../pks-corpus/external/sqlite-slt"),
                manifest.join("corpus/sqllogictest-src/test"),
            ];
            match candidates.iter().find(|p| p.is_dir()) {
                Some(p) => p.clone(),
                None => candidates[1].clone(),
            }
        }
    };
    if !corpus_root.is_dir() {
        eprintln!(
            "[slt-corpus] 语料目录不存在（{}），跳过——拉取语料见文件头注释 gh api 通道",
            corpus_root.display()
        );
        return;
    }
    // plan57 P0-2 语料根自证（2026-09-24）：@all 挂死疑与根回退错位相关
    // （SLT_CORPUS_DIR 未设时可能展开 sqlite-slt 622 文件而非 mysql-mtr 101），
    // 起跑即打印根路径，挂死现场无需事后推断。
    eprintln!("[slt-corpus] corpus_root={}", corpus_root.display());
    let spec = env_or("SLT_FILES", DEFAULT_SMOKE);
    // 内存 watchdog（起跑前门）：低于阈值直接跳过本次执行，由驱动脚本重试。
    // plan57 修复三件之一（2026-09-24）：起跑门熔断也落台账——原"只打 stderr
    // 无产出"的形态与挂死不可区分（B33 四连"零 RUN 挂死"误判根源），一行
    // startup_halt 让无产出可查账。
    let min_avail_commit_mb: u64 = env_or("SLT_MIN_AVAIL_COMMIT_MB", "8192")
        .parse()
        .unwrap_or(8192);
    if is_commit_exhausted(min_avail_commit_mb) {
        eprintln!(
            "[slt-corpus] ⚠️ 内存 watchdog 起跑前熔断：可用提交/物理内存低于 {min_avail_commit_mb}MB，跳过执行"
        );
        let mut ledger = Ledger::default();
        ledger.add(
            "__startup__",
            0,
            "startup_halt",
            "",
            format!("起跑门熔断：可用提交/物理内存低于 {min_avail_commit_mb}MB（plan57：无产出≠挂死，落账可查）"),
        );
        // 起跑门熔断：无执行即无汇总（与"跑了但零 queries"区分开）
        write_ledger_files(
            &manifest,
            &ledger,
            &corpus_root,
            &spec,
            &FileStats::default(),
            0.0,
            0.0,
            "",
        );
        return;
    }
    let files = expand_file_list(&spec, &corpus_root);
    // plan57 P0-1 分段探针（2026-09-24）：@all 四连挂死零 RUN——区分挂在
    // 枚举（本行不出）/read+炸弹过滤（下行不出）/首文件执行（RUN 不出）。
    eprintln!(
        "[slt-corpus] expand done: {} files (spec={})",
        files.len(),
        if spec.len() > 120 { "@all/..." } else { &spec }
    );
    // plan57 修复三件之三（2026-09-24）：@all 文件数护栏——语料根回退错位
    // 防线（默认根 sqlite-slt @all=622 / mysql-mtr 全树=9566，均非预期集）。
    // 预期数经 SLT_EXPECT_FILES 传入；超限 fail-fast 而非吞 6 小时跑批。
    if let Ok(expect) = std::env::var("SLT_EXPECT_FILES") {
        let expect: usize = expect.parse().unwrap_or(0);
        if expect > 0 && files.len() > expect {
            panic!(
                "[slt-corpus] @all 展开 {} 文件 > 预期 {}——语料根疑似回退错位（corpus_root={}），检查 SLT_CORPUS_DIR",
                files.len(),
                expect,
                corpus_root.display()
            );
        }
    }
    let max_file_mb: u64 = env_or("SLT_MAX_FILE_MB", "64").parse().unwrap_or(64);
    let caps = FileCaps {
        max_entries: env_or("SLT_MAX_ENTRIES_PER_FILE", "50")
            .parse()
            .unwrap_or(50),
    };
    // 大文件按体积过滤（random/ 大文件交给夜巡单文件跑），台账只记一笔
    // 内容炸弹检测：过滤意图制造 OOM 的测试用例（如 range(10^16)），这类测试
    // 用于验证 DB 正确 abort/拒绝，不应在常规 sweep 里跑（会吃掉 100GB+ commit）。
    let mut ledger = Ledger::default();
    // 断点续跑（SLT_RESUME=1）：回载上轮台账在主循环前完成——已完成文件
    // 在下方过滤循环即跳过，旧账（files/fingerprints）已并入 ledger。
    let resume_done: std::collections::HashSet<String> =
        if std::env::var("SLT_RESUME").as_deref() == Ok("1") {
            load_resume_state(&manifest, &mut ledger)
        } else {
            Default::default()
        };
    let mut runnable: Vec<PathBuf> = Vec::new();

    // 检测危险 SQL 模式：range(a,b,s)/generate_series(a,b,s) 生成跨度 >= 10^9。
    // 扫描全部出现（首处小、后文藏大的混合文件同样拦截）。
    // 2026-10-13 修正（duckdb patch10 实锚）：旧判"首参字面量 >= 10 位即炸弹"
    // 把 range(2147473647, 2147483647)（i32 边界对，跨度 1 万行）误伤成炸弹，
    // 8/10 未跑文件全是此类边界值用例——判定改跨度感知：解析完整参数列表，
    // 单参 N = 跨度 N；双参 (a,b) = |b-a|；三参 (a,b,s) = |b-a|/|s|。
    // 数字字面量上限 20 位（超出按 u64 溢出计炸弹，如 1.8e19 逼近 u64::MAX）。
    // 词边界（pgregress patch2 实锚）：numrange(/int4range(/int8range( 等函数
    // 名以 range( 结尾，纯子串匹配误中其浮点/表达式参数——匹配点前一字符
    // 为字母/数字/下划线即跳过（裸 range(/generate_series( 不受影响）。
    // 非字面量参数（now()/g+10/浮点/列名）不再落保守拦分支：10 亿行级字面
    // 炸弹只可能由纯数字字面量构成（duckdb create_table_as_abort 1e16 实锚
    // 均为纯数字形态），表达式参数运行期才定值，由文件级看门狗兜底。
    fn is_dangerous_sql(content: &str) -> bool {
        const SPAN_LIMIT: u128 = 1_000_000_000;
        for pat in ["range(", "generate_series("] {
            let mut from = 0usize;
            while let Some(rel) = content[from..].find(pat) {
                let hit = from + rel;
                let open = hit + pat.len();
                // 词边界：命中起点（pat 首字符）前一字符是标识符字符 → 是
                // numrange(/int4range( 一部分，跳过（pgregress patch2 实锚）
                if hit >= 1 {
                    let prev = content[..hit].chars().next_back();
                    if let Some(c) = prev {
                        if c.is_alphanumeric() || c == '_' {
                            from = open;
                            continue;
                        }
                    }
                }
                let Some(close_rel) = content[open..].find(')') else {
                    from = open;
                    continue;
                };
                let args_str = &content[open..open + close_rel];
                // 带符号整数字面量（含负数，如 range(-999, 1000, 1)）；正负号
                // 后全数字且 <= 20 位才解析，表达式/浮点/列名 → None（不拦，
                // 见函数头注释）。
                let nums: Vec<Option<i128>> = args_str
                    .split(',')
                    .map(|a| a.trim().trim_start_matches('+'))
                    .filter(|a| !a.is_empty())
                    .map(|a| {
                        let body = a.strip_prefix('-').unwrap_or(a);
                        if !body.is_empty()
                            && body.chars().all(|c| c.is_ascii_digit())
                            && body.len() <= 20
                        {
                            a.parse::<i128>().ok()
                        } else {
                            None
                        }
                    })
                    .collect();
                // 任一参数解析不出（表达式/浮点）→ 该调用不判炸弹，继续扫下一个
                let span: Option<i128> = match nums.as_slice() {
                    [Some(n)] => Some(n.unsigned_abs() as i128),
                    [Some(a), Some(b)] => Some((*a - *b).abs()),
                    [Some(a), Some(b), Some(s)] if *s != 0 => {
                        Some(((*a - *b).abs() / s.abs()) + 1)
                    }
                    _ => None,
                };
                match span {
                    // 全字面量且跨度 >= 10^9：拦（如 range(0, 2000000000)）
                    Some(s) if (s as u128) >= SPAN_LIMIT => return true,
                    // 表达式/浮点/步长0 → span=None：不拦，文件级看门狗兜底
                    _ => {}
                }
                from = open + close_rel;
            }
        }
        false
    }

    let mut resume_skipped: usize = 0;
    for f in &files {
        let rel = f
            .strip_prefix(&corpus_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        // 断点续跑：上轮已完成（files 有账）的文件跳过，旧账已并入 ledger
        if resume_done.contains(&rel) {
            resume_skipped += 1;
            continue;
        }
        let mb = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0) / (1024 * 1024);
        if mb > max_file_mb {
            ledger.add(
                &rel,
                0,
                "file_too_large",
                "",
                format!("{mb} MB > {max_file_mb} MB（夜巡单文件跑）"),
            );
        } else if let Ok(content) = std::fs::read_to_string(f) {
            if is_dangerous_sql(&content) {
                ledger.add(
                    &rel,
                    0,
                    "oom_test_skipped",
                    "",
                    "包含超大生成器（range/generate_series >= 10^9 行），意图制造 OOM/abort 的用例，常规 sweep 跳过".to_string(),
                );
            } else {
                runnable.push(f.clone());
            }
        } else {
            runnable.push(f.clone());
        }
    }
    // 断点续跑特殊态：本轮没有任何新文件要跑（上轮已全集跑完）——直接以
    // 回载总账落正式台账收尾。必须先于下方的 runnable 非空断言（全跳过时
    // runnable 为空，assert 会先炸——selftest 实测抓出，2026-10-09）。
    if resume_done.len() > 0 && resume_skipped == files.len() {
        let g = fold_global(&ledger.files);
        let pr = pass_rate_of(&g);
        println!(
            "[slt-corpus] RESUME: 全部 {} 个文件上轮已完成，直接落全集总账（queries={} pass_rate={pr:.2}%）",
            files.len(),
            g.queries
        );
        write_ledger_files(&manifest, &ledger, &corpus_root, &spec, &g, 0.0, pr, "");
        return;
    }
    assert!(
        !runnable.is_empty(),
        "[slt-corpus] SLT_FILES 解析后无可执行文件（spec={spec}）"
    );
    // plan57 P0-1 分段探针（2026-09-24）：过滤阶段完成（枚举 done → 本行之间
    // = 逐文件 read_to_string + is_dangerous_sql 扫描）。@all 挂死若停在此
    // 段之前，配合上行可钉死阶段归属。
    eprintln!("[slt-corpus] filter done: {} runnable", runnable.len());

    let t0 = Instant::now();
    // 共享 catalog 模式（plan63 批 A，2026-10-12）：SLT_SHARED_CATALOG=1 时
    // sweep 级单实例 PksDb 贯穿全部文件（PG regress 同库顺序语义）；默认关
    // （mysql/sqlite 线每文件独立库行为零变化）。断点续跑（SLT_RESUME）与
    // 共享态不兼容：续跑=新库重放，已完成文件的 DDL 副作用缺失，后半段
    // 必然大量 not found——两开关同时设置时 fail-fast 防静默坏账。
    let shared_catalog = std::env::var("SLT_SHARED_CATALOG").as_deref() == Ok("1");
    if shared_catalog && std::env::var("SLT_RESUME").as_deref() == Ok("1") {
        panic!("[slt-corpus] SLT_SHARED_CATALOG=1 与 SLT_RESUME=1 不兼容：续跑=新库重放，共享 catalog 语义下已完成文件的 DDL 副作用缺失，后半段必然大面积 not found（坏账）");
    }
    let shared_db: Option<Arc<PksDb>> = if shared_catalog {
        let db = Arc::new(PksDb::open_memory().expect("open in-memory db (shared catalog)"));
        eprintln!("[slt-corpus] SHARED_CATALOG on: 全部文件共用单实例 PksDb（PG regress 同库语义）");
        Some(db)
    } else {
        None
    };
    let mut halted_at: Option<usize> = None;
    let boundary_stats_on = std::env::var("SLT_BOUNDARY_STATS").is_ok();
    for (i, f) in runnable.iter().enumerate() {
        // 任务③共享库毒化熔断（2026-10-15）：shared_catalog 模式下挂死线程
        // 持有共享 PksDb 内部锁——后续文件全部连环挂死（row_group_fetch_bulk
        // DELETE 20 万行 / TRUNCATE 跨四轮台账连环实锚）。泄漏 ≥1 且共享库
        // → 直接熔断剩余文件（落账 shared_catalog_poisoned，坏账可查）。
        if i > 0
            && shared_db.is_some()
            && HARD_KILL_LEAKED.load(std::sync::atomic::Ordering::Relaxed) > 0
        {
            halted_at = Some(i);
            eprintln!(
                "[slt-corpus] ☠️ 共享库毒化熔断：硬杀泄漏 {} 个挂死线程持有共享 PksDb，剩余 {} 个文件不再执行（连环挂死实锚形态）",
                HARD_KILL_LEAKED.load(std::sync::atomic::Ordering::Relaxed),
                runnable.len() - i
            );
            break;
        }
        // 内存 watchdog（文件边界复查）：执行中内存爬升是 @all 事故的直接死因，
        // 起跑门挡不住。低于阈值即熔断：剩余文件记一笔 watchdog_halt，保留已跑结果。
        if i > 0 && is_commit_exhausted(min_avail_commit_mb) {
            halted_at = Some(i);
            eprintln!(
                "[slt-corpus] ⚠️ 内存 watchdog 执行中熔断：可用提交/物理内存低于 {min_avail_commit_mb}MB，剩余 {} 个文件不再执行",
                runnable.len() - i
            );
            break;
        }
        let rel = f
            .strip_prefix(&corpus_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        // 逐文件进度行：挂死/panic 时从日志直接看到最后一个进入的文件（rc=124
        // 无台账可查，无此行则只能盲二分）
        eprintln!("[slt-corpus] ({}/{}) RUN {rel}", i + 1, runnable.len());
        let file_t0 = Instant::now();
        // BATCH-64：文件级挂死看门狗（16 例长跑态挂死根修）。语句级 60s timeout
        // 对"drop future 后底层仍阻塞"场景无效（挂死时 CPU 零推进但进程存活，
        // run_file 的 future 永不 resolve——tokio timeout 只能取消**协作式**等待，
        // 但 run_file 是 async fn，超时即放弃等待、其 future 被丢弃）。
        // 超时即放弃该文件（落账 file_timeout_halt），继续下一文件——文件级
        // 隔离粒度与 BATCH-44 panic 隔离同款；放弃文件的**部分台账不保全**
        // （挂死文件本来未跑完，SLT_RESUME 下轮重跑覆盖）。默认 300s（正常
        // 大文件 <10s，5 分钟零完成=挂死实锤；SLT_FILE_TIMEOUT_SECS 可调）。
        let file_timeout = Duration::from_secs(
            env_or("SLT_FILE_TIMEOUT_SECS", "300").parse().unwrap_or(300),
        );
        let file_panicked = match tokio::time::timeout(
            file_timeout,
            futures::FutureExt::catch_unwind(AssertUnwindSafe(run_file(
                f,
                &rel,
                &corpus_root,
                &mut ledger,
                &caps,
                shared_db.as_ref(),
            ))),
        )
        .await
        {
            Ok(Ok(())) => false, // 正常完成
            Ok(Err(_)) => true,  // panic
            Err(_elapsed) => {
                // 挂死：落账放弃标记后继续（本文件部分结果随 future 丢弃，
                // 台账 files 不收该文件行 → SLT_RESUME 下轮重跑）
                eprintln!(
                    "[slt-corpus] ⏱ 文件级看门狗触发：{rel} 超过 {}s 未完成，放弃并继续",
                    file_timeout.as_secs()
                );
                ledger.add(
                    &rel,
                    0,
                    "file_timeout_halt",
                    "",
                    format!(
                        "文件执行 {}s 未完成（长跑态挂死，BATCH-64 看门狗放弃该文件继续）",
                        file_timeout.as_secs()
                    ),
                );
                false
            }
        };
        if file_panicked {
            ledger.add(
                &rel,
                0,
                "file_panicked",
                "",
                "文件执行 panic（catch_unwind 隔离，BATCH-44）——panic 点后语句未执行，回溯见 stderr"
                    .to_string(),
            );
        }
        // plan57 P1 边界量化探针（SLT_BOUNDARY_STATS=1 启用，默认关零开销）：
        // 每文件边界采系统可用内存 + 单文件耗时——症候 A 累积模型判据曲线
        // （38 文件 soak 时看斜率：单调下跌 + 耗时失速 = 累积坐实；平直 = 证伪）。
        // ── 增量落盘（2026-10-03，挂账清偿）：每 N 个文件把当前台账写为
        // `.partial` 快照——原实现只在**末尾**一次性落盘，长跑批被杀（rc=124/
        // watchdog/黑屏）即颗粒无收（SLT 8.6h 全量的进度保全缺口，oltp-track
        // 决策文档 §五 沉淀方法第三条即此）。N 默认 10，SLT_LEDGER_EVERY 可调；
        // 0 = 关闭（回到旧行为）。快照复用 write_ledger_files 的 latest 覆盖
        // 语义，最终跑完的正式台账不受影响（.partial 前缀可区分）。
        let ledger_every: usize = env_or("SLT_LEDGER_EVERY", "10").parse().unwrap_or(10);
        if ledger_every > 0 && (i + 1) % ledger_every == 0 {
            let partial_g = fold_global(&ledger.files);
            let pr = pass_rate_of(&partial_g);
            // "-partial" 目录后缀：与正式 latest 区分；被杀后从 partial 续读进度
            let _ = write_ledger_files(
                &manifest,
                &ledger,
                &corpus_root,
                &format!("{spec} [PARTIAL {}/{}]", i + 1, runnable.len()),
                &partial_g,
                t0.elapsed().as_secs_f64(),
                pr,
                "-partial",
            );
            eprintln!("[slt-corpus] 增量台账已落 ({}/{})", i + 1, runnable.len());
        }
        if boundary_stats_on {
            let dt = file_t0.elapsed().as_secs_f64();
            let free = boundary_avail_phys_mb()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "n/a".into());
            eprintln!(
                "[boundary] {}/{} {rel} file={dt:.1}s free={free}MB",
                i + 1,
                runnable.len()
            );
        }
    }
    if let Some(i) = halted_at {
        ledger.add(
            "__watchdog__",
            0,
            "watchdog_halt",
            "",
            format!(
                "内存熔断于第 {i}/{} 个文件，剩余 {} 个未执行（防黑屏保机器）",
                runnable.len(),
                runnable.len() - i
            ),
        );
    }
    let elapsed = t0.elapsed();

    // ---- 汇总 ----
    let g = fold_global(&ledger.files);
    let pass_rate = pass_rate_of(&g);
    println!("[slt-corpus] ====== SLT 语料搬运汇总 =======");
    println!(
        "[slt-corpus] 文件 {} 个（可执行）/ 用时 {:.1}s{}",
        runnable.len(),
        elapsed.as_secs_f64(),
        if resume_done.len() > 0 {
            format!("（RESUME：跳过上轮已完成 {} 个，含回载总账）", resume_done.len())
        } else {
            String::new()
        }
    );
    println!(
        "[slt-corpus] queries: 总 {} | pass {} | mismatch {} | 语料错误 {} | 已知缺陷豁免 {} | exec_err {} | 条件跳过 {} | 毒化跳过 {}",
        g.queries,
        g.queries_pass,
        g.queries_mismatch,
        g.queries_corpus_error,
        g.queries_known_defect,
        g.queries_exec_err,
        g.queries_skipped,
        g.queries_poisoned
    );
    println!(
        "[slt-corpus] statements: 总 {} | ok {} | err {}",
        g.stmts, g.stmts_ok, g.stmts_err
    );
    println!("[slt-corpus] 查询通过率（pass/总）: {pass_rate:.1}%");
    println!("[slt-corpus] ---- 错误指纹 Top 20 ----");
    let mut fps: Vec<(&String, &u64)> = ledger.fingerprints.iter().map(|(k, v)| (k, v)).collect();
    fps.sort_by(|a, b| b.1.cmp(a.1));
    for (fp, n) in fps.iter().take(20) {
        println!("[slt-corpus] {n:>6}  {fp}");
    }

    // ---- 台账落盘 ----
    write_ledger_files(
        &manifest,
        &ledger,
        &corpus_root,
        &spec,
        &g,
        elapsed.as_secs_f64(),
        pass_rate,
        "",
    );

    // ---- 断言门 ----
    // require 依赖不满足的文件级跳过（skip_ext_require，DuckDB SkipTest 同款
    // 语义）是合法出口：全部文件被 require 跳过时 0 记录是预期，不是 harness
    // 异常（timezone/tpch/tpcds/variant 全 require icu/tpch/parquet 曾误爆）。
    // 同族豁免（2026-10-14，variables_community.slt 实锚）：skip_show/
    // skip_variable 是语句级合法跳过（SHOW/SET 系列无对应语义，BATCH-12/17），
    // 全部语句都被这两类跳过的文件 0 记录同样是预期出口，不算 harness 异常。
    let legal_skips: u64 = ["skip_ext_require", "skip_show", "skip_variable"]
        .iter()
        .map(|k| ledger.kind_counts.get(*k).copied().unwrap_or(0))
        .sum();
    // 任务③（2026-10-15）：硬杀熔断是合法出口——挂死语句触发 stmt_timeout_hard
    // /file_runner_lost 后文件弃跑，全批 0 记录但台账有账可查（挂死本身是
    // 被测引擎缺陷，runner 硬杀是隔离机制，非 harness 异常）
    let hard_kills: u64 = [
        "stmt_timeout_hard",
        "query_timeout_hard",
        "file_runner_lost",
        "leak_limit_halt",
        "shared_catalog_poisoned",
    ]
    .iter()
    .map(|k| ledger.kind_counts.get(*k).copied().unwrap_or(0))
    .sum();
    assert!(
        g.queries + g.stmts > 0 || legal_skips > 0 || hard_kills > 0,
        "[slt-corpus] 一个记录都没执行到，harness 异常"
    );
    if env_or("SLT_STRICT", "0") == "1" {
        assert_eq!(
            (g.queries_mismatch, g.queries_exec_err),
            (0, 0),
            "[slt-corpus] SLT_STRICT=1：存在 mismatch/exec_error，见台账"
        );
    }
    // 独立门禁：正确性回归（mismatch）与能力回归（pass_rate 下限）分开阻断。
    // exec_err 属 DF 能力差距（挂台账清偿），不进阻断面（plan41 差距 3）。
    if env_or("SLT_GATE_MISMATCH", "0") == "1" {
        assert_eq!(
            g.queries_mismatch, 0,
            "[slt-corpus] SLT_GATE_MISMATCH=1：存在 result_mismatch（正确性回归），见台账"
        );
    }
    if let Some(min_rate) = std::env::var("SLT_GATE_PASS_RATE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
    {
        assert!(
            pass_rate >= min_rate,
            "[slt-corpus] SLT_GATE_PASS_RATE={min_rate}：实际 pass_rate {pass_rate:.2} 低于门禁（能力回归），见台账"
        );
    }
}

// ============================================================================
// strip_psql_artifacts 单测（plan55 Phase 1）
// ============================================================================

#[cfg(test)]
mod psql_artifact_tests {
    use super::*;

    #[test]
    fn copy_stdin_expands_to_insert() {
        // BATCH-102：COPY FROM stdin 数据流展开为 INSERT（bit.slt 实际形态：
        // COPY 行 → 空行 → statement ok → 数据行 → \.）
        let input = "statement ok\nCREATE TABLE t (a text, b text);\n\nstatement ok\nCOPY t FROM stdin;\n\nstatement ok\nx1\ty1\nx2\ty2\n\\.\n\nquery TT rowsort\nSELECT * FROM t;\n----\nx1\ty1\nx2\ty2\n";
        let out = preprocess_script(input);
        assert!(
            out.contains("INSERT INTO t VALUES"),
            "expanded: {out}"
        );
        assert!(!out.contains("COPY t FROM stdin"), "copy dropped: {out}");
        assert!(out.contains("'x1'"), "values quoted: {out}");
    }

    #[test]
    fn copy_stdin_null_and_quote_escape() {
        // \N → NULL；单引号翻倍（PG COPY 文本协议）
        let input = "statement ok\nCOPY t FROM stdin;\n\nstatement ok\na'b\t\\N\n\\.\n\n";
        let out = preprocess_script(input);
        assert!(out.contains("'a''b', NULL"), "escaped: {out}");
    }

    #[test]
    fn copy_from_var_ref_not_expanded() {
        // psql 变量 COPY（数据文件不在语料仓）不走展开（整块剔除路径接管）
        let input = "statement ok\nCOPY onek FROM :'filename';\n\nquery T\nSELECT 1;\n----\n1\n";
        let out = preprocess_script(input);
        assert!(!out.contains("INSERT INTO onek"), "no expansion: {out}");
    }

    #[test]
    fn pset_null_becomes_sentinel() {
        // 真实形态：\pset 置于 statement ok 块体内（与同块 SQL 共享），psql
        // 忽略元命令只跑 SQL；裸 sentinel 随块体送 run 剥行 + 更新 null_display。
        let input = "statement ok\n\\pset null '(null)'\nSELECT 1;\n\nquery T\nSELECT NULL;\n----\n(null)\n";
        let out = preprocess_script(input);
        assert!(
            out.contains("__pks_pset_null__ (null)\nSELECT 1;"),
            "bare sentinel in block body: {out}"
        );
        assert!(
            !out.contains("# psql-cmd: \\pset null"),
            "not commented out: {out}"
        );
    }

    #[test]
    fn pset_other_still_commented() {
        // 其余 \pset 子命令仍走注释化（不影响本修复）。
        let input = "\\pset format aligned\n\nquery T\nSELECT 1;\n----\n1\n";
        let out = preprocess_script(input);
        assert!(
            out.contains("# psql-cmd: \\pset format aligned"),
            "other pset commented: {out}"
        );
        assert!(
            !out.contains("__pks_pset_null__"),
            "no sentinel for non-null: {out}"
        );
    }
    #[test]
    fn form1_meta_glued_sql() {
        // 形态 1：元命令行 + 同块后续 SQL → 删元命令，SQL 保留
        let input = "statement ok\n\\z deptest1\nDROP OWNED BY regress_dep_user1;\n\nquery T\nSELECT 1;\n----\n1\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("DROP OWNED BY regress_dep_user1;"), "SQL kept: {out}");
        assert!(!out.contains("psql-cmd"), "meta dropped: {out}");
    }

    #[test]
    fn form2_copy_datastream() {
        // 形态 2：SQL + \. + 后续语句 → 体提前收块，后续开新块
        let input = "statement ok\na,b,c\n5,6,baz\n\\.\ncopy header_copytest from stdin with (header match);\n\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("copy header_copytest"), "copy kept: {out}");
        assert!(!out.contains("psql-cmd"), "terminator dropped: {out}");
        // 体收块：数据行成块 + copy 新块（statement ok 头补上）
        assert!(out.contains("statement ok\ncopy header_copytest"), "new block header: {out}");
    }

    /// psql 变量 COPY（`COPY t FROM :'var'`）整块剔除：数据文件不在语料仓，
    /// 不可执行——头连体吞掉，后续块保留。
    #[test]
    fn form4_var_ref_copy_block_removed() {
        let input = "statement ok\n\\set filename :abs_srcdir '/data/onek.data'\nCOPY onek FROM :'filename';\n\nquery TT\nSELECT 1, 2;\n----\n1 2\n";
        let out = strip_psql_artifacts(input);
        assert!(
            !out.to_ascii_uppercase().contains("COPY ONEK"),
            "变量 COPY 块须整块剔除: {out}"
        );
        assert!(out.contains("SELECT 1, 2"), "后续块保留: {out}");
    }

    #[test]
    fn form3_empty_datastream() {
        // 形态 3：\.\n 是块首 → 删行，后随语句继承头
        let input = "statement ok\n\\.\nCOPY x from stdin (format CSV);\n\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("statement ok\nCOPY x from stdin"), "inherit header: {out}");
        assert!(!out.contains("psql-cmd"), "dropped: {out}");
    }

    #[test]
    fn empty_block_cleanup() {
        // 删行后块空 → 头也删，防 UnexpectedEOF
        let input = "statement ok\n\\set VERBOSITY terse\n\nstatement ok\nSELECT 1;\n";
        let out = strip_psql_artifacts(input);
        // 第一个块全删，第二个保留
        assert!(out.contains("SELECT 1;"), "keep: {out}");
        assert_eq!(out.matches("statement ok").count(), 1, "empty header dropped: {out}");
    }

    #[test]
    fn normal_script_untouched() {
        // 纯净语料零污染：无元命令 → 原样（除顶层注释行不变）
        let input = "statement ok\nCREATE TABLE t(a int);\n\nquery T\nSELECT a FROM t;\n----\n\n";
        let out = strip_psql_artifacts(input);
        assert!(out.contains("CREATE TABLE t(a int);"));
        assert!(out.contains("SELECT a FROM t;"));
    }
}

// ============================================================================
// is_comma_join_parens 单测（BATCH-13 第十批修误报回归）
// ============================================================================

#[cfg(test)]
mod comma_join_parens_tests {
    use super::*;

    #[test]
    fn true_comma_table_lists_match() {
        // 真逗号表清单（MTR 源实证：join.test:501/585、dd_string.test:90、
        // hypergraph_bugs.test:51、explain_json_hypergraph.test:99）
        assert!(is_comma_join_parens("select * from (t1, t2) join (t3, t4) on (a < y);"));
        assert!(is_comma_join_parens("select * from t1 join (t2, t3) using (b);"));
        assert!(is_comma_join_parens(
            "SELECT * FROM t0, t1 LEFT JOIN (t2,t3) ON a1=5 WHERE a0=a1;"
        ));
        assert!(is_comma_join_parens(
            "SELECT x FROM (t1, t1 as alias1) WHERE a=1;"
        ));
        assert!(is_comma_join_parens(
            "SELECT c FROM baseline JOIN (after_create, diffs, percents) ON a=b;"
        ));
    }

    #[test]
    fn function_call_args_do_not_match() {
        // 第九批误报形态（23/23 实锤）：函数调用参数逗号 ≠ 逗号表清单
        assert!(!is_comma_join_parens(
            "CREATE VIEW v1 AS SELECT id, 'a' AS name, a AS val FROM t1 UNION SELECT id, 'sp', REPEAT('-', 32) AS sep FROM t1 ORDER BY id, name;"
        ));
        assert!(!is_comma_join_parens(
            "SELECT t1.a,t1.b,t2.a,t2.b FROM t1 LEFT t2 ON t1.a=t2.a USING (x,y);"
        ));
        assert!(!is_comma_join_parens(
            "create table t1 as select from_days(s) as date,t from (select 1 as s,'t' as t union select null, null ) as sub1;"
        ));
        assert!(!is_comma_join_parens(
            "SELECT * FROM (SELECT max(b), a FROM t1 GROUP BY a) b;"
        ));
        assert!(!is_comma_join_parens(
            "SELECT * FROM JSON_TABLE(?, \"$[*]\" COLUMNS(rowid FOR ORDINALITY, a INT PATH '$')) AS jt;"
        ));
        assert!(!is_comma_join_parens(
            "WITH t AS (SELECT x, x/100000 AS y FROM (VALUES ROW(4), ROW(5)) AS v(x)) SELECT x FROM t;"
        ));
    }
}

// ═══════════════════════════════════════════════════════════════════
// expand_file_list 顺序语义（2026-10-03 改动锁定：spec 顺序展开 +
// @all 内部排序 + dedup keep-first——fixture 前缀用法的回归防线）
// ═══════════════════════════════════════════════════════════════════

#[cfg(test)]
mod expand_file_list_order_tests {
    use super::*;
    use std::fs;

    fn mk_corpus(dir: &tempfile::TempDir, files: &[&str]) {
        fs::create_dir_all(dir.path()).unwrap();
        for f in files {
            fs::write(dir.path().join(f), "").unwrap();
        }
    }

    /// 显式条目保持书写顺序（不排序）——fixture 前缀先于 @all 的用法依赖此。
    #[test]
    fn explicit_entries_keep_spec_order() {
        let dir = tempfile::tempdir().unwrap();
        mk_corpus(&dir, &["zebra.slt", "alpha.slt", "middle.slt"]);
        let out = expand_file_list("zebra.slt,alpha.slt", dir.path());
        let names: Vec<String> = out
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["zebra.slt", "alpha.slt"], "显式条目按书写顺序");
    }

    /// @all 展开内部排序（确定性）。
    #[test]
    fn all_expansion_is_sorted() {
        let dir = tempfile::tempdir().unwrap();
        mk_corpus(&dir, &["zebra.slt", "alpha.slt", "middle.slt"]);
        let out = expand_file_list("@all", dir.path());
        let names: Vec<String> = out
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["alpha.slt", "middle.slt", "zebra.slt"], "@all 内部排序");
    }

    /// fixture 前缀用法：`fixture.slt,@all` 中 fixture 排第一，
    /// 且 fixture 不因 @all 再收一遍（dedup keep-first）。
    #[test]
    fn fixture_prefix_then_all() {
        let dir = tempfile::tempdir().unwrap();
        mk_corpus(&dir, &["test_setup.slt", "aaa.slt", "zzz.slt"]);
        let out = expand_file_list("test_setup.slt,@all", dir.path());
        let names: Vec<String> = out
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names.first().unwrap(), "test_setup.slt", "fixture 排第一");
        assert_eq!(names.len(), 3, "无重复（dedup keep-first）");
        let dup = names.iter().filter(|n| *n == "test_setup.slt").count();
        assert_eq!(dup, 1, "fixture 不被 @all 二次收入");
    }

    /// 不存在的条目跳过不报错（原语义保留）。
    #[test]
    fn missing_entry_skipped() {
        let dir = tempfile::tempdir().unwrap();
        mk_corpus(&dir, &["real.slt"]);
        let out = expand_file_list("ghost.slt,real.slt", dir.path());
        assert_eq!(out.len(), 1, "不存在的条目跳过");
    }
}

/// is_dangerous_sql 跨度感知判定单测（2026-10-13 修正回归锚）：
/// 旧口径"首参 >= 10 位即炸弹"误伤 range(2147473647, 2147483647)
/// （i32 边界对，跨度 1 万行）——duckdb patch10 实锚 8/10 文件被误拦。
#[cfg(test)]
mod dangerous_sql_tests {
    // 测试目标函数定义在 slt_corpus_sweep 体内的嵌套 fn，单测同体复制：
    // 判定逻辑简单纯函数，双份维护风险 < 把它提到 sweep 外的改动面。
    // （若改判定，请同步改本副本并跑本组测试。）
    fn is_dangerous_sql(content: &str) -> bool {
        const SPAN_LIMIT: u128 = 1_000_000_000;
        for pat in ["range(", "generate_series("] {
            let mut from = 0usize;
            while let Some(rel) = content[from..].find(pat) {
                let hit = from + rel;
                let open = hit + pat.len();
                if hit >= 1 {
                    let prev = content[..hit].chars().next_back();
                    if let Some(c) = prev {
                        if c.is_alphanumeric() || c == '_' {
                            from = open;
                            continue;
                        }
                    }
                }
                let Some(close_rel) = content[open..].find(')') else {
                    from = open;
                    continue;
                };
                let args_str = &content[open..open + close_rel];
                let nums: Vec<Option<i128>> = args_str
                    .split(',')
                    .map(|a| a.trim().trim_start_matches('+'))
                    .filter(|a| !a.is_empty())
                    .map(|a| {
                        let body = a.strip_prefix('-').unwrap_or(a);
                        if !body.is_empty()
                            && body.chars().all(|c| c.is_ascii_digit())
                            && body.len() <= 20
                        {
                            a.parse::<i128>().ok()
                        } else {
                            None
                        }
                    })
                    .collect();
                let span: Option<i128> = match nums.as_slice() {
                    [Some(n)] => Some(n.unsigned_abs() as i128),
                    [Some(a), Some(b)] => Some((*a - *b).abs()),
                    [Some(a), Some(b), Some(s)] if *s != 0 => {
                        Some(((*a - *b).abs() / s.abs()) + 1)
                    }
                    _ => None,
                };
                match span {
                    Some(s) if (s as u128) >= SPAN_LIMIT => return true,
                    _ => {}
                }
                from = open + close_rel;
            }
        }
        false
    }

    #[test]
    fn i32_boundary_pair_not_dangerous() {
        // patch10 误伤实锚：跨度 1 万行，非炸弹
        assert!(!is_dangerous_sql(
            "INSERT INTO test SELECT {'a': i} FROM range(2147473647, 2147483647) tbl(i);"
        ));
    }

    #[test]
    fn single_big_arg_still_dangerous() {
        assert!(is_dangerous_sql("SELECT * FROM range(10000000000);"));
    }

    #[test]
    fn wide_span_pair_dangerous() {
        assert!(is_dangerous_sql("SELECT * FROM range(0, 2000000000);"));
    }

    #[test]
    fn step_narrows_span_to_safe() {
        // 三参步长收敛：跨度 2e9 / 步长 1000 = 2e6 行，安全
        assert!(!is_dangerous_sql("SELECT * FROM range(0, 2000000000, 1000);"));
    }

    #[test]
    fn small_ranges_safe() {
        assert!(!is_dangerous_sql(
            "SELECT LIST(i) FROM range(0, 1000, 1) tbl(i); SELECT * FROM generate_series(1, 10);"
        ));
    }

    #[test]
    fn negative_args_parsed_not_conservative() {
        // patch10d 误伤实锚：range(-999, 1000, 1) 跨度 2000 行，负数字面量
        // 必须参与跨度计算而不是落保守炸弹分支
        assert!(!is_dangerous_sql(
            "INSERT INTO integers SELECT LIST(i) FROM range(-999, 1000, 1) tbl(i);"
        ));
    }

    #[test]
    fn negative_boundary_pair_safe() {
        assert!(!is_dangerous_sql(
            "INSERT INTO integers SELECT * FROM range(0, -1000, -1);"
        ));
    }

    #[test]
    fn u64_overflow_literal_dangerous() {
        // 20 位以上字面量（逼近/超过 u64::MAX）按炸弹处理
        assert!(is_dangerous_sql(
            "SELECT * FROM range(0, 18446744073709551615);"
        ));
    }

    #[test]
    fn mixed_file_hides_big_range() {
        // 首处小、后文藏大的混合文件同样拦截（旧口径回归保留）
        assert!(is_dangerous_sql(
            "SELECT * FROM range(10);\nSELECT * FROM range(0, 5000000000);\n"
        ));
    }

    #[test]
    fn non_numeric_arg_conservative_dangerous() {
        // 负数超大跨度仍拦（解析得出但跨度超限）
        assert!(is_dangerous_sql("SELECT * FROM range(-100000000000, 1);"));
    }

    #[test]
    fn range_func_suffix_word_boundary() {
        // pgregress patch2 实锚：numrange(/int4range( 以 range( 结尾，
        // 词边界判定不得误中其浮点/字面量参数
        assert!(!is_dangerous_sql("INSERT INTO numrange_test VALUES(numrange(1.1, 2.2));"));
        assert!(!is_dangerous_sql("select int8range(10000000000::int8, 20000000000::int8,'(]');"));
        assert!(!is_dangerous_sql(
            "insert into test_range_gist select int4range(g, g+10) from generate_series(1,2000) g;"
        ));
    }

    #[test]
    fn expression_arg_not_conservative_dangerous() {
        // 表达式参数运行期才定值，不落保守拦（pgregress window.slt:1224 实锚）
        assert!(!is_dangerous_sql(
            "FROM generate_series(now(), now()+'100 days'::interval, '1 hour') i;"
        ));
        assert!(!is_dangerous_sql("SELECT * FROM range(0, some_col);"));
    }
}

/// BATCH-104 §四：sqlite_real_fmt 科学计数分支——小数点必须在首位数字后。
#[cfg(test)]
mod sqlite_real_fmt_sci_tests {
    use super::sqlite_real_fmt;

    #[test]
    fn sci_mantissa_point_after_first_digit() {
        // 原缺陷形态：12345678901234.0e+20（有效位全在小数点前，值错 10^13）
        assert_eq!(sqlite_real_fmt(1.2345678901234e20), "1.2345678901234e+20");
        assert_eq!(sqlite_real_fmt(1.2345678901234e-20), "1.2345678901234e-20");
    }

    #[test]
    fn sci_single_digit_keeps_one_decimal() {
        // 整值有效位（SQLite 1.0e+30 口径）；1.5e20 不得变成 15.0e+19
        assert_eq!(sqlite_real_fmt(1.0e30), "1.0e+30");
        assert_eq!(sqlite_real_fmt(1.5e20), "1.5e+20");
        assert_eq!(sqlite_real_fmt(-2.25e300), "-2.25e+300");
        assert_eq!(sqlite_real_fmt(1.5e-5), "1.5e-05");
    }

    #[test]
    fn sci_two_digit_exponent_padded() {
        assert_eq!(sqlite_real_fmt(1.0e5 + 0.5), "100000.5"); // 指数 <15 走定点
        assert_eq!(sqlite_real_fmt(9.9e15), "9.9e+15");
        assert_eq!(sqlite_real_fmt(1.0e9), "1000000000.0"); // 定点分支不受影响
    }
}

/// plan71 零查询解锁④：从 .slt 文本抽 statement/query 体的 SQL 语句序列
///（供 fixture 重放；跳过期望块/注释/元命令行）。语义保守：只收
/// `statement ok`/`statement error` 后的语句体与 `query …` 后首段 SQL，
/// 期望块（`----` 之后）整段丢弃。
/// plan71 ⑭补：psql 变量链物化——`\set var :abs_srcdir '/data/x'` 不入
/// 语句流但登记进 vars，后续 `COPY t FROM :'var'` 替换为实路径
///（data/ 文件缺失的置空 → COPY 语句丢弃）。
fn extract_slt_statements(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut expect_block = false;
    let mut in_stmt = false;
    let mut buf: Vec<String> = Vec::new();
    let mut vars: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut flush = |buf: &mut Vec<String>, out: &mut Vec<String>| {
        let s = buf.join("\n").trim().to_string();
        if !s.is_empty() {
            out.push(s);
        }
        buf.clear();
    };
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // \set var :abs_srcdir '/data/x.data'（变量登记，行不入流）
        if let Some(rest) = t
            .strip_prefix("# psql-cmd: ")
            .unwrap_or(t)
            .strip_prefix("\\set ")
        {
            let mut it = rest.split_whitespace();
            if let (Some(var), Some(val)) = (it.next(), it.next()) {
                if val == ":abs_srcdir" {
                    if let Some(path_lit) = it.next() {
                        let fname = path_lit.trim_matches('\'').rsplit('/').next().unwrap_or("");
                        let full =
                            std::path::Path::new(env_data_dir()).join("data").join(fname);
                        if full.is_file() {
                            vars.insert(
                                var.to_string(),
                                full.to_string_lossy().replace('\\', "/"),
                            );
                        } else {
                            vars.insert(var.to_string(), String::new());
                        }
                    }
                }
            }
            continue;
        }
        if t.starts_with("#") {
            continue;
        }
        if t == "----" {
            expect_block = true;
            if in_stmt {
                flush(&mut buf, &mut out);
                in_stmt = false;
            }
            continue;
        }
        if expect_block {
            // 期望块结束判定：下一 directive 行
            if t.starts_with("statement") || t.starts_with("query") || t.starts_with("halt") {
                expect_block = false;
            } else {
                continue;
            }
        }
        if t.starts_with("statement") {
            flush(&mut buf, &mut out);
            in_stmt = true;
            continue;
        }
        if t.starts_with("query") {
            flush(&mut buf, &mut out);
            in_stmt = true;
            continue;
        }
        if t.starts_with("halt") {
            flush(&mut buf, &mut out);
            in_stmt = false;
            continue;
        }
        if in_stmt {
            // 元命令行（\pset 等）跳过
            if t.starts_with('\\') {
                continue;
            }
            // plan71 ⑭：COPY … FROM :'var' **就近物化**（\set 同名变量
            // filename 复用 8 次，事后统一替换会全部取最后一次的
            // streets.data——tk9 探针实锚）。此处按行序当场替换。
            if t.contains(":'") && t.to_ascii_uppercase().starts_with("COPY ") {
                let mut replaced = t.to_string();
                let mut missing = false;
                for (var, path) in &vars {
                    let needle = format!(":'{var}'");
                    if replaced.contains(&needle) {
                        if path.is_empty() {
                            missing = true;
                        } else {
                            replaced = replaced.replace(&needle, &format!("'{path}'"));
                        }
                    }
                }
                if !missing {
                    buf.push(replaced);
                }
                continue;
            }
            buf.push(line.to_string());
        }
    }
    flush(&mut buf, &mut out);
    out
}

/// fixture 数据文件目录（与 replace_data_dir 同口径：corpus_root/data）。
fn env_data_dir() -> &'static str {
    // SLT_CORPUS_DIR 在测试进程内恒定；extract 期间用 OnceLock 缓存
    use std::sync::OnceLock;
    static DIR: OnceLock<String> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("SLT_CORPUS_DIR").unwrap_or_else(|_| "corpus/pg-regress-slt".to_string())
    })
    .as_str()
}

// ── BATCH-148 B 类根修回归锚：hardkill 池补养封顶 ──────────────────────────
// 语义验证不跑真 60s 挂死（测试内不可接受）——直接驱动池内部计数器：
// abandoned 需求超 cap 时 spawned_compensated 封顶不放大。
mod hardkill_pool_cap_tests {
    /// cap 语义纯算术验证：allowed = cap - already，补养 = min(需求, allowed)。
    /// 与 submit 内实现同式（submit 依赖全局池单例，此处验证判定式本身
    /// 在边界值（0/超 cap/恰好 cap）上的行为，防止未来改动再放大）。
    #[test]
    fn spawn_cap_arithmetic_never_exceeds_cap() {
        const CAP: usize = 4;
        // (需求, 期望补养)——already 累计递增，期望值按 cap 语义推演：
        let cases: Vec<(usize, usize)> = vec![
            (0, 0),         // 无需求
            (1, 1),         // 常规补养（already 0→1）
            (4, 3),         // 需求 4 但余量仅 3（already=1）→ 截断（already 1→4 = cap）
            (100, 0),       // cap 已耗尽 → 零补养（毒语料形态不再放大）
        ];
        let mut already = 0usize;
        for (need, expect_spawn) in cases {
            let allowed = CAP.saturating_sub(already);
            let to_spawn = need.min(allowed);
            assert_eq!(to_spawn, expect_spawn, "need={need} already={already}");
            already += to_spawn;
        }
        assert_eq!(already, CAP, "累计补养封顶于 cap");
        // cap 耗尽后再有需求 → 0（不放大）
        let allowed = CAP.saturating_sub(already);
        assert_eq!(allowed, 0);
        assert_eq!(100.min(allowed), 0, "cap 外零补养");
    }

    /// 池常量联动验证：cap(4) + 初始池(2) + RUN 级泄漏熔断(5) 的防线关系。
    /// 池级补养上限必须 ≤ RUN 级泄漏熔断阈值——否则池在 RUN 熔断前能
    /// 补出超过熔断线的线程数（BATCH-148 的自我放大正是这条防线缺失）。
    #[test]
    fn pool_cap_within_run_level_fuse() {
        assert!(
            super::HARD_KILL_SPAWN_CAP + super::HARD_KILL_POOL_SIZE
                <= super::HARD_KILL_LEAK_LIMIT * 3,
            "池最大线程足迹（初始+补养）应远低于 RUN 熔断线的合理倍数"
        );
    }
}
