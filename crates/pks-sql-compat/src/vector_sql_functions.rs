//! pgvector SQL 面 UDF 族（plan60 §9.3.7 挂账 → §9.3.8 落地，2026-10-08）。
//!
//! 两层结构（与 handoff ② JSONB 操作符面完全同款）：
//! - 路由层（`pks-datafusion/src/router/df_vectorop.rs`）把 AST 中的
//!   `::vector` / `::halfvec` / `::sparsevec` / `::bit` cast 与距离操作符
//!   （`<->` L2 / `<=>` cosine）改写为下列 UDF 调用（DataFusion 54 的
//!   `convert_data_type` 对 Custom 类型直接落 "Unsupported SQL type" 兜底，
//!   无法承载 PG 向量类型面）。
//! - 本模块提供 UDF 实现。向量值在 SQL 面以**文本**为载体（PKS 的
//!   `FieldType::Vector` 存储之外，DF provider 侧以 Utf8 / FixedSizeList
//!   两种形态出现），故所有 UDF 同时接受 Utf8 文本与 List 族数组入参。
//!
//! | cast / 操作符 | UDF |
//! |---|---|
//! | `'[...]'::vector`        | `to_vector(text)` |
//! | `'[...]'::vector(dim)`   | `to_vector_dim(text, dim)` |
//! | `'[...]'::halfvec`       | `to_halfvec(text)` |
//! | `'{i:v}/d'::sparsevec`   | `to_sparsevec(text)` |
//! | `'01'::bit`              | `to_bit(text)` |
//! | `a <-> b`                | `l2_distance(a, b)` |
//! | `a <=> b`                | `cosine_distance(a, b)` |
//! | `a + b` / `-` / `*` / `/`| `vector_add` / `vector_sub` / `vector_mul` / `vector_div`（pgvector 0.7+ 算术） |
//!
//! 距离度量底座复用引擎 SIMD 实现（`pks_engine::storage::vector::distance::distance`，
//! L2/Cosine/InnerProduct 三度量）；L1/Hamming/Jaccard 在本文件内实现。

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::array::{
    Array, FixedSizeListArray, Float32Array, Float64Array, LargeListArray, ListArray, StringArray,
    UInt64Array,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::DataType;
#[cfg(feature = "datafusion-integration")]
use datafusion::common::DataFusionError;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;

/// PG vector 维度上限（pgvector 上限 16000；超界报错）。
#[cfg(feature = "datafusion-integration")]
const MAX_VECTOR_DIM: usize = 16000;
/// PG halfvec 维度上限（pgvector 上限 4000）。
#[cfg(feature = "datafusion-integration")]
const MAX_HALFVEC_DIM: usize = 4000;

// ============================================================================
// 向量文本解析 / 格式化（PG 口径）
// ============================================================================

/// PG dense vector 文本解析：`[1,2,3]` / `{1,2,3}`（PG 数组文本，cast.slt
/// `'{1,2,3}'::real[]::vector` 链的中间形态）/ `1,2,3`（无括号）/ 空白容差 /
/// 单目 `+` 接受 / NaN·Inf·越界·未闭合·尾垃圾一律报错。
///
/// 边界（pgvector 首基线语料实证）：`'1,2,3'` ok（无括号宽容）；`''` ok
/// （空输入 → 0 维）；`'['` ok（裸开括号且无内容 → 0 维）；`'[ '` err
/// （开括号后有空白 → 期望闭合或数值）；`'[]'`/`'[ ]'`/`'[,]'` err（0 维拒收）。
#[cfg(feature = "datafusion-integration")]
pub fn parse_vector_text(s: &str) -> Result<Vec<f32>, String> {
    let t = s.trim();
    if t.is_empty() {
        return Ok(Vec::new()); // PG: ''::vector → 0 维（statement ok，输出不参与对拍）
    }
    // {} 数组文本与 [] 同形态（外层括号对）；{ } 空括号 = PG 数组空 → 0 维。
    let body: &str = if let Some(rest) = t.strip_prefix('[') {
        // '[' 单独出现 = 裸开括号且无内容 → 0 维（语料 statement ok）。
        let rest_t = rest.trim_end();
        if rest_t.is_empty() {
            if t.ends_with(']') {
                return Err("vector must have at least 1 dimension".to_string());
            }
            return Ok(Vec::new());
        }
        let Some(inner) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) else {
            return Err(format!("invalid vector input syntax: \"{s}\""));
        };
        if inner.trim().is_empty() {
            return Err("vector must have at least 1 dimension".to_string());
        }
        inner
    } else if let Some(inner) = t.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        if inner.trim().is_empty() {
            return Ok(Vec::new()); // '{}' = PG 空数组 → 0 维
        }
        inner
    } else if t.ends_with(']') || t.ends_with('}') {
        return Err(format!("invalid vector input syntax: \"{s}\""));
    } else {
        t
    };
    let mut out = Vec::new();
    for part in body.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return Err(format!("invalid vector input syntax: \"{s}\""));
        }
        let p = p.strip_prefix('+').unwrap_or(p);
        // PG 只接受十进制/科学计数数值字面量；Rust f32 的 "inf"/"nan" 字样
        // 必须显式拒绝（PG vector_in 拒 NaN/Infinity 字面量）。
        if p.eq_ignore_ascii_case("nan")
            || p.eq_ignore_ascii_case("inf")
            || p.eq_ignore_ascii_case("infinity")
        {
            return Err("malformed vector literal: NaN/Infinity not accepted".to_string());
        }
        let v: f32 = p
            .parse()
            .map_err(|_| format!("invalid vector input syntax: \"{s}\""))?;
        if !v.is_finite() {
            // f32 溢出（如 4e38 > 3.4028235e38）parse 得 inf → PG 报越界错。
            return Err("value out of range for vector element".to_string());
        }
        out.push(v);
    }
    Ok(out)
}

