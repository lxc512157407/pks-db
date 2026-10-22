//! plan65 S16：`json[b]_populate_record(set)` 列值的 PG 类型化渲染。
//!
//! 背景：S6a 的 record UDTF 只按列名建 Utf8 列，值一律放 JSON 原文——
//! `SELECT ia FROM json_populate_record(NULL::jsrec, '{"ia": [1,"2",null,4]}')`
//! 期望 PG 的 int[] 文本 `{1,2,NULL,4}`，实际是 JSON 文本
//! `[1, "2", null, 4]`（json.slt:1072 实锚，int[] 族 ~28 条 + json/text/
//! char 列 ~10 条 mismatch，为 mismatch 池最大单簇）。
//!
//! 机制：改写层（df_jsonop `record_factor_impl`）把复合字段表的
//! 「列名 + PG 类型文本」编进提示（`__pks_cols2:<json>`，向后兼容旧
//! `__pks_cols:` 纯名清单）；UDTF `cols_table2` 按 PG 类型渲染：
//! - **数组族**（`int[]`/`int[][]`…，任意元素类型）：JSON 数组 → PG 数组
//!   文本——元素**按元素类型**递归出文本（数字/布尔原样、字符串剥引号、
//!   null→NULL、对象/数组按 PG 嵌套 `{…}`），外层花括号、逗号分隔（嵌套数组
//!   每层同款，`[[1,2],[3,4]]` → `{{1,2},{3,4}}` 实锚）；空数组 `[]` → `{}`；
//!   `char(n)[]` 元素补 blanks（json.slt:1219 `{"1         ",…}` 实锚）；
//!   `json[]` 元素吃源跨度（json.slt:1304 `{ "k" : "v" }` 空格保真实锚）；
//! - **复合列**（plan65 S21，`rec jpop` / `reca jpop[]`）：字段表编进类型文本
//!   （`jpop(a:text,b:int4,c:timestamp)`），JSON 对象 → PG record 元组文本
//!   `(f1,f2,…)`——**声明序**、缺字段/null 留空位、含 `,{}()"\` 或空白的字段
//!   加引号（json.slt:1317 `(abc,,"Thu Jan 02 00:00:00 2003")` 实锚）；文本
//!   承载的 record 字面量 `"(abc,42,01.02.2003)"` 按 text→record 输入再渲染
//!   （:1320 锚）；复合数组元素二次加引号 → `{"(abc,456,)",NULL,…}`（:1331 锚）；
//! - **json 列**：有源跨度 = 原文切片（json.slt:1255 锚）；无源跨度 = **jsonb 源**
//!   → 按 jsonb→json cast 口径归一渲染（jsonb.slt:1835 `[123, "123", null,
//!   {"key": "value"}]` 实锚，非 serde 紧凑形）；
//! - **jsonb 列**：值按 jsonb 归一化渲染（键长序 + `": "`）；
//! - **text/char 列**：标量剥引号、数字/布尔原样（PG to_text 口径，字符串
//!   `"abc"` → `abc`，jsonb.slt:1826 `"123.45"` 实锚）；
//! - **数值列**：数字原样；**布尔**：t/f；**timestamp**：ISO → PG asctime
//!   （美式 mdy 点分隔日期 `01.02.2003` → `Thu Jan 02 00:00:00 2003`，
//!   DateStyle=Postgres 口径，:1317 实锚；会话时区渲染挂账——基行族全 naive）。
//!
//! 暂不覆盖（诚实边界，保持现值）：域类型列（`js_int_array_1d` 等——语料侧
//! `CREATE DOMAIN` 三条从未落地，见 plan65 S20「语料数据资产缺口」）；
//! `SELECT json_populate_record(…)` **投影形态**的 record 文本出口（另批，
//! 需改写层给标量 UDF 也编字段表）。

use serde_json::Value;

/// 提示里的列描述。
#[derive(Debug, Clone, PartialEq)]
pub struct ColSpec {
    pub name: String,
    /// PG 类型文本（`int4`/`_int4`/`text`/`json`/`jsonb`/`char(10)`…）。
    pub pg_type: String,
}

/// `__pks_cols2:` 载荷编码（JSON 数组：[名, 类型] 对）。
pub fn encode_cols2(cols: &[ColSpec]) -> String {
    let pairs: Vec<Vec<&str>> = cols
        .iter()
        .map(|c| vec![c.name.as_str(), c.pg_type.as_str()])
        .collect();
    serde_json::to_string(&pairs).unwrap_or_else(|_| "[]".to_string())
}

