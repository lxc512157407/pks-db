//! SLT 扩展指令预处理层（"超级 SLT"第一刀，plan41 刀3 配套）。
//!
//! 设计哲学（用户定调）：**标准 + (DuckDB + PG + 自有) 的超集指令集，
//! 全部"编译"成标准 SLT 指令的组合**（扩展的 7 = 标准的 1+6 或 5+2），
//! 交给现有 sqllogictest crate 执行——runner 零改动，语料即插即跑。
//!
//! 语义来源：DuckDB 官方 test/sqlite/sqllogic_test_runner.cpp（照抄语义）：
//! - `loop name start end`（含头含尾）：`{name}` 替换为当前迭代值
//! - `foreach name v1 v2 ...`：`{name}` 逐值替换循环体；支持逗号多变量
//!   `foreach a,b x1,y1 x2,y2`（逗号拆分，DuckDB ReplaceLoopIterator 同款）
//! - `endloop` 结束；支持嵌套（active_loops 栈语义 → 静态递归展开）
//! - `set variable n v` / `test-env n v`：注册全局变量，后续 `{n}` 替换
//!   （`${n}` deprecated 形态兼容）
//! - `require ...`：能力依赖声明——第一刀保守策略=**跳过整个文件**
//!   （DuckDB SkipTest 同款语义；白名单后续按台账迭代）
//! - `include <path>`：相对语料根递归内联（防环，深度上限）
//! - `load/restart/reconnect/sleep/unzip/mode/tags/reset/continue`：
//!   基础设施指令，删行计数（后续语句若依赖其副作用会 exec_err 自然记账）
//! - 未识别顶层指令行：删行计数（保住文件其余记录，比 parse error 丢整文件优）
//!
//! 状态机跟踪记录边界（statement/query 体直到空行），SQL 体行不做指令识别，
//! 只做变量替换——与 DuckDB parser 的 token 流模型对齐。

#![allow(dead_code)] // 接线前允许未消费（一次性合入）

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 预处理统计（台账回填用）。
#[derive(Debug, Default, Clone)]
pub struct ExtStats {
    /// require 触发的文件级跳过（携带 require 参数）
    pub skip_file_require: Option<String>,
    /// 删行的基础设施指令计数（load/restart/sleep/...）
    pub directive_dropped: u32,
    /// 展开的循环构造数（源级口径：foreach/loop/concurrent* 每构造计一次，
    /// 嵌套内层不随外层展开重复计——与 directive_dropped 等兄弟计数器同为语料特征）
    pub loops_expanded: u32,
    /// include 内联次数
    pub includes_resolved: u32,
    /// 未识别顶层指令删行计数
    pub unknown_directives: u32,
    /// DuckDB 专有 DDL 吞吐数（COMMENT ON / MACRO / ATTACH 族 → no-op SELECT）
    pub dialect_ddl_swallowed: u32,
    /// 事务壳/维护命令吞吐数（CHECKPOINT/BEGIN/COMMIT/ROLLBACK——仅
    /// DuckDB 语料根生效，BATCH-49 收窄；pg/mtr 语料的事务语句进 stmt_error
    /// 台账如实暴露引擎无事务面）
    pub txn_shell_swallowed: u32,
}

/// DuckDB 基础设施指令集——删行计数（无 SQL 语义等价物，或副作用无法静态模拟）。
const DROP_DIRECTIVES: &[&str] = &[
    "load", "restart", "reconnect", "sleep", "unzip", "mode", "tags", "reset",
    "continue", "trace", "shell", "python", "copy", "watch", "assert", "env",
];