/// f32 → PG float4 文本口径（shortest round-trip，`{}` display + 科学计数分流）：
/// - 整数形态不带小数点（`5`、`-0`）
/// - 指数 < -4 或 ≥ 15 走科学计数（`1.5e+38`、`1e-05`），与 PG float4out 一致
#[cfg(feature = "datafusion-integration")]
fn fmt_f32_pg(v: f32) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let exp = v.abs().log10().floor() as i32;
    if (-4..15).contains(&exp) {
        format!("{v}")
    } else {
        // Rust {:e} → "1.5e38"；PG 口径补符号与两位指数 → "1.5e+38"
        let sci = format!("{v:e}");
        let (mant, e) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
        let exp: i32 = e.parse().unwrap_or(0);
        format!("{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// f64 → PG float8 文本口径（距离函数返回 double precision）：
/// 整数形态不带小数点；NaN/Infinity 按 PG 拼写。
#[cfg(feature = "datafusion-integration")]
fn fmt_f64_pg(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity".into() } else { "Infinity".into() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let exp = v.abs().log10().floor() as i32;
    if (-4..15).contains(&exp) {
        format!("{v}")
    } else {
        let sci = format!("{v:e}");
        let (mant, e) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
        let exp: i32 = e.parse().unwrap_or(0);
        format!("{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// `Vec<f32>` → PG dense vector 文本（`[1,2,3]`）。
#[cfg(feature = "datafusion-integration")]
pub fn format_vector_text(v: &[f32]) -> String {
    let mut s = String::from("[");
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&fmt_f32_pg(*x));
    }
    s.push(']');
    s
}

/// PG sparsevec 文本解析：`{1:2,3:4}/5`（1 基索引:值 / 总维数），也接受 dense
/// `[1,2,3]`。返回 (dense 值数组, dim)。
#[cfg(feature = "datafusion-integration")]
fn parse_sparse_text(s: &str) -> Result<(Vec<f32>, usize), String> {
    let t = s.trim();
    if t.is_empty() {
        return Ok((Vec::new(), 0));
    }
    if let Some((body, dim_s)) = t.rsplit_once('/') {
        let dim: usize = dim_s
            .trim()
            .parse()
            .map_err(|_| format!("invalid sparsevec syntax: \"{s}\""))?;
        let body = body.trim();
        if !(body.starts_with('{') && body.ends_with('}')) {
            return Err(format!("invalid sparsevec syntax: \"{s}\""));
        }
        let inner = &body[1..body.len() - 1];
        let mut values = vec![0f32; dim];
        if inner.trim().is_empty() {
            return Ok((values, dim));
        }
        let mut max_idx = 0usize;
        for pair in inner.split(',') {
            let (idx_s, val_s) = pair
                .split_once(':')
                .ok_or_else(|| format!("invalid sparsevec syntax: \"{s}\""))?;
            let idx: usize = idx_s
                .trim()
                .parse()
                .map_err(|_| format!("invalid sparsevec syntax: \"{s}\""))?;
            if idx < 1 || idx > dim {
                return Err(format!("sparsevec index {idx} out of range (dim {dim})"));
            }
            let val: f32 = val_s
                .trim()
                .trim_start_matches('+')
                .parse()
                .map_err(|_| format!("invalid sparsevec syntax: \"{s}\""))?;
            if !val.is_finite() {
                return Err("value out of range for sparsevec element".to_string());
            }
            values[idx - 1] = val;
            max_idx = max_idx.max(idx);
        }
        if max_idx > dim {
            return Err("sparsevec index out of range".to_string());
        }
        Ok((values, dim))
    } else {
        // dense 输入 → 转稀疏形态（dim = 元素数）
        let v = parse_vector_text(t)?;
        let dim = v.len();
        Ok((v, dim))
    }
}

/// dense 值 + dim → PG sparsevec 规范文本（非零元素才落 `{i:v}/d`）。
#[cfg(feature = "datafusion-integration")]
fn format_sparse_text(values: &[f32], dim: usize) -> String {
    let mut s = String::from("{");
    let mut first = true;
    for (i, v) in values.iter().enumerate() {
        if *v != 0.0 {
            if !first {
                s.push(',');
            }
            s.push_str(&format!("{}:{}", i + 1, fmt_f32_pg(*v)));
            first = false;
        }
    }
    s.push('}');
    s.push('/');
    s.push_str(&dim.to_string());
    s
}

/// PG bit 文本解析：`'10110'`（0/1 串）。空串 → 空。
#[cfg(feature = "datafusion-integration")]
fn parse_bit_text(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '0' => out.push(0),
            '1' => out.push(1),
            _ => return Err(format!("invalid bit string: \"{s}\"")),
        }
    }
    Ok(out)
}

// ============================================================================
// ScalarValue 入参归一化（Utf8 文本 / List 族数组双形态）
// ============================================================================

/// 把 ScalarValue（Utf8 文本或 List/FixedSizeList/LargeList 数组）归一化为
/// `Vec<f32>`。None = SQL NULL（调用方按 NULL 传播处理）。
#[cfg(feature = "datafusion-integration")]
fn scalar_to_vec_f32(v: &ScalarValue) -> Result<Option<Vec<f32>>, String> {
    match v {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) | ScalarValue::Utf8View(Some(s)) => {
            parse_vector_text(s).map(Some)
        }
        ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) | ScalarValue::Utf8View(None) => Ok(None),
        // 数值 NULL 也按 NULL 传播（非数值标量走 scalar_f32_num 的标量通道）。
        ScalarValue::Float32(None) | ScalarValue::Float64(None) | ScalarValue::Int64(None) => Ok(None),
        ScalarValue::List(arr) => {
            let list = arr.value(0);
            f32_array_to_vec(list.as_ref())
        }
        ScalarValue::LargeList(arr) => {
            let list = arr.value(0);
            f32_array_to_vec(list.as_ref())
        }
        ScalarValue::FixedSizeList(arr) => {
            let list = arr.value(0);
            f32_array_to_vec(list.as_ref())
        }
        other => Err(format!("expected vector text or list of floats, got {other:?}")),
    }
}

/// Arrow 数组（Float32/Float64 任选）→ Vec<f32>。
#[cfg(feature = "datafusion-integration")]
fn f32_array_to_vec(arr: &dyn Array) -> Result<Option<Vec<f32>>, String> {
    match arr.data_type() {
        DataType::Null => Ok(None),
        DataType::Float32 => {
            let a = arr.as_any().downcast_ref::<Float32Array>().unwrap();
            Ok(Some(a.values().to_vec()))
        }
        DataType::Float64 => {
            let a = arr.as_any().downcast_ref::<Float64Array>().unwrap();
            Ok(Some(a.values().iter().map(|x| *x as f32).collect()))
        }
        DataType::Int64 => Ok(Some(
            arr.as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .unwrap()
                .values()
                .iter()
                .map(|x| *x as f32)
                .collect(),
        )),
        other => Err(format!("expected float list element, got {other:?}")),
    }
}

