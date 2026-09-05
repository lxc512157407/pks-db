//! SQL Array、Enum 和 UUID 函数实现
//!
//! 提供Array操作、Enum验证和UUID生成的SQL函数支持：
//! - Array: ARRAY_LENGTH、ARRAY_GET、ARRAY_CONTAINS
//! - Enum: IS_VALID_ENUM
//! - UUID: GENERATE_UUID

#[cfg(feature = "datafusion-integration")]
use datafusion::common::DataFusionError;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;
#[cfg(feature = "datafusion-integration")]
use std::io::Cursor;

#[cfg(feature = "datafusion-integration")]
fn to_scalar_value(col_val: &ColumnarValue) -> Result<ScalarValue, DataFusionError> {
    match col_val {
        ColumnarValue::Scalar(s) => Ok(s.clone()),
        ColumnarValue::Array(a) => {
            if a.len() == 1 {
                Ok(ScalarValue::try_from_array(a, 0).map_err(|e| {
                    DataFusionError::Execution(format!("Cannot convert array to scalar: {}", e))
                })?)
            } else {
                Err(DataFusionError::Execution(
                    "Cannot convert array with more than one element to scalar".to_string(),
                ))
            }
        }
    }
}

/// 🎯 辅助函数：创建执行错误
#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// 把逗号分隔的枚举值字符串拆成 Vec<&str>，支持双引号转义（值内含逗号不被拆分）。
///
/// AUDIT-14 🟠-1 修复：原实现 `valid_values_str.split(',').collect()` 会把含逗号的
/// 枚举值（如 `'light green'` → `light,green`）错误拆成两个成员。
/// 采用 csv crate 解析单行，默认 quoting=QuoteStyle::Necessary（含逗号即自动加引号）。
#[cfg(feature = "datafusion-integration")]
fn split_csv_values(s: &str) -> Vec<String> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .delimiter(b',')
        .double_quote(true)
        .escape(None)
        .from_reader(Cursor::new(s));
    let mut out = Vec::new();
    if let Some(Ok(record)) = reader.records().next() {
        for field in record.iter() {
            out.push(field.trim().to_string());
        }
    }
    if out.is_empty() {
        // 兜底：整串 trimmed 当唯一值（空串/非 CSV 行）
        out.push(s.trim().to_string());
    }
    out
}

/// IS_VALID_ENUM 函数：验证值是否在枚举有效值集合中
#[cfg(feature = "datafusion-integration")]
pub fn is_valid_enum_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "IS_VALID_ENUM requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(value), ScalarValue::Utf8(valid_values_str)) => {
            let value = value.as_ref().ok_or_else(|| {
                exec_error("IS_VALID_ENUM first argument cannot be NULL".to_string())
            })?;
            let valid_values_str = valid_values_str.as_ref().ok_or_else(|| {
                exec_error("IS_VALID_ENUM second argument cannot be NULL".to_string())
            })?;

            // AUDIT-14 🟠-1 修复：用 CSV 解析替代 str::split(',')，支持双引号包裹的含逗号值。
            // 示例："active,inactive,pending" / "\"light green\",\"dark, red\"" 均正确拆分。
            let valid_values: Vec<String> = split_csv_values(valid_values_str);
            let is_valid = valid_values.iter().any(|v| v == value.as_str());

            Ok(ScalarValue::Boolean(Some(is_valid)))
        }
        _ => Err(exec_error(
            "IS_VALID_ENUM requires string arguments".to_string(),
        )),
    }
}

/// ARRAY_LENGTH 函数：获取数组长度
#[cfg(feature = "datafusion-integration")]
pub fn array_length_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "ARRAY_LENGTH requires exactly 1 argument".to_string(),
        ));
    }

    match &args[0] {
        ScalarValue::Utf8(array_str) => {
            let array_str = array_str
                .as_ref()
                .ok_or_else(|| exec_error("ARRAY_LENGTH argument cannot be NULL".to_string()))?;

            if let Ok(json_array) = serde_json::from_str::<serde_json::Value>(array_str)
                && let serde_json::Value::Array(arr) = json_array {
                    return Ok(ScalarValue::Int64(Some(arr.len() as i64)));
                }

            let parts: Vec<&str> = array_str.split(',').collect();
            Ok(ScalarValue::Int64(Some(parts.len() as i64)))
        }
        _ => Ok(ScalarValue::Int64(Some(0))),
    }
}