/// `__pks_cols2:` 载荷解码。
pub fn decode_cols2(text: &str) -> Result<Vec<ColSpec>, String> {
    let pairs: Vec<Vec<String>> =
        serde_json::from_str(text).map_err(|e| format!("pks cols2 payload invalid: {e}"))?;
    Ok(pairs
        .into_iter()
        .filter_map(|p| {
            let mut it = p.into_iter();
            let name = it.next()?;
            let pg_type = it.next().unwrap_or_default();
            Some(ColSpec { name, pg_type })
        })
        .collect())
}

/// PG 类型是否数组（`_int4` 前缀或 `…[]` 后缀或语料 `_int4` 形态）。
pub fn is_pg_array(t: &str) -> bool {
    t.starts_with('_') || t.ends_with("[]")
}

/// 数组类型的元素类型文本（`int4[]`→`int4`、`int4[][]`→`int4[]`、
/// `_int4`→`int4`、`jpop(…)[]`→`jpop(…)`）；非数组 → None。
fn array_elem_type(t: &str) -> Option<&str> {
    if let Some(inner) = t.strip_suffix("[]") {
        Some(inner)
    } else if let Some(rest) = t.strip_prefix('_') {
        Some(rest)
    } else {
        None
    }
}

/// 递归护栏深度（数组/复合嵌套由**用户文档**决定形态，byte-span 扫描与
/// 渲染按层递归——serde 解析限 128 层，此处收得更紧，超限诚实降级 NULL）。
const MAX_RENDER_DEPTH: usize = 8;

/// JSON 值 → PG 类型化文本（record UDTF 列值渲染主入口）。
pub fn render_typed(v: &Value, pg_type: &str) -> Option<String> {
    render_typed_src(v, pg_type, None)
}

/// 同上，但带该值在**源文档中的原文切片**（plan65 S20，json 型 byte-span 口径）。
///
/// PG `json`（非 b）列收容器值时输出 = 源文本原样（`'{"js": {"a": "bbb",
/// "b": null, "c": 123.45}}'` 的 js 列 → `{"a": "bbb", "b": null, "c": 123.45}`，
/// json.slt:1255 实锚；jpop 的 `a text` 列收 `[100,200,false]` 同理，:1037 锚）。
/// `src` 为 None 时 = **jsonb 源**（jsonb 存归一后的二进制、无原文跨度），
/// json 列出口按 PG 的 jsonb→json cast 口径归一渲染（jsonb.slt:1835/:1840 实锚
/// `[123, "123", null, {"key": "value"}]`），不是 serde 紧凑形。
pub fn render_typed_src(v: &Value, pg_type: &str, src: Option<&str>) -> Option<String> {
    render_depth(v, pg_type, src, 0)
}

fn render_depth(v: &Value, pg_type: &str, src: Option<&str>, depth: usize) -> Option<String> {
    if matches!(v, Value::Null) || depth > MAX_RENDER_DEPTH {
        return None;
    }
    if is_pg_array(pg_type) {
        // plan65 S21：元素按**元素类型**渲染（bpchar(n) 补位、json 元素吃
        // 源跨度、复合元素出元组文本），无元素类型时保持旧通用口径。
        let elem = array_elem_type(pg_type);
        return match v {
            // plan65 S16：字符串承载的 PG 数组文本（`{"ia": "{1,2,3}"}`，
            // json.slt:1088 实锚）——先按 PG 数组文本解析成元素序列再渲染。
            Value::String(s) => {
                parse_pg_array_text(s).map(|elems| pg_array_text(&elems, elem, None, depth))
            }
            Value::Array(items) => {
                // PG int[][] 列收 `[[], []]`：按列型维度校验全空 → `{}`（多维
                // 数组外层空 = 整体空，json.slt:1133/:1162 PG 实锚 `{}`）。
                if items.iter().all(is_empty_json_array) {
                    return Some("{}".to_string());
                }
                let spans: Vec<&str> = src.map(crate::jsonb_functions::arr_element_slices)
                    .unwrap_or_default();
                Some(pg_array_text(items, elem, Some(&spans), depth))
            }
            _ => None,
        };
    }
    // plan65 S21：复合类型列（`rec jpop` / `reca jpop[]` 的 `jpop(…)` 形态）
    // ——PG 输出 record 元组文本 `(f1,f2,…)`，缺字段留空（json.slt:1317 实锚
    // `(abc,,"Thu Jan 02 00:00:00 2003")`）。
    if let Some(fields) = composite_fields(pg_type) {
        return render_composite(v, &fields, src, depth);
    }
    match pg_type {
        "json" => Some(
            src.map(str::to_string)
                .unwrap_or_else(|| crate::jsonpath_functions::render_pg_jsonb(v)),
        ),
        "jsonb" => Some(crate::jsonpath_functions::render_pg_jsonb(v)),
        "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" => match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) => Some(s.clone()),
            // plan65 S22：声明维度**少于** JSON 实际嵌套时，PG 保留 JSON 形状、
            // 按同一标量型再下一层（`{"ia2":[[[1],[2],[3]]]}` as `int4[][]` →
            // `{{{1},{2},{3}}}`，json.slt:1819 实锚）。
            Value::Array(items) => Some(pg_array_text(items, Some(pg_type), None, depth)),
            _ => None,
        },
        "bool" => match v {
            Value::Bool(b) => Some(if *b { "t" } else { "f" }.to_string()),
            _ => None,
        },
        // timestamp 列：ISO/紧凑文本 → PG asctime（`Mon Dec 31 15:30:56 2012`，
        // json.slt:1022 基行族实锚；会话时区渲染挂账——基行族全 naive 无时区）。
        "timestamp" | "timestamptz" => match v {
            Value::String(s) => Some(render_pg_timestamp(s)),
            _ => None,
        },
        // text/bpchar/varchar 及未知类型：标量文本化（容器按源文本原文承载，
        // 无原文时 jsonb 渲染兜底——PG 对 text 列接 JSON 对象即 json→text
        // 出口，json.slt:1037 `[100,200,false]` 实锚）。
        _ => match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            other => Some(
                src.map(str::to_string)
                    .unwrap_or_else(|| crate::jsonpath_functions::render_pg_jsonb(other)),
            ),
        },
    }
}

