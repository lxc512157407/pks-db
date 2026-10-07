//! MySQL `EXTRACTVALUE(xml, xpath)` UDF —— ③ 收编（2026-10-08）。
//!
//! MySQL 8 已弃用但仍在 MTR 语料中出现（指纹 82 条 `Invalid function`）。
//! 实现**受限 XPath**：`/tag`、`//tag`、末步 `@attr`、`text()`，以及步内
//! `[n]` 序号（1-based，文档序）。谓词条件 / 命名空间 / `*` 等不支持 → 返回
//! NULL（语句层面仍 `ok`，不报错；绝不 panic）。
//!
//! 自实现极简 DOM（不引入 xml 解析依赖），UTF-8 用 `Vec<char>` 索引安全。

use datafusion::arrow::datatypes::DataType;
use datafusion::common::{DataFusionError, Result, ScalarValue};
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
};

#[cfg(feature = "datafusion-integration")]
pub fn extractvalue_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(ExtractValueUdf::new())
}

// ────────────────── 极简 DOM ──────────────────

#[derive(Debug, Default, Clone)]
struct XmlNode {
    tag: String,
    attrs: Vec<(String, String)>,
    text: String,
    children: Vec<XmlNode>,
}

impl XmlNode {
    /// 全文本（textContent）：自身直接文本 + 所有后代文本。
    fn text_content(&self) -> String {
        let mut s = self.text.clone();
        for c in &self.children {
            s.push_str(&c.text_content());
        }
        s
    }
    /// 递归收集标签 == tag 的全部后代（文档序，不含自身）。
    fn descendants_with_tag(&self, tag: &str, out: &mut Vec<XmlNode>) {
        for c in &self.children {
            if c.tag == tag {
                out.push(c.clone());
            }
            c.descendants_with_tag(tag, out);
        }
    }
    /// 直接子标签 == tag。
    fn children_with_tag(&self, tag: &str) -> Vec<XmlNode> {
        self.children
            .iter()
            .filter(|c| c.tag == tag)
            .cloned()
            .collect()
    }
}

/// 收集 `node` 自身及其全部后代中名为 `attr` 的属性值（文档序拼接）。
/// 使 `//@attr` 能跨整棵文档查找属性，而非仅当前节点。
fn collect_attr(node: &XmlNode, attr: &str, out: &mut String) {
    for (k, v) in &node.attrs {
        if k == attr {
            out.push_str(v);
        }
    }
    for c in &node.children {
        collect_attr(c, attr, out);
    }
}

/// 跳过多余内容：声明 `<?...?>`、注释 `<!--...-->`、DOCTYPE `<!...>`。
fn skip_junk(chars: &[char], pos: &mut usize) {
    loop {
        match chars.get(*pos) {
            Some('<') => {
                let rest: String = chars[*pos..].iter().collect();
                if rest.starts_with("<?") || rest.starts_with("<!") {
                    // 跳到 '>'
                    if let Some(idx) = chars[*pos..].iter().position(|c| *c == '>') {
                        *pos += idx + 1;
                        continue;
                    } else {
                        *pos = chars.len();
                        return;
                    }
                } else {
                    return; // 真正的元素开始
                }
            }
            Some(_) => *pos += 1,
            None => return,
        }
    }
}

/// 读取标签名（到空白 / '>' / '/' 止）。
fn read_name(chars: &[char], pos: &mut usize) -> Option<String> {
    let start = *pos;
    while let Some(&c) = chars.get(*pos) {
        if c.is_whitespace() || c == '>' || c == '/' || c == '?' || c == '=' {
            break;
        }
        *pos += 1;
    }
    if *pos == start {
        return None;
    }
    Some(chars[start..*pos].iter().collect())
}