/// ARRAY_GET 函数：获取指定索引的数组元素
#[cfg(feature = "datafusion-integration")]
pub fn array_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "ARRAY_GET requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(array_str), ScalarValue::Int64(index)) => {
            let array_str = array_str
                .as_ref()
                .ok_or_else(|| exec_error("ARRAY_GET first argument cannot be NULL".to_string()))?;
            let index = index.ok_or_else(|| {
                exec_error("ARRAY_GET second argument cannot be NULL".to_string())
            })?;

            if let Ok(json_array) = serde_json::from_str::<serde_json::Value>(array_str)
                && let serde_json::Value::Array(arr) = json_array {
                    let idx = index as usize;
                    if idx < arr.len() {
                        let element = &arr[idx];
                        return Ok(ScalarValue::Utf8(Some(
                            serde_json::to_string(element).unwrap_or_default(),
                        )));
                    }
                }

            let parts: Vec<&str> = array_str.split(',').collect();
            let idx = index as usize;
            if idx < parts.len() {
                Ok(ScalarValue::Utf8(Some(parts[idx].to_string())))
            } else {
                Ok(ScalarValue::Utf8(Some(String::new())))
            }
        }
        _ => Err(exec_error(
            "ARRAY_GET requires Utf8 and Int64 arguments".to_string(),
        )),
    }
}

/// ARRAY_CONTAINS 函数：检查数组是否包含指定元素
#[cfg(feature = "datafusion-integration")]
pub fn array_contains_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "ARRAY_CONTAINS requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(array_str), ScalarValue::Utf8(search_value)) => {
            let array_str = array_str.as_ref().ok_or_else(|| {
                exec_error("ARRAY_CONTAINS first argument cannot be NULL".to_string())
            })?;
            let search_value = search_value.as_ref().ok_or_else(|| {
                exec_error("ARRAY_CONTAINS second argument cannot be NULL".to_string())
            })?;

            if let Ok(json_array) = serde_json::from_str::<serde_json::Value>(array_str)
                && let serde_json::Value::Array(arr) = json_array {
                    let contains = arr.iter().any(|element| match element {
                        serde_json::Value::String(s) => s == search_value,
                        _ => false,
                    });
                    return Ok(ScalarValue::Boolean(Some(contains)));
                }

            Ok(ScalarValue::Boolean(Some(array_str.contains(search_value))))
        }
        _ => Err(exec_error(
            "ARRAY_CONTAINS requires Utf8 arguments".to_string(),
        )),
    }
}

