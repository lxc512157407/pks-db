//! i18n — 错误消息多语言目录（方案 A，docs/i18n-design.md §4.3）
//!
//! **码是稳定契约，文本是本地化叶子**：客户端程序化判断走 `PksError::code()`；
//! 人类可读文本经本目录按 locale 运行时选择。纯 Rust 无 FFI——TSV 编译期
//! `include_str!` 读入，运行时构建静态哈希表。
//!
//! 目录键（msgid）= **英文原文模板**（含 `{0}..{n}` 占位符形态）——错误码是
//! 变体级契约（所有 `Internal` 点位共用 PKS-INTERNAL-0001），区分点位只能靠
//! 消息模板本身。调用方迁移形态：
//!
//! ```ignore
//! // 旧（预格式化，无法本地化）：
//! PksError::Internal(format!("table not found: {table}"))
//! // 新（模板 + 参数分离）：
//! PksError::Internal(i18n::msg("table not found: {0}", &[&table]))
//! ```
//!
//! 目录格式（`zh_CN.tsv`，制表符分隔，`#` 注释行）：
//! ```text
//! # <TAB>英文原文模板<TAB>zh_CN 文本
//! table not found: {0}	表 {0} 不存在
//! ```
//!
//! fallback 永远可用：En locale 或目录缺行 → 英文模板填参原样返回，
//! **目录漂移不致命**。S2 参考迁移：pks-distributed 错误面（分批跟进）。

use std::collections::HashMap;
use std::sync::OnceLock;

/// 当前 locale（进程级；会话级 locale 随连接上下文下沉后在此扩展——
/// 方案 A 选择链：会话 locale > 全局配置 > 默认 zh_CN）。
static LOCALE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

/// 支持的 locale（序数即 LOCALE 原子值；默认 ZhCn = 国内客户零配置即中文）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    /// 英文原文（源码即 msgid）
    En,
    /// 简体中文（目录 `zh_CN.tsv`）
    ZhCn,
}

impl Locale {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "en" | "en_us" | "en-us" => Some(Self::En),
            "zh_cn" | "zh-cn" | "zh" => Some(Self::ZhCn),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh_CN",
        }
    }

    fn from_ord(v: u8) -> Self {
        match v {
            0 => Self::En,
            _ => Self::ZhCn,
        }
    }

    fn ord(self) -> u8 {
        match self {
            Self::En => 0,
            Self::ZhCn => 1,
        }
    }
}

/// 设置进程级 locale（嵌入式宿主 / serve_http 启动时按配置调用）。
pub fn set_locale(l: Locale) {
    LOCALE.store(l.ord(), std::sync::atomic::Ordering::Relaxed);
}

pub fn current_locale() -> Locale {
    Locale::from_ord(LOCALE.load(std::sync::atomic::Ordering::Relaxed))
}

/// zh_CN 目录（编译期读入；TSV：英文模板 <TAB> 中文文本）。
static ZH_CN_TSV: &str = include_str!("zh_CN.tsv");

fn catalog() -> &'static HashMap<&'static str, &'static str> {
    static CATALOG: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        // 预分配（2026-09-30）：条目数一次数清，避免 HashMap 渐进 rehash
        // 的重复分配。phf/build.rs 编译期整表方案评估过——构建链复杂度
        // 超过冷启动收益（构建仅进程一次、微秒级），不采纳。
        let lines: Vec<&str> = ZH_CN_TSV
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .collect();
        let mut m = HashMap::with_capacity(lines.len());
        for line in lines {
            // TSV 两列（模板列在前）；文本列允许含空格（含全角），不允许含制表符
            let Some((msgid, text)) = line.split_once('\t') else {
                continue;
            };
            m.insert(msgid.trim(), text.trim());
        }
        m
    })
}

