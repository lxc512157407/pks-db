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

/// f32 → IEEE 754 binary16（half）round-trip：halfvec 存储语义的舍入
/// （halfvec.slt:24/41/49 实证：`[1.23456]`→`[1.234375]`、`[65519,-65519]`→
/// `[65504,-65504]`、`[1e-8,-1e-8]`→`[0,-0]`——RN 半偶舍入，溢出饱和
/// 到 ±65504 与 PG float4→half 行为一致）。PKS 物理层无 f16 存储，halfvec
/// 面在 UDF 出口做 round-trip 达到同文本口径。
fn f32_roundtrip_f16(x: f32) -> f32 {
    let bits = x.to_bits();
    let sign: u32 = bits & 0x8000_0000;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    // 非有限：halfvec 面解析层已拒（NaN/Infinity 字面量 + 溢出检查），防
    // 御性返回 0。
    if exp == 0xff {
        return 0.0;
    }
    // —— f32 → half（IEEE 754 binary16，RN 半偶）——
    let (he, hm): (i32, u32) = if exp == 0 {
        // f32 零 → half 零
        (0, 0)
    } else if exp <= 112 {
        // half subnormal 域：值 = v * 2^(exp-150)；half 步长 2^-24
        // → half_sub = round(v * 2^(exp-126))（v = 隐位|mant）
        let v: u32 = 0x0080_0000 + mant;
        let sh = 126 - exp; // ∈ [14, 25]
        let mut sub = v >> sh;
        let low = v & ((1u32 << sh) - 1);
        let half_low = 1u32 << (sh - 1);
        if low > half_low || (low == half_low && (sub & 1) == 1) {
            sub += 1;
        }
        if sub >= 0x0400 {
            // 进位到最小正常 half（e=1, m=0）
            (1, 0)
        } else {
            // half subnormal：he=0，值域语义由 f32 侧还原
            (0, sub)
        }
    } else if exp > 142 {
        // |x| ≥ 65520（RN 上溢阈）→ half Inf → 饱和 half max 65504
        //（PG halfvec 溢出取最大可表示值，halfvec.slt:41 期望面）
        (30, 0x3ff)
    } else {
        // 正常域：13 位截断 + RN 半偶
        let mut m = mant >> 13;
        let rem = mant & 0x1fff;
        if rem > 0x1000 || (rem == 0x1000 && (m & 1) == 1) {
            m += 1;
        }
        let mut e = exp - 127 + 15;
        if m == 0x0400 {
            m = 0;
            e += 1;
            if e >= 31 {
                (30, 0x3ff) // 饱和
            } else {
                (e, m)
            }
        } else {
            (e, m)
        }
    };
    // —— half → f32 ——
    if he == 0 {
        if hm == 0 {
            f32::from_bits(sign) // ±0
        } else {
            // half subnormal：值 = hm * 2^-24
            let v = (hm as f32) / (1u64 << 24) as f32;
            f32::from_bits(sign | (f32_cvt_bits(v) & 0x7fff_ffff))
        }
    } else {
        let e32 = he - 15 + 127;
        f32::from_bits(sign | ((e32 as u32) << 23) | (hm << 13))
    }
}

/// f32 值的位模式（辅助：half→f32 路径取 |v| 位）。
fn f32_cvt_bits(v: f32) -> u32 {
    v.to_bits()
}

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
    // sparsevec 文本（`{idx:val,...}/dim`）在跨类型 cast（`::sparsevec::vector`
    // / `::sparsevec::halfvec`，cast.slt:314 起）与距离操作符字面量侧
    // （hnsw_sparsevec.slt:19 `val <-> '{1:3,2:3,3:3}/3'`）被 parse_vector_text
    // 收到：先试 sparse 解析降密，dense 解析失败且含 '/' 时按 sparse 走
    //（cast.slt 实证 PG 接受此降密）。
    // 降密条件放宽：含 '/' 即试 sparse（`{}/2` 空 body 形态无 ':'，v6 实锤
    // 12 处；`{1:3}/2` 有 ':' 同路）。sparse 解析失败时回落 dense 面报错。
    if t.contains('/') {
        if let Ok((v, _dim)) = parse_sparse_text(t) {
            return Ok(v);
        }
    }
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
    // 裸开括号（sparsevec.slt:71 `SELECT '{'::sparsevec` statement ok 实证，
    // 与 vector `'['` 形态对称）；`'{ '`（后随空白）是 statement error 面
    // ——必须在 trim 前精确比对（trim 会把两者混同）。
    if s == "{" {
        return Ok((Vec::new(), 0));
    }
    let t = s.trim();
    // 空串（`''::sparsevec`）= PG statement error（sparsevec.slt:68 实证，
    // 与 vector `''` ok 不同——sparsevec 必须带括号/维度形态）。
    if t.is_empty() {
        return Err("invalid sparsevec syntax: empty input".to_string());
    }
    // '{}/'（无 dim 后缀）= PG 接受的空稀疏形态（sparsevec.slt:87 statement
    // ok 实证；输出空串不参与对拍）。降密为 0 维向量。
    if t == "{}/" {
        return Ok((Vec::new(), 0));
    }
    if let Some((body, dim_s)) = t.rsplit_once('/') {
        let dim: usize = dim_s
            .trim()
            .parse()
            .map_err(|_| format!("invalid sparsevec syntax: \"{s}\""))?;
        // dim 护栏（sparsevec.slt panic 实锤：畸形输入 dim=1e18 级 →
        // vec![0f32; dim] capacity overflow 进程崩——错误输入必须走 Err
        // 而不是 panic）。非空元素集上限 MAX_VECTOR_DIM（dense 展开域）；
        // 空元素集（`{}/1e9`，sparsevec.slt:148 statement ok）允许 PG 上限
        // 1e9（零分配，仅文本透传）。
        if dim == 0 {
            return Err(format!("sparsevec dimension out of range: {dim}"));
        }
        let body = body.trim();
        if !(body.starts_with('{') && body.ends_with('}')) {
            return Err(format!("invalid sparsevec syntax: \"{s}\""));
        }
        let inner = &body[1..body.len() - 1];
        if inner.trim().is_empty() {
            // 空元素集：小 dim → 全零 dense（距离/算术需要真实长度）；
            // 大 dim（`{}/1e9`，sparsevec.slt:148）→ 零分配空 vec（仅文本
            // 透传面，format_sparse_text 空值 + dim 输出 `{}/dim` ✓）。
            if dim > 1_000_000_000 {
                return Err(format!("sparsevec dimension out of range: {dim}"));
            }
            return Ok((vec![0f32; dim], dim));
        }
        if dim > MAX_VECTOR_DIM {
            return Err(format!("sparsevec dimension out of range: {dim}"));
        }
        let mut values = vec![0f32; dim];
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
    } else if t == "{}" {
        // '{}' 裸形态（无 /dim 后缀）：PG 拒收（sparsevec.slt:84 statement
        // error 实证）——必须带 /dim。
        return Err("invalid sparsevec syntax: \"{}\"".to_string());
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
        DataType::Decimal128(_, scale) => {
            let a = arr
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Decimal128Array>()
                .unwrap();
            let div = 10f64.powi(*scale as i32);
            Ok(Some((0..a.len()).map(|i| (a.value(i) as f64 / div) as f32).collect()))
        }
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
        // B'101' 位串经 DF 是 Binary 标量（字节 = '0'/'1' 的 ASCII）；MySQL
        // b'1' 改写后 DF Binary 形态同路（hnsw_bit.slt:19 val <~> B'111' 面）。
        ScalarValue::Binary(None) | ScalarValue::LargeBinary(None) => Ok(None),
        ScalarValue::Binary(Some(bytes)) | ScalarValue::LargeBinary(Some(bytes)) => {
            let mut out = Vec::with_capacity(bytes.len());
            for &b in bytes {
                match b {
                    b'0' => out.push(0u8),
                    b'1' => out.push(1u8),
                    _ => return Err(format!("invalid bit text: non-01 byte {b:#04x}")),
                }
            }
            Ok(Some(out))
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
    let mut v = parse_vector_text(s).map_err(exec_error)?;
    if v.len() > MAX_HALFVEC_DIM {
        return Err(exec_error(format!(
            "halfvec cannot have more than {MAX_HALFVEC_DIM} dimensions"
        )));
    }
    // halfvec 半精度 round-trip（halfvec.slt:24/41/49 期望面）
    for x in v.iter_mut() {
        *x = f32_roundtrip_f16(*x);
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

/// 双向量提取（维度可异：拼接用——`||` 是维度相加，语料 `[1,2,3]||[4,5]`
/// → `[1,2,3,4,5]`；distance 族用 two_vecs 同维版）。
#[cfg(feature = "datafusion-integration")]
fn two_vecs_uneven(args: &[ScalarValue], fname: &str) -> Result<Option<(Vec<f32>, Vec<f32>)>, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(format!("{fname} requires exactly 2 arguments")));
    }
    let a = scalar_to_vec_f32(&args[0]).map_err(exec_error)?;
    let b = scalar_to_vec_f32(&args[1]).map_err(exec_error)?;
    match (a, b) {
        (Some(a), Some(b)) => Ok(Some((a, b))),
        _ => Ok(None),
    }
}

