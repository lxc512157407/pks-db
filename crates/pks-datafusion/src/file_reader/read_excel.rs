use super::*;
/// 读取 Excel (.xlsx/.xls/.ods) 文件，转为 Arrow RecordBatch。
///
/// 使用 calamine 库解析 Excel 文件：
/// - 第一行作为表头（列名）
/// - 自动推断列类型（Int64/Float64/Utf8/Boolean/Date32）
/// - 返回单条 RecordBatch（所有行）
#[cfg(feature = "excel-import")]
pub async fn read_excel(
    _ctx: &PksSessionContext,
    path: &str,
    sheet: Option<&str>,
) -> PksResult<Vec<RecordBatch>> {
    use calamine::{Reader, open_workbook_auto};

    let mut sheets = open_workbook_auto(path)
        .map_err(crate::error::PksError::Calamine)?;

    // 选择工作表名
    let sheet_names = sheets.sheet_names();
    let sheet_name = match sheet {
        Some(s) => s.to_string(),
        None => sheet_names
            .first()
            .cloned()
            .unwrap_or_else(|| "Sheet1".to_string()),
    };

    // 读取工作表数据
    let range = sheets
        .worksheet_range(&sheet_name)
        .map_err(crate::error::PksError::Calamine)?;

    let rows: Vec<Vec<Data>> = range.rows().map(|r| r.to_vec()).collect();
    if rows.is_empty() {
        return Ok(vec![]);
    }

    // 第一行为表头
    let headers = rows
        .first()
        .map(|first| {
            first
                .iter()
                .map(|cell| match cell {
                    Data::String(s) => s.clone(),
                    Data::Empty => format!("col_{}", 0),
                    other => format!("{:?}", other),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    // 数据行（跳过表头）
    let data_rows = rows.get(1..).unwrap_or(&[]);
    let _num_rows = data_rows.len(); // 预留（行数上报接线中）
    let num_cols = headers.len();

    // 推断每列类型 + 构建 Arrow 数组
    let mut fields = Vec::with_capacity(num_cols);
    let mut columns: Vec<Arc<dyn datafusion::arrow::array::Array>> = Vec::with_capacity(num_cols);

    for (col_idx, col_header) in headers.iter().enumerate() {
        let col_name = col_header.clone();
        let values: Vec<Option<Data>> = data_rows
            .iter()
            .map(|row| row.get(col_idx).cloned())
            .collect();

        // 推断类型：看该列非空值的类型分布
        let arrow_type = infer_excel_column_type(&values);
        let field = Field::new(&col_name, arrow_type.clone(), true);
        fields.push(field);

        let array = build_excel_array(&values, &arrow_type);
        columns.push(array);
    }

    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema, columns)
        .map_err(crate::error::PksError::ArrowError)?;
    Ok(vec![batch])
}

/// 推断 Excel 列的 Arrow 类型。
///
/// 规则：
/// - 全 Empty → Null
/// - 全部为 Int → Int64
/// - 全部为 Int/Float → Float64
/// - 全部为 Bool → Boolean
/// - 全部为 DateTime → Timestamp(Second, None)
/// - 其余 → Utf8（混合类型兜底为字符串）
#[cfg(feature = "excel-import")]
pub(crate) fn infer_excel_column_type(values: &[Option<Data>]) -> DataType {
    let mut has_int = false;
    let mut has_float = false;
    let mut has_bool = false;
    let mut has_datetime = false;
    let mut has_string = false;

    for v in values.iter().flatten() {
        match v {
            Data::Empty => {}
            Data::Int(_) => has_int = true,
            Data::Float(_) => has_float = true,
            Data::Bool(_) => has_bool = true,
            Data::DateTime(_) => has_datetime = true,
            Data::String(_) | Data::Error(_) | Data::DateTimeIso(_) | Data::DurationIso(_) => {
                has_string = true
            }
        }
    }

    // 混合类型 → 字符串兜底
    let type_count = [has_int, has_float, has_bool, has_datetime, has_string]
        .iter()
        .filter(|&&b| b)
        .count();
    if type_count > 1 {
        return DataType::Utf8;
    }

    if has_datetime {
        return DataType::Timestamp(TimeUnit::Second, None);
    }
    if has_bool {
        return DataType::Boolean;
    }
    if has_float {
        return DataType::Float64;
    }
    if has_int {
        return DataType::Int64;
    }
    DataType::Utf8 // 全空列默认为字符串
}

/// 根据推断的 Arrow 类型构建数组。
#[cfg(feature = "excel-import")]
pub(crate) fn build_excel_array(
    values: &[Option<Data>],
    data_type: &DataType,
) -> Arc<dyn datafusion::arrow::array::Array> {
    match data_type {
        DataType::Int64 => {
            let arr: Vec<Option<i64>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::Int(i) => Some(*i),
                        Data::Float(f) => Some(*f as i64),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(Int64Array::from(arr))
        }
        DataType::Float64 => {
            let arr: Vec<Option<f64>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::Float(f) => Some(*f),
                        Data::Int(i) => Some(*i as f64),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(Float64Array::from(arr))
        }
        DataType::Boolean => {
            let arr: Vec<Option<bool>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::Bool(b) => Some(*b),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(BooleanArray::from(arr))
        }
        DataType::Timestamp(TimeUnit::Second, None) => {
            let arr: Vec<Option<i64>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::DateTime(excel_dt) => {
                            let serial = excel_dt.as_f64();
                            let secs = (serial * 86400.0) as i64;
                            Some(secs)
                        }
                        Data::DateTimeIso(s) => {
                            use chrono::DateTime;
                            DateTime::parse_from_rfc3339(s)
                                .ok()
                                .map(|dt| dt.timestamp())
                        }
                        _ => None,
                    })
                })
                .collect();
            Arc::new(TimestampSecondArray::from(arr))
        }
        DataType::Utf8 => {
            let arr: Vec<Option<String>> = values
                .iter()
                .map(|v| {
                    v.as_ref().map(|d| match d {
                        Data::String(s) => s.clone(),
                        Data::Int(i) => i.to_string(),
                        Data::Float(f) => f.to_string(),
                        Data::Bool(b) => b.to_string(),
                        Data::DateTime(excel_dt) => {
                            let serial = excel_dt.as_f64();
                            format!("{}", serial)
                        }
                        Data::DateTimeIso(s) => s.clone(),
                        Data::DurationIso(s) => s.clone(),
                        Data::Empty => String::new(),
                        Data::Error(e) => format!("ERR:{}", e),
                    })
                })
                .collect();
            Arc::new(StringArray::from(arr))
        }
        _ => {
            let arr: Vec<Option<String>> = values
                .iter()
                .map(|v| v.as_ref().map(|d| format!("{:?}", d)))
                .collect();
            Arc::new(StringArray::from(arr))
        }
    }
}
