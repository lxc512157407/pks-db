use super::*;
impl TypedColumn {
    /// from_values 辅助：Bytes（Bytes/Json/Wkb 保留，其余 str→bytes）。
    pub(crate) fn fill_bytes(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = VarLenBuffer::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位，保持 offsets 对齐
                }
                ColumnValue::Bytes(b) => v.push(b),
                ColumnValue::Json(b) => v.push(b),
                ColumnValue::Wkb(b) => v.push(b),
                _ => v.push(x.as_str().map(|s| s.as_bytes()).unwrap_or(&[])),
            }
        }
        TypedColumn::Bytes(v)
    }

    /// from_values 辅助：Json（Json/Bytes/Str 保留，其余空占位）。
    pub(crate) fn fill_json(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = VarLenBuffer::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Json(b) => v.push(b),
                ColumnValue::Bytes(b) => v.push(b),
                ColumnValue::Str(s) => v.push(s.as_bytes()),
                _ => v.push(&[]), // 空占位
            }
        }
        TypedColumn::Json(v)
    }

    /// from_values 辅助：Str（数值/时间/布尔/标识符显式 to_string；二进制静默置 null）。
    pub(crate) fn fill_str(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = VarLenBuffer::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Str(s) => v.push(s.as_bytes()),
                ColumnValue::Xml(s) => v.push(s.as_bytes()),
                // batch-3：向量 → JSON 数组文本（Str 列兜底同 Display 口径）
                ColumnValue::Vector(vec) => {
                    let items: Vec<String> = vec.iter().map(|f| format!("{f}")).collect();
                    v.push_string(format!("[{}]", items.join(",")));
                }
                // batch-4：嵌套 → Debug 文本（Str 列兜底；语义出口走专用 JSON 路径）
                ColumnValue::List(vals) => v.push_string(format!("{vals:?}")),
                ColumnValue::Struct(fields) => v.push_string(format!("{fields:?}")),
                // 数值/时间/布尔/标识符：显式 to_string（I64+Str 混合归一化路径依赖此）
                ColumnValue::I4(x) => v.push_string(x.to_string()),
                ColumnValue::I8(x) => v.push_string(x.to_string()),
                ColumnValue::I16(x) => v.push_string(x.to_string()),
                ColumnValue::I32(x) => v.push_string(x.to_string()),
                ColumnValue::I64(x) => v.push_string(x.to_string()),
                ColumnValue::U8(x) => v.push_string(x.to_string()),
                ColumnValue::U16(x) => v.push_string(x.to_string()),
                ColumnValue::U32(x) => v.push_string(x.to_string()),
                ColumnValue::U64(x) => v.push_string(x.to_string()),
                ColumnValue::F32(x) => v.push_string(x.to_string()),
                ColumnValue::F64(x) => v.push_string(x.to_string()),
                ColumnValue::Bool(x) => v.push_string(x.to_string()),
                ColumnValue::Date(x) => v.push_string(x.to_string()),
                ColumnValue::Time(x) => v.push_string(x.to_string()),
                ColumnValue::Timestamp(x) => v.push_string(x.to_string()),
                ColumnValue::Decimal128(x, _) => v.push_string(x.to_string()),
                ColumnValue::Uuid(x) => v.push_string(x.to_string()),
                ColumnValue::IPv4(x) => v.push_string(x.to_string()),
                ColumnValue::IPv6(x) => v.push_string(x.to_string()),
                ColumnValue::MacAddr(x) => v.push_string(x.to_string()),
                // 几何：坐标逗号拼接
                ColumnValue::Point(a, b) => {
                    let mut s = String::new();
                    use std::fmt::Write;
                    let _ = write!(s, "{a},{b}");
                    v.push_string(s);
                }
                ColumnValue::Rect(a, b, c, d) => {
                    let mut s = String::new();
                    use std::fmt::Write;
                    let _ = write!(s, "{a},{b},{c},{d}");
                    v.push_string(s);
                }
                // 二进制类型无法无损转 Str：标记 null + 空串
                ColumnValue::Bytes(b) => {
                    warn!(
                        "B119: ColumnValue::Bytes silently nulled on the TargetType::Str path (length={})",
                        b.len()
                    );
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Json(j) => {
                    warn!(
                        "B119: ColumnValue::Json silently nulled on the TargetType::Str path (length={})",
                        j.len()
                    );
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Wkb(w) => {
                    warn!(
                        "B119: ColumnValue::Wkb silently nulled on the TargetType::Str path (length={})",
                        w.len()
                    );
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
            }
        }
        TypedColumn::Str(Arc::new(v))
    }

    /// from_values 辅助：Uuid（原值保留，其余 0）。
    pub(crate) fn fill_uuid(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::Uuid(u) => v.push(*u),
                _ => v.push(0),
            }
        }
        TypedColumn::Uuid(v)
    }

    /// from_values 辅助：IPv4（原值保留，其余 0）。
    pub(crate) fn fill_ipv4(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::IPv4(ip) => v.push(*ip),
                _ => v.push(0),
            }
        }
        TypedColumn::IPv4(v)
    }

    /// from_values 辅助：IPv6（原值保留，其余 0）。
    pub(crate) fn fill_ipv6(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::IPv6(ip) => v.push(*ip),
                _ => v.push(0),
            }
        }
        TypedColumn::IPv6(v)
    }

    /// from_values 辅助：MacAddr（原值保留，其余 0）。
    pub(crate) fn fill_macaddr(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::MacAddr(mac) => v.push(*mac),
                _ => v.push(0),
            }
        }
        TypedColumn::MacAddr(v)
    }

    /// from_values 辅助：Point（原值保留，其余零坐标）。
    pub(crate) fn fill_point(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push([0.0, 0.0]);
                }
                ColumnValue::Point(lng, lat) => v.push([*lng, *lat]),
                _ => v.push([0.0, 0.0]),
            }
        }
        TypedColumn::Point(v)
    }

    /// from_values 辅助：Rect（原值保留，其余零坐标）。
    pub(crate) fn fill_rect(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push([0.0, 0.0, 0.0, 0.0]);
                }
                ColumnValue::Rect(xmin, ymin, xmax, ymax) => {
                    v.push([*xmin, *ymin, *xmax, *ymax]);
                }
                _ => v.push([0.0, 0.0, 0.0, 0.0]),
            }
        }
        TypedColumn::Rect(v)
    }

    /// from_values 辅助：Vector（batch-3）。定维校验：非 null 行维度不齐
    /// → 全列回落 null 占位（不静默填充假数据——维度是 ANN 语义的一部分）；
    /// 全 null 列允许（空向量集）。
    pub(crate) fn fill_vector(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut rows: Vec<Box<[f32]>> = Vec::with_capacity(values.len());
        let mut dim: Option<usize> = None;
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Box::from([] as [f32; 0]));
                }
                ColumnValue::Vector(v) => {
                    match dim {
                        None => dim = Some(v.len()),
                        Some(d) if d != v.len() => {
                            // 维度不齐：整列退化 null（响亮失败留给上游 schema 校验）
                            for (j, y) in values.iter().enumerate() {
                                if !matches!(y, ColumnValue::Null)
                                    && let Some(slot) = null_bitmap.get_mut(j)
                                {
                                    *slot = true;
                                }
                            }
                            rows.clear();
                            rows.extend(
                                std::iter::repeat(Box::from([] as [f32; 0])).take(values.len()),
                            );
                            return TypedColumn::Vector(Arc::new(rows));
                        }
                        _ => {}
                    }
                    rows.push(v.clone());
                }
                _ => {
                    // 非向量值混入 → 该行置 null
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Box::from([] as [f32; 0]));
                }
            }
        }
        TypedColumn::Vector(Arc::new(rows))
    }

    /// from_values 辅助：List（batch-4，§4.3.4）。行 = 子值数组；
    /// ColumnValue::Null 行级 null（null_bitmap），空数组 = 空列表（合法态）；
    /// 其他变体值混入 → 单元素列表（宽进；上游 schema 负责窄出）
    pub(crate) fn fill_list(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut rows: Vec<Vec<ColumnValue>> = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Vec::new());
                }
                ColumnValue::List(vals) => rows.push(vals.clone()),
                other => rows.push(vec![other.clone()]),
            }
        }
        TypedColumn::List(Arc::new(rows))
    }

    /// from_values 辅助：Struct（batch-4，§4.3.5）。行 = (名, 值) 序偶；
    /// 字段名同构不在此校验（写入方/schema 责任——帧写侧 data_count 校验兜底）
    pub(crate) fn fill_struct(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut rows: Vec<Vec<(String, ColumnValue)>> = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Vec::new());
                }
                ColumnValue::Struct(fields) => rows.push(fields.clone()),
                other => rows.push(vec![("value".to_string(), other.clone())]),
            }
        }
        TypedColumn::Struct(Arc::new(rows))
    }
}