/// bit 文本 / UInt64 列表 → Vec<u8>（0/1）。
#[cfg(feature = "datafusion-integration")]
fn scalar_to_bit(v: &ScalarValue) -> Result<Option<Vec<u8>>, String> {
    match v {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) | ScalarValue::Utf8View(Some(s)) => {
            parse_bit_text(s).map(Some)
        }
        ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) | ScalarValue::Utf8View(None) => Ok(None),
        ScalarValue::UInt64(Some(bits)) => {
            // 位图形态（binary_quantize 输出转 List(UInt64) 的兜底）：仅取低位段。
            let mut out = Vec::new();
            let mut n = *bits;
            while n > 0 {
                out.push((n & 1) as u8);
                n >>= 1;
            }
            out.reverse();
            Ok(Some(out))
        }
        ScalarValue::List(arr) => {
            let list = arr.value(0);
            bit_array_to_u8(list.as_ref())
        }
        ScalarValue::LargeList(arr) => {
            let list = arr.value(0);
            bit_array_to_u8(list.as_ref())
        }
        ScalarValue::FixedSizeList(arr) => {
            let list = arr.value(0);
            bit_array_to_u8(list.as_ref())
        }
        other => Err(format!("expected bit text, got {other:?}")),
    }
}

/// List 元素（UInt64 位图或 Float/Int 0/1 序列）→ Vec<u8>。
#[cfg(feature = "datafusion-integration")]
fn bit_array_to_u8(arr: &dyn Array) -> Result<Option<Vec<u8>>, String> {
    match arr.data_type() {
        DataType::Null => Ok(None),
        DataType::UInt64 => {
            let a = arr.as_any().downcast_ref::<UInt64Array>().unwrap();
            let mut out = Vec::new();
            for i in 0..a.len() {
                out.push(if a.value(i) != 0 { 1 } else { 0 });
            }
            Ok(Some(out))
        }
        DataType::Float32 => {
            let a = arr.as_any().downcast_ref::<Float32Array>().unwrap();
            Ok(Some(a.values().iter().map(|x| if *x != 0.0 { 1 } else { 0 }).collect()))
        }
        DataType::Int64 => {
            let a = arr.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap();
            Ok(Some(a.values().iter().map(|x| if *x != 0 { 1 } else { 0 }).collect()))
        }
        other => Err(format!("expected bit list element, got {other:?}")),
    }
}

fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// 数值标量通道（Float/Int 字面量，如 `'[1,2]'::vector * 2` 的 2）：
/// 文本一律不算标量（`'[3]'` 是 1 元素向量，与 `[1,2]` 做算术应报维度错）。
#[cfg(feature = "datafusion-integration")]
fn scalar_f32_num(v: &ScalarValue) -> Option<f32> {
    match v {
        ScalarValue::Float64(Some(x)) => Some(*x as f32),
        ScalarValue::Float32(Some(x)) => Some(*x),
        ScalarValue::Int64(Some(x)) => Some(*x as f32),
        _ => None,
    }
}

// ============================================================================
// 语义 core（纯函数：吃 ScalarValue，回 ScalarValue）
// ============================================================================

/// `to_vector(text)` → PG 规范 dense vector 文本。
#[cfg(feature = "datafusion-integration")]
pub fn to_vector_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_vector requires exactly 1 argument".into()));
    }
    let (ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s))) = &args[0] else {
        return match &args[0] {
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => {
                Ok(ScalarValue::Utf8(None))
            }
            // 已是 List/FixedSizeList（列引用）→ 透传文本化（算子改写可能把列
            // 传进来，如 vector_add 的列表实参侧）。
            other => {
                let v = scalar_to_vec_f32(other)
                    .map_err(exec_error)?
                    .ok_or_else(|| exec_error("to_vector: null input".into()))?;
                Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
            }
        };
    };
    let v = parse_vector_text(s).map_err(exec_error)?;
    Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
}

/// `to_vector_dim(text, dim)` → 带维度约束的 cast（`::vector(3)`）。
#[cfg(feature = "datafusion-integration")]
pub fn to_vector_dim_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error("to_vector_dim requires exactly 2 arguments".into()));
    }
    let dim = match &args[1] {
        ScalarValue::Int64(Some(d)) if *d > 0 && (*d as usize) <= MAX_VECTOR_DIM => *d as usize,
        _ => {
            return Err(exec_error(format!(
                "vector dimension must be between 1 and {MAX_VECTOR_DIM}"
            )))
        }
    };
    let out = to_vector_impl(&args[..1])?;
    let ScalarValue::Utf8(Some(text)) = &out else {
        return Ok(ScalarValue::Utf8(None));
    };
    let v = parse_vector_text(text).map_err(exec_error)?;
    if v.len() != dim {
        return Err(exec_error(format!(
            "expected {} dimensions, not {}",
            dim,
            v.len()
        )));
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
}

/// `to_halfvec(text)` → halfvec 文本（同 dense 形态，维度上限 4000）。
#[cfg(feature = "datafusion-integration")]
pub fn to_halfvec_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_halfvec requires exactly 1 argument".into()));
    }
    let (ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s))) = &args[0] else {
        return match &args[0] {
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => Ok(ScalarValue::Utf8(None)),
            other => {
                let v = scalar_to_vec_f32(other)
                    .map_err(exec_error)?
                    .ok_or_else(|| exec_error("to_halfvec: null input".into()))?;
                Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
            }
        };
    };
    let v = parse_vector_text(s).map_err(exec_error)?;
    if v.len() > MAX_HALFVEC_DIM {
        return Err(exec_error(format!(
            "halfvec cannot have more than {MAX_HALFVEC_DIM} dimensions"
        )));
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
}