/// 把 `{0}..{n}` 占位符按序替换为参数。
///
/// 单遍扫描（2026-09-30 优化）：原实现逐参数 `String::replace`，有双重代价——
/// ①N 个参数 = N 次全串扫描 + N 次重建（每次 `out = out.replace(...)` 都
/// 重新分配）；②**二次替换隐患**：参数文本里若含 `{1}` 这类字面量，会被
/// 后续轮次的 replace 再次吞掉（如 `msg("{0} {1}", &["{1}", "x"])` 旧实现
/// 输出 "x x" 而非 "{1} x"）。单遍法一次扫描、参数内容原样拷贝永不重扫，
/// 两个问题同时消除。
///
/// 边界语义（与守卫 `catalog_hygiene_guard` 的契约一致）：
/// - `{n}` 越界（n ≥ args.len()）或非数字（`{name}`/`{1:?}`）→ 按原样保留
/// - `{` 无配对 `}` → 原样保留
fn substitute(template: &str, args: &[&str]) -> String {
    if args.is_empty() {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len() + args.iter().map(|a| a.len()).sum::<usize>());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        // 累积 `{` 之前的字面量
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        match after_open.find('}') {
            Some(close) => {
                let index = &after_open[..close];
                match index.parse::<usize>().ok().filter(|&i| i < args.len()) {
                    Some(i) => out.push_str(args[i]),
                    // 非法占位符形态 / 索引越界：原样保留 `{...}` 段
                    None => out.push_str(&rest[open..open + close + 2]),
                }
                rest = &after_open[close + 1..];
            }
            // 未闭合 `{`：剩余整体按字面量保留
            None => {
                out.push_str(&rest[open..]);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 按当前 locale 渲染消息（迁移目标调用形态）。
///
/// - En 或目录缺行 → 英文模板填参（fallback 永远可用）
/// - ZhCn 且目录命中 → 中文模板填参
///
/// En 快路径（2026-09-30）：无占位符模板（不含 `{`）直接整串返回，
/// 跳过 substitute 的逐段拷贝。返回类型维持 String（Cow 方案会破坏
/// 236 处调用点，错误路径上一次分配不值得 API 变更）。
pub fn msg(en_template: &str, args: &[&str]) -> String {
    // En：永不查目录（旧逻辑），无占位符时直接整串返回（快路径，
    // 跳过 substitute 逐段拷贝）；有占位符走 substitute 填参。
    if current_locale() == Locale::En {
        return if args.is_empty() || !en_template.contains('{') {
            en_template.to_owned()
        } else {
            substitute(en_template, args)
        };
    }
    // ZhCn：空参也必须查目录——zh 模板可能无占位符但文本不同。
    match catalog().get(en_template) {
        Some(zh) => substitute(zh, args),
        None => substitute(en_template, args),
    }
}

/// 目录条目数（观测/CI 门禁用：防止目录被清空后静默全英文）。
pub fn catalog_len() -> usize {
    catalog().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_locale() {
        set_locale(Locale::En);
    }

    #[test]
    fn catalog_loads_with_entries() {
        assert!(catalog().len() > 0, "zh_CN.tsv 应至少有一条条目");
    }

    #[test]
    fn msg_en_returns_template_filled() {
        set_locale(Locale::En);
        assert_eq!(
            msg("table not found: {0}", &["users"]),
            "table not found: users"
        );
        reset_locale();
    }

    #[test]
    fn msg_zh_cn_uses_catalog_template() {
        set_locale(Locale::ZhCn);
        assert_eq!(msg("table not found: {0}", &["users"]), "表 users 不存在");
        reset_locale();
    }

    #[test]
    fn msg_missing_entry_falls_back_to_english() {
        set_locale(Locale::ZhCn);
        assert_eq!(
            msg("not registered in catalog {0}", &["x"]),
            "not registered in catalog x",
            "目录缺行必须回退英文模板（漂移不致命）"
        );
        reset_locale();
    }

    #[test]
    fn msg_no_args_returns_verbatim() {
        set_locale(Locale::ZhCn);
        // 命中条目（无占位符）
        let s = msg("membership change replication failed", &[]);
        assert!(!s.is_empty());
        reset_locale();
    }

    #[test]
    fn locale_parse_roundtrip() {
        assert_eq!(Locale::from_str("zh_CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_str("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_str("fr"), None);
    }

    // ── substitute 边界语义（单遍扫描实现契约）──────────────────

    #[test]
    fn substitute_arg_containing_placeholder_not_resubstituted() {
        // 旧逐参 replace 实现会输出 "x x"（参数文本被后续轮二次吞掉）；
        // 单遍扫描必须原样保留参数内容。
        assert_eq!(substitute("{0} {1}", &["{1}", "x"]), "{1} x");
    }

    #[test]
    fn substitute_out_of_range_index_kept_verbatim() {
        assert_eq!(substitute("{0} and {5}", &["a"]), "a and {5}");
    }

    #[test]
    fn substitute_non_numeric_placeholder_kept_verbatim() {
        // 守卫禁止这些形态进目录，但 fallback 路径（未登记模板）仍可能到达。
        // `{0:?}` 是整体非法形态（parse 不出索引）→ 整段原样保留，
        // 不拆成 "{0}" + "{:?}" 逐段解释（那是旧 replace 实现的语义）。
        assert_eq!(substitute("{name} {0:?}", &["v"]), "{name} {0:?}");
        assert_eq!(substitute("{0} then {bad}", &["v"]), "v then {bad}");
    }

    #[test]
    fn substitute_unclosed_brace_kept_verbatim() {
        assert_eq!(substitute("a {0} b {", &["X"]), "a X b {");
        assert_eq!(substitute("{0} {", &["X"]), "X {");
    }

    #[test]
    fn substitute_repeated_index() {
        assert_eq!(substitute("{0}/{0}", &["r"]), "r/r");
    }

    #[test]
    fn substitute_empty_template_and_no_args() {
        assert_eq!(substitute("", &[]), "");
        assert_eq!(substitute("plain text", &[]), "plain text");
    }

    /// 目录卫生守卫（设计文档 §5"目录漂移需 CI 检查"的落地）。
    ///
    /// 迁移期实证翻过的车（每条守卫都有真实案例）：
    /// 1. 非 `{n}` 占位符（`{}`/`{name}`/`{1:?}`）——substitute 只认数字索引，
    ///    其余原样漏出（protocol 批 `{1:?}` 实锤）；
    /// 2. en/zh 两侧占位符集合不一致——渲染缺参或漏参（engine 批复核发现）；
    /// 3. 重复键——TSV 后行覆盖前行，静默丢翻译；
    /// 4. 坏行（无制表符）——加载时静默 skip，条目失踪。
    /// 5. 空翻译列——zh_CN 下渲染出空消息。
    #[test]
    fn catalog_hygiene_guard() {
        let mut seen: HashMap<&'static str, ()> = HashMap::new();
        let mut non_comment = 0usize;
        for line in ZH_CN_TSV.lines() {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            non_comment += 1;
            let (en, zh) = line
                .split_once('\t')
                .unwrap_or_else(|| panic!("目录坏行（缺制表符分隔）: {line:?}"));
            let en = en.trim();
            let zh = zh.trim();
            assert!(!en.is_empty(), "空英文模板: {line:?}");
            assert!(!zh.is_empty(), "空中文翻译: {line:?}");
            assert!(
                seen.insert(en, ()).is_none(),
                "目录重复键（后行覆盖前行）: {en:?}"
            );
            let ph = |s: &str| -> Vec<String> {
                let mut v = Vec::new();
                let mut rest = s;
                while let Some(i) = rest.find('{') {
                    let Some(j) = rest[i..].find('}') else { break };
                    v.push(rest[i..=i + j].to_string());
                    rest = &rest[i + j + 1..];
                }
                v
            };
            for (side, s) in [("en", en), ("zh", zh)] {
                for p in ph(s) {
                    let idx_ok = p[1..p.len() - 1]
                        .chars()
                        .all(|c| c.is_ascii_digit())
                        && p.len() > 2;
                    assert!(
                        idx_ok,
                        "占位符必须为纯数字索引 {{n}}（substitute 不认其它形态），{side} 侧 {p:?} @ {en:?}"
                    );
                }
            }
            let mut en_ph = ph(en);
            let mut zh_ph = ph(zh);
            en_ph.sort();
            zh_ph.sort();
            assert_eq!(
                en_ph, zh_ph,
                "en/zh 占位符集合不一致（渲染将缺参/漏参）: {en:?}"
            );
        }
        assert!(non_comment > 200, "目录条目异常减少: {non_comment}");
    }
}