/// 类型文本 `jpop(a:text,b:int4,c:timestamp)` → 字段表；非复合 → None。///
/// 形态域由改写层（df_jsonop `pg_type_text`）限定：只有命中复合类型字段表
/// 镜像的 `D::Custom` 才编成 `名(字段:型,…)`；`bpchar(10)`/`numeric(10,2)`
/// 这类带参基元型的段里没有 `:`，天然不匹配。
fn composite_fields(t: &str) -> Option<Vec<ColSpec>> {
    if is_pg_array(t) {
        return None;
    }
    let open = t.find('(')?;
    if !t.ends_with(')') || t.len() <= open + 2 {
        return None;
    }
    let parts = split_top_level(&t[open + 1..t.len() - 1]);
    let mut out = Vec::with_capacity(parts.len());
    for p in parts {
        let (name, ty) = p.split_once(':')?;
        let (name, ty) = (name.trim(), ty.trim());
        if name.is_empty() || ty.is_empty() {
            return None;
        }
        out.push(ColSpec {
            name: name.to_string(),
            pg_type: ty.to_string(),
        });
    }
    Some(out)
}

/// 顶层逗号分割（`(` `)` 内不切）——嵌套复合字段表 `outer(x:inner(a:int,b:text),y:int4)`。
fn split_top_level(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut depth) = (0usize, 0usize);
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&inner[start..]);
    out
}

/// 基行缺省的复合值归一（**只用于基行**，不碰文档值）。
///
/// `row(…)` 常量折叠后，基行里的复合字段可能是 JSON 数组文本承载
/// （`"[\"x\",3,\"2012-12-31 15:30:56\"]"`）或已解析的数组——两者都按字段表
/// 位次映射成具名对象，渲染层的复合分支才吃得到（文档侧给数组是 PG 的
/// `statement error` 形态，不经此处、维持不臆造）。
pub fn normalize_composite_value(v: &Value, pg_type: &str) -> Value {
    let Some(fields) = composite_fields(pg_type) else {
        return v.clone();
    };
    let carried = match v {
        Value::Array(items) => Value::Array(items.clone()),
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(inner) if inner.is_array() || inner.is_object() => inner,
            _ => return v.clone(),
        },
        other => return other.clone(),
    };
    match carried {
        Value::Object(_) => carried,
        Value::Array(items) => {
            let mut m = serde_json::Map::new();
            for (i, f) in fields.iter().enumerate() {
                if let Some(iv) = items.get(i) {
                    if !matches!(iv, Value::Null) {
                        m.insert(f.name.clone(), iv.clone());
                    }
                }
            }
            Value::Object(m)
        }
        _ => v.clone(),
    }
}

