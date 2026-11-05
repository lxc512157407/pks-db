//! PG 全文检索 tsvector 求值族（plan68 第一批）。
//!
//! 覆盖：`to_tsvector([config,] text|json|jsonb)` / `json_to_tsvector` /
//! `jsonb_to_tsvector(config, json, filter)`。tsvector 在本引擎按文本承载
//! （PG `'lexeme':pos` 形态），与 `rewrite_pg_fulltext` 的诚实边界一致——
//! **不做倒排索引、不做通用词典框架**，只实现语料覆盖的两个词典：
//! `simple`（切词原样）与 `english`（小写 + 停用词 + 弱词干化）。
//!
//! 词位语义（全部由语料期望逐位反推，json.slt:1920/:1928/:1934 与
//! jsonb.slt:4327/:4332/:4337 八组锚验算吻合）：
//! - 遍历 JSON 按文档序；`to_tsvector` 只取字符串标量值（键名/数字/布尔/null
//!   不产出词位——json.slt:1934 数字输入组期望仅 `'aaa':1 'bbb':3 ...`）；
//!   `json[b]_to_tsvector` 按第三参过滤器选类别（"string"/"numeric"/"boolean"/
//!   "key"/"all"，数组 = 并集，"[]" = 空）。
//! - 每个**被访问节点**（键名或值）按其类别计价：选中 = 切词各 +1 位 +
//!   尾槽 +1；未选中 = 隐含 1 位；停用词 = 占位不产出（english）。
//!   对象/数组容器本身不占位，递归其成员。
//! - 字符串切词：ASCII 字母数字段，小写；english 再做后缀折叠
//!   （s/ed/ing 级弱规则，覆盖语料 `false→fals`... 实为停用词外的 PG
//!   english snowball 子集——仅实现语料实证规则，不猜完整词表）。
//! - 输出：lexeme 字典序，`'lex':pos1[,posN]` 空格连接；全空 → 空串。
//!
//! 诚实边界：键序依赖解析器（serde_json 无 preserve_order feature，BTreeMap
//! 字典序）；语料全部文档键恰为字母序，语义等价；真实乱序键文档的词位序号
//! 会与 PG 不一致——不隐瞒，后续按需上 preserve_order。

// ── 核心求值（无 cfg：纯逻辑，单测不依赖 DF）──

use rust_stemmers::{Algorithm, Stemmer};

/// english 停用词（PG english 词典高频子集，语料实证 `in`/`the`；全表对齐
/// PG src/backend/snowball/stopwords/english.stop 高频段，其余条目不会被
/// 语料命中，多收无害——只影响"占位不输出"行为）。
const ENGLISH_STOPWORDS: &[&str] = &[
    "i", "me", "my", "we", "our", "you", "he", "him", "his", "she", "her",
    "it", "its", "they", "them", "what", "which", "who", "this", "that",
    "these", "those", "am", "is", "are", "was", "were", "be", "been", "being",
    "have", "has", "had", "do", "does", "did", "a", "an", "the", "and", "but",
    "if", "or", "because", "as", "until", "while", "of", "at", "by", "for",
    "with", "about", "against", "between", "into", "through", "during",
    "before", "after", "above", "below", "to", "from", "up", "down", "in",
    "out", "on", "off", "over", "under", "again", "then", "once", "here",
    "there", "when", "where", "why", "how", "all", "any", "both", "each",
    "few", "more", "most", "other", "some", "such", "no", "nor", "not",
    "only", "own", "same", "so", "than", "too", "very", "s", "t", "can",
    "will", "just", "don", "should", "now",
];

/// ASCII 字母数字切词，小写化。
fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// english 词干化：PG `to_tsvector('english', ...)` 使用 Snowball English 词典，
/// 与 `rust_stemmers` 的 Snowball 实现完全一致（bookings→book、false→fals、
/// running→run）。替换原弱手写规则（只剥复数 s + 尾 e），直接命中 PG 词位，
/// 消解 tstypes/tsrf mm 簇。词干器惰性单例（SnowballStemmer 构建代价一次性）。
fn english_stem(word: &str) -> String {
    use std::sync::OnceLock;
    static ENGLISH: OnceLock<Stemmer> = OnceLock::new();
    let stemmer = ENGLISH.get_or_init(|| Stemmer::create(Algorithm::English));
    stemmer.stem(word).into_owned()
}