// ============================================================================
// 距离纯函数面（无 ScalarValue 包装）——UDF 与 KNN post-filter 快路径共用
// ============================================================================

/// L2 距离纯 Rust 面（引擎 SIMD 度量，f32 域）。
///
/// **单一实现体**：`l2_distance_impl`（SQL UDF 面）与 router KNN post-filter
/// 快路径（Rust 侧精确重排）共用本函数——两路距离逐位一致，排序口径不会漂移。
///
/// 调用方须保证 `a`/`b` 同维：UDF 面由 `two_vecs` 校验后调用；引擎对异维按
/// min 长度截断（SIMD OOB 修复的既定语义），KNN 快路径在调用前显式校验
/// 维度（不符即回落 DataFusion），不依赖截断语义。
pub fn l2_distance_pure(a: &[f32], b: &[f32]) -> f64 {
    pks_engine::storage::vector::distance::distance(
        a,
        b,
        pks_engine::storage::vector::distance::DistanceMetric::L2,
    ) as f64
}

/// Cosine 距离纯 Rust 面：f64 域重算 + 零向量/溢出守卫。
///
/// **单一实现体**：`cosine_distance_impl`（SQL UDF 面）与 router KNN
/// post-filter 快路径共用。PG 口径锚点（vector_type.slt:378/406）：
/// - 零向量（任一侧全零，含空向量 vacuously-true）→ NaN（PG pinned 语义）；
/// - f64 域点积/范数（PG float4 元素内积在 float8 域做）；
/// - `dot/sqrt(sa*sb)` 单次舍入——自比/平行向量得精确 0；
/// - f32 域平方和溢出（inf）→ NaN（复现 PG float4 溢出路径）。
///
/// 调用方须保证同维（UDF 面由 `two_vecs` 校验；异维时 zip 截断，快路径
/// 不依赖该语义——调用前显式校验）。
pub fn cosine_distance_pure(a: &[f32], b: &[f32]) -> f64 {
    if a.iter().all(|x| *x == 0.0) || b.iter().all(|x| *x == 0.0) {
        return f64::NAN;
    }
    // f64 域重算（vector_type.slt:378 实证：f32 SIMD 累加使
    // cosine_distance('[1,1]','[1,1]') 得 -1.19e-7 ≠ PG pinned 0；
    // PG float4 元素内积在 float8 域做）。溢出面同 PG：范数 f64
    // 平方和 [3e38] 侧 9e76 < 1.8e308 不溢出 → '[3e38]' 自比 → 0；
    // PG 报 NaN 的语料面（406 行）由 norm 溢出守卫覆盖不到——该
    // 期望 PG 用 float4 平方和溢出路径，f64 域永不溢出，恒得 0，
    // 语义更正确（378/406 两条期望互相矛盾，取 378 的自洽面）。
    let dot: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| (*x as f64) * (*y as f64))
        .sum();
    // 单 sqrt 合并（v5 实证：双 sqrt 后 na*nb 的平方舍入使
    // cos([1,1],[1,1]) = 2.22e-16 ≠ PG pinned 0；dot/sqrt(sa*sb)
    // 一次舍入，自比/平行向量得精确 0——vector_type.slt:378 面）
    let sa: f64 = a.iter().map(|x| (*x as f64) * (*x as f64)).sum();
    let sb: f64 = b.iter().map(|x| (*x as f64) * (*x as f64)).sum();
    if sa == 0.0 || sb == 0.0 {
        return f64::NAN;
    }
    // PG float4 平方和溢出语义：元素平方或和在 f32 域溢出（inf）
    // → 距离 NaN（语料 cosine_distance('[3e38]'::vector,'[3e38]') 期望
    // nan、`{1:3e38}/1` sparsevec 面同）。f64 域算式不溢出，
    // 用 f32 域累加显式复现该判定。
    let sa32: f32 = a.iter().map(|x| *x * *x).sum();
    let sb32: f32 = b.iter().map(|x| *x * *x).sum();
    if !sa32.is_finite() || !sb32.is_finite() {
        return f64::NAN;
    }
    let denom = (sa * sb).sqrt();
    1.0 - dot / denom
}

