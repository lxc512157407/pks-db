use super::*;
pub enum ChunkColumn {
    /// 有符号整数/时间族（I4~I64/Date/Time/Timestamp/Decimal128，
    /// 与 pax typed_get_compact 的 I64 归一化映射一致）
    I64 {
        values: Vec<i64>,
        nulls: NullMask,
    },
    /// 无符号整数族（U8~U64）
    U64 {
        values: Vec<u64>,
        nulls: NullMask,
    },
    F64 {
        values: Vec<f64>,
        nulls: NullMask,
    },
    Bool {
        values: Vec<bool>,
        nulls: NullMask,
    },
    /// 变长字符串（Str backing 原文 / Bytes backing 为 hex 文本）：
    /// 第 i 值 = bytes[offsets[i]..offsets[i+1]]（UTF-8），offsets.len() == n+1
    VarStr {
        bytes: Vec<u8>,
        offsets: Vec<u32>,
        nulls: NullMask,
    },
    /// Decimal 原生数值列（unscaled i128 + scale）：
    /// 第 i 值 = values[i] / 10^scale；nulls[i]==true 为 NULL
    Decimal128 {
        values: Vec<i128>,
        scale: u8,
        nulls: NullMask,
    },
    /// 逐值回退（Json/Uuid/IPv/Point/Rect backing、行存尾块、待 finalize 块）
    Compact(Vec<CompactValue>),
    /// plan32 G0：干净块零拷贝共享——values/nulls 直接 Arc 引用 PaxBlock 列
    /// buffer（存储层不依赖 Arrow；适配层负责 Arc→Arrow 包装）。语义与同名
    /// owned 变体逐一相同（nulls[i]==true = NULL）；产生条件：块无删除标记且
    /// 无热区覆盖（`PaxTable::scan_columns_impl` 快路径）。gather 降级为回退
    /// 路径而非删除——脏块/热区尾块照旧走 owned 变体。
    SharedI64 {
        values: std::sync::Arc<Vec<i64>>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（F64 列）
    SharedF64 {
        values: std::sync::Arc<Vec<f64>>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（Bool 列）
    SharedBool {
        values: std::sync::Arc<Vec<bool>>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（Str 列：共享 Arrow 布局的 VarLenBuffer）
    SharedVarStr {
        buf: std::sync::Arc<VarLenBuffer>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（Decimal 列：unscaled i128 + scale）
    SharedDecimal128 {
        values: std::sync::Arc<Vec<i128>>,
        scale: u8,
        nulls: std::sync::Arc<NullMask>,
    },
}

impl ChunkColumn {
    /// 行数
    /// 本列 NULL 行数（nulls[i]==true 计 1）。供统计上报（null_count=Exact(0)
    /// 时 DF 侧可消 IS NOT NULL 类恒真谓词）。plan43 E1a-1：owned/shared 变体
    /// 经 NullMask 惰性 memoize——首次调用计数一次后 O(1)（统计门被 DF 侧
    /// 每查询多次拉取，原逐值 O(n) 是 Q2/Q19 +15~25ms 规划税的税源）；
    /// Compact 为罕见逐值回退路径，保持 O(n) 不引入缓存载体。
    pub fn null_count(&self) -> usize {
        match self {
            // owned 变体：NullMask 内联持有
            ChunkColumn::I64 { nulls, .. }
            | ChunkColumn::U64 { nulls, .. }
            | ChunkColumn::F64 { nulls, .. }
            | ChunkColumn::Bool { nulls, .. }
            | ChunkColumn::VarStr { nulls, .. }
            | ChunkColumn::Decimal128 { nulls, .. } => nulls.null_count(),
            // plan32 G0 共享变体：Arc<NullMask> 多列/多引用共享同一计数
            ChunkColumn::SharedI64 { nulls, .. }
            | ChunkColumn::SharedF64 { nulls, .. }
            | ChunkColumn::SharedBool { nulls, .. }
            | ChunkColumn::SharedDecimal128 { nulls, .. }
            | ChunkColumn::SharedVarStr { nulls, .. } => nulls.null_count(),
            // 逐值载体：Null unit 计 1（罕见 backing 回退路径，无缓存）
            ChunkColumn::Compact(vals) => vals
                .iter()
                .filter(|v| matches!(v, CompactValue::Null))
                .count(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            ChunkColumn::I64 { values, .. } => values.len(),
            ChunkColumn::U64 { values, .. } => values.len(),
            ChunkColumn::F64 { values, .. } => values.len(),
            ChunkColumn::Bool { values, .. } => values.len(),
            ChunkColumn::VarStr { offsets, .. } => offsets.len().saturating_sub(1),
            ChunkColumn::Decimal128 { values, .. } => values.len(),
            ChunkColumn::Compact(v) => v.len(),
            ChunkColumn::SharedI64 { values, .. } => values.len(),
            ChunkColumn::SharedF64 { values, .. } => values.len(),
            ChunkColumn::SharedBool { values, .. } => values.len(),
            ChunkColumn::SharedDecimal128 { values, .. } => values.len(),
            ChunkColumn::SharedVarStr { buf, .. } => buf.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 取第 i 值还原为 `CompactValue`（typed 逆映射；测试/DSQP 出口用）。
    /// VarStr → SmallStr/String（与 str_to_compact 同规则）。
    // 十二变体 typed 逆映射（6 owned + 5 Shared + Compact 回退）本就是一个
    // match 的事，拆分反而散射
    #[allow(clippy::cognitive_complexity)]
    pub fn get_compact(&self, i: usize) -> CompactValue {
        match self {
            ChunkColumn::Compact(v) => v.get(i).cloned().unwrap_or(CompactValue::Null),
            ChunkColumn::I64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::I64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::U64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::U64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::F64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::F64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::Bool { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::Bool)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    return CompactValue::Null;
                }
                let (s, e) = (
                    offsets.get(i).copied().unwrap_or(0) as usize,
                    offsets.get(i + 1).copied().unwrap_or(0) as usize,
                );
                let slice = bytes.get(s..e).unwrap_or(&[]);
                match std::str::from_utf8(slice) {
                    Ok(txt) => {
                        if let Some(ss) = SmallStr::new(txt) {
                            CompactValue::SmallStr(ss)
                        } else {
                            CompactValue::String(txt.to_string())
                        }
                    }
                    Err(_) => CompactValue::Null,
                }
            }
            ChunkColumn::Decimal128 {
                values,
                scale,
                nulls,
            } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    // 数值变体直出（plan28 DSQP）：过滤/聚合/排序按数值语义消费
                    CompactValue::Decimal128(values.get(i).copied().unwrap_or(0), *scale)
                }
            }
            // plan32 Shared：与同名 owned 变体逐值等价（对拍测试锁定）
            ChunkColumn::SharedI64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::I64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::SharedF64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::F64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::SharedBool { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::Bool)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::SharedVarStr { buf, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    return CompactValue::Null;
                }
                match buf.get(i) {
                    Some(b) => match std::str::from_utf8(b) {
                        Ok(txt) => {
                            if let Some(ss) = SmallStr::new(txt) {
                                CompactValue::SmallStr(ss)
                            } else {
                                CompactValue::String(txt.to_string())
                            }
                        }
                        Err(_) => CompactValue::Null,
                    },
                    None => CompactValue::Null,
                }
            }
            ChunkColumn::SharedDecimal128 {
                values,
                scale,
                nulls,
            } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    CompactValue::Decimal128(values.get(i).copied().unwrap_or(0), *scale)
                }
            }
        }
    }
}