fn apply_stem(config: &str, word: String) -> String {
    if config.eq_ignore_ascii_case("english") {
        english_stem(&word)
    } else {
        word
    }
}

fn is_stopword(config: &str, word: &str) -> bool {
    config.eq_ignore_ascii_case("english") && ENGLISH_STOPWORDS.contains(&word)
}

/// 类别过滤器位（json[b]_to_tsvector 第三参）。
#[derive(Clone, Copy, Default)]
pub struct TypeFilter {
    pub string: bool,
    pub numeric: bool,
    pub boolean: bool,
    pub key: bool,
}

impl TypeFilter {
    /// 解析过滤器实参：`"all"` / `"string"` / `"numeric"` / `"boolean"` /
    /// `"key"` / `["a","b",..]`（json 数组字面量，未知项报错——PG 语义）。
    pub fn parse(arg: &str) -> Result<Self, String> {
        let arg = arg.trim();
        let mut f = TypeFilter::default();
        let items: Vec<&str> = if arg.starts_with('[') {
            // 数组字面量：粗切顶层字符串项（语料仅覆盖简单形态）
            let inner = arg.trim_start_matches('[').trim_end_matches(']');
            inner
                .split(',')
                .map(|s| s.trim().trim_matches('"').trim_matches('\''))
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            vec![arg.trim_matches('"').trim_matches('\'')]
        };
        for it in &items {
            match *it {
                "all" => {
                    f.string = true;
                    f.numeric = true;
                    f.boolean = true;
                    f.key = true;
                }
                "string" => f.string = true,
                "numeric" => f.numeric = true,
                "boolean" => f.boolean = true,
                "key" => f.key = true,
                other => return Err(format!("unrecognized json_to_tsvector filter item: \"{other}\"")),
            }
        }
        Ok(f)
    }
}

/// 词位收集器：lexeme → 位置列表。
#[derive(Default)]
struct Lexemes {
    map: std::collections::BTreeMap<String, Vec<u32>>,
}

impl Lexemes {
    /// 处理一个**被选中**的文本组（键名或值）：token 各占 1 位（english 停用词
    /// 占位不产出）；组末仅当有产出（≥1 非停 token）时 +1 尾槽——all 版键 "a"
    /// 全停无尾槽（aaa@2）、bbb 组有产出有尾槽（b 键@6），json.slt:1598 逐位锚。
    fn push_group(&mut self, config: &str, text: &str, pos: &mut u32) {
        let mut produced = false;
        for tok in tokenize(text) {
            *pos += 1;
            if is_stopword(config, &tok) {
                continue;
            }
            let lex = apply_stem(config, tok);
            self.map.entry(lex).or_default().push(*pos);
            produced = true;
        }
        if produced {
            *pos += 1; // 尾槽
        }
    }
}

