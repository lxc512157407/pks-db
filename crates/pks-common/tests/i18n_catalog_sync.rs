//! 目录 ↔ 源码双向对拍守卫（i18n 方案 A 的漂移闭环，2026-09-30）。
//!
//! 运行时"目录缺行回退英文"让漂移不致命，但也会让漂移**静默**——
//! v4.rs 事故实证（源码改了英文却没登记目录，条目成死条目/调用点
//! 永远走英文）。本测试从 workspace 根扫描全部非测试源码的
//! `i18n::msg("...")` 调用点，与 zh_CN.tsv 键集合做双向 diff：
//!
//! - 源码有、目录无 → 运行时静默回退英文（zh 用户看到英文）
//! - 目录有、源码无 → 死条目（msgid 已被重构/删除，翻译成摆设）
//!
//! 已知豁免（见 KNOWN_UNREGISTERED）：测试期临时模板等。

use std::collections::BTreeSet;
use std::path::PathBuf;

/// 已知未登记的源码 msgid（白名单——新增需给出理由）。
/// 当前为空：236 处调用点应全部登记。
const KNOWN_UNREGISTERED: &[&str] = &[];

/// 已知的目录死键白名单（如已下线功能的遗留条目）。
const KNOWN_DEAD_KEYS: &[&str] = &[];

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = crates/pks-common → 上两级
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

/// 扫描全部非测试 .rs 源码，提取 `i18n::msg("模板"` 的字面量 msgid。
/// 多行感知：msg( 与模板串之间允许跨行空白。
fn collect_source_msgids(root: &PathBuf) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let crates_dir = root.join("crates");
    let mut stack = vec![crates_dir];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                if name == "target" || name == "tests" {
                    continue; // tests/ 目录整目录跳过；集成测试自身不算源码面
                }
                stack.push(p);
                continue;
            }
            if !name.ends_with(".rs") || name.contains("_tests") || name == "tests.rs" {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&p) else { continue };
            // 剥块注释/行注释后的调用点匹配；msg( 后第一个字符串字面量即 msgid
            for cap in source_call_re().captures_iter(&src) {
                out.insert(unescape_rust_literal(&cap[1]));
            }
        }
    }
    out
}

// 匹配 pks_common::i18n::msg( / i18n::msg(（带 i18n 限定避免误抓）
// 后接可选空白与 "字面量"。使用 once_cell 风格懒初始化避免每次编译正则。
static SOURCE_CALL_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
fn source_call_re() -> &'static regex::Regex {
    SOURCE_CALL_RE.get_or_init(|| {
        // (?s) 不开——msgid 是单行字面量；\" 转义支持
        regex::Regex::new(r#"i18n::msg\(\s*"((?:[^"\\]|\\.)*)""#).expect("regex")
    })
}

/// Rust 字符串字面量转义归一：把源码里抓到的原始字面量内容还原为
/// 运行时字符串（与编译器语义一致），使其可与目录键（运行时形态）对拍。
///
/// 处理：`\` 行尾续行（吃掉续行符 + 其后全部空白——编译器语义）、
/// `\n`/`\r`/`\t`/`\\`/`\"`/`\0` 常见转义。目录登记时必须写运行时形态。
fn unescape_rust_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') => {
                    // 续行：吞掉其后所有空白（含下一行缩进）
                    while chars.peek().is_some_and(|n| n.is_whitespace()) {
                        chars.next();
                    }
                }
                Some('\r') => {
                    chars.next(); // \r\n 续行（Windows 行尾）
                    while chars.peek().is_some_and(|n| n.is_whitespace()) {
                        chars.next();
                    }
                }
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('0') => out.push('\0'),
                Some(other) => out.push(other), // \" \\ 等取转义后字符本身
                None => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out
}

/// 解析 zh_CN.tsv 的键集合（与 i18n 模块同一解析规则）。
fn collect_catalog_keys(root: &PathBuf) -> BTreeSet<String> {
    let tsv = std::fs::read_to_string(root.join("crates/pks-common/src/i18n/zh_CN.tsv"))
        .expect("zh_CN.tsv");
    tsv.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t').map(|(k, _)| k.trim().to_string()))
        .collect()
}

#[test]
fn catalog_and_source_msgids_are_in_sync() {
    let root = workspace_root();
    let source = collect_source_msgids(&root);
    let catalog = collect_catalog_keys(&root);

    assert!(
        source.len() >= 200,
        "源码 msg 调用点异常减少: {}（扫描是否失效？）",
        source.len()
    );

    let unregistered: Vec<&String> = source
        .iter()
        .filter(|m| !catalog.contains(*m) && !KNOWN_UNREGISTERED.contains(&m.as_str()))
        .collect();
    assert!(
        unregistered.is_empty(),
        "源码 msgid 未登记目录（zh_CN 下静默回退英文）: {unregistered:#?}"
    );

    let dead: Vec<&String> = catalog
        .iter()
        .filter(|k| !source.contains(*k) && !KNOWN_DEAD_KEYS.contains(&k.as_str()))
        .collect();
    assert!(
        dead.is_empty(),
        "目录死键（源码已无此 msgid——重构后遗留，翻译成摆设）: {dead:#?}"
    );
}