/// `to_sparsevec(text)` → PG 规范 sparsevec 文本。
#[cfg(feature = "datafusion-integration")]
pub fn to_sparsevec_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_sparsevec requires exactly 1 argument".into()));
    }
    let (ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s))) = &args[0] else {
        return match &args[0] {
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => Ok(ScalarValue::Utf8(None)),
            other => {
                let v = scalar_to_vec_f32(other)
                    .map_err(exec_error)?
                    .ok_or_else(|| exec_error("to_sparsevec: null input".into()))?;
                let dim = v.len();
                return Ok(ScalarValue::Utf8(Some(format_sparse_text(&v, dim))));
            }
        };
    };
    let (v, dim) = parse_sparse_text(s).map_err(exec_error)?;
    Ok(ScalarValue::Utf8(Some(format_sparse_text(&v, dim))))
}

/// `to_bit(text)` → bit 文本（规范化透传，非法字符报错）。
#[cfg(feature = "datafusion-integration")]
pub fn to_bit_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_bit requires exactly 1 argument".into()));
    }
    let (ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s))) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let bits = parse_bit_text(s).map_err(exec_error)?;
    let text: String = bits.iter().map(|b| char::from(b'0' + b)).collect();
    Ok(ScalarValue::Utf8(Some(text)))
}

/// 双向量入参 → (Vec<f32>, Vec<f32>)；任一侧 NULL → 传播 None。
#[cfg(feature = "datafusion-integration")]
fn two_vecs(args: &[ScalarValue], fname: &str) -> Result<Option<(Vec<f32>, Vec<f32>)>, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(format!("{fname} requires exactly 2 arguments")));
    }
    let a = scalar_to_vec_f32(&args[0]).map_err(exec_error)?;
    let b = scalar_to_vec_f32(&args[1]).map_err(exec_error)?;
    match (a, b) {
        (Some(a), Some(b)) => {
            if a.len() != b.len() {
                return Err(exec_error(format!(
                    "{fname}: different vector dimensions ({} and {})",
                    a.len(),
                    b.len()
                )));
            }
            Ok(Some((a, b)))
        }
        _ => Ok(None), // NULL 传播
    }
}

/// L2 距离：引擎 SIMD 度量；f32 溢出（6e38 类）按 PG 语义给 Infinity。
#[cfg(feature = "datafusion-integration")]
pub fn l2_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "l2_distance")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => {
            let d = pks_engine::storage::vector::distance::distance(
                &a,
                &b,
                pks_engine::storage::vector::distance::DistanceMetric::L2,
            );
            Ok(ScalarValue::Float64(Some(d as f64)))
        }
    }
}

/// Cosine 距离：引擎 SIMD 度量；零向量（全零）→ NaN（PG 语义，语料实证：
/// `cosine_distance('[1,2]', '[0,0]')` → NaN）。
#[cfg(feature = "datafusion-integration")]
pub fn cosine_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "cosine_distance")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => {
            if a.iter().all(|x| *x == 0.0) || b.iter().all(|x| *x == 0.0) {
                return Ok(ScalarValue::Float64(Some(f64::NAN)));
            }
            let d = pks_engine::storage::vector::distance::distance(
                &a,
                &b,
                pks_engine::storage::vector::distance::DistanceMetric::Cosine,
            );
            Ok(ScalarValue::Float64(Some(d as f64)))
        }
    }
}

/// 内积（pgvector `inner_product` = 点积；引擎 InnerProduct 度量 = -点积，取负）。
#[cfg(feature = "datafusion-integration")]
pub fn inner_product_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "inner_product")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => {
            let neg_dot = pks_engine::storage::vector::distance::distance(
                &a,
                &b,
                pks_engine::storage::vector::distance::DistanceMetric::InnerProduct,
            );
            Ok(ScalarValue::Float64(Some(-neg_dot as f64)))
        }
    }
}

/// L1（曼哈顿）距离：本文件实现（引擎无此度量）。
#[cfg(feature = "datafusion-integration")]
pub fn l1_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "l1_distance")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => {
            let mut s = 0f64;
            for (x, y) in a.iter().zip(b.iter()) {
                s += (*x as f64 - *y as f64).abs();
            }
            // PG l1_distance 返回 real：f32 域裁剪（溢出 → Infinity）。
            Ok(ScalarValue::Float64(Some(s as f32 as f64)))
        }
    }
}

/// Hamming 距离（bit / binary_quantize 输出）：不同位数。
#[cfg(feature = "datafusion-integration")]
pub fn hamming_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error("hamming_distance requires exactly 2 arguments".into()));
    }
    let (Some(a), Some(b)) = (
        scalar_to_bit(&args[0]).map_err(exec_error)?,
        scalar_to_bit(&args[1]).map_err(exec_error)?,
    ) else {
        return Ok(ScalarValue::Float64(None));
    };
    if a.len() != b.len() {
        return Err(exec_error(format!(
            "hamming_distance: different bit lengths ({} and {})",
            a.len(),
            b.len()
        )));
    }
    let n = a.iter().zip(b.iter()).filter(|(x, y)| x != y).count();
    Ok(ScalarValue::Float64(Some(n as f64)))
}

/// Jaccard 距离（bit / binary_quantize 输出）：|a∪b\a∩b| / |a∪b|。
#[cfg(feature = "datafusion-integration")]
pub fn jaccard_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error("jaccard_distance requires exactly 2 arguments".into()));
    }
    let (Some(a), Some(b)) = (
        scalar_to_bit(&args[0]).map_err(exec_error)?,
        scalar_to_bit(&args[1]).map_err(exec_error)?,
    ) else {
        return Ok(ScalarValue::Float64(None));
    };
    if a.len() != b.len() {
        return Err(exec_error(format!(
            "jaccard_distance: different bit lengths ({} and {})",
            a.len(),
            b.len()
        )));
    }
    // union==0（空位串或全零对）：PG 语义返回 1（"无共同位视为完全不相似"
    // 的特例，语料 `jaccard_distance('', '')` → 1 实证）。
    let union = a.iter().zip(b.iter()).filter(|(x, y)| **x == 1 || **y == 1).count();
    if union == 0 {
        return Ok(ScalarValue::Float64(Some(1.0)));
    }
    let inter = a.iter().zip(b.iter()).filter(|(x, y)| **x == 1 && **y == 1).count();
    Ok(ScalarValue::Float64(Some(
        (union - inter) as f64 / union as f64,
    )))
}