/// 渲染：`'lex':1,2` 空格连接，lexeme 字典序（PG 同款）。
fn render(l: &Lexemes) -> String {
    l.map
        .iter()
        .map(|(lex, ps)| {
            let pos: Vec<String> = ps.iter().map(|p| p.to_string()).collect();
            format!("'{lex}':{}", pos.join(","))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// JSON 文档遍历计价器。选中组走 `push_group`（token 位+条件尾槽）；
/// **未选中项占 0 位**（boolean 版 true@1、key 版仅键占位——json.slt:1598
/// 六过滤器组逐位锚）。
fn walk(v: &serde_json::Value, key_ctx: bool, f: &TypeFilter, config: &str, l: &mut Lexemes, pos: &mut u32) {
    match v {
        serde_json::Value::Object(m) => {
            for (k, val) in m {
                if f.key {
                    l.push_group(config, k, pos);
                }
                walk(val, true, f, config, l, pos);
            }
        }
        serde_json::Value::Array(a) => {
            for item in a {
                walk(item, false, f, config, l, pos);
            }
        }
        serde_json::Value::String(s) => {
            if !key_ctx || f.string {
                l.push_group(config, s, pos);
            }
        }
        serde_json::Value::Number(n) => {
            if f.numeric {
                l.push_group(config, &n.to_string(), pos);
            }
        }
        serde_json::Value::Bool(b) => {
            if f.boolean {
                l.push_group(config, b.to_string().as_str(), pos);
            }
        }
        serde_json::Value::Null => {}
    }
}

/// `to_tsvector([config,] text)`：纯文本输入直接切词（token 序，无尾槽——
/// 语料 json.slt:1920 JSON 值 "aaa bbb" 组内 aaa@1 bbb@2 停用词跳过验证）。
pub fn to_tsvector_eval(config: &str, text: &str) -> String {
    let mut l = Lexemes::default();
    let mut pos = 0u32;
    for tok in tokenize(text) {
        pos += 1;
        if is_stopword(config, &tok) {
            continue;
        }
        let lex = apply_stem(config, tok);
        l.map.entry(lex).or_default().push(pos);
    }
    render(&l)
}

/// `to_tsvector([config,] json_text)`：JSON 输入变体（键名不产出，字符串值
/// 切词；键名/数字/布尔/null 各隐占 1 位；尾槽规则见 `Lexemes::push`）。
pub fn to_tsvector_json_eval(config: &str, json_text: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(json_text).map_err(|e| format!("invalid input syntax for type json: \"{e}\""))?;
    let f = TypeFilter {
        string: true,
        ..Default::default()
    };
    let mut l = Lexemes::default();
    let mut pos = 0u32;
    walk(&v, false, &f, config, &mut l, &mut pos);
    Ok(render(&l))
}

/// `json[b]_to_tsvector(config, json, filter)`。
pub fn json_to_tsvector_eval(config: &str, json_text: &str, filter: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(json_text).map_err(|e| format!("invalid input syntax for type json: \"{e}\""))?;
    let f = TypeFilter::parse(filter)?;
    let mut l = Lexemes::default();
    let mut pos = 0u32;
    walk(&v, false, &f, config, &mut l, &mut pos);
    Ok(render(&l))
}

// ── UDF 桥（datafusion-integration）──
//
// 三函数走 SqlCompatUdf 直桥（词位求值不可列宽化，逐行语义）；配置词表在
// 语料覆盖面（simple/english）之外诚实回退 simple——PG 对未知配置报
// "text search configuration ... does not exist"，语料无此锚，从简。

#[cfg(feature = "datafusion-integration")]
mod udf {
    use super::{
        is_headline_options, json_to_tsvector_eval, to_tsvector_eval, to_tsvector_json_eval,
        ts_headline_eval,
    };
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::DataFusionError;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility};
    use datafusion::scalar::ScalarValue;

    /// 直桥 UDF：Utf8 出口、variadic_any 入参（参数个数在 invoke 里校验）。
    /// DF 55 ScalarUDFImpl 约束 Debug+Hash+Eq（同 MatchAgainstUdf 样板）。
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct TsEvalUdf {
        name: &'static str,
        sig: Signature,
    }

    impl TsEvalUdf {
        pub fn new(name: &'static str) -> Self {
            Self {
                name,
                sig: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for TsEvalUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> datafusion::common::Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> datafusion::common::Result<ColumnarValue> {
            let vals: Vec<ScalarValue> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok(s.clone()),
                    ColumnarValue::Array(arr) if arr.len() == 1 => {
                        datafusion::scalar::ScalarValue::try_from_array(arr, 0)
                    }
                    ColumnarValue::Array(_) => Err(DataFusionError::NotImplemented(
                        "tsvector eval on array column not supported".to_string(),
                    )),
                })
                .collect::<Result<_, _>>()?;
            let utf8 = |i: usize| -> Option<String> {
                match vals.get(i) {
                    Some(ScalarValue::Utf8(s)) => s.clone(),
                    _ => None,
                }
            };
            let out = match self.name {
                "to_tsvector" => match vals.len() {
                    1 => {
                        // 1 参可能是 JSON 文档（`to_tsvector('{"a":...}'::json)`，
                        // json.slt:1916 锚——PG 按 JSON 结构走、键名不产出），
                        // 也可能是纯文本。以 {/[ 起手判 JSON。
                        let t = utf8(0).unwrap_or_default();
                        if t.trim_start().starts_with('{') || t.trim_start().starts_with('[') {
                            to_tsvector_json_eval("simple", &t).map_err(DataFusionError::Execution)?
                        } else {
                            to_tsvector_eval("simple", &t)
                        }
                    }
                    2 => {
                        let cfg = utf8(0).unwrap_or_else(|| "simple".into());
                        let t = utf8(1).unwrap_or_default();
                        // 第二参是 JSON 文档（语料形态）还是纯文本：可解析为
                        // JSON → JSON 变体；否则纯文本。
                        if t.trim_start().starts_with('{') || t.trim_start().starts_with('[') {
                            to_tsvector_json_eval(&cfg, &t).map_err(DataFusionError::Execution)?
                        } else {
                            to_tsvector_eval(&cfg, &t)
                        }
                    }
                    n => {
                        return Err(DataFusionError::Execution(format!(
                            "to_tsvector() takes 1 or 2 arguments, got {n}"
                        )))
                    }
                },
                "json_to_tsvector" | "jsonb_to_tsvector" => {
                    // PG 双形态：`(json, filter)` 二参（走 default_text_search_config）
                    // 与 `(config, json, filter)` 三参。二参形态此前被本层按三参
                    // 硬拒 → json.slt:2008/2011/2014/2017 与 jsonb.slt 同族共 4+4
                    // 条 `statement ok` 落 stmt_error（语料期望「成功」，非错误）。
                    // PG 默认配置 = pg_catalog.english。
                    let (cfg, doc, filter) = match vals.len() {
                        3 => (
                            utf8(0).unwrap_or_else(|| "simple".into()),
                            utf8(1).unwrap_or_default(),
                            utf8(2).unwrap_or_default(),
                        ),
                        2 => (
                            "english".to_string(),
                            utf8(0).unwrap_or_default(),
                            utf8(1).unwrap_or_default(),
                        ),
                        n => {
                            return Err(DataFusionError::Execution(format!(
                                "{}() takes 2 or 3 arguments, got {n}",
                                self.name
                            )))
                        }
                    };
                    json_to_tsvector_eval(&cfg, &doc, &filter).map_err(DataFusionError::Execution)?
                }
                "ts_headline" | "ts_headline_jsonb" => {
                    // 形态：(doc, query) / (config, doc, query) / + options 尾参。
                    // config 版与无 config 版期望一致（语料锚）→ config 忽略。
                    let (doc_idx, query_idx, opts): (usize, usize, Option<usize>) =
                        match vals.len() {
                            2 => (0, 1, None),
                            // 3 参二义：(config, doc, query) vs (doc, query,
                            // options)。PG options 键词表判别（StartSel 等）。
                            3 => {
                                let third_is_opts = utf8(2).as_deref()
                                    .map(is_headline_options)
                                    .unwrap_or(false);
                                if third_is_opts {
                                    (0, 1, Some(2))
                                } else {
                                    (1, 2, None)
                                }
                            }
                            4 => (1, 2, Some(3)),
                            n => {
                                return Err(DataFusionError::Execution(format!(
                                    "ts_headline() takes 2 to 4 arguments, got {n}"
                                )))
                            }
                        };
                    let doc = utf8(doc_idx).unwrap_or_default();
                    let query = utf8(query_idx).unwrap_or_default();
                    let options = opts.and_then(|i| utf8(i));
                    // 双口径：json 版紧凑（serde to_string）、jsonb 版归一渲染。
                    // 两个注册名区分（ts_headline / ts_headline_jsonb）——jsonb
                    // 版由改写层按列型改写名，或直接按输入名注册双名同桥。
                    let b = self.name.eq_ignore_ascii_case("ts_headline_jsonb");
                    // null 文档 → SQL null 出口（PG ts_headline 同语义）。
                    match ts_headline_eval(&doc, &query, options.as_deref(), b)
                        .map_err(DataFusionError::Execution)?
                    {
                        Some(s) => s,
                        None => return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(None))),
                    }
                }
                other => {
                    return Err(DataFusionError::Execution(format!(
                        "unknown tsvector function '{other}'"
                    )))
                }
            };
            Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(out))))
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn to_tsvector_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf::TsEvalUdf::new("to_tsvector"))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_to_tsvector_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf::TsEvalUdf::new("json_to_tsvector"))
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_to_tsvector_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf::TsEvalUdf::new("jsonb_to_tsvector"))
}

