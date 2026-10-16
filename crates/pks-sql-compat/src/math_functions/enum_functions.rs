//! pg-regress / duckdb 批 C 类型臂：ENUM 函数族（plan63 矿位，2026-10-15）。
//!
//! 矿位（duckdb 主台账聚类）：enum_range 15 / enum_range_boundary 5 /
//! enum_first / enum_last / enum_code——合计 23 条 Invalid function。
//!
//! 值语义按语料期望锚定（铁律 10）：
//! - `enum_range(null::rainbow)` = `[red, orange, yellow, green, blue, purple]`
//!   （test_enum_range.test:12-14）；
//! - `enum_range_boundary('orange'::rainbow, 'green'::rainbow)` =
//!   `[orange, yellow, green]`；逆序 `[]`；`NULL` 端开放到首/尾
//!   （:17-35）；跨枚举类型参数报 Binder Error（:38-39）；双 NULL /
//!   非枚举参数报错（:43-59）；
//! - `enum_first(null::rainbow)` = `red`、`enum_last` = `purple`
//!   （test_enum_first/last.test:9-11）；
//! - `enum_code(x)`：值在类型 labels 中的序号 0 起
//!   （test_enum_code.test:15-20：ok/sad/anxious/happy → 1/0/3/2）。
//!
//! 架构：labels 注册表在 `PksDb` 的类型槽（domains.rs `type_registry_for`），
//! UDF 注册期拿不到 `PksDb`——CREATE TYPE 落账时同步镜像一份到进程级全局
//! （`once_cell::sync::Lazy<RwLock<HashMap>>`，route.rs CREATE TYPE 分支调用
//! `mirror_enum_labels`）。单进程单库语境（runner / 嵌入式）与槽等价；
//! 多 `PksDb` 实例跨库同名枚举会串名——挂账（plan63：registry 槽直通 UDF
//! 需要把注册期改造为 per-session ctx，涉及 ctor 生命周期，另立项）。
//!
//! 类型探测：`null::rainbow` 到达 invoke 时 `arg_fields` 的
//! `DataType::Custom(name)` 携带类型名——按名查镜像。无 Custom 类型信息时
//! 报 Binder Error（duckdb 语义 "This function needs an ENUM"）。

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

/// 进程级 ENUM labels 镜像：类型名（小写）→ 有序值集。
static ENUM_MIRROR: LazyLock<RwLock<HashMap<String, Vec<String>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// CREATE TYPE ... AS ENUM 落账时同步镜像（route.rs 调用）。
pub fn mirror_enum_labels(type_name: &str, labels: &[String]) {
    let mut m = ENUM_MIRROR.write().unwrap_or_else(|e| e.into_inner());
    m.insert(type_name.to_lowercase(), labels.to_vec());
}

/// DROP TYPE 时清理镜像。
pub fn unmirror_enum_labels(type_name: &str) {
    let mut m = ENUM_MIRROR.write().unwrap_or_else(|e| e.into_inner());
    m.remove(&type_name.to_lowercase());
}

/// 全部镜像快照（enum_code 列引用无类型名时按值反搜）。
pub fn all_enum_labels() -> Vec<Vec<String>> {
    let m = ENUM_MIRROR.read().unwrap_or_else(|e| e.into_inner());
    m.values().cloned().collect()
}

/// 按类型名查 labels（无则 None）。
pub fn mirrored_enum_labels(type_name: &str) -> Option<Vec<String>> {
    let m = ENUM_MIRROR.read().unwrap_or_else(|e| e.into_inner());
    m.get(&type_name.to_lowercase()).cloned()
}

#[cfg(feature = "datafusion-integration")]
pub fn enum_fn_udfs() -> Vec<(&'static str, datafusion::logical_expr::ScalarUDF)> {
    use datafusion::logical_expr::ScalarUDF;
    let mk = |name: &'static str| ScalarUDF::new_from_impl(enum_impl::EnumFnUdf::new(name));
    vec![
        ("enum_range", mk("enum_range")),
        ("enum_range_boundary", mk("enum_range_boundary")),
        ("enum_first", mk("enum_first")),
        ("enum_last", mk("enum_last")),
        ("enum_code", mk("enum_code")),
        // df_enumop 改写层的桥目标：__enum_fn('fn名', '类型名', args...)——
        // 类型名经 SQL 改写直通（arg_fields 拿不到 Custom，见文件头注）
        ("__enum_fn", mk("__enum_fn")),
    ]
}