/// `l2_norm` / `vector_norm`：L2 范数。
#[cfg(feature = "datafusion-integration")]
pub fn l2_norm_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("l2_norm requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Float64(None));
    };
    let mut s = 0f64;
    for x in &v {
        s += (*x as f64) * (*x as f64);
    }
    Ok(ScalarValue::Float64(Some(s.sqrt() as f32 as f64)))
}

/// `l2_normalize`：归一化（零向量原样；非有限跳过，与引擎 normalize 同纪律）。
#[cfg(feature = "datafusion-integration")]
pub fn l2_normalize_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("l2_normalize requires exactly 1 argument".into()));
    }
    let Some(mut v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    pks_engine::storage::vector::distance::normalize(&mut v);
    Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
}

/// `vector_dims`：向量维度数。
#[cfg(feature = "datafusion-integration")]
pub fn vector_dims_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("vector_dims requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Int64(None));
    };
    Ok(ScalarValue::Int64(Some(v.len() as i64)))
}

/// `subvector(v, start, count)`：1 基起始，负起始从尾部计数（PG 语义）。
#[cfg(feature = "datafusion-integration")]
pub fn subvector_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 3 {
        return Err(exec_error("subvector requires exactly 3 arguments".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let (ScalarValue::Int64(Some(start)), ScalarValue::Int64(Some(count))) =
        (&args[1], &args[2])
    else {
        return Err(exec_error("subvector start/count must be integers".into()));
    };
    let dim = v.len() as i64;
    // count 域：负/零 → error（语料 (1,0)/(3,-1) 期望 statement error）。
    if *count <= 0 {
        return Err(exec_error("subvector count must be positive".into()));
    }
    let mut s = *start;
    if s < 0 {
        s += dim + 1; // PG: -1 = 最后一个元素
    }
    // 起位越界 → error（语料 (2147483647,10) 期望 error）。
    if s < 1 || s > dim {
        return Err(exec_error("subvector index out of range".into()));
    }
    // 越界 count 钳制到剩余（PG 新版钳制语义；语料 (3,9)/(3,2147483647)
    // 期望 [3,4,5]）。注意：语料两条负 start 期望（(-1,3)→[1]、(-1,2)→
    // error）互相矛盾、无一致规则可同时满足（疑 PG 版本怪癖，plan60
    // §9.3.8 缺口 4 登记挂账）——本实现按钳制规则取 [5]，接受该两条不过。
    let mut count = *count;
    if s + count - 1 > dim {
        count = dim - s + 1;
    }
    let from = (s - 1) as usize;
    Ok(ScalarValue::Utf8(Some(format_vector_text(
        &v[from..from + count as usize],
    ))))
}

/// `vector_cmp` / `halfvec_cmp` / `sparsevec_cmp`：词典序比较（pgvector
/// 内部比较器，语料自造对拍函数）。语料实证语义（halfvec.slt:238-266）：
/// 全等 → 0；逐元素首个差异定大小；一方是另一方前缀 → 短者小（`[1,2]` vs
/// `[1,2,3]` → -1）；返回 Int64。NULL 传播。
#[cfg(feature = "datafusion-integration")]
pub fn vector_cmp_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error("vector_cmp requires exactly 2 arguments".into()));
    }
    let (Some(a), Some(b)) = (
        scalar_to_vec_f32(&args[0]).map_err(exec_error)?,
        scalar_to_vec_f32(&args[1]).map_err(exec_error)?,
    ) else {
        return Ok(ScalarValue::Int64(None));
    };
    let mut ord = std::cmp::Ordering::Equal;
    for i in 0..a.len().min(b.len()) {
        ord = match a[i].partial_cmp(&b[i]) {
            Some(std::cmp::Ordering::Equal) => continue,
            Some(o) => {
                ord = o;
                break;
            }
            None => continue, // NaN 侧跳过（语料未覆盖）
        };
    }
    if ord == std::cmp::Ordering::Equal {
        ord = a.len().cmp(&b.len()); // 前缀短者小
    }
    Ok(ScalarValue::Int64(Some(match ord {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })))
}

/// `binary_quantize`：向量 → bit 文本（'0'/'1' 串）。语料实证规则
/// （vector_type.slt: `[1,0,-1]`→`100`、`[0,0.1,-0.2,…]`→`01001110101`）：
/// **x > 0 → '1'，零与负数 → '0'**。
#[cfg(feature = "datafusion-integration")]
pub fn binary_quantize_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("binary_quantize requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let text: String = v
        .iter()
        .map(|x| if *x > 0.0 { '1' } else { '0' })
        .collect();
    Ok(ScalarValue::Utf8(Some(text)))
}

// ---- 向量算术（pgvector 0.7+：+/- 逐元素，* / 标量）----

/// `vector_add(a, b)`：逐元素加（f32 溢出报错，PG 同）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_add_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let Some((a, b)) = two_vecs(args, "vector_add")? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let mut out = Vec::with_capacity(a.len());
    for (x, y) in a.iter().zip(b.iter()) {
        let s = *x + *y;
        if !s.is_finite() {
            return Err(exec_error("vector addition result out of range".into()));
        }
        out.push(s);
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
}

/// `vector_sub(a, b)`：逐元素减（溢出报错）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_sub_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let Some((a, b)) = two_vecs(args, "vector_sub")? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let mut out = Vec::with_capacity(a.len());
    for (x, y) in a.iter().zip(b.iter()) {
        let s = *x - *y;
        if !s.is_finite() {
            return Err(exec_error("vector subtraction result out of range".into()));
        }
        out.push(s);
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
}

/// `vector_mul(a, s)` / `vector_mul(s, a)`：向量 × 标量。
#[cfg(feature = "datafusion-integration")]
pub fn vector_mul_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let (v, s) = vec_and_scalar(args, "vector_mul")?;
    let Some(v) = v else {
        return Ok(ScalarValue::Utf8(None));
    };
    let mut out = Vec::with_capacity(v.len());
    for x in &v {
        let p = x * s;
        if !p.is_finite() {
            return Err(exec_error("vector multiplication result out of range".into()));
        }
        out.push(p);
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
}