/// PG populate_record 的**复合列递归缺省**：文档给了复合值时，基行同列的
/// 元组仍按字段逐个补漏（json.slt:1348 实锚——`rec` 文档只给 a/c，
/// `b = 3` 来自基行 `row('x',3,'2012-12-31 15:30:56')::jpop`）。
///
/// 基行侧的复合值形态 = `row(…)` 常量折叠的 JSON 数组（位次 = 声明序），
/// 或 record 字面量文本；两者都不是（如非复合列）→ 原值返回。
pub fn merge_composite_default(doc: &Value, pg_type: &str, base: &Value) -> Value {
    let Some(fields) = composite_fields(pg_type) else {
        return doc.clone();
    };
    let Value::Object(m) = doc else {
        return doc.clone();
    };
    let bases: Vec<Option<Value>> = match base {
        Value::Array(items) => fields
            .iter()
            .enumerate()
            .map(|(i, _)| items.get(i).cloned())
            .collect(),
        Value::Object(b) => fields
            .iter()
            .map(|f| b.get(f.name.as_str()).cloned())
            .collect(),
        Value::String(s) => match parse_record_literal(&strip_json_quotes(s)) {
            Some(parts) => parts
                .into_iter()
                .map(|p| p.map(Value::String))
                .collect::<Vec<Option<Value>>>(),
            None => return doc.clone(),
        },
        _ => return doc.clone(),
    };
    let mut out = m.clone();
    for (i, f) in fields.iter().enumerate() {
        if out.contains_key(f.name.as_str()) {
            continue;
        }
        if let Some(Some(bv)) = bases.get(i) {
            if !matches!(bv, Value::Null) {
                out.insert(f.name.clone(), bv.clone());
            }
        }
    }
    Value::Object(out)
}

/// 整行文档 → PG record 元组文本 `(f1,f2,…)`（plan65 S22：populate 族
/// **投影形态**的单列出口——UDTF 建多列后由本入口把每行折成元组文本）。
/// `src` 为该行在源数组中的原文切片（json 型 byte-span 口径，可 None）。
pub fn row_tuple_text(v: &Value, fields: &[ColSpec], src: Option<&str>) -> Option<String> {
    render_composite(v, fields, src, 0)
}

/// 复合列值 → PG record 元组文本 `(f1,f2,…)`（声明序，缺字段/null → 空位）。
fn render_composite(v: &Value, fields: &[ColSpec], src: Option<&str>, depth: usize) -> Option<String> {
    let parts: Vec<String> = match v {
        Value::Object(m) => fields
            .iter()
            .map(|f| {
                let val = m.get(f.name.as_str());
                let span = match (val, src) {
                    (Some(_), Some(s)) => crate::jsonb_functions::raw_path_span(
                        s,
                        std::slice::from_ref(&crate::jsonb_functions::PathSeg::Key(f.name.clone())),
                    ),
                    _ => None,
                };
                record_field(val.and_then(|vv| render_depth(vv, &f.pg_type, span, depth + 1)))
            })
            .collect(),
        // 文本承载的 record 字面量（`'{"rec": "(abc,42,01.02.2003)"}'`，
        // json.slt:1320 实锚——PG 按 text→record 输入解析再按型出文本）。
        Value::String(s) => {
            let literal = parse_record_literal(&strip_json_quotes(s))?;
            fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let text = literal
                        .get(i)
                        .and_then(|o| o.as_ref())
                        .and_then(|raw| {
                            render_depth(
                                &Value::String(raw.clone()),
                                &f.pg_type,
                                None,
                                depth + 1,
                            )
                        });
                    record_field(text)
                })
                .collect()
        }
        // PG 对数组/标量灌复合列是**报错**（`column "rec" is of type jpop but
        // expression is of type integer[]`），此处不臆造值。
        _ => return None,
    };
    Some(format!("({})", parts.join(",")))
}

/// record 字段文本 → 元组位（NULL/缺失 → 空位；特殊字符按 PG record_out 加引号）。
fn record_field(text: Option<String>) -> String {
    match text {
        None => String::new(),
        Some(s) => {
            let needs = s.is_empty()
                || s
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, ',' | '{' | '}' | '(' | ')' | '"' | '\\'));
            if needs {
                format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                s
            }
        }
    }
}

/// PG record 字面量文本 → 字段序列（`()` 空元组、`""` 空串非 NULL、`,` 间空 = NULL）。
fn parse_record_literal(lit: &str) -> Option<Vec<Option<String>>> {
    let t = lit.trim();
    if !t.starts_with('(') || !t.ends_with(')') || t.len() < 2 {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut in_str, mut depth) = (false, 0usize);
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_str {
            if ch == '\\' {
                if let Some(nxt) = chars.next() {
                    cur.push(nxt);
                }
            } else if ch == '"' {
                in_str = false;
                cur.push('"'); // 标记该段带引号（空引号段 ≠ NULL）
            } else {
                cur.push(ch);
            }
        } else {
            match ch {
                '"' => in_str = true,
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    out.push(take_record_part(&cur));
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
    }
    out.push(take_record_part(&cur));
    Some(out)
}

fn take_record_part(raw: &str) -> Option<String> {
    if raw.starts_with('"') {
        Some(raw[1..].to_string())
    } else if raw.trim().is_empty() {
        None
    } else {
        Some(raw.to_string())
    }
}

/// JSON 字符串值若本身是带引号文本（`"(a,b)"`）则剥引号还原。
fn strip_json_quotes(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return serde_json::from_str::<String>(t).unwrap_or_else(|_| t[1..t.len() - 1].to_string());
    }
    s.to_string()
}