/// 预处理入口：把含扩展指令的语料文本编译成标准 SLT 文本。
///
/// 返回 `Err(reason)` = 文件级跳过（require 不满足，reason 携带原因）；
/// `Ok((标准文本, 统计))` = 可执行。`corpus_root` 用于 include 相对路径解析。
pub fn preprocess_ext(script: &str, corpus_root: &Path) -> Result<(String, ExtStats), String> {
    // 事务壳吞吐仅对 DuckDB 语料根开（根路径含 "duckdb"；pg/mtr 语料的
    // BEGIN/ROLLBACK 是真实行为断言面——见 is_txn_shell 注释）
    let duckdb_root = corpus_root
        .components()
        .any(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase().contains("duckdb"));
    let mut ctx = Ctx {
        root: corpus_root.to_path_buf(),
        duckdb_root,
        vars: HashMap::new(),
        stats: ExtStats::default(),
        depth: 0,
    };
    // 首行 UTF-8 BOM 容错
    let script = script.strip_prefix('\u{feff}').unwrap_or(script);
    // 循环构造按源级预扫描计数（嵌套内层不随展开重复计，见 count_loop_constructs）
    ctx.stats.loops_expanded = count_loop_constructs(script);
    let lines: Vec<&str> = script.lines().collect();
    let mut pos = 0usize;
    let out = process_lines(&mut ctx, &lines, &mut pos, false)?;
    Ok((out.join("\n") + "\n", ctx.stats))
}

struct Ctx {
    root: PathBuf,
    /// DuckDB 语料根标记（事务壳吞吐门控，BATCH-49）
    duckdb_root: bool,
    vars: HashMap<String, String>,
    stats: ExtStats,
    depth: u32, // include 递归深度
}

