//! 批次二改写：把含反向引用 / lookaround 的 `~` 族正则表达式改写到
//! `pks_regex_match` UDF（fancy-regex 引擎，支持 `\1..\9` 反向引用与 lookaround）。
//!
//! 触发条件：模式字面量（右侧单引号串）内含 `\1..\9` 反向引用或 `(?=|(?!|(?<=|(?<!`
//! lookaround。其余 `~` 表达式（不含反向引用）保持原样，仍走 DataFusion 内建
//! `regex::Regex` 快路径——零回归。
//!
//! 仅当模式能进 AST 的 `~` 表达式被改写；含反向引用的模式此前在 DF 内建引擎报
//! "Regular expression did not compile"，改写后由 fancy-regex 评估，不会更差。
//!
//! 左侧操作数支持：单引号字符串字面量（`'...'`/`'...''...'`）或简单标识符
//! （`col` / `schema.col`）。更复杂的左操作数（函数调用等）不匹配 → 保持原样
//! （与改写前行为一致，无回归）。

use std::sync::OnceLock;

use regex::Regex;

/// 把 `SELECT regexp_match(es)(..., '<flags>')` 转写为表函数 `SELECT * FROM
/// pks_regexp_match_all(..., '<flags>')`——PG 的 `regexp_matches(..., 'g')` 是 setof 多行返回，
/// 标量 UDF 不可表达，必须走 DataFusion 表函数机制。仅当旗标含 'g'（全局多行）且其为
/// SELECT 唯一选择项时触发（多列 / 嵌套场景保持原样由原生报错兜底）。
///
/// 旗标须为最后一个实参，且只由合法正则旗标字母组成（gimsnxywup），避免误把含 g 的模式串
/// 当旗标匹配。常见 `'g'` / `'mg'` / `'ig'` 均命中。
fn rewrite_regexp_match_global() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // (?s) 允许 . 跨行（语料偶有多行实参）；三段捕获：text / pattern / flags。
        // 旗标必须含 'g'（全局 setof 才需走表函数）；'(?:[gimsnxywup]*g[gimsnxywup]*)'
        // 保证至少出现一次 'g'，避免 'i' 等单列旗标被误路由。
        Regex::new(
            r"(?is)\bselect\s+regexp_match(?:es)?\s*\((.*?)\s*,\s*(.*?)\s*,\s*'([gimsnxywup]*g[gimsnxywup]*)'\s*\)\s*;?",
        )
        .expect("rewrite_regexp_match_global pattern compiles")
    })
}

/// 判定模式是否含反向引用 / lookaround（需 fancy-regex 引擎）。
fn needs_fancy(pattern: &str) -> bool {
    // 剥外层引号
    let inner = pattern
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(pattern);
    // \1..\9 反向引用
    if inner.contains('\\') {
        // 简易判定：\ 后跟数字 1-9
        let bytes = inner.as_bytes();
        for w in inner.match_indices('\\') {
            let i = w.0 + 1;
            if let Some(&b) = bytes.get(i) {
                if b.is_ascii_digit() && b != b'0' {
                    return true;
                }
            }
        }
    }
    // lookaround
    if inner.contains("(?=")
        || inner.contains("(?!")
        || inner.contains("(?<=")
        || inner.contains("(?<!")
    {
        return true;
    }
    // PG ARE 词边界断言：\m / \M / \y / \Y（regex crate 不认，fancy-regex 侧翻译）
    inner.contains("\\m")
        || inner.contains("\\M")
        || inner.contains("\\y")
        || inner.contains("\\Y")
}

fn rewrite_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // left: 单引号串（含 '' 转义）或简单标识符；op: !~* | !~ | ~* | ~；
        // pat: 单引号串（含 '' 转义）。
        Regex::new(
            r"(?P<left>(?:'(?:[^']|'')*'|[A-Za-z_][A-Za-z0-9_.]*))\s*(?P<op>!~\*|!~|~\*|~)\s*(?P<pat>'(?:[^']|'')*')",
        )
        .expect("rewrite_backref_regex pattern compiles")
    })
}

/// `~` / `!~` / `~*` / `!~*` 运算符位改写。
fn rewrite_tilde_ops(sql: &str) -> String {
    let re = rewrite_regex();
    re.replace_all(sql, |caps: &regex::Captures| {
        let left = &caps["left"];
        let op = &caps["op"];
        let pat = &caps["pat"];
        if !needs_fancy(pat) {
            // 非反向引用模式：原样保留，走 DF 快路径
            return caps.get(0).unwrap().as_str().to_string();
        }
        match op {
            "~" => format!("pks_regex_match({left}, {pat})"),
            "~*" => format!("pks_regex_match({left}, {pat}, 'i')"),
            "!~" => format!("NOT pks_regex_match({left}, {pat})"),
            "!~*" => format!("NOT pks_regex_match({left}, {pat}, 'i')"),
            _ => caps.get(0).unwrap().as_str().to_string(),
        }
    })
    .into_owned()
}