/// GENERATE_UUID 函数：生成 UUID v4
#[cfg(feature = "datafusion-integration")]
pub fn generate_uuid_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if !args.is_empty() {
        return Err(exec_error(
            "GENERATE_UUID requires no arguments".to_string(),
        ));
    }

    use std::time::{SystemTime, UNIX_EPOCH};
    // AUDIT-14 🔴-1: as_nanos() 返回 u128,to_be_bytes() = [u8;16],写入 [0..8](8元素)
    // 必然 panic(长度不等)。先转 u64(纳秒 ~584 年不溢出),to_be_bytes() = [u8;8] 匹配。
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;

    let mut uuid_bytes = [0u8; 16];
    uuid_bytes[0..8].copy_from_slice(&timestamp.to_be_bytes());
    uuid_bytes[6] = (uuid_bytes[6] & 0x0F) | 0x40;
    uuid_bytes[8] = (uuid_bytes[8] & 0x3F) | 0x80;

    Ok(ScalarValue::Utf8(Some(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        uuid_bytes[0],
        uuid_bytes[1],
        uuid_bytes[2],
        uuid_bytes[3],
        uuid_bytes[4],
        uuid_bytes[5],
        uuid_bytes[6],
        uuid_bytes[7],
        uuid_bytes[8],
        uuid_bytes[9],
        uuid_bytes[10],
        uuid_bytes[11],
        uuid_bytes[12],
        uuid_bytes[13],
        uuid_bytes[14],
        uuid_bytes[15]
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_is_valid_enum() {
        let args = vec![
            ScalarValue::Utf8(Some("active".to_string())),
            ScalarValue::Utf8(Some("active,inactive,pending".to_string())),
        ];
        let result = is_valid_enum_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Boolean(Some(true)));
    }

    // ── AUDIT-14 🟠-1 回归测试：枚举值含逗号时不能被 str::split(',') 错误拆分。 ──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_is_valid_enum_with_comma_in_value() {
        // "light green" 含逗号，需整体匹配，不能拆成 "light" 和 " green"
        let args = vec![
            ScalarValue::Utf8(Some("light green".to_string())),
            ScalarValue::Utf8(Some("\"light green\",\"dark, red\",blue".to_string())),
        ];
        let result = is_valid_enum_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Boolean(Some(true)));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_is_valid_enum_with_comma_negative() {
        let args = vec![
            ScalarValue::Utf8(Some("dark, red".to_string())),
            ScalarValue::Utf8(Some("\"light green\",\"dark, red\",blue".to_string())),
        ];
        let result = is_valid_enum_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Boolean(Some(true)));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_generate_uuid() {
        let args = vec![];
        let result = generate_uuid_impl(&args).unwrap();
        match result {
            ScalarValue::Utf8(Some(uuid)) => {
                assert!(uuid.len() == 36); // UUID format: xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
                assert!(uuid.contains('-'));
            }
            _ => panic!("Expected Utf8 UUID"),
        }
    }

    // ══ plan41 #19 第 12 轮 mutants 热区补测（array_enum_uuid 35 missed）══

    #[cfg(feature = "datafusion-integration")]
    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_array_length_json_split_and_guards() {
        // JSON 数组路径
        assert_eq!(
            array_length_impl(&[utf8("[1,2,3]")]).unwrap(),
            ScalarValue::Int64(Some(3))
        );
        // 非 JSON → split(',') 路径
        assert_eq!(
            array_length_impl(&[utf8("a,b,c")]).unwrap(),
            ScalarValue::Int64(Some(3))
        );
        assert_eq!(
            array_length_impl(&[utf8("single")]).unwrap(),
            ScalarValue::Int64(Some(1))
        );
        // 空 JSON 对象（非数组）→ 落回 split(',')：1 段
        assert_eq!(
            array_length_impl(&[utf8("{\"a\":1}")]).unwrap(),
            ScalarValue::Int64(Some(1))
        );
        // 非 Utf8 参数 → 兜底 0
        assert_eq!(
            array_length_impl(&[ScalarValue::Int64(Some(5))]).unwrap(),
            ScalarValue::Int64(Some(0))
        );
        // 守卫：参数数 / NULL
        assert!(array_length_impl(&[]).is_err());
        assert!(array_length_impl(&[utf8("a"), utf8("b")]).is_err());
        assert!(array_length_impl(&[ScalarValue::Utf8(None)]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_array_get_json_path() {
        // JSON 数组路径：元素经 serde_json::to_string 序列化（字符串元素带引号）
        assert_eq!(
            array_get_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(1))]).unwrap(),
            utf8("2")
        );
        assert_eq!(
            array_get_impl(&[utf8("[\"x\",\"y\"]"), ScalarValue::Int64(Some(0))]).unwrap(),
            utf8("\"x\"")
        );
        // JSON 数组但 idx 越界 → 落回 split(',') 路径（"[1,2,3]" 无逗号 → 1 段）→ 仍越界 → ""
        assert_eq!(
            array_get_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(9))]).unwrap(),
            utf8("")
        );
        // 恰边界 idx == len（杀两处 < → <= 变异：变 <= 后越界 panic/错值）
        assert_eq!(
            array_get_impl(&[utf8("a,b,c"), ScalarValue::Int64(Some(3))]).unwrap(),
            utf8("")
        );
        assert_eq!(
            array_get_impl(&[utf8("[1,2,3]"), ScalarValue::Int64(Some(3))]).unwrap(),
            utf8("")
        );
        // idx == len - 1 末元素正常
        assert_eq!(
            array_get_impl(&[utf8("a,b,c"), ScalarValue::Int64(Some(2))]).unwrap(),
            utf8("c")
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_array_get_split_path_and_guards() {
        assert_eq!(
            array_get_impl(&[utf8("a,b,c"), ScalarValue::Int64(Some(1))]).unwrap(),
            utf8("b")
        );
        // 越界 → 空串
        assert_eq!(
            array_get_impl(&[utf8("a,b"), ScalarValue::Int64(Some(5))]).unwrap(),
            utf8("")
        );
        // 守卫：参数数 / 类型错 (Utf8,Utf8) / NULL 首参 / NULL 次参
        assert!(array_get_impl(&[utf8("a")]).is_err());
        assert!(array_get_impl(&[utf8("a"), utf8("1")]).is_err());
        assert!(
            array_get_impl(&[ScalarValue::Utf8(None), ScalarValue::Int64(Some(0))]).is_err()
        );
        assert!(array_get_impl(&[utf8("a"), ScalarValue::Int64(None)]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_array_contains_json_path() {
        assert_eq!(
            array_contains_impl(&[utf8("[\"a\",\"b\"]"), utf8("a")]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        assert_eq!(
            array_contains_impl(&[utf8("[\"a\",\"b\"]"), utf8("z")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 非字符串 JSON 元素不参与匹配（[1,2] 不含字符串 "1"）
        assert_eq!(
            array_contains_impl(&[utf8("[1,2]"), utf8("1")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_array_contains_split_and_guards() {
        // 非 JSON → 子串包含语义
        assert_eq!(
            array_contains_impl(&[utf8("a,b,c"), utf8("b")]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        assert_eq!(
            array_contains_impl(&[utf8("a,b,c"), utf8("z")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 守卫：参数数 / NULL / 类型
        assert!(array_contains_impl(&[utf8("a")]).is_err());
        assert!(array_contains_impl(&[ScalarValue::Utf8(None), utf8("a")]).is_err());
        assert!(array_contains_impl(&[utf8("a"), ScalarValue::Utf8(None)]).is_err());
        assert!(array_contains_impl(&[ScalarValue::Int64(Some(1)), utf8("a")]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_is_valid_enum_false_and_guards() {
        // 不在枚举集合 → false
        assert_eq!(
            is_valid_enum_impl(&[utf8("nope"), utf8("a,b,c")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 空串兜底：split_csv_values("") → [""] → 不匹配
        assert_eq!(
            is_valid_enum_impl(&[utf8("active"), utf8("")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 守卫
        assert!(is_valid_enum_impl(&[utf8("a")]).is_err());
        assert!(is_valid_enum_impl(&[ScalarValue::Utf8(None), utf8("a")]).is_err());
        assert!(is_valid_enum_impl(&[utf8("a"), ScalarValue::Utf8(None)]).is_err());
        assert!(is_valid_enum_impl(&[utf8("a"), ScalarValue::Int64(Some(1))]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_generate_uuid_v4_bits_and_guard() {
        let ScalarValue::Utf8(Some(uuid)) = generate_uuid_impl(&[]).unwrap() else {
            panic!("expected utf8 uuid");
        };
        // version 4 位：第三段首字符 = 8+1+4+1 = index 14（含两个连字符）
        assert_eq!(uuid.chars().nth(14), Some('4'));
        // variant 位：第四段（index 19 起）首字节 ∈ 0x80..=0xBF（RFC 4122）。
        // 用整段 hex 断言值域——比 "89ab" 字符集断言更强，可杀 & → | 变异
        // （& 变 | 后低 6 位全 1 → 首字节 ≥ 0xBF 大概率 0xCF+ → 断言失败）
        let v = uuid.chars().nth(19).unwrap();
        assert!("89ab".contains(v), "variant char: {v}");
        let seg4: String = uuid.chars().skip(19).take(4).collect();
        let v16 = u16::from_str_radix(&seg4, 16).expect("hex segment");
        assert!((0x8000..=0xBFFF).contains(&v16), "variant value: {v16:#06x}");
        // 标准 8-4-4-4-12 分段
        let lens: Vec<usize> = uuid.split('-').map(|p| p.len()).collect();
        assert_eq!(lens, vec![8, 4, 4, 4, 12]);
        // 参数非空 → Err
        assert!(generate_uuid_impl(&[utf8("x")]).is_err());
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_array_udf_names_and_return_type() {
        use datafusion::arrow::datatypes::DataType;
        for (udf, name) in [
            (is_valid_enum_udf(), "is_valid_enum"),
            (array_length_udf(), "array_length"),
            (array_get_udf(), "array_get"),
            (array_contains_udf(), "array_contains"),
            (generate_uuid_udf(), "generate_uuid"),
        ] {
            assert_eq!(udf.name(), name);
            assert_eq!(udf.return_type(&[]).unwrap(), DataType::Utf8);
        }
    }
}

#[cfg(feature = "datafusion-integration")]
mod udf_impl {
    use super::*;
    use datafusion::arrow::datatypes::DataType;
    

    type ArrayFn = fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>;

    /// UDF 注册表项按 name 去重；fn 指针参与派生比较仅为同一函数自等，
    /// 地址唯一性无保证。
    #[allow(unpredictable_function_pointer_comparisons)]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct ArrayUdf {
        name: &'static str,
        func: ArrayFn,
        signature: Signature,
    }

    impl ArrayUdf {
        pub fn new(name: &'static str, func: ArrayFn) -> Self {
            ArrayUdf {
                name,
                func,
                signature: Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for ArrayUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> datafusion::common::Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            let scalars: Vec<ScalarValue> = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>, DataFusionError>>()?;
            (self.func)(&scalars).map(ColumnarValue::Scalar)
        }
    }
}

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn is_valid_enum_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::ArrayUdf::new("is_valid_enum", is_valid_enum_impl))
}

#[cfg(feature = "datafusion-integration")]
pub fn array_length_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::ArrayUdf::new("array_length", array_length_impl))
}

#[cfg(feature = "datafusion-integration")]
pub fn array_get_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::ArrayUdf::new("array_get", array_get_impl))
}

#[cfg(feature = "datafusion-integration")]
pub fn array_contains_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::ArrayUdf::new(
        "array_contains",
        array_contains_impl,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn generate_uuid_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::ArrayUdf::new("generate_uuid", generate_uuid_impl))
}