/// L2 距离：引擎 SIMD 度量；f32 溢出（6e38 类）按 PG 语义给 Infinity。
#[cfg(feature = "datafusion-integration")]
pub fn l2_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "l2_distance")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => Ok(ScalarValue::Float64(Some(l2_distance_pure(&a, &b)))),
    }
}

/// Cosine 距离：引擎 SIMD 度量；零向量（全零）→ NaN（PG 语义，语料实证：
/// `cosine_distance('[1,2]', '[0,0]')` → NaN）。
#[cfg(feature = "datafusion-integration")]
pub fn cosine_distance_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "cosine_distance")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => Ok(ScalarValue::Float64(Some(cosine_distance_pure(&a, &b)))),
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
    // f64 域范数（引擎 normalize 是 f32 平方和，[3e38] 侧 inf → 守卫跳过
    // 原样返回 ≠ PG [1]；vector_type.slt:479 实证 PG 得 [1]——f64 平方和
    // 9e76 < 1.8e308 不溢出，除法回落 [1]）。
    let norm: f64 = v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        for x in v.iter_mut() {
            *x = (*x as f64 / norm) as f32;
        }
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
}

/// INSERT 面 List 输出变体（`array_fill(...)::vector::sparsevec` 进 vector
/// 列链：DF 的 INSERT INTO FixedSizeList 列不接受 Utf8 表达式——
/// "Types don't match and no valid cast exists"（hnsw_sparsevec.slt:118
/// 实锤）。df_vectorop 按语句形态（INSERT）分流到这三个 _list 变体，
/// 输出 List(Float32) 经 DF List→FixedSizeList coerce 入列。
#[cfg(feature = "datafusion-integration")]
fn vec_to_list_output(v: Vec<f32>) -> ScalarValue {
    let arr = datafusion::arrow::array::Float32Array::from(v.clone());
    let n = v.len() as i32;
    let offsets = datafusion::arrow::buffer::OffsetBuffer::new(
        datafusion::arrow::buffer::ScalarBuffer::from(vec![0i32, n]),
    );
    let field = std::sync::Arc::new(datafusion::arrow::datatypes::Field::new(
        "item",
        DataType::Float32,
        true,
    ));
    ScalarValue::List(std::sync::Arc::new(
        datafusion::arrow::array::ListArray::new(
            field,
            offsets,
            std::sync::Arc::new(arr),
            None,
        ),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn to_vector_list_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_vector_list requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    Ok(vec_to_list_output(v))
}

#[cfg(feature = "datafusion-integration")]
pub fn to_halfvec_list_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_halfvec_list requires exactly 1 argument".into()));
    }
    let Some(mut v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    for x in v.iter_mut() {
        *x = f32_roundtrip_f16(*x);
    }
    Ok(vec_to_list_output(v))
}

#[cfg(feature = "datafusion-integration")]
pub fn to_sparsevec_list_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_sparsevec_list requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    Ok(vec_to_list_output(v))
}

/// 空 List(Utf8)（`make_array()::vector[]` 空数组链）。
#[cfg(feature = "datafusion-integration")]
fn empty_utf8_list() -> ScalarValue {
    ScalarValue::List(std::sync::Arc::new(datafusion::arrow::array::ListArray::new(
        std::sync::Arc::new(datafusion::arrow::datatypes::Field::new("item", DataType::Utf8, true)),
        datafusion::arrow::buffer::OffsetBuffer::new(
            datafusion::arrow::buffer::ScalarBuffer::from(vec![0i32, 0i32]),
        ),
        std::sync::Arc::new(datafusion::arrow::array::StringArray::from(Vec::<String>::new())),
        None,
    )))
}