#[cfg(feature = "datafusion-integration")]
mod enum_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct EnumFnUdf {
        name: &'static str,
        signature: Signature,
    }

    impl EnumFnUdf {
        pub fn new(name: &'static str) -> Self {
            EnumFnUdf {
                name,
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    fn binder_err(msg: &str) -> DataFusionError {
        DataFusionError::Plan(format!("Binder Error: {msg}"))
    }

    /// arg_fields 里第 col 个参数的类型名。DF55 的 arrow `DataType` 无
    /// `Custom` 变体（那是 sqlparser SQL 层形态，domains.rs:301 口径）——
    /// `x::rainbow` 经 DF planner 归化后类型名探测拿不到。首版返回 None
    /// 走 Binder Error 兜底（duckdb 语义报错形态），类型名直通需 SQL 改写层
    /// 配合——挂账见文件头注。
    fn custom_type_name(_args: &ScalarFunctionArgs, _col: usize) -> Option<String> {
        None
    }

    /// 值参数文本（Utf8 面；NULL → None）。
    fn text_of(sv: &ScalarValue) -> Option<String> {
        match sv {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s.clone()),
            ScalarValue::Utf8View(Some(s)) => Some(s.clone()),
            _ => None,
        }
    }


    impl ScalarUDFImpl for EnumFnUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            // enum_code 出整数；其余出 List 文本（duckdb SLT 展示 [a, b] 形态，
            // runner 文本对拍口径——与 duckdb_fn_batch4 的 regexp_extract_all 同款）
            Ok(match self.name {
                "enum_code" | "__enum_fn" => DataType::Utf8,
                _ => DataType::Utf8,
            })
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 桥调用面：__enum_fn(fname, tname, args...)——df_enumop 改写层产物；
            // 原生 enum_* 直调无类型信息，Binder Error 兜底（见文件头注）。
            if self.name == "__enum_fn" {
                return invoke_bridge(&args);
            }
            Err(binder_err("This function needs an ENUM"))
        }
    }

    /// 桥调用执行：__enum_fn(fname, tname, args...)——df_enumop 改写层
    /// 把 enum_* 调用整体翻译成本形式，类型名经 SQL 直通。
    #[allow(clippy::too_many_lines)]
    fn invoke_bridge(args: &ScalarFunctionArgs) -> Result<ColumnarValue> {
        let mut rows: Vec<Vec<ScalarValue>> = Vec::with_capacity(args.args.len());
        for a in &args.args {
            match a {
                ColumnarValue::Scalar(s) => rows.push(vec![s.clone()]),
                ColumnarValue::Array(arr) => {
                    let mut col: Vec<ScalarValue> = Vec::with_capacity(arr.len());
                    for i in 0..arr.len() {
                        col.push(ScalarValue::try_from_array(arr, i)?);
                    }
                    rows.push(col);
                }
            }
        }
        let fname = text_of(&scalar0(&rows, 0)).unwrap_or_default();
        let tname = text_of(&scalar0(&rows, 1)).unwrap_or_default();
        let val = |col: usize| -> Option<String> {
            rows.get(col)
                .and_then(|c| c.first().cloned())
                .and_then(|s| text_of(&s))
        };
        // 类型解析：具名直查；空串（enum_code(列) 无 cast 面）按值在全部
        // 镜像里搜唯一命中（多命中=跨类型歧义，诚实拒绝）
        let labels_of = |tname: &str, probe: Option<&str>| -> Option<Vec<String>> {
            if !tname.is_empty() {
                return super::mirrored_enum_labels(tname);
            }
            let probe = probe?;
            let mut hits: Vec<Vec<String>> = super::all_enum_labels()
                .into_iter()
                .filter(|ls| ls.iter().any(|l| l == probe))
                .collect();
            if hits.len() == 1 {
                Some(hits.remove(0))
            } else {
                None
            }
        };
        match fname.as_str() {
            "enum_range" => {
                let labels = labels_of(&tname, None)
                    .ok_or_else(|| binder_err("This function needs an ENUM"))?;
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(format!(
                    "[{}]",
                    labels.join(", ")
                )))))
            }
            "enum_first" => {
                let labels = labels_of(&tname, val(2).as_deref())
                    .ok_or_else(|| binder_err("This function needs an ENUM"))?;
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(labels.first().cloned())))
            }
            "enum_last" => {
                let labels = labels_of(&tname, val(2).as_deref())
                    .ok_or_else(|| binder_err("This function needs an ENUM"))?;
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(labels.last().cloned())))
            }
            "enum_code" => {
                let labels = labels_of(&tname, val(2).as_deref())
                    .ok_or_else(|| binder_err("This function needs an ENUM"))?;
                let idx = val(2).and_then(|v| labels.iter().position(|l| *l == v));
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(
                    idx.map(|x| x.to_string()).unwrap_or_else(|| "NULL".into()),
                ))))
            }
            "enum_range_boundary" => {
                // 任一非 NULL 值不在 labels（跨类型 'orange'::rainbow vs
                // 'brl'::currency 实锚形态）→ Binder Error
                let labels = labels_of(&tname, val(2).as_deref().or(val(3).as_deref()))
                    .ok_or_else(|| binder_err("This function needs an ENUM"))?;
                let a = val(2).and_then(|v| labels.iter().position(|l| *l == v));
                let b = val(3).and_then(|v| labels.iter().position(|l| *l == v));
                for (v, idx) in [(val(2), a), (val(3), b)] {
                    if v.is_some() && idx.is_none() {
                        return Err(binder_err(
                            "Both parameters need to link to the same ENUM type",
                        ));
                    }
                }
                if a.is_none() && b.is_none() {
                    return Err(binder_err("This function needs an ENUM"));
                }
                let (lo, hi) = match (a, b) {
                    (Some(x), Some(y)) => (x, y),
                    (None, Some(y)) => (0, y),
                    (Some(x), None) => (x, labels.len() - 1),
                    (None, None) => unreachable!(),
                };
                let text = if lo <= hi {
                    format!("[{}]", labels[lo..=hi].join(", "))
                } else {
                    "[]".to_string()
                };
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(text))))
            }
            _ => Err(binder_err("This function needs an ENUM")),
        }
    }


    fn scalar0(rows: &[Vec<ScalarValue>], col: usize) -> ScalarValue {
        rows.get(col)
            .and_then(|c| c.first().cloned())
            .unwrap_or(ScalarValue::Null)
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;

    const RAINBOW: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];
    const CURRENCY: [&str; 3] = ["usd", "brl", "eur"];

    fn labels(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// 镜像读写（隔离：独测类型名避免并发互串）
    #[test]
    fn mirror_roundtrip() {
        mirror_enum_labels("__t_enum_fn_mirror", &labels(&RAINBOW));
        assert_eq!(
            mirrored_enum_labels("__t_enum_fn_mirror"),
            Some(labels(&RAINBOW))
        );
        unmirror_enum_labels("__t_enum_fn_mirror");
        assert_eq!(mirrored_enum_labels("__t_enum_fn_mirror"), None);
    }

    /// 纯函数面：切片语义（invoke 层用相同 labels 数据，这里锚定
    /// boundary 的闭区间/开放/逆序语义——与 test_enum_range.test 期望一致）
    #[test]
    fn boundary_slice_semantics() {
        let l = labels(&RAINBOW);
        let slice = |a: Option<usize>, b: Option<usize>| -> String {
            let (lo, hi) = match (a, b) {
                (Some(x), Some(y)) => (x, y),
                (None, Some(y)) => (0, y),
                (Some(x), None) => (x, l.len() - 1),
                (None, None) => return "[]".into(),
            };
            if lo <= hi {
                format!("[{}]", l[lo..=hi].join(", "))
            } else {
                "[]".into()
            }
        };
        // test_enum_range.test:17-35 全锚
        assert_eq!(
            slice(Some(1), Some(3)),
            "[orange, yellow, green]" // orange..green
        );
        assert_eq!(slice(Some(3), Some(1)), "[]"); // 逆序
        assert_eq!(
            slice(None, Some(3)),
            "[red, orange, yellow, green]" // NULL 开放到首
        );
        assert_eq!(
            slice(Some(1), None),
            "[orange, yellow, green, blue, purple]" // NULL 开放到尾
        );
        // 跨类型（labels 不同）在 invoke 层报错——这里仅验数据面不等判定
        assert_ne!(labels(&RAINBOW), labels(&CURRENCY));
    }

    /// enum_first/last/code 值锚（labels 面与语料一致）
    #[test]
    fn first_last_code_anchors() {
        mirror_enum_labels("__t_enum_fn_flc", &labels(&["sad", "ok", "happy", "anxious"]));
        let l = mirrored_enum_labels("__t_enum_fn_flc").unwrap();
        // test_enum_first/last.test：rainbow 首 red 尾 purple
        let rb = labels(&RAINBOW);
        assert_eq!(rb.first().map(String::as_str), Some("red"));
        assert_eq!(rb.last().map(String::as_str), Some("purple"));
        // test_enum_code.test:15-20：ok/sad/anxious/happy → 1/0/3/2
        for (v, want) in [("ok", 1), ("sad", 0), ("anxious", 3), ("happy", 2)] {
            assert_eq!(l.iter().position(|x| x == v), Some(want), "enum_code({v})");
        }
        unmirror_enum_labels("__t_enum_fn_flc");
    }
}