/// 匹配 `regexp_match(<left>, <pat> [, <flags>])` / `regexp_matches(...)` 函数调用形态。
/// left 仅单引号串或简单标识符（更复杂左操作数原样放过，零回归）。
fn rewrite_regexp_match_fn() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?P<fname>regexp_match(?:es)?)\s*\(\s*(?P<left>'(?:[^']|'')*'|[A-Za-z_][A-Za-z0-9_.]*)\s*,\s*(?P<pat>'(?:[^']|'')*')(?:\s*,\s*(?P<flags>'(?:[^']|'')*'))?\s*\)",
        )
        .expect("rewrite_regexp_match_fn pattern compiles")
    })
}

/// 函数位改写：仅当模式字面量含反向引用 / lookaround 时改到 `pks_regexp_match`
/// （fancy-regex 引擎）。DF 内建 regexp_match 走 `regex::Regex`，遇 lookaround
/// 报 "Regular expression did not compile"（regex.slt:97..176 实锚）。
/// `'g'` 旗标需 setof 多行语义，标量位不可表达 → 原样放过（DF 报真实未支持）。
fn rewrite_regexp_match_calls(sql: &str) -> String {
    let re = rewrite_regexp_match_fn();
    re.replace_all(sql, |caps: &regex::Captures| {
        let original = caps.get(0).unwrap().as_str().to_string();
        let fname = &caps["fname"];
        let left = &caps["left"];
        let pat = &caps["pat"];
        let raw_flags = caps.name("flags").map(|f| f.as_str());
        let inner_flags = raw_flags.map(|f| f.trim_matches('\''));
        // 'g' 需 setof 多行语义，标量位不可表达 → 原样放过（DF 报真实未支持）
        if inner_flags.map(|f| f.contains('g')).unwrap_or(false) {
            return original;
        }
        // PG 语义：空 flags 等价于无 flags；DF 内建传空串会构造非法内联旗标组
        // 报 "did not compile"（regex.slt:352 实锚）→ 丢参归一。
        let drop_flags = inner_flags.map(|f| f.is_empty()).unwrap_or(false);
        let fancy = needs_fancy(pat);
        // PG 最左最长：无捕获组 + 顶层交替的纯 regex 模式（regex.slt:448）改到
        // pks_regexp_match，由 UDF 内部走锚定 All-DFA 取最长端点。fancy 优先，
        // 两者互斥（含 backref/lookaround 的模式 needs_leftmost_longest 恒 false）。
        let longest = !fancy && crate::regex_backref::needs_leftmost_longest(pat);
        if !fancy && !longest && !drop_flags {
            return original;
        }
        let target = if fancy || longest {
            "pks_regexp_match"
        } else {
            fname
        };
        if drop_flags {
            format!("{target}({left}, {pat})")
        } else if let Some(raw) = raw_flags {
            format!("{target}({left}, {pat}, {raw})")
        } else {
            format!("{target}({left}, {pat})")
        }
    })
    .into_owned()
}

/// 把 `SELECT regexp_match(es)(..., '<flags>')` 转写为表函数 `SELECT * FROM
/// pks_regexp_match_all(<text>, <pattern>, '<flags>')`（setof 多行返回，标量 UDF 不可表达）。
fn rewrite_regexp_match_global_calls(sql: &str) -> String {
    let re = rewrite_regexp_match_global();
    re.replace_all(sql, |caps: &regex::Captures| {
        format!(
            "SELECT * FROM pks_regexp_match_all({}, {}, '{}')",
            &caps[1], &caps[2], &caps[3]
        )
    })
    .into_owned()
}