/// 逐行状态机。
///
/// `in_record`：当前处于 statement/query 记录体内（SQL 或期望结果行），
/// 体行不识别指令、只做变量替换；空行结束记录体（经典 SLT 记录边界）。
fn process_lines(
    ctx: &mut Ctx,
    lines: &[&str],
    pos: &mut usize,
    mut in_record: bool,
) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    // 记录体首行标记（=SQL 本体；方言 DDL 吞吐判定点）
    let mut record_first = in_record;
    while *pos < lines.len() {
        let raw = lines[*pos];
        *pos += 1;
        let trimmed = raw.trim_start();

        // 记录体内：变量替换后原样输出；空行结束记录体。
        // `record_first`：记录体首行=SQL 本体（方言 DDL 吞吐判定点）。
        if in_record {
            if trimmed.is_empty() {
                in_record = false;
                record_first = true;
                out.push(String::new());
                continue;
            }
            let replaced = replace_vars(ctx, raw);
            // 吞吐判定（记录体首行=SQL 本体）：DuckDB 专有 DDL 全语料生效
            // （这些语法只出现在 duckdb 语料）；事务壳仅 DuckDB 语料根
            // （BATCH-49 收窄，见 is_txn_shell 注释）。两类分别计数入账。
            let swallowed_ddl = is_duckdb_dialect_ddl(&replaced);
            let swallowed_txn = !swallowed_ddl && ctx.duckdb_root && is_txn_shell(&replaced);
            if record_first && (swallowed_ddl || swallowed_txn) {
                // DuckDB 专有 DDL / 事务壳吞吐：引擎不支持时整文件毒化（毒化
                // 点后 query 全连坐）。替换为无害 no-op 语句——`statement ok`
                // 达成、后续 query 恢复真实计账。
                // 只吞吐 statement 记录（query 记录首行必是 SELECT 系，不命中）。
                if swallowed_ddl {
                    ctx.stats.dialect_ddl_swallowed += 1;
                } else {
                    ctx.stats.txn_shell_swallowed += 1;
                }
                out.push("SELECT 1 -- pks-slt: dialect DDL swallowed".to_string());
            } else {
                out.push(replaced);
            }
            record_first = false;
            continue;
        }

        // 空行 / 注释行：原样。
        if trimmed.is_empty() {
            out.push(String::new());
            continue;
        }
        if trimmed.starts_with('#') {
            out.push(raw.to_string());
            continue;
        }

        let mut tokens = trimmed.split_whitespace();
        let head = tokens.next().unwrap_or("");

        // ---- 标准指令：透传（变量替换在体行做，指令行本身一般无变量）----
        // onlyif/skipif 指令携带行内注释 `# ...`（如 "onlyif mysql # aggregate syntax:"），
        // sqllogictest parser 不认，剥离后再透传。
        match head {
            "statement" | "query" | "halt" | "skipif" | "onlyif" | "hash-threshold"
            | "control" | "let" | "system" | "subtest" | "connection" => {
                let line = if head == "skipif" || head == "onlyif" {
                    // 剥离尾注：只在指令行本身处理（不含体行）
                    raw.split('#').next().unwrap_or(raw).trim_end().to_string()
                } else if head == "statement" || head == "query" {
                    // BATCH-49：duckdb 连接标签（`statement ok con1`）剥离
                    strip_conn_label(raw)
                } else {
                    raw.to_string()
                };
                out.push(replace_vars(ctx, &line));
                if head == "statement" || head == "query" {
                    in_record = true;
                    record_first = true;
                }
                continue;
            }
            _ => {}
        }

        // ---- 扩展指令（DuckDB 语义）----
        match head {
            // 变量注册：后续行 {name} 替换（含 deprecated ${name}）。
            "set" => {
                let rest: Vec<&str> = tokens.collect();
                if rest.first() == Some(&"variable") && rest.len() >= 3 {
                    let (name, value) = resolve_set_variable(ctx, &rest[1], &rest[2]);
                    ctx.vars.insert(name, value);
                }
                // 其余 set（ignore_error_messages/seed/threads 等）：删行计数。
                ctx.stats.directive_dropped += 1;
            }
            "test-env" => {
                let rest: Vec<&str> = tokens.collect();
                if rest.len() >= 2 {
                    // test-env <name> <default>：环境变量优先（DuckDB GetTestEnv）。
                    let name = rest[0];
                    let value = std::env::var(sanitize_env_key(name))
                        .unwrap_or_else(|_| rest[1].to_string());
                    ctx.vars.insert(name.to_string(), value);
                }
                ctx.stats.directive_dropped += 1;
            }
            "require-env" => {
                // 环境变量硬依赖：未设置 → 跳过文件（DuckDB 同款）。
                let rest: Vec<&str> = tokens.collect();
                let name = rest.first().copied().unwrap_or("");
                if std::env::var(sanitize_env_key(name)).is_err() {
                    ctx.stats.skip_file_require = Some(format!("require-env {name}"));
                    return Err(format!("require-env {name} 未设置"));
                }
                ctx.stats.directive_dropped += 1;
            }
            // 能力依赖声明：保守策略=跳过整个文件（DuckDB SkipTest 同款）。
            // 白名单（如 notwindows 这类与引擎无关项）按台账迭代补。
            "require" => {
                let param = tokens.next().unwrap_or("");
                ctx.stats.skip_file_require = Some(format!("require {param}"));
                return Err(format!("require {param} 不满足"));
            }
            // include <path>：相对语料根递归内联（防环 + 深度上限）。
            "include" => {
                if let Some(rel) = tokens.next() {
                    if ctx.depth < 16 {
                        if let Some(included) = try_include(ctx, rel) {
                        let included = included?; // include 内容 require 失败 → 整文件跳过
                        ctx.stats.includes_resolved += 1;
                        ctx.stats.loops_expanded += count_loop_constructs(&included);
                            let sub: Vec<&str> = included.lines().collect();
                            let mut sub_pos = 0usize;
                            let sub_out = process_lines(ctx, &sub, &mut sub_pos, false)?;
                            out.extend(sub_out);
                            continue;
                        }
                    }
                }
                ctx.stats.directive_dropped += 1;
            }
            // loop <name> <start> <end>（含头含尾）：数值迭代。
            "loop" | "concurrentloop" => {
                let rest: Vec<&str> = tokens.collect();
                if rest.len() == 3 {
                    if let (Ok(start), Ok(end)) =
                        (rest[1].parse::<i64>(), rest[2].parse::<i64>())
                    {
                        let values: Vec<String> =
                            (start..=end).map(|i| i.to_string()).collect();
                        expand_loop(ctx, lines, pos, &rest[0], &values, &mut out)?;
                        continue;
                    }
                }
                ctx.stats.directive_dropped += 1;
            }
            // foreach <name...> <v1> [v2 ...]：逐值迭代（支持逗号多变量）。
            "foreach" | "concurrentforeach" => {
                let rest: Vec<&str> = tokens.collect();
                if rest.len() >= 2 {
                    let names: Vec<&str> = rest[0].split(',').collect();
                    let values: Vec<String> =
                        rest[1..].iter().map(|s| (*s).to_string()).collect();
                    if names.len() == 1 {
                        expand_loop(ctx, lines, pos, rest[0], &values, &mut out)?;
                    } else {
                        expand_multi_var(ctx, lines, pos, &names, &values, &mut out)?;
                    }
                    continue;
                }
                ctx.stats.directive_dropped += 1;
            }
            // 孤立 endloop：语法破损，删行计数（防御）。
            "endloop" => {
                ctx.stats.unknown_directives += 1;
            }
            // 基础设施指令：删行计数。
            h if DROP_DIRECTIVES.contains(&h) => {
                ctx.stats.directive_dropped += 1;
            }
            // 未识别顶层行：删行计数（保住文件其余记录——比 parse error 丢整文件优）。
            _ => {
                ctx.stats.unknown_directives += 1;
            }
        }
    }
    Ok(out)
}