/// 元素序列 → PG 数组文本（`elem` 缺省 = 通用口径，兼容改造前行为）。
fn pg_array_text(
    items: &[Value],
    elem: Option<&str>,
    spans: Option<&[&str]>,
    depth: usize,
) -> String {
    let inner: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, it)| pg_elem_typed(it, elem, spans.and_then(|sp| sp.get(i)).copied(), depth))
        .collect();
    format!("{{{}}}", inner.join(","))
}

/// 数组元素文本 + PG 数组引号规则（`char(10)` 元素先补位再判引号）。
fn pg_elem_typed(v: &Value, elem: Option<&str>, span: Option<&str>, depth: usize) -> String {
    let Some(t) = elem else {
        return pg_elem_text(v);
    };
    if matches!(v, Value::Null) {
        return "NULL".to_string();
    }
    // 型不匹配的形态（数字灌 bool 列等）保持旧通用口径，不臆造 NULL。
    let Some(mut text) = render_depth(v, t, span, depth + 1) else {
        return pg_elem_text(v);
    };
    if let Some(n) = bpchar_len(t) {
        // `char(10)[]` 元素按 PG 数组出口补 blanks（json.slt:1219 实锚
        // `{"1         ","2         ",NULL,"4         "}`；标量 bpchar 出口
        // 会裁尾空格，语料无短值锚，故补位只作用于数组元素）。
        if text.chars().count() < n {
            text.extend(std::iter::repeat_n(' ', n - text.chars().count()));
        }
    }
    // 嵌套数组元素是**结构**不是字符串文本，PG 直接递归出 `{…}` 不加引号
    // （`{{1,2},{3,4}}`，json.slt:1151 实锚）；数值型收数组值同上（S22 的
    // 维度提升形态，json.slt:1819）。其余类型（含 json/复合）的文本按引号
    // 规则处理。
    let structural = is_pg_array(t) || matches!(v, Value::Array(_) if is_numeric_scalar(t));
    if structural {
        text
    } else {
        quote_array_elem(&text)
    }
}

/// 数值标量型（维度提升与引号豁免共用判据，见 `render_depth` 数值臂）。
fn is_numeric_scalar(t: &str) -> bool {
    matches!(
        t,
        "int2" | "int4" | "int8" | "float4" | "float8" | "numeric"
    )
}

fn quote_array_elem(s: &str) -> String {
    let needs = s.is_empty()
        || s.chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | ',' | '{' | '}'));
    if needs {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

/// `bpchar(n)` 的补位长度；其他类型 None。
fn bpchar_len(t: &str) -> Option<usize> {
    t.strip_prefix("bpchar(")
        .and_then(|rest| rest.strip_suffix(')'))?
        .trim()
        .parse::<usize>()
        .ok()
}

/// timestamp 列值渲染：ISO/紧凑文本 → 微秒 → PG asctime；解析失败保原文
/// （诚实降级——语料外形态不造数据）。
fn render_pg_timestamp(s: &str) -> String {
    use pks_common::entity::extended_types::{ExtendedValue, format_timestamp_asctime};
    if let Some(us) = ExtendedValue::iso_ts_to_micros(s) {
        if let Some(text) = format_timestamp_asctime(us) {
            return text;
        }
    }
    // PG DateStyle=Postgres → 美式 mdy：`01.02.2003` = 2003-01-02（星期四，
    // json.slt:1317 复合列实锚）。既有 ISO 通道不吃点分隔日期形态。
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s.trim(), "%m.%d.%Y") {
        if let Some(naive) = d.and_hms_opt(0, 0, 0) {
            return pks_common::entity::extended_types::format_asctime_naive(&naive);
        }
    }
    s.to_string()
}