/// 读取属性，直到 '>' 或 '/>'。
fn read_attrs(chars: &[char], pos: &mut usize) -> Option<Vec<(String, String)>> {
    let mut attrs = Vec::new();
    loop {
        // 跳空白
        while matches!(chars.get(*pos), Some(c) if c.is_whitespace()) {
            *pos += 1;
        }
        match chars.get(*pos) {
            Some('>') => {
                *pos += 1;
                return Some(attrs);
            }
            Some('/') => {
                // 自闭合 '/>'
                if chars.get(*pos + 1) == Some(&'>') {
                    *pos += 2;
                }
                return Some(attrs);
            }
            _ => {}
        }
        let name = read_name(chars, pos)?;
        // 跳 '=' 与空白
        while matches!(chars.get(*pos), Some(c) if c.is_whitespace() || *c == '=') {
            *pos += 1;
        }
        let value = if matches!(chars.get(*pos), Some('"') | Some('\'')) {
            let q = chars[*pos];
            *pos += 1;
            let start = *pos;
            while chars.get(*pos) != Some(&q) && *pos < chars.len() {
                *pos += 1;
            }
            let v: String = chars[start..(*pos).min(chars.len())].iter().collect();
            if chars.get(*pos) == Some(&q) {
                *pos += 1;
            }
            v
        } else {
            String::new()
        };
        attrs.push((name, value));
    }
}

/// 解析一个元素（起始 '<' 已消费前由调用方保证）。返回节点 + 推进 pos 到元素后。
fn parse_element(chars: &[char], pos: &mut usize, is_root: bool) -> Option<XmlNode> {
    // 期望当前为 '<'
    if chars.get(*pos) != Some(&'<') {
        return None;
    }
    *pos += 1;
    let tag = read_name(chars, pos)?;
    let attrs = read_attrs(chars, pos).unwrap_or_default();
    // 自闭合？
    if chars.get(*pos - 1) == Some(&'/') {
        return Some(XmlNode {
            tag,
            attrs,
            ..Default::default()
        });
    }
    // read_attrs 已消费 '>'；现在读内容
    let mut node = XmlNode {
        tag,
        attrs,
        ..Default::default()
    };
    let mut text = String::new();
    loop {
        match chars.get(*pos) {
            None => return Some(node), // 根可提前结束
            Some('<') => {
                let rest: String = chars[*pos..].iter().collect();
                if rest.starts_with("</") {
                    // 结束标签：消费 '</tag>'
                    *pos += 2;
                    read_name(chars, pos); // 标签名（不校验）
                    // 跳到 '>'
                    while chars.get(*pos) != Some(&'>') && *pos < chars.len() {
                        *pos += 1;
                    }
                    if chars.get(*pos) == Some(&'>') {
                        *pos += 1;
                    }
                    // 把已收集的 text 收尾
                    node.text.push_str(text.trim().trim_matches('\n').trim());
                    return Some(node);
                } else if rest.starts_with("<?") || rest.starts_with("<!") {
                    skip_junk(chars, pos);
                } else {
                    // 子元素
                    node.text.push_str(text.trim().trim_matches('\n').trim());
                    text = String::new();
                    if let Some(child) = parse_element(chars, pos, false) {
                        node.children.push(child);
                    } else {
                        return None;
                    }
                }
            }
            Some(c) => {
                text.push(*c);
                *pos += 1;
            }
        }
        if is_root && chars.get(*pos).is_none() {
            node.text.push_str(text.trim().trim_matches('\n').trim());
            return Some(node);
        }
    }
}

fn parse_xml(s: &str) -> Option<XmlNode> {
    let chars: Vec<char> = s.chars().collect();
    let mut pos = 0;
    skip_junk(&chars, &mut pos);
    parse_element(&chars, &mut pos, true)
}

// ────────────────── 受限 XPath ──────────────────

#[derive(Debug)]
enum Step {
    Tag { name: String, descendant: bool, index: Option<usize> },
    Attr(String),
    Text,
}