/// 展开单变量循环：对每个值，替换体内 `{name}`（含 `${name}`）后递归处理
/// （内层嵌套循环在递归中继续展开——等价 DuckDB active_loops 栈语义）。
fn expand_loop(
    ctx: &mut Ctx,
    lines: &[&str],
    pos: &mut usize,
    name: &str,
    values: &[String],
    out: &mut Vec<String>,
) -> Result<(), String> {
    let body = collect_loop_body(lines, pos);
    for value in values {
        let replaced: Vec<String> = body
            .iter()
            .map(|l| replace_loop_var(l, name, value))
            .collect();
        let refs: Vec<&str> = replaced.iter().map(|s| s.as_str()).collect();
        let mut sub_pos = 0usize;
        let sub_out = process_lines(ctx, &refs, &mut sub_pos, false)?;
        out.extend(sub_out);
    }
    Ok(())
}

/// 多变量 foreach（DuckDB 逗号语义）：`foreach a,b x1,y1 x2,y2`
/// —— 每个值按逗号拆分后与名字一一对应替换（份数不匹配的值按原样保留）。
fn expand_multi_var(
    ctx: &mut Ctx,
    lines: &[&str],
    pos: &mut usize,
    names: &[&str],
    values: &[String],
    out: &mut Vec<String>,
) -> Result<(), String> {
    let body = collect_loop_body(lines, pos);
    for value in values {
        let parts: Vec<&str> = value.split(',').collect();
        let replaced: Vec<String> = body
            .iter()
            .map(|l| {
                let mut s = (*l).to_string();
                for (i, name) in names.iter().enumerate() {
                    let v = parts.get(i).copied().unwrap_or("");
                    s = replace_loop_var(&s, name, v);
                }
                s
            })
            .collect();
        let refs: Vec<&str> = replaced.iter().map(|s| s.as_str()).collect();
        let mut sub_pos = 0usize;
        let sub_out = process_lines(ctx, &refs, &mut sub_pos, false)?;
        out.extend(sub_out);
    }
    Ok(())
}