/// `vector_div(a, s)`：向量 ÷ 标量。
#[cfg(feature = "datafusion-integration")]
pub fn vector_div_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let (v, s) = vec_and_scalar(args, "vector_div")?;
    let Some(v) = v else {
        return Ok(ScalarValue::Utf8(None));
    };
    if s == 0.0 {
        return Err(exec_error("vector division by zero".into()));
    }
    let out: Vec<f32> = v.iter().map(|x| x / s).collect();
    Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
}

/// 拆出 (向量, 标量)：一侧是向量文本/列表，一侧是**数值**标量（Float/Int
/// 字面量）。两侧都是向量 → 报错（PG 无 vector×vector；语料
/// `'[1,2]'::vector * '[3]'` 走 statement error 面）。
#[cfg(feature = "datafusion-integration")]
fn vec_and_scalar(
    args: &[ScalarValue],
    fname: &str,
) -> Result<(Option<Vec<f32>>, f32), DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(format!("{fname} requires exactly 2 arguments")));
    }
    // 宽松解析：非向量侧（数值标量 / 其他类型）不视为错误，交由下面分支裁决。
    let a = scalar_to_vec_f32(&args[0]).ok().flatten();
    let b = scalar_to_vec_f32(&args[1]).ok().flatten();
    let a_num = scalar_f32_num(&args[0]);
    let b_num = scalar_f32_num(&args[1]);
    match (a, b) {
        // 数值标量侧优先（Float/Int 字面量不是向量，也不是 NULL）。
        (Some(v), None) if b_num.is_some() => Ok((Some(v), b_num.unwrap())),
        (None, Some(v)) if a_num.is_some() => Ok((Some(v), a_num.unwrap())),
        // SQL NULL 传播（Utf8(None) 或数值 NULL 均归此）。
        (None, _) | (_, None) => Ok((None, 1.0)),
        // 双向量：PG 无 vector×vector（维度同/不同分别报错）。
        (Some(a), Some(b)) => {
            if a.len() == b.len() {
                Err(exec_error(format!(
                    "{fname}: vector-scalar operation does not support vector-vector"
                )))
            } else {
                Err(exec_error(format!(
                    "{fname}: different vector dimensions ({} and {})",
                    a.len(),
                    b.len()
                )))
            }
        }
    }
}

// ============================================================================
// 泛型 UDF 壳（JsonUdf 同款 + 数组入参逐行求值）
// ============================================================================

#[cfg(feature = "datafusion-integration")]
mod udf_impl {
    use super::*;

    pub type VectorFn = fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>;

    /// pgvector UDF 注册器：name + fn 指针 + 签名（返回类型由 name 推导）。
    #[allow(unpredictable_function_pointer_comparisons)]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct VectorUdf {
        name: &'static str,
        func: VectorFn,
        signature: Signature,
    }

    impl VectorUdf {
        pub fn new(name: &'static str, func: VectorFn, signature: Signature) -> Self {
            VectorUdf {
                name,
                func,
                signature,
            }
        }
    }
    impl ScalarUDFImpl for VectorUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> datafusion::common::Result<DataType> {
            // 距离/范数族 → Float64；dims → Int64；其余（cast/算术/归一化）→ Utf8。
            if matches!(
                self.name,
                "l2_distance"
                    | "cosine_distance"
                    | "inner_product"
                    | "l1_distance"
                    | "hamming_distance"
                    | "jaccard_distance"
                    | "l2_norm"
                    | "vector_norm"
            ) {
                Ok(DataType::Float64)
            } else if self.name == "vector_dims"
                || matches!(
                    self.name,
                    "vector_cmp" | "halfvec_cmp" | "sparsevec_cmp"
                )
            {
                Ok(DataType::Int64)
            } else {
                Ok(DataType::Utf8)
            }
        }
        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            // 全标量快路径（单行/常量折叠）。
            if args
                .args
                .iter()
                .all(|a| matches!(a, ColumnarValue::Scalar(_)))
            {
                let scalars: Vec<ScalarValue> = args
                    .args
                    .iter()
                    .map(|a| match a {
                        ColumnarValue::Scalar(s) => Ok(s.clone()),
                        _ => Err(exec_error("unreachable".into())),
                    })
                    .collect::<Result<_, _>>()?;
                return (self.func)(&scalars).map(ColumnarValue::Scalar);
            }
            // 数组路径：逐行求值后拼回（标量实参按广播复用）。
            let arrays: Vec<std::sync::Arc<dyn Array>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => Ok(arr.clone()),
                    ColumnarValue::Scalar(s) => {
                        Ok(s.to_array().map_err(|e| exec_error(e.to_string()))?)
                    }
                })
                .collect::<Result<_, DataFusionError>>()?;
            let n_rows = arrays.iter().map(|a| a.len()).max().unwrap_or(1);
            let mut out: Vec<ScalarValue> = Vec::with_capacity(n_rows);
            for i in 0..n_rows {
                let row: Vec<ScalarValue> = arrays
                    .iter()
                    .map(|a| {
                        let idx = if a.len() == 1 { 0 } else { i };
                        ScalarValue::try_from_array(a.as_ref(), idx)
                            .map_err(|e| exec_error(format!("row {i} conversion failed: {e}")))
                    })
                    .collect::<Result<_, _>>()?;
                out.push((self.func)(&row)?);
            }
            // 标量结果行 → 数组（len==1 的常量行语义由 to_array 广播处理）。
            let arr = if out.len() == 1 {
                out[0].to_array()?
            } else {
                ScalarValue::iter_to_array(out)?
            };
            Ok(ColumnarValue::Array(arr))
        }
    }
}

// ============================================================================
// UDF 工厂（注册到 SessionContext）
// ============================================================================