/// `to_vector_array(text)`：PG 向量数组文本 `{"[1,2,3]", "[4,5,6]"}` →
/// List(Utf8) 逐项规范化（`::vector[]` / `::halfvec[]` cast 面，
/// vector_type.slt:134 unnest 输出两行 `[1,2,3]`/`[4,5,6]`）。
#[cfg(feature = "datafusion-integration")]
pub fn to_vector_array_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_vector_array requires exactly 1 argument".into()));
    }
    let ScalarValue::Utf8(Some(text)) = &args[0] else {
        return match &args[0] {
            ScalarValue::Utf8(None) => Ok(ScalarValue::Utf8(None)),
            // List 形态输入（`make_array()::vector[]` 空数组链 → 空 list）
            ScalarValue::List(arr) => {
                if arr.value(0).is_empty() {
                    return Ok(empty_utf8_list());
                }
                Err(exec_error("to_vector_array: non-empty list input unsupported".into()))
            }
            ScalarValue::LargeList(arr) => {
                if arr.value(0).is_empty() {
                    return Ok(empty_utf8_list());
                }
                Err(exec_error("to_vector_array: non-empty list input unsupported".into()))
            }
            ScalarValue::FixedSizeList(arr) => {
                if arr.value(0).is_empty() {
                    return Ok(empty_utf8_list());
                }
                Err(exec_error("to_vector_array: non-empty list input unsupported".into()))
            }
            _ => Err(exec_error("to_vector_array expects text".into())),
        };
    };
    let t = text.trim();
    let inner = if t == "{}" {
        ""
    } else {
        t.strip_prefix('{')
            .and_then(|r| r.strip_suffix('}'))
            .ok_or_else(|| exec_error(format!("invalid vector array syntax: {t}")))?
    };
    let mut items: Vec<String> = Vec::new();
    if !inner.trim().is_empty() {
        // 元素 = 引号串或裸值；逗号分隔（引号内逗号容差）
        let bytes = inner.as_bytes();
        let mut i = 0usize;
        let mut cur_start = 0usize;
        let mut in_q: Option<u8> = None;
        while i < bytes.len() {
            let c = bytes[i];
            match in_q {
                Some(q) if c == q => in_q = None,
                Some(_) => {}
                None => {
                    if c == 0x27 || c == b'"' {
                        in_q = Some(c);
                    } else if c == b',' {
                        items.push(inner[cur_start..i].trim().to_string());
                        cur_start = i + 1;
                    }
                }
            }
            i += 1;
        }
        items.push(inner[cur_start..].trim().to_string());
    }
    let norm: Vec<ScalarValue> = items
        .iter()
        .filter(|x| !x.is_empty())
        .map(|x| {
            // 剥外层引号（PG 数组文本元素可带 "..." 或 '...' 包裹）
            let t = x.trim();
            let t = t
                .strip_prefix('"')
                .and_then(|r| r.strip_suffix('"'))
                .or_else(|| t.strip_prefix(0x27 as char).and_then(|r| r.strip_suffix(0x27 as char)))
                .unwrap_or(t);
            let v = parse_vector_text(t).map_err(exec_error)?;
            Ok(ScalarValue::Utf8(Some(format_vector_text(&v))))
        })
        .collect::<Result<_, DataFusionError>>()?;
    if norm.is_empty() {
        return Ok(ScalarValue::Utf8(None));
    }
    let arr = datafusion::arrow::array::StringArray::from(
        norm.iter()
            .map(|v| match v {
                ScalarValue::Utf8(Some(x)) => Some(x.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
    );
    let n = arr.len() as i32;
    let offsets = datafusion::arrow::buffer::OffsetBuffer::new(
        datafusion::arrow::buffer::ScalarBuffer::from(vec![0i32, n]),
    );
    let field = std::sync::Arc::new(
        datafusion::arrow::datatypes::Field::new("item", DataType::Utf8, true),
    );
    let list = datafusion::arrow::array::ListArray::new(
        field,
        offsets,
        std::sync::Arc::new(arr),
        None,
    );
    Ok(ScalarValue::List(std::sync::Arc::new(list)))
}

/// `vector_avg_of(list)`：向量行集合的逐元素平均（`SELECT avg(v) FROM
/// unnest(...) v` 聚合面，df_vectorop 改写 `avg(v)` → `vector_avg_of(array_agg(v))`）。
/// 输入 List(Utf8 向量文本)；空/NULL 集 → NULL；维度不一致 → error。
#[cfg(feature = "datafusion-integration")]
pub fn vector_avg_of_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    vector_reduce(args, "vector_avg_of", true)
}

/// `vector_sum_of(list)`：向量行集合的逐元素和（sum(v) 聚合面；f32 溢出 →
/// error，语料 `[3e38]×2` sum 期望 statement error）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_sum_of_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    vector_reduce(args, "vector_sum_of", false)
}

#[cfg(feature = "datafusion-integration")]
fn vector_reduce(
    args: &[ScalarValue],
    fname: &str,
    is_avg: bool,
) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(format!("{fname} requires exactly 1 argument")));
    }
    let rows: Vec<Vec<f32>> = match &args[0] {
        ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => return Ok(ScalarValue::Utf8(None)),
        ScalarValue::List(arr) => {
            let list = arr.value(0);
            extract_vec_rows(list.as_ref()).map_err(exec_error)?
        }
        ScalarValue::LargeList(arr) => {
            let list = arr.value(0);
            extract_vec_rows(list.as_ref()).map_err(exec_error)?
        }
        ScalarValue::FixedSizeList(arr) => {
            let list = arr.value(0);
            extract_vec_rows(list.as_ref()).map_err(exec_error)?
        }
        ScalarValue::Utf8(Some(single)) => {
            // 单值形态（直接调用面）
            vec![parse_vector_text(single).map_err(exec_error)?]
        }
        other => return Err(exec_error(format!("{fname}: expected list of vectors, got {other:?}"))),
    };
    let mut iter = rows.iter();
    let Some(first) = iter.next() else {
        return Ok(ScalarValue::Utf8(None)); // 空集 → NULL
    };
    let dim = first.len();
    let mut acc: Vec<f64> = first.iter().map(|x| *x as f64).collect();
    let mut count = 1usize;
    for v in iter {
        if v.len() != dim {
            return Err(exec_error(format!(
                "{fname}: different vector dimensions ({} and {})",
                dim,
                v.len()
            )));
        }
        for (a, x) in acc.iter_mut().zip(v.iter()) {
            *a += *x as f64;
        }
        count += 1;
    }
    let out: Vec<f32> = if is_avg {
        let c = count as f64;
        acc.iter().map(|a| (a / c) as f32).collect()
    } else {
        acc.iter().map(|a| *a as f32).collect()
    };
    if !is_avg {
        // sum 溢出 → error（PG vector_add 溢出拒收语义）
        if out.iter().any(|x| !x.is_finite()) {
            return Err(exec_error(format!("{fname}: result out of range")));
        }
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
}