/// 收集循环体行直到配对 endloop（嵌套 loop/foreach 深度 +1）。
/// 源级循环构造计数：foreach/loop/concurrent* 家族每构造计一次。
/// 带记录体状态机（statement/query 体行不是指令）；嵌套构造各计一次，
/// 不随展开重复计（动态口径深嵌套下会几何爆炸，且与兄弟计数器的源级语义不一致）。
/// include 内联进来的循环在 include 分支单独累加（见 process_lines）。
fn count_loop_constructs(script: &str) -> u32 {
    let mut n = 0u32;
    let mut in_record = false;
    for raw in script.lines() {
        let t = raw.trim_start();
        if in_record {
            if t.is_empty() {
                in_record = false;
            }
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        match t.split_whitespace().next().unwrap_or("") {
            "statement" | "query" => in_record = true,
            "loop" | "foreach" | "concurrentloop" | "concurrentforeach" => n += 1,
            _ => {}
        }
    }
    n
}

fn collect_loop_body(lines: &[&str], pos: &mut usize) -> Vec<String> {
    let mut body = Vec::new();
    let mut depth = 1u32;
    while *pos < lines.len() {
        let line = lines[*pos];
        *pos += 1;
        let head = line.trim_start().split_whitespace().next().unwrap_or("");
        match head {
            "loop" | "foreach" | "concurrentloop" | "concurrentforeach" => depth += 1,
            "endloop" => {
                depth -= 1;
                if depth == 0 {
                    return body;
                }
            }
            _ => {}
        }
        body.push(line.to_string());
    }
    body // 未闭合：返回已收集部分（防御，正常语料不该走到）
}

/// `{name}` / `${name}` 双形态循环变量替换（DuckDB StringReplaceLoopIterator 同款）。
fn replace_loop_var(line: &str, name: &str, value: &str) -> String {
    let new = format!("{{{name}}}");
    let old = format!("${{{name}}}");
    line.replace(&old, value).replace(&new, value)
}

/// 全局变量替换：`{name}` / `${name}` + DuckDB 路径关键字占位。
/// `{TEST_DIR}`/`{BUILD_DIRECTORY}` → 输出目录占位（引用它们的语句多为
/// COPY/EXPORT，必然 exec_err 记账——诚实暴露能力差距而非 parse error 丢文件）。
fn replace_vars(ctx: &Ctx, line: &str) -> String {
    let mut s = line.to_string();
    for (name, value) in &ctx.vars {
        let new = format!("{{{name}}}");
        let old = format!("${{{name}}}");
        s = s.replace(&old, value).replace(&new, value);
    }
    if s.contains("{TEST_DIR}") || s.contains("{BUILD_DIRECTORY}") || s.contains("{TEMP_DIR}") {
        s = s.replace("{TEST_DIR}", "target/slt-ext-tmp");
        s = s.replace("{BUILD_DIRECTORY}", "target/slt-ext-tmp");
        // TEMP_DIR 与 TEST_DIR 同为输出目录占位（ncvoter 语料 COPY TO 中转文件）
        s = s.replace("{TEMP_DIR}", "target/slt-ext-tmp");
    }
    s
}

/// set variable 值侧支持引用既有变量（DuckDB IsVariableReplacement）。
fn resolve_set_variable(ctx: &Ctx, name: &str, value: &str) -> (String, String) {
    let resolved = if let Some(stripped) = value.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        ctx.vars.get(stripped).cloned().unwrap_or_else(|| value.to_string())
    } else {
        value.to_string()
    };
    (name.to_string(), resolved)
}

/// include 相对路径解析（相对语料根，DuckDB 语义）+ 递归预处理。
fn try_include(ctx: &mut Ctx, rel: &str) -> Option<Result<String, String>> {
    let rel = rel.trim_matches(|c| c == '"' || c == '\'');
    let path = ctx.root.join(rel);
    let content = std::fs::read_to_string(&path).ok()?;
    let content = content.strip_prefix('\u{feff}').unwrap_or(&content).to_string();
    ctx.depth += 1;
    let result = preprocess_ext(&content, &ctx.root.clone());
    ctx.depth -= 1;
    Some(result.map(|(s, _)| s))
}