#[cfg(feature = "datafusion-integration")]
fn udf(name: &'static str, f: udf_impl::VectorFn) -> ScalarUDF {
    // 入参双形态（Utf8 文本 / List 族数组 / 数值标量）由 impl 侧归一化，
    // 签名用 variadic_any 承载全部组合（FixedSizeList(Float32) 列引用与
    // Utf8 字面量混排无法用 Exact 签名表达）。
    ScalarUDF::new_from_impl(udf_impl::VectorUdf::new(
        name,
        f,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn to_vector_udf() -> ScalarUDF {
    udf("to_vector", to_vector_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_vector_dim_udf() -> ScalarUDF {
    udf("to_vector_dim", to_vector_dim_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_halfvec_udf() -> ScalarUDF {
    udf("to_halfvec", to_halfvec_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_sparsevec_udf() -> ScalarUDF {
    udf("to_sparsevec", to_sparsevec_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_bit_udf() -> ScalarUDF {
    udf("to_bit", to_bit_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn l2_distance_udf() -> ScalarUDF {
    udf("l2_distance", l2_distance_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn cosine_distance_udf() -> ScalarUDF {
    udf("cosine_distance", cosine_distance_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn inner_product_udf() -> ScalarUDF {
    udf("inner_product", inner_product_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn l1_distance_udf() -> ScalarUDF {
    udf("l1_distance", l1_distance_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn hamming_distance_udf() -> ScalarUDF {
    udf("hamming_distance", hamming_distance_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn jaccard_distance_udf() -> ScalarUDF {
    udf("jaccard_distance", jaccard_distance_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn l2_norm_udf() -> ScalarUDF {
    udf("l2_norm", l2_norm_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_norm_udf() -> ScalarUDF {
    udf("vector_norm", l2_norm_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn l2_normalize_udf() -> ScalarUDF {
    udf("l2_normalize", l2_normalize_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_dims_udf() -> ScalarUDF {
    udf("vector_dims", vector_dims_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn subvector_udf() -> ScalarUDF {
    udf("subvector", subvector_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn binary_quantize_udf() -> ScalarUDF {
    udf("binary_quantize", binary_quantize_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_cmp_udf() -> ScalarUDF {
    udf("vector_cmp", vector_cmp_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn halfvec_cmp_udf() -> ScalarUDF {
    udf("halfvec_cmp", vector_cmp_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn sparsevec_cmp_udf() -> ScalarUDF {
    udf("sparsevec_cmp", vector_cmp_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_add_udf() -> ScalarUDF {
    udf("vector_add", vector_add_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_sub_udf() -> ScalarUDF {
    udf("vector_sub", vector_sub_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_mul_udf() -> ScalarUDF {
    udf("vector_mul", vector_mul_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_div_udf() -> ScalarUDF {
    udf("vector_div", vector_div_impl)
}

// ============================================================================
// 单元测试（PG 口径矩阵）
// ============================================================================

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;

    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    fn text_out(v: &ScalarValue) -> String {
        match v {
            ScalarValue::Utf8(Some(s)) => s.clone(),
            other => panic!("expected Utf8, got {other:?}"),
        }
    }

    #[test]
    fn parse_and_format_canonical() {
        assert_eq!(text_out(&to_vector_impl(&[utf8("[1,2,3]")]).unwrap()), "[1,2,3]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("[1.,2.,3.]")]).unwrap()), "[1,2,3]");
    }

    #[test]
    fn parse_tolerates_whitespace_and_plus() {
        assert_eq!(text_out(&to_vector_impl(&[utf8(" [ 1,  2 ,    3  ] ")]).unwrap()), "[1,2,3]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("1,2,3")]).unwrap()), "[1,2,3]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("[+1,+2]")]).unwrap()), "[1,2]");
    }

    #[test]
    fn format_scientific_and_underflow() {
        assert_eq!(text_out(&to_vector_impl(&[utf8("[1.5e38,-1.5e38]")]).unwrap()), "[1.5e+38,-1.5e+38]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("[1.5e-38,-1.5e-38]")]).unwrap()), "[1.5e-38,-1.5e-38]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("[1e-46,1]")]).unwrap()), "[0,1]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("[-1e-46,1]")]).unwrap()), "[-0,1]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("[1.23456]")]).unwrap()), "[1.23456]");
    }

    #[test]
    fn parse_rejects_invalid() {
        for bad in [
            "[hello,1]", "[NaN,1]", "[Infinity,1]", "[-Infinity,1]", "[4e38,1]", "[-4e38,1]",
            "[1,2,3", "[1,2,3]9", "[ ]", "[,]", "[1,]", "[1a]", "[1,,3]", "[1, ,3]", "[]",
        ] {
            assert!(parse_vector_text(bad).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn dim_constraint_cast() {
        let ok = to_vector_dim_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(3))]).unwrap();
        assert_eq!(text_out(&ok), "[1,2,3]");
        assert!(to_vector_dim_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(2))]).is_err());
        assert!(to_vector_dim_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(0))]).is_err());
        assert!(to_vector_dim_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(16001))]).is_err());
        assert!(to_vector_dim_impl(&[utf8("[1,2,3]"), ScalarValue::Utf8(Some("a".into()))]).is_err());
    }

    #[test]
    fn distance_matrix() {
        let d = |a: &str, b: &str| match l2_distance_impl(&[utf8(a), utf8(b)]).unwrap() {
            ScalarValue::Float64(Some(v)) => v,
            other => panic!("{other:?}"),
        };
        assert_eq!(d("[0,0]", "[3,4]"), 5.0);
        assert_eq!(d("[0,0]", "[0,1]"), 1.0);
        assert!(l2_distance_impl(&[utf8("[1,2]"), utf8("[3]")]).is_err());
        // f32 溢出 → Infinity
        match l2_distance_impl(&[utf8("[3e38]"), utf8("[-3e38]")]).unwrap() {
            ScalarValue::Float64(Some(v)) => assert!(v.is_infinite()),
            other => panic!("{other:?}"),
        }
        // NULL 传播
        match l2_distance_impl(&[ScalarValue::Utf8(None), utf8("[3]")]).unwrap() {
            ScalarValue::Float64(None) => {}
            other => panic!("{other:?}"),
        }
        // cosine 零向量 → NaN
        match cosine_distance_impl(&[utf8("[1,2]"), utf8("[0,0]")]).unwrap() {
            ScalarValue::Float64(Some(v)) => assert!(v.is_nan()),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            match inner_product_impl(&[utf8("[1,2]"), utf8("[3,4]")]).unwrap() {
                ScalarValue::Float64(Some(v)) => v,
                other => panic!("{other:?}"),
            },
            11.0
        );
        assert_eq!(
            match l1_distance_impl(&[utf8("[0,0]"), utf8("[3,4]")]).unwrap() {
                ScalarValue::Float64(Some(v)) => v,
                other => panic!("{other:?}"),
            },
            7.0
        );
    }

    #[test]
    fn norm_and_subvector() {
        assert_eq!(
            match l2_norm_impl(&[utf8("[3,4]")]).unwrap() {
                ScalarValue::Float64(Some(v)) => v,
                other => panic!("{other:?}"),
            },
            5.0
        );
        assert_eq!(text_out(&l2_normalize_impl(&[utf8("[0,0]")]).unwrap()), "[0,0]");
        assert_eq!(text_out(&l2_normalize_impl(&[utf8("[3,4]")]).unwrap()), "[0.6,0.8]");
        match vector_dims_impl(&[utf8("[1,2,3]")]).unwrap() {
            ScalarValue::Int64(Some(3)) => {}
            other => panic!("{other:?}"),
        }
        assert_eq!(text_out(&subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(2)), ScalarValue::Int64(Some(3))]).unwrap()), "[2,3,4]");
        assert_eq!(text_out(&subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(-2)), ScalarValue::Int64(Some(2))]).unwrap()), "[4,5]");
    }

    #[test]
    fn arithmetic() {
        assert_eq!(text_out(&vector_add_impl(&[utf8("[1,2,3]"), utf8("[4,5,6]")]).unwrap()), "[5,7,9]");
        assert_eq!(text_out(&vector_sub_impl(&[utf8("[1,2,3]"), utf8("[4,5,6]")]).unwrap()), "[-3,-3,-3]");
        assert!(vector_add_impl(&[utf8("[3e38]"), utf8("[3e38]")]).is_err());
        assert_eq!(text_out(&vector_mul_impl(&[utf8("[1,2]"), ScalarValue::Float64(Some(2.0))]).unwrap()), "[2,4]");
        assert_eq!(text_out(&vector_div_impl(&[utf8("[2,4]"), ScalarValue::Float64(Some(2.0))]).unwrap()), "[1,2]");
        assert!(vector_mul_impl(&[utf8("[1,2]"), utf8("[3]")]).is_err());
    }

    #[test]
    fn cmp_lexicographic() {
        let i64_out = |v: &ScalarValue| match v {
            ScalarValue::Int64(Some(n)) => *n,
            other => panic!("{other:?}"),
        };
        assert_eq!(i64_out(&vector_cmp_impl(&[utf8("[1,2,3]"), utf8("[1,2,3]")]).unwrap()), 0);
        assert_eq!(i64_out(&vector_cmp_impl(&[utf8("[1,2,3]"), utf8("[0,0,0]")]).unwrap()), 1);
        assert_eq!(i64_out(&vector_cmp_impl(&[utf8("[0,0,0]"), utf8("[1,2,3]")]).unwrap()), -1);
        assert_eq!(i64_out(&vector_cmp_impl(&[utf8("[1,2]"), utf8("[1,2,3]")]).unwrap()), -1);
        assert_eq!(i64_out(&vector_cmp_impl(&[utf8("[1,2,3]"), utf8("[1,2]")]).unwrap()), 1);
        assert_eq!(i64_out(&vector_cmp_impl(&[utf8("[1,2]"), utf8("[2,3,4]")]).unwrap()), -1);
        assert!(matches!(vector_cmp_impl(&[ScalarValue::Utf8(None), utf8("[1]")]).unwrap(), ScalarValue::Int64(None)));
    }

    #[test]
    fn subvector_clamps_overflow() {
        assert_eq!(text_out(&subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(3)), ScalarValue::Int64(Some(9))]).unwrap()), "[3,4,5]");
        assert_eq!(text_out(&subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(3)), ScalarValue::Int64(Some(2147483647))]).unwrap()), "[3,4,5]");
        assert!(subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(1)), ScalarValue::Int64(Some(0))]).is_err());
        assert!(subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(3)), ScalarValue::Int64(Some(-1))]).is_err());
        assert!(subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(2147483647)), ScalarValue::Int64(Some(10))]).is_err());
    }

    #[test]
    fn array_brace_text_form() {
        // '{1,2,3}' PG 数组文本（::real[]::vector 链的中间形态）
        assert_eq!(text_out(&to_vector_impl(&[utf8("{1,2,3}")]).unwrap()), "[1,2,3]");
        assert_eq!(text_out(&to_vector_impl(&[utf8("{1.5e38,-1.5e38}")]).unwrap()), "[1.5e+38,-1.5e+38]");
    }

    #[test]
    fn sparse_and_bit() {
        assert_eq!(text_out(&to_sparsevec_impl(&[utf8("{1:2,3:4}/5")]).unwrap()), "{1:2,3:4}/5");
        assert_eq!(text_out(&to_sparsevec_impl(&[utf8("[0,2,0]")]).unwrap()), "{2:2}/3");
        assert!(to_sparsevec_impl(&[utf8("{2:2}/1")]).is_err()); // 索引 2 > dim 1
        assert_eq!(text_out(&to_bit_impl(&[utf8("10110")]).unwrap()), "10110");
        assert!(to_bit_impl(&[utf8("102")]).is_err());
        assert_eq!(text_out(&binary_quantize_impl(&[utf8("[1,-2,0]")]).unwrap()), "100");
        match hamming_distance_impl(&[utf8("101"), utf8("100")]).unwrap() {
            ScalarValue::Float64(Some(1.0)) => {}
            other => panic!("{other:?}"),
        }
        match jaccard_distance_impl(&[utf8("101"), utf8("100")]).unwrap() {
            ScalarValue::Float64(Some(v)) => assert!((v - 0.5).abs() < 1e-9),
            other => panic!("{other:?}"),
        }
        // 空位串对：PG 特例 → 1（语料 jaccard_distance('', '') → 1）
        match jaccard_distance_impl(&[utf8(""), utf8("")]).unwrap() {
            ScalarValue::Float64(Some(1.0)) => {}
            other => panic!("{other:?}"),
        }
        // 全零对 → 1（union=0 同特例）
        match jaccard_distance_impl(&[utf8("000"), utf8("000")]).unwrap() {
            ScalarValue::Float64(Some(1.0)) => {}
            other => panic!("{other:?}"),
        }
    }
}