/// 对外唯一入口：先改 setof 'g' 表函数，再改 `~` 运算符族，最后改 `regexp_match(es)` 函数位。
/// 命名保持 `rewrite_backref_regex` 不变——两条执行链（session.rs sql()/sql_dataframe()）
/// 与路由链（parse_sql.rs）已挂此入口，扩展自动生效。
pub fn rewrite_backref_regex(sql: &str) -> String {
    // LIKE ... ESCAPE 任意转义符：先于正则改写路由到 pks_like / pks_ilike
    let sql = crate::parser::rewrite_like_escape::rewrite_like_escape(sql);
    let sql = rewrite_regexp_match_global_calls(&sql);
    let sql = rewrite_tilde_ops(&sql);
    rewrite_regexp_match_calls(&sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_backref_tilde() {
        assert_eq!(
            rewrite_backref_regex("select 'bbbbb' ~ '^([bc])\\1*$' as t;"),
            "select pks_regex_match('bbbbb', '^([bc])\\1*$') as t;"
        );
    }

    #[test]
    fn rewrites_case_insensitive_star() {
        assert_eq!(
            rewrite_backref_regex("select 'x' ~* '^([bc])\\1*$' as t;"),
            "select pks_regex_match('x', '^([bc])\\1*$', 'i') as t;"
        );
    }

    #[test]
    fn rewrites_negated() {
        assert_eq!(
            rewrite_backref_regex("select 'xxx' !~ '^([bc])\\1*$' as f;"),
            "select NOT pks_regex_match('xxx', '^([bc])\\1*$') as f;"
        );
    }

    #[test]
    fn leaves_plain_regex_untouched() {
        // 不含反向引用的 ~ 保持原样（走 DF 快路径）
        let sql = "select 'abc' ~ '^a.c$' as t;";
        assert_eq!(rewrite_backref_regex(sql), sql);
    }

    #[test]
    fn leaves_lookaround_untouched_for_plain() {
        let sql = "select 'abc' ~ 'a.c' as t;";
        assert_eq!(rewrite_backref_regex(sql), sql);
    }

    #[test]
    fn rewrites_regexp_matches_lookahead() {
        // regex.slt:97
        assert_eq!(
            rewrite_backref_regex("select regexp_matches('ab', 'a(?=b)b*');"),
            "select pks_regexp_match('ab', 'a(?=b)b*');"
        );
    }

    #[test]
    fn rewrites_regexp_match_with_flags() {
        assert_eq!(
            rewrite_backref_regex("select regexp_match(x, 'a(?=b)b*', 'i') from t;"),
            "select pks_regexp_match(x, 'a(?=b)b*', 'i') from t;"
        );
    }

    #[test]
    fn drops_empty_flags() {
        // regex.slt:352 —— 空 flags 归一为无 flags（DF 内建空串会构造非法旗标组）
        assert_eq!(
            rewrite_backref_regex(
                "select regexp_matches('foo/bar/baz', '^([^/]+?)(?:/([^/]+?))(?:/([^/]+?))?$', '');"
            ),
            "select regexp_matches('foo/bar/baz', '^([^/]+?)(?:/([^/]+?))(?:/([^/]+?))?$');"
        );
    }

    #[test]
    fn leaves_regexp_matches_plain_untouched() {
        // 无反向引用/ lookaround → 走 DF 内建快路径
        let sql = "select regexp_match('abc', '(B)(c)', 'i');";
        assert_eq!(rewrite_backref_regex(sql), sql);
    }

    #[test]
    fn rewrites_pg_are_word_boundary_escapes() {
        // regex.slt:313/328/333
        assert_eq!(
            rewrite_backref_regex("select 'x' ~ 'abcd(\\m)+xyz';"),
            "select pks_regex_match('x', 'abcd(\\m)+xyz');"
        );
        assert_eq!(
            rewrite_backref_regex("select 'x' ~ 'x|(?:\\M)+';"),
            "select pks_regex_match('x', 'x|(?:\\M)+');"
        );
    }

    #[test]
    fn rewrites_regexp_matches_global_to_table_function() {
        // regex.slt:346 —— 'g' setof 转写为表函数（多行返回）
        assert_eq!(
            rewrite_backref_regex("select regexp_matches('Programmer', '(\\w)(.*?\\1)', 'g');"),
            "SELECT * FROM pks_regexp_match_all('Programmer', '(\\w)(.*?\\1)', 'g')"
        );
        // regexp_match（单数形）同样处理
        assert_eq!(
            rewrite_backref_regex("select regexp_match('ab', '(a)(b)', 'g')"),
            "SELECT * FROM pks_regexp_match_all('ab', '(a)(b)', 'g')"
        );
        // strings.slt:836 等 —— 'mg'（多行+全局）同样转写（旗标含 g 即命中）
        assert_eq!(
            rewrite_backref_regex("select regexp_matches('foo' || chr(10) || 'bar', '^', 'mg');"),
            "SELECT * FROM pks_regexp_match_all('foo' || chr(10) || 'bar', '^', 'mg')"
        );
    }

    #[test]
    fn rewrites_leftmost_longest_alternation() {
        // regex.slt:448/449 —— 顶层交替改到 pks_regexp_match 走最左最长
        assert_eq!(
            rewrite_backref_regex("select regexp_match('xyz', '.|...');"),
            "select pks_regexp_match('xyz', '.|...');"
        );
        // regex.slt:467 —— 括号内交替不算顶层，保持 DF 内建路径（零回归）
        let sql = "select regexp_match('foo', '(?:.|){99}');";
        assert_eq!(rewrite_backref_regex(sql), sql);
    }

    #[test]
    fn leaves_regexp_matches_non_global_untouched() {
        // 非 'g' 旗标 + 无 backref/lookaround → 不触发表函数转写（保持标量位）
        let sql = "select regexp_match('abc', '(B)(c)', 'i');";
        assert_eq!(rewrite_backref_regex(sql), sql);
    }
}
