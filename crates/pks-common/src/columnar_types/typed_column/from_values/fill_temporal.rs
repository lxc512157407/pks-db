use super::*;
impl TypedColumn {
    /// from_values 辅助：Date（原值保留，其余强转）。
    pub(crate) fn fill_date(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::Date(d) => v.push(*d),
                _ => v.push(x.as_i64().unwrap_or(0) as i32),
            }
        }
        TypedColumn::Date(Arc::new(v))
    }

    /// from_values 辅助：Time（原值保留，其余强转）。
    pub(crate) fn fill_time(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            if let ColumnValue::Null = x {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                v.push(0);
            } else if let ColumnValue::Time(t) = x {
                v.push(*t);
            } else {
                v.push(x.as_i64().unwrap_or(0));
            }
        }
        TypedColumn::Time(Arc::new(v))
    }

    /// from_values 辅助：Timestamp（原值保留，其余强转）。
    pub(crate) fn fill_timestamp(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            if let ColumnValue::Null = x {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                v.push(0);
            } else if let ColumnValue::Timestamp(t) = x {
                v.push(*t);
            } else {
                v.push(x.as_i64().unwrap_or(0));
            }
        }
        TypedColumn::Timestamp(Arc::new(v))
    }
}