/// 环境变量名清洗（test-env 名义名可能含非法字符，映射到安全形态）。
fn sanitize_env_key(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

// ============================================================================
// 单元测试（经典形态 + DuckDB 语料实样改写）
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(".") // 测试不触发 include 路径解析时无谓
    }

    #[test]
    fn standard_passthrough_unchanged() {
        let src = "statement ok\nCREATE TABLE t(a INT)\n\nquery I\nSELECT 1\n----\n1\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("CREATE TABLE t(a INT)"));
        assert!(out.contains("SELECT 1"));
        assert_eq!(stats.loops_expanded, 0);
        assert!(stats.skip_file_require.is_none());
    }

    #[test]
    fn functional_dependencies_table_not_swallowed() {
        // plan63 批 E-2c 回归锚：裸 contains(" FUNCTION") 把 FUNCTIONAL_
        // 表名前缀当关键字，CREATE TABLE 被吞成 no-op → 116 条 table not
        // found 级联（stats_ext.slt:1179 实锤）。词边界收窄后必须放行。
        let src = "statement ok\nCREATE TABLE functional_dependencies (a INT)\n\nquery I\nSELECT a FROM functional_dependencies\n----\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        assert!(
            out.contains("CREATE TABLE functional_dependencies"),
            "CREATE TABLE 被误吞: out={out}"
        );
        assert_eq!(stats.dialect_ddl_swallowed, 0, "不应有吞计数");
    }

    #[test]
    fn create_macro_and_function_still_swallowed() {
        // 吞口正例（防收窄过度）：真 MACRO/FUNCTION DDL 仍吞吐。
        let src = "statement ok\nCREATE MACRO one() AS 1\n\nstatement ok\nCREATE FUNCTION two() RETURNS INT AS 2\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        assert_eq!(stats.dialect_ddl_swallowed, 2, "真 MACRO/FUNCTION 应被吞");
        assert!(
            out.contains("dialect DDL swallowed"),
            "吞标记缺失: out={out}"
        );
    }

    #[test]
    fn foreach_expands_body_per_value() {
        let src = "foreach type INTEGER VARCHAR\n\nstatement ok\nCREATE TABLE t(x {type})\n\nendloop\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("x INTEGER"), "out={out}");
        assert!(out.contains("x VARCHAR"));
        assert_eq!(stats.loops_expanded, 1);
        assert!(!out.contains("foreach"));
        assert!(!out.contains("endloop"));
    }

    #[test]
    fn loop_numeric_inclusive_bounds() {
        // loop i 1 3 → i=1,2,3（DuckDB 含头含尾）
        let src = "loop i 1 3\n\nquery I\nSELECT {i}\n----\n{i}\n\nendloop\n";
        let (out, _) = preprocess_ext(src, &root()).unwrap();
        assert_eq!(out.matches("SELECT 1").count(), 1);
        assert_eq!(out.matches("SELECT 2").count(), 1);
        assert_eq!(out.matches("SELECT 3").count(), 1);
        assert_eq!(out.matches("SELECT 4").count(), 0);
    }

    #[test]
    fn nested_foreach_recursive_expansion() {
        let src = "foreach a 1 2\nforeach b x y\n\nstatement ok\nSELECT {a}{b}\n\nendloop\nendloop\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        for combo in ["SELECT 1x", "SELECT 1y", "SELECT 2x", "SELECT 2y"] {
            assert!(out.contains(combo), "missing {combo} in out={out}");
        }
        assert_eq!(stats.loops_expanded, 2);
    }

    #[test]
    fn multi_var_foreach_comma_semantics() {
        let src = "foreach type,scale INTEGER,4 DECIMAL,2\n\nstatement ok\nSELECT {type}({scale})\n\nendloop\n";
        let (out, _) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("INTEGER(4)"), "out={out}");
        assert!(out.contains("DECIMAL(2)"));
    }

    #[test]
    fn set_variable_replaces_subsequent_lines() {
        let src = "set variable sf 0.001\n\nquery I\nSELECT {sf}\n----\n0\n";
        let (out, _) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("SELECT 0.001"));
    }

    #[test]
    fn require_skips_whole_file() {
        let src = "require parquet\n\nstatement ok\nSELECT 1\n";
        // 跳过信号 = Err(reason)，reason 携带 require 参数（runner 据此入账 skip_ext_require）
        let err = preprocess_ext(src, &root()).unwrap_err();
        assert!(err.contains("require parquet"), "err={err}");
    }

    #[test]
    fn infra_directives_dropped_counted() {
        let src = "load icu\nrestart\nsleep 1s\n\nstatement ok\nSELECT 42\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("SELECT 42"));
        assert_eq!(stats.directive_dropped, 3);
        assert!(!out.contains("load"));
    }

    #[test]
    fn sql_body_lines_not_treated_as_directives() {
        // statement 体内顶格 load：是 SQL 续行，不是指令——必须保留。
        let src = "statement ok\nLOAD 'icu'\n\nstatement ok\nSELECT 7\n";
        let (out, _) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("LOAD 'icu'"), "out={out}");
    }

    #[test]
    fn unknown_top_level_directive_dropped_counted() {
        let src = "moderndb magic flag\n\nstatement ok\nSELECT 1\n";
        let (out, stats) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("SELECT 1"));
        assert_eq!(stats.unknown_directives, 1);
        assert!(!out.contains("moderndb"));
    }

    #[test]
    fn conn_label_stripped() {
        // BATCH-49：duckdb 连接标签剥离（`statement ok con1` 原样透传会被
        // sqllogictest parser 当 retry 配置报错 → 整文件 0 记录）
        let (out, _) = super::preprocess_ext(
            "statement ok con1\nCREATE TABLE t(i INTEGER)\n\nstatement error con2\nSELECT x FROM t\n----\n",
            std::path::Path::new("duckdb-x"),
        )
        .expect("preprocess");
        assert!(out.contains("statement ok\n"), "标签必须剥除: {out}");
        assert!(out.contains("statement error\n"), "error 标签同剥: {out}");
        assert!(!out.contains("con1") && !out.contains("con2"), "{out}");
        // 防误剥：非标签尾词不动
        let (out2, _) = super::preprocess_ext(
            "statement ok\nSELECT 1\n",
            std::path::Path::new("duckdb-x"),
        )
        .expect("preprocess2");
        assert!(out2.contains("statement ok"), "{out2}");
    }

    #[test]
    fn deprecated_dollar_brace_var_form() {
        let src = "foreach t INT\n\nquery I\nSELECT ${t}\n----\n1\n\nendloop\n";
        let (out, _) = preprocess_ext(src, &root()).unwrap();
        assert!(out.contains("SELECT INT"), "out={out}");
    }

}