/// PG 数组文本（`{1,2,NULL}` / `{{1},{2}}` / `{"(a,b)",NULL}`）→ 元素序列
/// （引号元素剥引号、引号内的逗号/花括号不切割，嵌套花括号组按子文本保留）
/// ——只服务「JSON 字符串承载 PG 数组」的再解析。
fn parse_pg_array_text(text: &str) -> Option<Vec<Value>> {
    let t = text.trim();
    let inner = t.strip_prefix('{')?.strip_suffix('}')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    let mut in_str = false;
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_str {
            cur.push(ch);
            if ch == '\\' {
                if let Some(nxt) = chars.next() {
                    cur.push(nxt);
                }
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_str = true;
                cur.push(ch);
            }
            '{' => {
                depth += 1;
                cur.push(ch);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                push_pg_elem(&mut out, &cur);
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    push_pg_elem(&mut out, &cur);
    Some(out)
}

fn push_pg_elem(out: &mut Vec<Value>, raw: &str) {
    let s = raw.trim();
    if s.starts_with('{') && s.ends_with('}') {
        // 嵌套子组：保留原文本、按子数组递归（渲染时经 Value::Array 分支）。
        if let Some(elems) = parse_pg_array_text(s) {
            out.push(Value::Array(elems));
            return;
        }
    }
    if s.eq_ignore_ascii_case("null") {
        out.push(Value::Null);
    } else if let Some(unq) = strip_pg_quotes(s) {
        // 带引号元素还原成**文本值**（`{"(abc,42,…)"}` 的复合元素、`{"1 "}`
        // 的 char 元素），渲染层按元素类型再决定引号（不还原会二次加引号）。
        out.push(Value::String(unq));
    } else if let Ok(n) = s.parse::<i64>() {
        out.push(Value::Number(n.into()));
    } else {
        out.push(Value::String(s.to_string()));
    }
}

/// PG 数组文本的引号元素 → 内容（`"…"` 形态，反斜杠转义还原）；非引号形态 None。
fn strip_pg_quotes(s: &str) -> Option<String> {
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(nxt) = chars.next() {
                out.push(nxt);
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// JSON 数组元素 → PG 标量文本（无元素类型时的通用口径；对象按 jsonb 归一
/// 渲染近似——复合列走 `pg_elem_typed` 的类型化路径）。
fn pg_elem_text(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        // PG 数组元素引号规则：含空白/引号/反斜杠/逗号/花括号须加引号；
        // 空串须加引号；纯标识符词裸放（{"1 ","2 "} 带尾空格须引号，
        // jsonb.slt:1802 实锚）。
        Value::String(s) => quote_array_elem(s),
        Value::Array(items) => json_to_pg_array(items),
        Value::Object(_) => crate::jsonpath_functions::render_pg_jsonb(v),
    }
}

/// 递归判定「全空数组」（`[]` / `[[],[]]` / …）——多维空收缩用。
fn is_empty_json_array(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.is_empty() || a.iter().all(is_empty_json_array),
        _ => false,
    }
}

/// JSON 数组 → PG 数组文本（`[1,2,null]` → `{1,2,NULL}`；嵌套递归）。
fn json_to_pg_array(items: &[Value]) -> String {
    let inner: Vec<String> = items.iter().map(pg_elem_text).collect();
    format!("{{{}}}", inner.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_column_asctime() {
        // json.slt:1022 基行族实锚：ISO → PG asctime
        assert_eq!(
            render_typed(&Value::String("2012-12-31 15:30:56".into()), "timestamp").unwrap(),
            "Mon Dec 31 15:30:56 2012"
        );
    }

    #[test]
    fn int_array_with_coercion_and_null() {
        // json.slt:1072 锚：字符串 "2" 强转 2、null 保 NULL
        let v: Value = serde_json::from_str(r#"[1, "2", null, 4]"#).unwrap();
        assert_eq!(
            render_typed(&v, "int[]").unwrap(),
            "{1,2,NULL,4}".to_string()
        );
    }

    #[test]
    fn nested_int_arrays() {
        let v: Value = serde_json::from_str(r#"[[1, 2], [3, 4]]"#).unwrap();
        assert_eq!(render_typed(&v, "int[][]").unwrap(), "{{1,2},{3,4}}");
        let empty: Value = serde_json::from_str(r#"[]"#).unwrap();
        assert_eq!(render_typed(&empty, "int[][]").unwrap(), "{}");
    }

    #[test]
    fn trailing_space_strings_quoted() {
        // jsonb.slt:1802 锚：char(10)[] 元素带尾空格须引号
        let v: Value = serde_json::from_str(r#"["1 ", "2 ", null, "4 "]"#).unwrap();
        assert_eq!(
            render_typed(&v, "char(10)[]").unwrap(),
            r#"{"1 ","2 ",NULL,"4 "}"#.to_string()
        );
    }

    #[test]
    fn json_column_keeps_source_span() {
        // json 型出口 = 源文本 byte-span（json.slt:1255 口径）
        let v: Value = serde_json::from_str(r#"{"a": "bbb", "c": 123.45}"#).unwrap();
        assert_eq!(
            render_typed_src(&v, "json", Some(r#"{"a": "bbb", "c": 123.45}"#)).unwrap(),
            r#"{"a": "bbb", "c": 123.45}"#
        );
    }

    #[test]
    fn json_column_without_span_is_jsonb_cast() {
        // 无跨度 = jsonb 源（jsonb 存归一形态、无原文跨度）→ jsonb→json cast 口径
        // （jsonb.slt:1835 实锚 `[123, "123", null, {"key": "value"}]`）
        let v: Value = serde_json::from_str(r#"{"k":"v"}"#).unwrap();
        assert_eq!(render_typed(&v, "json").unwrap(), r#"{"k": "v"}"#);
        let arr: Value = serde_json::from_str(r#"[123,"123",null,{"key":"value"}]"#).unwrap();
        assert_eq!(
            render_typed(&arr, "json").unwrap(),
            r#"[123, "123", null, {"key": "value"}]"#
        );
    }

    #[test]
    fn mdy_date_asctime() {
        // PG DateStyle=Postgres：`01.02.2003` = 2003-01-02 = 星期四（:1317 锚）
        assert_eq!(render_pg_timestamp("01.02.2003"), "Thu Jan 02 00:00:00 2003");
        // 解析失败保原文（不臆造值）
        assert_eq!(render_pg_timestamp("not-a-date"), "not-a-date");
    }

    /// jpop 字段表（改写层编出的 S21 形态）。
    fn jpop_type() -> String {
        "jpop(a:text,b:int4,c:timestamp)".to_string()
    }

    #[test]
    fn composite_object_to_record_text() {
        // json.slt:1317 实锚：声明序、b 缺失留空位、x 非字段被忽略、
        // 带空白的 timestamp 字段按 record_out 加引号
        let v: Value =
            serde_json::from_str(r#"{"a": "abc", "c": "01.02.2003", "x": 43.2}"#).unwrap();
        assert_eq!(
            render_typed(&v, &jpop_type()).unwrap(),
            r#"(abc,,"Thu Jan 02 00:00:00 2003")"#
        );
    }

    #[test]
    fn composite_record_literal_text_input() {
        // json.slt:1320 实锚：text→record 输入 `(abc,42,01.02.2003)` 再按型出文本
        let v = Value::String("(abc,42,01.02.2003)".to_string());
        assert_eq!(
            render_typed(&v, &jpop_type()).unwrap(),
            r#"(abc,42,"Thu Jan 02 00:00:00 2003")"#
        );
    }

    #[test]
    fn composite_array_elements_quoted() {
        // json.slt:1333 实锚：复合数组元素元组文本再按数组规则二次转义引号
        let doc = r#"[{"a": "abc", "b": 456}, null, {"c": "01.02.2003", "x": 43.2}]"#;
        let v: Value = serde_json::from_str(doc).unwrap();
        assert_eq!(
            render_typed_src(&v, &(jpop_type() + "[]"), Some(doc)).unwrap(),
            r#"{"(abc,456,)",NULL,"(,,\"Thu Jan 02 00:00:00 2003\")"}"#
        );
    }

    #[test]
    fn composite_array_from_pg_array_text() {
        // json.slt:1343 实锚：字符串承载 PG 数组文本 `{"(abc,42,…)"}`——
        // 引号内的逗号不得切分元素，剥引号后按复合输入再渲染
        let v = Value::String(r#"{"(abc,42,01.02.2003)"}"#.to_string());
        assert_eq!(
            render_typed(&v, &(jpop_type() + "[]")).unwrap(),
            r#"{"(abc,42,\"Thu Jan 02 00:00:00 2003\")"}"#
        );
    }

    #[test]
    fn composite_base_row_default_recurses() {
        // json.slt:1348 锚：文档给了 rec 的 a/c，b 仍从基行元组按位次补
        let doc: Value =
            serde_json::from_str(r#"{"a": "abc", "c": "01.02.2003", "x": 43.2}"#).unwrap();
        let base: Value = serde_json::from_str(r#"["x", 3, "2012-12-31 15:30:56"]"#).unwrap();
        let merged = merge_composite_default(&doc, &jpop_type(), &base);
        assert_eq!(
            render_typed(&merged, &jpop_type()).unwrap(),
            r#"(abc,3,"Thu Jan 02 00:00:00 2003")"#
        );
        // 非复合列原样返回（不吞值）
        let n = merge_composite_default(&doc, "int4", &base);
        assert_eq!(n, doc);
    }

    #[test]
    fn bpchar_array_elements_blank_padded() {
        // json.slt:1219 实锚：char(10)[] 元素补到 10 位再判引号
        let v: Value = serde_json::from_str(r#"[1, "2", null, 4]"#).unwrap();
        assert_eq!(
            render_typed(&v, "bpchar(10)[]").unwrap(),
            r#"{"1         ","2         ",NULL,"4         "}"#
        );
    }

    #[test]
    fn json_array_elements_source_verbatim() {
        // json.slt:1306 实锚：json[] 元素逐个吃源跨度（空格保真），
        // 标量字符串带 JSON 引号入数组文本
        let doc = r#"["aaa", null, [1, 2, "3", {}], { "k" : "v" }]"#;
        let v: Value = serde_json::from_str(doc).unwrap();
        assert_eq!(
            render_typed_src(&v, "json[]", Some(doc)).unwrap(),
            r#"{"\"aaa\"",NULL,"[1, 2, \"3\", {}]","{ \"k\" : \"v\" }"}"#
        );
    }

    #[test]
    fn jsonb_column_normalizes() {
        let v: Value = serde_json::from_str(r#"{"bb":1,"a":2}"#).unwrap();
        let out = render_typed(&v, "jsonb").unwrap();
        assert!(out.starts_with("{\"a\":"), "got {out}");
    }

    #[test]
    fn text_column_unquotes() {
        let v: Value = serde_json::from_str(r#""123.45""#).unwrap();
        assert_eq!(render_typed(&v, "text").unwrap(), "123.45");
    }

    #[test]
    fn cols2_roundtrip() {
        let cols = vec![
            ColSpec {
                name: "ia".into(),
                pg_type: "_int4".into(),
            },
            ColSpec {
                name: "t".into(),
                pg_type: "text".into(),
            },
        ];
        assert_eq!(decode_cols2(&encode_cols2(&cols)).unwrap(), cols);
    }

    #[test]
    fn pg_array_text_payload_reparsed() {
        // json.slt:1088 锚：JSON 字符串承载 PG 数组文本再解析
        let v = Value::String("{1,2,3}".to_string());
        assert_eq!(render_typed(&v, "int4[]").unwrap(), "{1,2,3}");
        let nested = Value::String("{{1,2},{3,4}}".to_string());
        assert_eq!(render_typed(&nested, "int4[][]").unwrap(), "{{1,2},{3,4}}");
    }

    #[test]
    fn domain_type_underscore_prefix() {
        // _int4 前缀形态同走数组分支
        let v: Value = serde_json::from_str(r#"[1, "2", null]"#).unwrap();
        assert_eq!(render_typed(&v, "_int4").unwrap(), "{1,2,NULL}");
    }

    #[test]
    fn all_empty_nested_array_collapses() {
        // json.slt:1133/:1162 锚：int[][] 收 [[],[]] → {}（多维全空收缩）
        let v: Value = serde_json::from_str(r#"[[], []]"#).unwrap();
        assert_eq!(render_typed(&v, "int4[][]").unwrap(), "{}");
        let deep: Value = serde_json::from_str(r#"[[[], []], [[], []]]"#).unwrap();
        assert_eq!(render_typed(&deep, "int4[][][]").unwrap(), "{}");
        // 非全空不收缩
        let mixed: Value = serde_json::from_str(r#"[[1, 2], [3, 4]]"#).unwrap();
        assert_eq!(render_typed(&mixed, "int4[][]").unwrap(), "{{1,2},{3,4}}");
    }

    /// plan65 S22：整行文档 → 元组文本（投影形态单列出口）。
    /// json.slt:1358 锚 `row(1,2)` + `{"f1":0,"f2":1}` → `(0,1)`；
    /// :1374 基行缺省链路在 jsonb_functions 侧单测，此处锚渲染件本体。
    #[test]
    fn row_tuple_text_from_object() {
        let fields = vec![
            ColSpec { name: "f1".into(), pg_type: "int8".into() },
            ColSpec { name: "f2".into(), pg_type: "int8".into() },
        ];
        let v: Value = serde_json::from_str(r#"{"f1": 0, "f2": 1}"#).unwrap();
        assert_eq!(row_tuple_text(&v, &fields, None).unwrap(), "(0,1)");
        // 缺字段 → 空位（json.slt:1374 `(0,2)` 的基行缺省由 merge 补齐后到达）
        let part: Value = serde_json::from_str(r#"{"f1": 0}"#).unwrap();
        assert_eq!(row_tuple_text(&part, &fields, None).unwrap(), "(0,)");
        // 文本值含特殊字符加引号
        let fields2 = vec![
            ColSpec { name: "a".into(), pg_type: "text".into() },
            ColSpec { name: "b".into(), pg_type: "int8".into() },
        ];
        let txt: Value = serde_json::from_str(r#"{"a": "x,y", "b": 2}"#).unwrap();
        assert_eq!(row_tuple_text(&txt, &fields2, None).unwrap(), "(\"x,y\",2)");
        // 文档是数组（PG 报错形态）→ None 不造值
        let arr: Value = serde_json::from_str(r#"[1,2]"#).unwrap();
        assert!(row_tuple_text(&arr, &fields, None).is_none());
    }
}