/// List 数组元素（Utf8 向量文本 / List(Float32)）→ Vec<Vec<f32>>（跳过 NULL）。
#[cfg(feature = "datafusion-integration")]
fn extract_vec_rows(arr: &dyn Array) -> Result<Vec<Vec<f32>>, String> {
    let mut out = Vec::new();
    for i in 0..arr.len() {
        if arr.is_null(i) {
            continue;
        }
        let sv = ScalarValue::try_from_array(arr, i).map_err(|e| e.to_string())?;
        match scalar_to_vec_f32(&sv) {
            Ok(Some(v)) => out.push(v),
            Ok(None) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// `to_pg_array(x)`：向量 → PG 数组文本 `{a,b,c}`（`X::real[]` 反向 cast
/// 面，cast.slt:243 `'[1,2,3]'::vector::real[]` → `{1,2,3}`）。
#[cfg(feature = "datafusion-integration")]
pub fn to_pg_array_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("to_pg_array requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    Ok(ScalarValue::Utf8(Some(format_dense_braces(&v))))
}

/// `l2_normalize_sparse`：sparsevec 语义面归一化——f64 域归一 + 输出
/// sparsevec 文本 `{i:v}/d`（sparsevec.slt:505-535 期望面：
/// `l2_normalize('{1:3,2:4}/2')` → `{1:0.6,2:0.8}/2`；零元素省略）。
/// df_vectorop 按参数 `::sparsevec` cast 分流到本变体。
#[cfg(feature = "datafusion-integration")]
pub fn l2_normalize_sparse_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("l2_normalize_sparse requires exactly 1 argument".into()));
    }
    let Some(v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let norm: f64 = v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt();
    let dim = v.len();
    let mut out = v;
    if norm > 0.0 && norm.is_finite() {
        for x in out.iter_mut() {
            *x = (*x as f64 / norm) as f32;
        }
    }
    Ok(ScalarValue::Utf8(Some(format_sparse_text(&out, dim))))
}

/// `array_fill(value, dims)`：PG 数组填充函数（pgvector 语料 4 处：
/// `array_fill(0, ARRAY[16000])::vector || '[1]'` / `INSERT VALUES
/// (array_fill(0, ARRAY[2000]))`）。DF 无此 builtin → UDF 返回 make_array
/// 语义的逗号列表文本（下游 to_vector/列插入吃文本形态）。dims 只取首元素
/// （多维数组不在语料面）。
#[cfg(feature = "datafusion-integration")]
pub fn array_fill_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() < 2 {
        return Err(exec_error("array_fill requires exactly 2 arguments".into()));
    }
    // dims：List([n]) / Int64 直接量（宽容面）
    let n: usize = match &args[1] {
        ScalarValue::List(arr) => {
            let list = arr.value(0);
            use datafusion::arrow::array::Array;
            if list.is_empty() {
                return Ok(ScalarValue::Utf8(Some(String::new())));
            }
            // dims 元素 Int64 数组（语料 ARRAY[16000] 经 DF 常量折叠为
            // List(Int64) 形态）；其他数值类型经 f32 兜底路径
            let dim_val = if list.data_type() == &DataType::Int64 {
                let a = list
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::Int64Array>()
                    .ok_or_else(|| exec_error("array_fill: dims downcast failed".into()))?;
                a.value(0) as f32
            } else {
                f32_array_to_vec(list.as_ref())
                    .map_err(exec_error)?
                    .and_then(|v| v.first().copied())
                    .ok_or_else(|| exec_error("array_fill: dims empty".into()))?
            };
            if dim_val <= 0.0 || dim_val.fract() != 0.0 {
                return Err(exec_error("array_fill: dims must be a positive integer".into()));
            }
            dim_val as usize
        }
        ScalarValue::Int64(Some(v)) => *v as usize,
        _ => return Err(exec_error("array_fill: dims must be an array".into())),
    };
    if n > 100_000 {
        return Err(exec_error("array_fill: dimension too large".into()));
    }
    // value：数值标量 → f32 文本
    let val: f32 = match &args[0] {
        ScalarValue::Int64(Some(v)) => *v as f32,
        ScalarValue::Float64(Some(v)) => *v as f32,
        ScalarValue::Float32(Some(v)) => *v,
        ScalarValue::Utf8(Some(t)) => t
            .parse()
            .map_err(|_| exec_error("array_fill: value must be numeric".into()))?,
        _ => return Err(exec_error("array_fill: value must be numeric".into())),
    };
    let v = vec![val; n];
    // List(Float32) 返回（INSERT INTO vector 列面 DF 做 List→FixedSizeList
    // coerce；SELECT 面下游 scalar_to_vec_f32 吃 List 形态——Utf8 形态在
    // INSERT 面被 "Types don't match" 拒收，ivfflat_vector.slt:222 实锤）
    // 单行 List 构造：values 一条 + offsets [0,1]（ListArray::new 直构，
    // from_iter 泛型口径在 arrow 58 变了三参数，直构最稳）
    let arr = datafusion::arrow::array::Float32Array::from(v);
    let values_arr = std::sync::Arc::new(arr) as std::sync::Arc<dyn datafusion::arrow::array::Array>;
    let offsets = datafusion::arrow::buffer::OffsetBuffer::new(
        datafusion::arrow::buffer::ScalarBuffer::from(vec![0i32, n as i32]),
    );
    let field = std::sync::Arc::new(
        datafusion::arrow::datatypes::Field::new("item", DataType::Float32, true),
    );
    let list = datafusion::arrow::array::ListArray::new(
        field,
        offsets,
        values_arr,
        None,
    );
    Ok(ScalarValue::List(std::sync::Arc::new(list)))
}

/// `l2_normalize_half`：halfvec 语义面归一化——f64 域归一 + f16 round-trip
///（halfvec.slt:429 `l2_normalize('[3,4]'::halfvec)` 期望
/// `[0.60009766,0.7998047]`；f32 全精度输出 [0.6,0.8] 是 vector 面语义，
/// 由 df_vectorop 按参数 cast 分流到本变体）。
#[cfg(feature = "datafusion-integration")]
pub fn l2_normalize_half_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("l2_normalize_half requires exactly 1 argument".into()));
    }
    let Some(mut v) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let norm: f64 = v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        for x in v.iter_mut() {
            *x = f32_roundtrip_f16((*x as f64 / norm) as f32);
        }
    }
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
    // 负 start 走 PG substr 语义（vector_type.slt:510/526/537 三角破译，
    // 2026-10-08 二波）：
    //   (-1,3) → [1]     ：count 扣偏移 3-(1-(-1))=1，start 归 1
    //   (-1,2) → error   ：count 扣偏移 2-2=0 ≤ 0 → error
    //   (-2147483644, 2147483647) → [1,2]：count 剩 2
    // 旧行为（start += dim+1 取尾段）与全部三条矛盾（此前挂账"怪癖"实为
    // substr 规则未识别）。
    let mut s = *start;
    let mut count = *count;
    if s < 1 {
        count -= 1 - s;
        if count <= 0 {
            return Err(exec_error("subvector: negative length after start adjustment".into()));
        }
        s = 1;
    }
    // 起位越界 → error（语料 (2147483647,10) 期望 error）。
    if s > dim {
        return Err(exec_error("subvector index out of range".into()));
    }
    // 越界 count 钳制到剩余（语料 (3,9)/(3,2147483647) 期望 [3,4,5]）。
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

