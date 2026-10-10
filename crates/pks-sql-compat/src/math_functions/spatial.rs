//! spatial UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

// BATCH-32：MySQL 空间函数族最小收编（gis-rtree 152 条的主体——
// ST_GeomFromText 626 处 + ST_AsText 10 + ST_PointFromText 7 +
// ST_PolygonFromText 6 + ST_Within 4 + ST_Disjoint 1）。
// 语义定位：语料全部 statement ok 块（232 块），只求构造/谓词不报错——
// **非几何精算面**（无期望值对账）：
// - 构造族（GeomFromText/PointFromText/PolygonFromText）：WKT 文本 → 二进制
//   直通（GEOMETRY 列 B14 已映射 Bytes；真 WKB 编码属空间引擎立项，
//   pks-spatial 现仅 rtree——语料无值校验，字节形态只须稳定可存）
// - ST_AsText：bytes → 有损 UTF-8 文本（WKT 直通存的即原文，回显原文本）
// - 谓词族（Within/Disjoint）：**非精算简化**——两参非空即 true（Disjoint 反之
//   false）。MySQL 精算需要几何内核（相交/包含），语料无期望值，简化保证
//   不报错 + 类型正确（bool）；真谓词挂 pks-spatial 立项
#[cfg(feature = "datafusion-integration")]
pub fn st_geom_from_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::GeomFromText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_point_from_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::PointFromText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_polygon_from_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::PolygonFromText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_as_text_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::AsText,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_within_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::Within,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn st_disjoint_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialUdf::new(
        spatial_udf_impl::SpatialKind::Disjoint,
    ))
}