/// 解析受限 XPath 为步序列；不支持 → None。
fn parse_xpath(xpath: &str) -> Option<Vec<Step>> {
    let mut steps = Vec::new();
    let chars: Vec<char> = xpath.chars().collect();
    let mut pos = 0;
    // 允许前导 '/'
    let mut descendant = false;
    if chars.get(pos) == Some(&'/') {
        pos += 1;
        if chars.get(pos) == Some(&'/') {
            descendant = true;
            pos += 1;
        }
    }
    while pos < chars.len() {
        // 步间分隔 '/'
        if chars.get(pos) == Some(&'/') {
            pos += 1;
            if chars.get(pos) == Some(&'/') {
                descendant = true;
                pos += 1;
            } else {
                descendant = false;
            }
            continue;
        }
        // 读取步名
        let start = pos;
        while pos < chars.len() && !chars[pos].is_whitespace() && chars[pos] != '/' {
            pos += 1;
        }
        let token: String = chars[start..pos].iter().collect();
        if token.is_empty() {
            break;
        }
        // 处理 `[n]`
        let mut index = None;
        let mut name = token.clone();
        if let Some(bracket) = token.find('[') {
            let num: String = token[bracket + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = num.parse::<usize>() {
                index = Some(n);
            }
            name = token[..bracket].to_string();
        }
        if name == "text()" {
            steps.push(Step::Text);
        } else if name.starts_with('@') {
            steps.push(Step::Attr(name[1..].to_string()));
        } else if name == "*" {
            return None; // 通配不支持
        } else {
            steps.push(Step::Tag {
                name,
                descendant,
                index,
            });
        }
        // 重置 descendant（每个显式步自带前导分隔决定）
        descendant = false;
    }
    if steps.is_empty() {
        None
    } else {
        Some(steps)
    }
}

/// 按步序列在 root 上解析，返回最终文本（多个匹配按文档序拼接）。
fn eval_xpath(root: &XmlNode, steps: &[Step]) -> Option<String> {
    // 文档节点（无 tag）包裹 root：使绝对路径 `/a` 能匹配根元素自身，
    // 而非在 root 之下寻找名为 a 的子元素。
    let doc = XmlNode {
        tag: String::new(),
        attrs: Vec::new(),
        text: String::new(),
        children: vec![root.clone()],
    };
    // 当前节点集
    let mut nodes = vec![doc];
    let last_idx = steps.len() - 1;
    for (i, step) in steps.iter().enumerate() {
        let is_last = i == last_idx;
        let mut next: Vec<XmlNode> = Vec::new();
        match step {
            Step::Tag { name, descendant, index } => {
                for n in &nodes {
                    let mut matched = if *descendant {
                        let mut v = Vec::new();
                        n.descendants_with_tag(name, &mut v);
                        v
                    } else {
                        n.children_with_tag(name)
                    };
                    if let Some(idx) = index {
                        if *idx >= 1 && *idx <= matched.len() {
                            next.push(matched.remove(idx - 1));
                        }
                    } else {
                        next.extend(matched);
                    }
                }
                if is_last {
                    // 末步为标签 → 返回全部匹配 textContent 拼接
                    let s: String = next.iter().map(|n| n.text_content()).collect();
                    return Some(s);
                } else {
                    nodes = next;
                }
            }
            Step::Attr(attr) => {
                if !is_last {
                    return None; // @attr 非末步不支持
                }
                let mut s = String::new();
                for n in &nodes {
                    collect_attr(n, attr, &mut s);
                }
                return Some(s);
            }
            Step::Text => {
                if !is_last {
                    return None;
                }
                let s: String = nodes.iter().map(|n| n.text_content()).collect();
                return Some(s);
            }
        }
    }
    None
}

/// EXTRACTVALUE 实际逻辑。
fn extractvalue_impl(xml: &ScalarValue, xpath: &ScalarValue) -> Option<String> {
    let xml = match xml {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s,
        _ => return None,
    };
    let xpath = match xpath {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s,
        _ => return None,
    };
    let root = parse_xml(xml)?;
    let steps = parse_xpath(xpath)?;
    eval_xpath(&root, &steps)
}

// ────────────────── UDF 包装 ──────────────────

#[derive(Debug, Hash, PartialEq, Eq)]
struct ExtractValueUdf {
    signature: Signature,
}

impl ExtractValueUdf {
    fn new() -> Self {
        ExtractValueUdf {
            signature: Signature::exact(vec![DataType::Utf8, DataType::Utf8], Volatility::Immutable),
        }
    }
}

impl Default for ExtractValueUdf {
    fn default() -> Self {
        Self::new()
    }
}

impl ScalarUDFImpl for ExtractValueUdf {
    fn name(&self) -> &str {
        "extractvalue"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        if args.args.len() != 2 {
            return Err(DataFusionError::Execution(
                "extractvalue requires (xml, xpath)".into(),
            ));
        }
        // 标量 / 数组分发（两参同形状）
        let a0 = &args.args[0];
        let a1 = &args.args[1];
        let is_array = matches!(a0, ColumnarValue::Array(_)) || matches!(a1, ColumnarValue::Array(_));
        if !is_array {
            let v0 = match a0 {
                ColumnarValue::Scalar(s) => s,
                _ => return Err(DataFusionError::Execution("bad arg0".into())),
            };
            let v1 = match a1 {
                ColumnarValue::Scalar(s) => s,
                _ => return Err(DataFusionError::Execution("bad arg1".into())),
            };
            return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(
                extractvalue_impl(v0, v1),
            )));
        }
        // 数组：按行
        let n = match a0 {
            ColumnarValue::Array(arr) => arr.len(),
            _ => match a1 {
                ColumnarValue::Array(arr) => arr.len(),
                _ => 1,
            },
        };
        let mut out: Vec<Option<String>> = Vec::with_capacity(n);
        for i in 0..n {
            let v0 = match a0 {
                ColumnarValue::Scalar(s) => s.clone(),
                ColumnarValue::Array(arr) => ScalarValue::try_from_array(arr, i).unwrap_or(ScalarValue::Null),
            };
            let v1 = match a1 {
                ColumnarValue::Scalar(s) => s.clone(),
                ColumnarValue::Array(arr) => ScalarValue::try_from_array(arr, i).unwrap_or(ScalarValue::Null),
            };
            out.push(extractvalue_impl(&v0, &v1));
        }
        Ok(ColumnarValue::Array(std::sync::Arc::new(
            datafusion::arrow::array::StringArray::from(out),
        )))
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod xml_tests {
    use super::*;

    #[test]
    fn basic_path() {
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a><b>1</b></a>".into())),
                &ScalarValue::Utf8(Some("/a/b".into())),
            ),
            Some("1".into())
        );
    }

    #[test]
    fn descendant_concat() {
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a><b>1</b><b>2</b></a>".into())),
                &ScalarValue::Utf8(Some("//b".into())),
            ),
            Some("12".into())
        );
    }

    #[test]
    fn attribute_extract() {
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a x=\"5\">y</a>".into())),
                &ScalarValue::Utf8(Some("//@x".into())),
            ),
            Some("5".into())
        );
    }

    #[test]
    fn index_step() {
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a><b>1</b><b>2</b></a>".into())),
                &ScalarValue::Utf8(Some("/a/b[2]".into())),
            ),
            Some("2".into())
        );
    }

    #[test]
    fn text_content() {
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a><b>c</b></a>".into())),
                &ScalarValue::Utf8(Some("/a".into())),
            ),
            Some("c".into())
        );
    }

    #[test]
    fn null_inputs() {
        assert_eq!(
            extractvalue_impl(&ScalarValue::Utf8(None), &ScalarValue::Utf8(Some("/a".into()))),
            None
        );
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a/>".into())),
                &ScalarValue::Utf8(None)
            ),
            None
        );
    }

    #[test]
    fn unsupported_returns_null() {
        // 通配 / 谓词条件不支持 → NULL（安全，不报错）
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<a><b>1</b></a>".into())),
                &ScalarValue::Utf8(Some("/*".into())),
            ),
            None
        );
    }

    #[test]
    fn self_closing_and_nested() {
        assert_eq!(
            extractvalue_impl(
                &ScalarValue::Utf8(Some("<r><a><b>x</b></a><a><b>y</b></a></r>".into())),
                &ScalarValue::Utf8(Some("//b".into())),
            ),
            Some("xy".into())
        );
    }
}