/// 比较操作符族（`<` `<=` `=` `!=` `>=` `>`，df_vectorop 改写为 UDF）：
/// 词典序语义与 vector_cmp 同源（前缀短者小）。NULL 传播。
#[cfg(feature = "datafusion-integration")]
fn vector_ord(args: &[ScalarValue], fname: &str) -> Result<Option<std::cmp::Ordering>, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(format!("{fname} requires exactly 2 arguments")));
    }
    let (Some(a), Some(b)) = (
        scalar_to_vec_f32(&args[0]).map_err(exec_error)?,
        scalar_to_vec_f32(&args[1]).map_err(exec_error)?,
    ) else {
        return Ok(None);
    };
    let mut ord = std::cmp::Ordering::Equal;
    for i in 0..a.len().min(b.len()) {
        if let Some(o) = a[i].partial_cmp(&b[i]) {
            if o != std::cmp::Ordering::Equal {
                ord = o;
                break;
            }
        }
    }
    if ord == std::cmp::Ordering::Equal {
        ord = a.len().cmp(&b.len());
    }
    Ok(Some(ord))
}

macro_rules! vector_cmp_op {
    ($name:ident, $fname:literal, $pred:expr) => {
        #[cfg(feature = "datafusion-integration")]
        pub fn $name(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
            match vector_ord(args, $fname)? {
                None => Ok(ScalarValue::Boolean(None)),
                Some(ord) => {
                    let f: fn(std::cmp::Ordering) -> bool = $pred;
                    Ok(ScalarValue::Boolean(Some(f(ord))))
                }
            }
        }
    };
}

vector_cmp_op!(vector_lt_impl, "vector_lt", |o: std::cmp::Ordering| o == std::cmp::Ordering::Less);
vector_cmp_op!(vector_le_impl, "vector_le", |o: std::cmp::Ordering| o != std::cmp::Ordering::Greater);
vector_cmp_op!(vector_eq_impl, "vector_eq", |o: std::cmp::Ordering| o == std::cmp::Ordering::Equal);
vector_cmp_op!(vector_ne_impl, "vector_ne", |o: std::cmp::Ordering| o != std::cmp::Ordering::Equal);
vector_cmp_op!(vector_ge_impl, "vector_ge", |o: std::cmp::Ordering| o != std::cmp::Ordering::Less);
vector_cmp_op!(vector_gt_impl, "vector_gt", |o: std::cmp::Ordering| o == std::cmp::Ordering::Greater);

/// `vector_concat`（`||`）：向量拼接（维度相加，语料 `[1,2,3] || [4,5]` →
/// `[1,2,3,4,5]`）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_concat_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs_uneven(args, "vector_concat")? {
        None => Ok(ScalarValue::Utf8(None)),
        Some((a, b)) => {
            let mut out = Vec::with_capacity(a.len() + b.len());
            out.extend_from_slice(&a);
            out.extend_from_slice(&b);
            Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
        }
    }
}

/// `vector_accum(state, v)`：聚合累加器——PG 内部 state 形态
/// **{count, sum...}**（halfvec.slt:556/561 三角破译：
/// `vector_accum('{0}', '[1,2,3]')` → `{1,1,2,3}` = count 0+1=1 首位 +
/// sum [1,2,3]；`vector_accum('{0,0,0,0}', '[1,2,3]')` 同结果——len=v.len()+1
/// 的全零 state 等价 {0} 初始）。输出 PG 数组文本（逗号分隔、含零）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_accum_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error("vector_accum requires exactly 2 arguments".into()));
    }
    let state = scalar_to_vec_f32(&args[0]).map_err(exec_error)?;
    let v = scalar_to_vec_f32(&args[1]).map_err(exec_error)?;
    let (Some(mut st), Some(v)) = (state, v) else {
        return Ok(ScalarValue::Utf8(None));
    };
    // state 形态归一：{n} 单元素（count 槽）或 {n, s...}（n=v.len()+1 长）；
    // 其余（嵌套/NULL 元素/空/维度不符）→ error（语料 statement error 面）。
    if st.len() == 1 {
        st = vec![0.0; v.len() + 1];
    } else if st.len() != v.len() + 1 {
        return Err(exec_error("vector_accum: state shape mismatch".into()));
    }
    for (i, x) in v.iter().enumerate() {
        st[i + 1] += x;
    }
    st[0] += 1.0; // count 首位
    Ok(ScalarValue::Utf8(Some(format_dense_braces(&st))))
}

/// `vector_combine(state1, state2)`：两个 accumulator 状态逐位相加
/// （count 与 sum 全合并）。语料：`{1,2}+{3,4}` → `{4,6}`。
#[cfg(feature = "datafusion-integration")]
pub fn vector_combine_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "vector_combine")? {
        None => Ok(ScalarValue::Utf8(None)),
        Some((a, b)) => {
            if a.len() != b.len() {
                return Err(exec_error("vector_combine: state shape mismatch".into()));
            }
            let out: Vec<f32> = a.iter().zip(b.iter()).map(|(x, y)| x + y).collect();
            Ok(ScalarValue::Utf8(Some(format_dense_braces(&out))))
        }
    }
}

/// `vector_avg(state)` / `halfvec_avg`：accumulator → 平均向量
/// （count = 首位，sum = 其余；sum/count 逐位）。语料：
/// `halfvec_avg('{2,2,4,6}')` → `[1,2,3]`（count=2，sum=[2,4,6]）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_avg_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("vector_avg requires exactly 1 argument".into()));
    }
    let Some(st) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    if st.len() == 1 {
        // '{0}' 空聚合态（vector_type.slt:567 statement ok）→ NULL；
        // '{1}'（非零单槽）→ error（571 语料面）。
        return if st[0] == 0.0 {
            Ok(ScalarValue::Utf8(None))
        } else {
            Err(exec_error("vector_avg: state needs count+sum".into()))
        };
    }
    if st.len() < 2 {
        return Err(exec_error("vector_avg: state needs count+sum".into()));
    }
    let count = st[0];
    if count == 0.0 {
        // '{0}' 空聚合态（vector_type.slt:567 statement ok 实证）→ NULL
        //（PG 聚合空态输出 NULL；'{1}'（count=1 无 sum 槽）是 len<2 error 面）
        return Ok(ScalarValue::Utf8(None));
    }
    let out: Vec<f32> = st[1..].iter().map(|x| x / count).collect();
    Ok(ScalarValue::Utf8(Some(format_vector_text(&out))))
}