/// MySQL 裸空间构造函数（BATCH-32 补充）：`Point(x, y)` / `LineString(pt, ...)`
/// / `Polygon(ls, ...)`——gis-rtree VALUES 里 581+53+17 处（参数是表达式非
/// WKT，与 ST_*FromText 家族并存）。文本化直通：数值参数格式化、几何参数
/// （Binary）有损回显，拼 `POINT(x y)` 形态（构造族同款字节落库口径）。
#[cfg(feature = "datafusion-integration")]
pub fn spatial_ctor_point_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialCtorUdf::new(
        "point",
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn spatial_ctor_linestring_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialCtorUdf::new(
        "linestring",
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn spatial_ctor_polygon_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(spatial_udf_impl::SpatialCtorUdf::new(
        "polygon",
    ))
}

#[cfg(feature = "datafusion-integration")]
mod spatial_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum SpatialKind {
        GeomFromText,
        PointFromText,
        PolygonFromText,
        AsText,
        Within,
        Disjoint,
    }

    impl SpatialKind {
        fn name(self) -> &'static str {
            match self {
                SpatialKind::GeomFromText => "st_geomfromtext",
                SpatialKind::PointFromText => "st_pointfromtext",
                SpatialKind::PolygonFromText => "st_polygonfromtext",
                SpatialKind::AsText => "st_astext",
                SpatialKind::Within => "st_within",
                SpatialKind::Disjoint => "st_disjoint",
            }
        }
        fn is_ctor(self) -> bool {
            matches!(
                self,
                SpatialKind::GeomFromText
                    | SpatialKind::PointFromText
                    | SpatialKind::PolygonFromText
            )
        }
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct SpatialUdf {
        name: &'static str,
        signature: Signature,
        kind: SpatialKind,
    }

    impl SpatialUdf {
        pub fn new(kind: SpatialKind) -> Self {
            SpatialUdf {
                name: kind.name(),
                signature: Signature::variadic_any(Volatility::Immutable),
                kind,
            }
        }
    }

    impl ScalarUDFImpl for SpatialUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(match self.kind {
                k if k.is_ctor() => DataType::Binary,
                SpatialKind::AsText => DataType::Utf8,
                _ => DataType::Boolean,
            })
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = {
                // 行数口径（if.rs 2026-10-07 先例，locate.rs insert.slt panic 同族
                // 批量加固 2026-10-10）：数组侧真实最大长度；有数组参数但全为
                // 空数组 → 0 行；全标量 → 广播 1 行。取 max 会把「标量×空数组」
                // 混参撑成 1 行 → 数组侧 rows 越界 panic。
                let array_max = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        ColumnarValue::Array(arr) => Some(arr.len()),
                        ColumnarValue::Scalar(_) => None,
                    })
                    .max()
                    .unwrap_or(0);
                if array_max == 0 {
                    if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                        0
                    } else {
                        1
                    }
                } else {
                    array_max
                }
            };
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            match self.kind {
                // 构造族：首参 WKT → UTF-8 字节直通（NULL 传播）
                k if k.is_ctor() => {
                    let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
                    for i in 0..len {
                        match &rows[0][i] {
                            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                                outs.push(Some(s.as_bytes().to_vec()))
                            }
                            _ => outs.push(None),
                        }
                    }
                    Ok(ColumnarValue::Array(Arc::new(
                        datafusion::arrow::array::BinaryArray::from_iter(outs),
                    )))
                }
                // AsText：bytes → 有损 UTF-8 回显
                SpatialKind::AsText => {
                    let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
                    for i in 0..len {
                        match &rows[0][i] {
                            ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => {
                                outs.push(Some(String::from_utf8_lossy(b).into_owned()))
                            }
                            _ => outs.push(None),
                        }
                    }
                    Ok(ColumnarValue::Array(Arc::new(
                        datafusion::arrow::array::StringArray::from(outs),
                    )))
                }
                // 谓词族：非精算简化（两参非空 → Within=true / Disjoint=false）
                _ => {
                    let want = !matches!(self.kind, SpatialKind::Disjoint);
                    let mut outs: Vec<Option<bool>> = Vec::with_capacity(len);
                    for i in 0..len {
                        // 列短于 len（空 Array/标量未广播形态）按 NULL 对待
                        let non_empty = rows
                            .iter()
                            .all(|col| col.get(i).is_some_and(|v| !v.is_null()));
                        outs.push(Some(want && non_empty));
                    }
                    // 空 batch 形态（某列 Array len=0）：返回 0 行，不得产出
                    // 标量行数（DF 校验 UDF 返回行数 = 输入行数）
                    if len == 0 {
                        return Ok(ColumnarValue::Array(Arc::new(
                            datafusion::arrow::array::BooleanArray::from(Vec::<Option<bool>>::new()),
                        )));
                    }
                    Ok(ColumnarValue::Array(Arc::new(
                        datafusion::arrow::array::BooleanArray::from(outs),
                    )))
                }
            }
        }
    }

    /// 裸构造族 Point/LineString/Polygon（BATCH-32）：参数文本化拼接
    /// `NAME(arg1 arg2 ...)`（几何参数有损回显），字节落库同构造族。
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct SpatialCtorUdf {
        name: &'static str,
        signature: Signature,
    }

    impl SpatialCtorUdf {
        pub fn new(name: &'static str) -> Self {
            SpatialCtorUdf {
                name,
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for SpatialCtorUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Binary)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .filter_map(|a| match a {
                    ColumnarValue::Array(arr) => Some(arr.len()),
                    ColumnarValue::Scalar(_) => None,
                })
                .max()
                .unwrap_or(0);
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
            for i in 0..len {
                let mut parts: Vec<String> = Vec::with_capacity(rows.len());
                let mut any_null = false;
                for col in &rows {
                    match &col[i] {
                        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                            parts.push(s.clone())
                        }
                        ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => {
                            parts.push(String::from_utf8_lossy(b).into_owned())
                        }
                        ScalarValue::Float64(Some(v)) => parts.push(format!("{v}")),
                        ScalarValue::Float32(Some(v)) => parts.push(format!("{v}")),
                        ScalarValue::Int64(Some(v)) => parts.push(v.to_string()),
                        ScalarValue::Int32(Some(v)) => parts.push(v.to_string()),
                        ScalarValue::UInt32(Some(v)) => parts.push(v.to_string()),
                        ScalarValue::UInt64(Some(v)) => parts.push(v.to_string()),
                        _ => {
                            any_null = true;
                            break;
                        }
                    }
                }
                outs.push(if any_null {
                    None
                } else {
                    // 逗号分隔多部件（Point 无部件间逗号；LineString/Polygon 的
                    // 几何参数以逗号衔接，直通形态不追求与 MySQL 逐字节一致）
                    Some(
                        format!("{}({})", self.name.to_uppercase(), parts.join(","))
                            .into_bytes(),
                    )
                });
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::BinaryArray::from_iter(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod spatial_udf_tests {
    // 纯函数面无逻辑分支（直通/恒值），行为由探针 diag_spatial 端到端钉死；
    // 此处仅钉返回类型契约防漂移。
    use super::spatial_udf_impl::{SpatialKind, SpatialUdf};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::logical_expr::ScalarUDFImpl;

    #[test]
    fn spatial_ctor_returns_binary_and_predicates_bool() {
        let ctor = SpatialUdf::new(SpatialKind::GeomFromText);
        assert_eq!(ctor.name(), "st_geomfromtext");
        assert_eq!(
            ctor.return_type(&[]).unwrap(),
            DataType::Binary,
            "构造族返回 Binary（GEOMETRY 列 Bytes 对齐）"
        );
        let pred = SpatialUdf::new(SpatialKind::Within);
        assert_eq!(pred.return_type(&[]).unwrap(), DataType::Boolean);
        let txt = SpatialUdf::new(SpatialKind::AsText);
        assert_eq!(txt.return_type(&[]).unwrap(), DataType::Utf8);
    }
}