/// DuckDB 专有 DDL 识别（方言吞吐判定）：
/// - COMMENT ON（表/列/宏等对象注释）
/// - CREATE|DROP MACRO / FUNCTION ... AS MACRO（表/标量宏）
/// - ATTACH / DETACH（数据库文件挂载）
/// - CREATE SCHEMA a.b（带父目录——DF 只支持单级 schema）
/// 引擎均不支持；进 SQL 层=失败毒化文件。语料口径：这类语句全部
/// `statement ok`（作者预期成功），吞吐为 no-op SELECT 后 ok 达成。
/// 注意只匹配语句首（strip 前导空白后），不误伤字符串字面量内同名子串。
/// BATCH-49：duckdb 连接标签剥离——`statement ok con1` / `statement error
/// con2` 的行尾 `con\d+` 被 sqllogictest parser 当 retry 配置解析报错
/// （整文件 0 记录 → runner 守卫 panic，add_col_transactions 实锤）。
/// 单连接 runner 语义下剥除透传。防误剥：仅当行内已有 ≥2 词（含期望词）
/// 且尾 token 严格为 con+数字形态。
fn strip_conn_label(line: &str) -> String {
    if let Some(pos) = line.rfind(char::is_whitespace) {
        let last = line[pos..].trim();
        let rest = line[..pos].trim_end();
        let is_label = last.len() > 3
            && last.starts_with("con")
            && last[3..].bytes().all(|b| b.is_ascii_digit());
        if is_label && rest.split_whitespace().count() >= 2 {
            return rest.to_string();
        }
    }
    line.to_string()
}