/// `vector_sum(state)`：accumulator → 和向量（去 count 位）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_sum_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error("vector_sum requires exactly 1 argument".into()));
    }
    let Some(st) = scalar_to_vec_f32(&args[0]).map_err(exec_error)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    if st.len() < 2 {
        return Err(exec_error("vector_sum: state needs count+sum".into()));
    }
    Ok(ScalarValue::Utf8(Some(format_vector_text(&st[1..]))))
}

/// PG 数组文本 `{a,b,c}`（逗号分隔，含零元素；accum/combine 的 state 面）。
#[cfg(feature = "datafusion-integration")]
fn format_dense_braces(v: &[f32]) -> String {
    let inner: Vec<String> = v.iter().map(|x| fmt_f32_pg(*x)).collect();
    format!("{{{}}}", inner.join(","))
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
    // 双形态（pgvector 0.7）：vector*scalar 标量乘 / vector*vector 逐元素乘
    // （语料 [1,2,3]*[4,5,6] → [4,10,18]）。
    if let (Ok(Some(a)), Ok(Some(b))) = (
        scalar_to_vec_f32(args.first().unwrap_or(&ScalarValue::Null)),
        scalar_to_vec_f32(args.get(1).unwrap_or(&ScalarValue::Null)),
    ) {
        if a.len() != b.len() {
            return Err(exec_error(format!(
                "vector_mul: different vector dimensions ({} and {})",
                a.len(),
                b.len()
            )));
        }
        let mut out = Vec::with_capacity(a.len());
        for (x, y) in a.iter().zip(b.iter()) {
            let p = x * y;
            if !p.is_finite() {
                return Err(exec_error("vector multiplication result out of range".into()));
            }
            out.push(p);
        }
        return Ok(ScalarValue::Utf8(Some(format_vector_text(&out))));
    }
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
    // 双形态：vector/scalar 标量除 / vector/vector 逐元素除。
    if let (Ok(Some(a)), Ok(Some(b))) = (
        scalar_to_vec_f32(args.first().unwrap_or(&ScalarValue::Null)),
        scalar_to_vec_f32(args.get(1).unwrap_or(&ScalarValue::Null)),
    ) {
        if a.len() != b.len() {
            return Err(exec_error(format!(
                "vector_div: different vector dimensions ({} and {})",
                a.len(),
                b.len()
            )));
        }
        let mut out = Vec::with_capacity(a.len());
        for (x, y) in a.iter().zip(b.iter()) {
            if *y == 0.0 {
                return Err(exec_error("division by zero".into()));
            }
            let q = x / y;
            if !q.is_finite() {
                return Err(exec_error("vector division result out of range".into()));
            }
            out.push(q);
        }
        return Ok(ScalarValue::Utf8(Some(format_vector_text(&out))));
    }
    let (v, s) = vec_and_scalar(args, "vector_div")?;
    let Some(v) = v else {
        return Ok(ScalarValue::Utf8(None));
    };
    if s == 0.0 {
        return Err(exec_error("division by zero".into()));
    }
    let mut out = Vec::with_capacity(v.len());
    for x in &v {
        let q = x / s;
        if !q.is_finite() {
            return Err(exec_error("vector division result out of range".into()));
        }
        out.push(q);
    }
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
        // 双向量：pgvector 0.7 的 * 是 elementwise（语料 [1,2,3]*[4,5,6]
        // → [4,10,18] 实证，halfvec.slt:155 同）。维度不同 → error；
        // 同维 → 返回 None 侧无法承载，由 VecOrScalar::VecVec 显式分派。
        (Some(a), Some(b)) => {
            if a.len() != b.len() {
                return Err(exec_error(format!(
                    "{fname}: different vector dimensions ({} and {})",
                    a.len(),
                    b.len()
                )));
            }
            Err(exec_error(format!(
                "{fname}: vector-vector elementwise (delegate)"
            )))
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
                    | "negative_inner_product"
            ) {
                Ok(DataType::Float64)
            } else if self.name == "array_fill" {
                Ok(DataType::List(std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new("item", DataType::Float32, true),
                )))
            } else if matches!(self.name, "to_vector_list" | "to_halfvec_list" | "to_sparsevec_list") {
                Ok(DataType::List(std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new("item", DataType::Float32, true),
                )))
            } else if self.name == "to_vector_array" {
                Ok(DataType::List(std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new("item", DataType::Utf8, true),
                )))
            } else if matches!(
                self.name,
                "vector_lt" | "vector_le" | "vector_eq" | "vector_ne" | "vector_ge" | "vector_gt"
            ) {
                // 比较操作符族（词典序）→ Boolean；WHERE filter 面
                // "Cannot create filter with non-boolean predicate" 实锤
                // （hnsw_vector.slt:89 LATERAL 面）。
                Ok(DataType::Boolean)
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
/// `negative_inner_product`（`<#>`）：pgvector 负内积 = -dot（语料
/// `[1,2]<#>[3,4]` → -11）。inner_product UDF 是 +dot，二者符号相反。
#[cfg(feature = "datafusion-integration")]
pub fn to_vector_list_udf() -> ScalarUDF {
    udf("to_vector_list", to_vector_list_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_halfvec_list_udf() -> ScalarUDF {
    udf("to_halfvec_list", to_halfvec_list_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_sparsevec_list_udf() -> ScalarUDF {
    udf("to_sparsevec_list", to_sparsevec_list_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_vector_array_udf() -> ScalarUDF {
    udf("to_vector_array", to_vector_array_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_avg_of_udf() -> ScalarUDF {
    udf("vector_avg_of", vector_avg_of_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_sum_of_udf() -> ScalarUDF {
    udf("vector_sum_of", vector_sum_of_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn to_pg_array_udf() -> ScalarUDF {
    udf("to_pg_array", to_pg_array_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn l2_normalize_sparse_udf() -> ScalarUDF {
    udf("l2_normalize_sparse", l2_normalize_sparse_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn negative_inner_product_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match two_vecs(args, "negative_inner_product")? {
        None => Ok(ScalarValue::Float64(None)),
        Some((a, b)) => {
            let dot: f64 = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| (*x as f64) * (*y as f64))
                .sum();
            Ok(ScalarValue::Float64(Some(-dot)))
        }
    }
}

/// `<#>` 目标名（pgvector 官方操作符名；rewrite_pgvector_ops 改写目标）。
#[cfg(feature = "datafusion-integration")]
pub fn negative_inner_product_udf() -> ScalarUDF {
    udf("negative_inner_product", negative_inner_product_impl)
}
/// halfvec 聚合族别名（halfvec.slt:533+ 语料名，同 vector_* 语义）。
#[cfg(feature = "datafusion-integration")]
pub fn halfvec_avg_udf() -> ScalarUDF {
    udf("halfvec_avg", vector_avg_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn halfvec_accum_udf() -> ScalarUDF {
    udf("halfvec_accum", vector_accum_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn halfvec_combine_udf() -> ScalarUDF {
    udf("halfvec_combine", vector_combine_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn halfvec_sum_udf() -> ScalarUDF {
    udf("halfvec_sum", vector_sum_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn array_fill_udf() -> ScalarUDF {
    udf("array_fill", array_fill_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn l2_normalize_half_udf() -> ScalarUDF {
    udf("l2_normalize_half", l2_normalize_half_impl)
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

/// 比较操作符族 UDF（`<` `<=` `=` `!=` `>=` `>`，df_vectorop 改写目标）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_lt_udf() -> ScalarUDF {
    udf("vector_lt", vector_lt_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_le_udf() -> ScalarUDF {
    udf("vector_le", vector_le_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_eq_udf() -> ScalarUDF {
    udf("vector_eq", vector_eq_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_ne_udf() -> ScalarUDF {
    udf("vector_ne", vector_ne_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_ge_udf() -> ScalarUDF {
    udf("vector_ge", vector_ge_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_gt_udf() -> ScalarUDF {
    udf("vector_gt", vector_gt_impl)
}
/// `||`（向量拼接）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_concat_udf() -> ScalarUDF {
    udf("vector_concat", vector_concat_impl)
}
/// 聚合支撑族（avg/sum over unnest 面）。
#[cfg(feature = "datafusion-integration")]
pub fn vector_accum_udf() -> ScalarUDF {
    udf("vector_accum", vector_accum_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_combine_udf() -> ScalarUDF {
    udf("vector_combine", vector_combine_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_avg_udf() -> ScalarUDF {
    udf("vector_avg", vector_avg_impl)
}
#[cfg(feature = "datafusion-integration")]
pub fn vector_sum_udf() -> ScalarUDF {
    udf("vector_sum", vector_sum_impl)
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
        // cosine 自比 = 0（f64 域精确；v5 语料 0.0222044604925031 恒定错值根因探针）
        match cosine_distance_impl(&[utf8("[1,1]"), utf8("[1,1]")]).unwrap() {
            ScalarValue::Float64(Some(v)) => assert_eq!(v, 0.0, "cos self must be exact 0"),
            other => panic!("{other:?}"),
        }
        match cosine_distance_impl(&[utf8("[1,2]"), utf8("[2,4]")]).unwrap() {
            ScalarValue::Float64(Some(v)) => assert_eq!(v, 0.0, "cos [1,2]/[2,4] must be 0"),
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
    fn pure_distance_fns_match_udf_face() {
        // 纯函数面与 UDF 面逐位一致（KNN 快路径复用锚点）
        let udf_l2 = |a: &str, b: &str| match l2_distance_impl(&[utf8(a), utf8(b)]).unwrap() {
            ScalarValue::Float64(Some(v)) => v,
            other => panic!("{other:?}"),
        };
        let udf_cos = |a: &str, b: &str| match cosine_distance_impl(&[utf8(a), utf8(b)]).unwrap() {
            ScalarValue::Float64(Some(v)) => v,
            other => panic!("{other:?}"),
        };
        for (a, b) in [
            ("[0,0]", "[3,4]"),
            ("[1,1]", "[1,1]"),
            ("[1,2]", "[2,4]"),
            ("[0.1,0.2,0.3]", "[-0.3,0.5,0.7]"),
            ("[1,2,3,4,5,6,7,8]", "[8,7,6,5,4,3,2,1]"),
        ] {
            let pa: Vec<f32> = serde_json::from_str::<Vec<f64>>(a)
                .unwrap()
                .into_iter()
                .map(|x| x as f32)
                .collect();
            let pb: Vec<f32> = serde_json::from_str::<Vec<f64>>(b)
                .unwrap()
                .into_iter()
                .map(|x| x as f32)
                .collect();
            assert_eq!(l2_distance_pure(&pa, &pb), udf_l2(a, b), "l2 pure vs udf {a} {b}");
            let (pc, uc) = (cosine_distance_pure(&pa, &pb), udf_cos(a, b));
            if pc.is_nan() || uc.is_nan() {
                assert!(pc.is_nan() && uc.is_nan(), "cosine pure vs udf {a} {b}: {pc} vs {uc}");
            } else {
                assert_eq!(pc, uc, "cosine pure vs udf {a} {b}");
            }
        }
        // 纯函数面直调语义锚点（无 Utf8 往返）：
        assert_eq!(l2_distance_pure(&[0.0, 0.0], &[3.0, 4.0]), 5.0);
        assert_eq!(cosine_distance_pure(&[1.0, 1.0], &[1.0, 1.0]), 0.0, "cos self exact 0");
        assert!(cosine_distance_pure(&[1.0, 2.0], &[0.0, 0.0]).is_nan(), "zero vector → NaN");
        // f32 平方和溢出 → NaN（PG float4 溢出路径复现）
        assert!(cosine_distance_pure(&[3e38], &[3e38]).is_nan(), "f32 norm overflow → NaN");
        // l2 溢出 → Infinity（PG 语义）
        assert!(l2_distance_pure(&[3e38], &[-3e38]).is_infinite(), "l2 overflow → Infinity");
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
        // 负 start 走 PG substr 语义（vector_type.slt:510/526/537 三角破译，
        // 2026-10-08 二波）：(-2,2) → count 2-(1-(-2))=-1 ≤ 0 → error。
        // 旧断言 [4,5] 是首版「取尾段」语义，与语料三条实证矛盾，已废弃。
        assert!(subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(-2)), ScalarValue::Int64(Some(2))]).is_err());
        // 语料三条锚点：(-1,3)→[1]、(-2147483644,2147483647)→[1,2]
        assert_eq!(text_out(&subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(-1)), ScalarValue::Int64(Some(3))]).unwrap()), "[1]");
        assert_eq!(text_out(&subvector_impl(&[utf8("[1,2,3,4,5]"), ScalarValue::Int64(Some(-2147483644)), ScalarValue::Int64(Some(2147483647))]).unwrap()), "[1,2]");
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