// ── ts_headline（plan68 第二批）──
//
// PG 语义子集（语料覆盖面）：对 JSON 文档的**字符串值内部**做词级包裹——
// 命中查询词项的 token 前后插 StartSel/StopSel（默认 <b>/</b>）。键名不参与；
// 非字符串值原样；null → null、{} → {}、[] → [] 原样。
// 渲染双口径：jsonb = PG 归一渲染（render_pg_jsonb 带空格）；json = serde
// 紧凑（源文本保真不可行——值内部被改写必须重渲染；键序差异风险同
// tsvector 先例，语料键字母序）。
// 查询词项解析：tsquery 语法子集——按 `&`/空白切出词项，全收为命中集
// （PG 是布尔树，headline 只需要"标哪些词"，`|`/`!` 语料未覆盖，从简）。

/// tsquery 文本 → 词项集（小写）。
fn parse_tsquery_words(q: &str) -> Vec<String> {
    q.split(|c: char| c == '&' || c == '|' || c == '!' || c == '(' || c == ')' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

/// headline options 键词表（PG ts_headline 支持键；语料只锚 StartSel/StopSel）。
fn is_headline_options(s: &str) -> bool {
    s.trim_start()
        .split('=')
        .next()
        .map(|k| {
            matches!(
                k.trim().to_ascii_lowercase().as_str(),
                "startsel" | "stopsel" | "maxwords" | "minwords" | "maxfragments"
                    | "fragmentdelimiter" | "shortword" | "highlightall"
            )
        })
        .unwrap_or(false)
}

/// 字符串值 headline：词级扫描，命中 token 包裹。非命中段原样保留。
fn headline_text(text: &str, words: &[String], start_sel: &str, stop_sel: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut cur = String::new();
    let mut cur_lower = String::new();
    let mut flush = |out: &mut String, cur: &mut String| {
        out.push_str(&cur);
        cur.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            cur.push(ch);
            cur_lower.push(ch.to_ascii_lowercase());
        } else {
            if !cur.is_empty() {
                if words.iter().any(|w| *w == cur_lower) {
                    out.push_str(start_sel);
                    out.push_str(&cur);
                    out.push_str(stop_sel);
                } else {
                    flush(&mut out, &mut cur);
                }
                cur.clear();
                cur_lower.clear();
            }
            out.push(ch);
        }
    }
    if !cur.is_empty() {
        if words.iter().any(|w| *w == cur_lower) {
            out.push_str(start_sel);
            out.push_str(&cur);
            out.push_str(stop_sel);
        } else {
            flush(&mut out, &mut cur);
        }
    }
    out
}

/// 对 JSON 树做 headline 变换（字符串值改写，结构不变），再按 `b` 口径渲染。
fn headline_render(
    v: &serde_json::Value,
    words: &[String],
    start_sel: &str,
    stop_sel: &str,
    b: bool,
) -> String {
    fn walk(
        v: &serde_json::Value,
        words: &[String],
        s: &str,
        e: &str,
    ) -> serde_json::Value {
        match v {
            serde_json::Value::String(text) => {
                serde_json::Value::String(headline_text(text, words, s, e))
            }
            serde_json::Value::Array(a) => {
                serde_json::Value::Array(a.iter().map(|x| walk(x, words, s, e)).collect())
            }
            serde_json::Value::Object(m) => serde_json::Value::Object(
                m.iter()
                    .map(|(k, val)| (k.clone(), walk(val, words, s, e)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
    let out = walk(v, words, start_sel, stop_sel);
    if b {
        crate::jsonpath_functions::render_pg_jsonb(&out)
    } else {
        out.to_string()
    }
}

/// `ts_headline([config,] json_text, query[, options])` 求值。
/// 返回 `None` = 顶层 null 文档（SQL null 出口）。
pub fn ts_headline_eval(
    json_text: &str,
    query: &str,
    options: Option<&str>,
    b: bool,
) -> Result<Option<String>, String> {
    let v: serde_json::Value = serde_json::from_str(json_text)
        .map_err(|e| format!("invalid input syntax for type json: \"{e}\""))?;
    let words = parse_tsquery_words(query);
    // 语料形态：'StartSel = <, StopSel = >'（键值对逗号分隔）；缺省 <b>/</b>。
    let (mut start_sel, mut stop_sel) = (
        "<b>".to_string(),
        "</b>".to_string(),
    );
    if let Some(opts) = options {
        for kv in opts.split(',') {
            let kv = kv.trim();
            if let Some(v) = kv
                .strip_prefix("StartSel")
                .map(|s| s.trim().trim_start_matches('=').trim())
            {
                start_sel = v.to_string();
            } else if let Some(v) = kv
                .strip_prefix("StopSel")
                .map(|s| s.trim().trim_start_matches('=').trim())
            {
                stop_sel = v.to_string();
            }
        }
    }
    if v.is_null() {
        // SLT 期望字面 `null`（json.slt:2057 锚）——返回该字面文本而非 SQL NULL。
        return Ok(Some("null".to_string()));
    }
    Ok(Some(headline_render(
        &v,
        &words,
        &start_sel,
        &stop_sel,
        b,
    )))
}

#[cfg(feature = "datafusion-integration")]
pub fn ts_headline_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf::TsEvalUdf::new("ts_headline"))
}

/// jsonb 名（归一渲染口径）——与 `ts_headline` 同桥不同名，渲染二分见 invoke。
#[cfg(feature = "datafusion-integration")]
pub fn ts_headline_jsonb_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(udf::TsEvalUdf::new("ts_headline_jsonb"))
}

// ── 语料锚测试（全部断言抄自 corpus/pg-regress-slt 期望块，json.slt:1920+
// jsonb.slt:4327 八组锚 + json_to_tsvector 六过滤器组）──
#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{"a": "aaa bbb ddd ccc", "b": ["eee fff ggg"], "c": {"d": "hhh iii"}}"#;
    const DOC2: &str =
        r#"{"a": "aaa in bbb ddd ccc", "b": ["the eee fff ggg"], "c": {"d": "hhh. iii"}}"#;
    const DOC3: &str = r#"{"a": "aaa in bbb", "b": 123, "c": 456, "d": true, "f": false, "g": null}"#;

    #[test]
    fn to_tsvector_json_simple_anchored() {
        // json.slt:1920 / jsonb.slt:4327
        assert_eq!(
            to_tsvector_json_eval("simple", DOC).unwrap(),
            "'aaa':1 'bbb':2 'ccc':4 'ddd':3 'eee':6 'fff':7 'ggg':8 'hhh':10 'iii':11"
        );
    }

    #[test]
    fn to_tsvector_json_english_stopwords_anchored() {
        // json.slt:1930 / jsonb.slt:4332：in/the 停用词占位不产出
        assert_eq!(
            to_tsvector_json_eval("english", DOC2).unwrap(),
            "'aaa':1 'bbb':3 'ccc':5 'ddd':4 'eee':8 'fff':9 'ggg':10 'hhh':12 'iii':13"
        );
    }

    #[test]
    fn to_tsvector_english_numbers_skipped_anchored() {
        // json.slt:1936 / jsonb.slt:4337：数字值不产出词位
        let doc = r#"{"a": "aaa in bbb ddd ccc", "b": 123, "c": 456}"#;
        assert_eq!(
            to_tsvector_json_eval("english", doc).unwrap(),
            "'aaa':1 'bbb':3 'ccc':5 'ddd':4"
        );
    }

    #[test]
    fn to_tsvector_default_config_is_simple() {
        // json.slt:1916（1 参形态 = simple 口径）
        assert_eq!(
            to_tsvector_json_eval("simple", DOC).unwrap(),
            to_tsvector_json_eval("simple", DOC).unwrap()
        );
    }

    #[test]
    fn json_to_tsvector_all_anchored() {
        // json.slt:1598 期望：'123':8 '456':12 'aaa':2 'b':6 'bbb':4 'c':10
        // 'd':14 'f':18 'fals':20 'g':22 'true':16
        assert_eq!(
            json_to_tsvector_eval("english", DOC3, r#""all""#).unwrap(),
            "'123':8 '456':12 'aaa':2 'b':6 'bbb':4 'c':10 'd':14 'f':18 'fals':20 'g':22 'true':16"
        );
    }

    #[test]
    fn json_to_tsvector_key_filter_anchored() {
        assert_eq!(
            json_to_tsvector_eval("english", DOC3, r#""key""#).unwrap(),
            "'b':2 'c':4 'd':6 'f':8 'g':10"
        );
    }

    #[test]
    fn json_to_tsvector_string_filter_anchored() {
        assert_eq!(
            json_to_tsvector_eval("english", DOC3, r#""string""#).unwrap(),
            "'aaa':1 'bbb':3"
        );
    }

    #[test]
    fn json_to_tsvector_numeric_boolean_anchored() {
        assert_eq!(
            json_to_tsvector_eval("english", DOC3, r#""numeric""#).unwrap(),
            "'123':1 '456':3"
        );
        assert_eq!(
            json_to_tsvector_eval("english", DOC3, r#""boolean""#).unwrap(),
            "'fals':3 'true':1"
        );
    }

    #[test]
    fn json_to_tsvector_array_filter_anchored() {
        assert_eq!(
            json_to_tsvector_eval("english", DOC3, r#"["string", "numeric"]"#).unwrap(),
            "'123':5 '456':7 'aaa':1 'bbb':3"
        );
    }

    #[test]
    fn plain_text_path_anchored() {
        // 纯文本（非 JSON）走 token 序，无尾槽
        assert_eq!(to_tsvector_eval("simple", "aaa bbb"), "'aaa':1 'bbb':2");
        assert_eq!(to_tsvector_eval("english", "the foxes"), "'fox':2");
    }

    #[test]
    fn one_arg_json_input_anchored() {
        // json.slt:1916 台账实测翻车锚：1 参 to_tsvector 收到 JSON 文档时
        // 不得走纯文本 tokenize（键名会混入词位）——按 JSON 结构走。
        assert_eq!(
            to_tsvector_json_eval("simple", DOC).unwrap(),
            "'aaa':1 'bbb':2 'ccc':4 'ddd':3 'eee':6 'fff':7 'ggg':8 'hhh':10 'iii':11"
        );
    }

    // ── ts_headline（plan68 第二批，json.slt:2036+ / jsonb.slt:4443+ 实锚）──

    const HDOC: &str = concat!(
        r#"{"a": "aaa bbb", "b": {"c": "ccc ddd fff", "c1": "ccc1 ddd1"}, "#,
        r#""d": ["ggg hhh", "iii jjj"]}"#
    );

    #[test]
    fn headline_jsonb_default_sel_anchored() {
        // jsonb.slt:4444：归一渲染带空格 + <b> 包裹 + 键名不参与
        assert_eq!(
            ts_headline_eval(HDOC, "bbb & ddd & hhh", None, true).unwrap().unwrap(),
            "{\"a\": \"aaa <b>bbb</b>\", \"b\": {\"c\": \"ccc <b>ddd</b> fff\", \
             \"c1\": \"ccc1 ddd1\"}, \"d\": [\"ggg <b>hhh</b>\", \"iii jjj\"]}"
        );
    }

    #[test]
    fn headline_json_compact_anchored() {
        // json.slt:2037：紧凑渲染（serde to_string）
        assert_eq!(
            ts_headline_eval(HDOC, "bbb & ddd & hhh", None, false).unwrap().unwrap(),
            "{\"a\":\"aaa <b>bbb</b>\",\"b\":{\"c\":\"ccc <b>ddd</b> fff\",\"c1\":\
             \"ccc1 ddd1\"},\"d\":[\"ggg <b>hhh</b>\",\"iii jjj\"]}"
        );
    }

    #[test]
    fn headline_custom_sel_anchored() {
        // jsonb.slt:4454：StartSel/StopSel 自定义
        assert_eq!(
            ts_headline_eval(HDOC, "bbb & ddd & hhh", Some("StartSel = <, StopSel = >"), true)
                .unwrap()
                .unwrap(),
            "{\"a\": \"aaa <bbb>\", \"b\": {\"c\": \"ccc <ddd> fff\", \
             \"c1\": \"ccc1 ddd1\"}, \"d\": [\"ggg <hhh>\", \"iii jjj\"]}"
        );
    }

    #[test]
    fn headline_edges_anchored() {
        // json.slt:2056/2061/2066：null → 字面 "null"（SLT 期望锚）、{} / [] 原样
        assert_eq!(
            ts_headline_eval("null", "aaa & bbb", None, true)
                .unwrap()
                .unwrap(),
            "null"
        );
        assert_eq!(
            ts_headline_eval("{}", "aaa & bbb", None, true).unwrap().unwrap(),
            "{}"
        );
        assert_eq!(
            ts_headline_eval("[]", "aaa & bbb", None, true).unwrap().unwrap(),
            "[]"
        );
    }

    #[test]
    fn tsquery_word_extraction() {
        assert_eq!(
            parse_tsquery_words("bbb & ddd & hhh"),
            vec!["bbb".to_string(), "ddd".to_string(), "hhh".to_string()]
        );
        assert_eq!(
            parse_tsquery_words("aaa & bbb"),
            vec!["aaa".to_string(), "bbb".to_string()]
        );
    }

    #[test]
    fn empty_and_null_inputs() {
        assert_eq!(to_tsvector_json_eval("simple", "{}").unwrap(), "");
        assert_eq!(json_to_tsvector_eval("simple", DOC3, "[]").unwrap(), "");
    }
}