fn is_duckdb_dialect_ddl(sql: &str) -> bool {
    let s = sql.trim_start();
    let upper = s.to_ascii_uppercase();
    upper.starts_with("COMMENT ON")
        || upper.starts_with("ATTACH")
        || upper.starts_with("DETACH")
        || upper.starts_with("USE ")
        // 词边界收窄（plan63 批 E-2c，2026-10-12）：裸 `contains(" FUNCTION")`
        // 误伤 FUNCTIONAL_DEPENDENCIES 类表名（stats_ext.slt:1179 实锤：
        // CREATE TABLE functional_dependencies 被吞成 no-op → 116 条
        // table not found 级联 + INSERT/索引全灭）。FUNCTION/MACRO 后须是
        // 词边界（空白/`(`/`;`/行尾），不再匹配 FUNCTIONAL_xxx 标识符前缀。
        || (upper.starts_with("CREATE ")
            && (contains_kw_word(&upper, "FUNCTION") || contains_kw_word(&upper, "MACRO")))
        || upper.starts_with("DROP MACRO")
        || upper.starts_with("DROP FUNCTION")
        || (upper.starts_with("CREATE SCHEMA ") && s.contains('.'))
        || upper.starts_with("CALL PRAGMA_")
}

/// ` FUNCTION` 作为独立词出现（后随词边界：空白/`(`/`;`/行尾）。
/// 裸 `contains(" FUNCTION")` 会匹配 ` FUNCTIONAL_DEPENDENCIES`——
/// FUNCTION 作为标识符前缀不是关键字（见 is_duckdb_dialect_ddl 注释）。
fn contains_kw_word(upper: &str, kw: &str) -> bool {
    let pat: String = format!(" {kw}");
    let bytes = upper.as_bytes();
    let pb = pat.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = upper[from..].find(pat.as_str()) {
        let at = from + rel;
        let end = at + pb.len();
        let boundary = match bytes.get(end) {
            None => true, // 行尾
            Some(b) => matches!(b, b' ' | b'\t' | b'(' | b';' | b'\n' | b'\r'),
        };
        if boundary {
            return true;
        }
        from = at + 1;
    }
    false
}

/// 事务壳/维护命令吞吐判定（BATCH-44 引入；BATCH-49 评审收窄为 **DuckDB
/// 语料根专用**——`is_duckdb_dialect_ddl` 曾全局生效，BEGIN/COMMIT/ROLLBACK
/// 对 pg/mtr 语料是真实行为断言面：引擎无事务面时这些语句应进 stmt_error
/// 台账如实暴露能力缺口，全局吞吐会把缺口洗白成 statement ok）。
/// duckdb 实锤计数：CHECKPOINT ParserError 461 / BEGIN TRANSACTION
/// Unsupported 130。词边界匹配首词（CHECKPOINT/BEGIN/COMMIT/ROLLBACK
/// 及 START TRANSACTION 组合），不误伤同前缀标识符。
fn is_txn_shell(sql: &str) -> bool {
    let s = sql.trim_start();
    let upper = s.to_ascii_uppercase();
    let first = upper
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches(';');
    matches!(first, "CHECKPOINT" | "BEGIN" | "COMMIT" | "ROLLBACK")
        || (first == "START" && upper.starts_with("START TRANSACTION"))
}

