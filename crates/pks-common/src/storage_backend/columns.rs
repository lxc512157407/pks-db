use super::nullmask::NullMask;
use super::varlen::VarLenBuffer;
use crate::value::{CompactValue, Row, SmallStr};
/// 列块的单列载体——同构 typed 向量，消除逐值 `CompactValue` 枚举分派。
///
/// 由 PAX 块的 `TypedColumn` 一次性归一化得到（每列一次 match），整数/浮点/布尔
/// 列为纯 typed Vec，字符串列为"单字节缓冲 + offsets"（零逐值堆分配）。
/// 罕见 backing（Json/Uuid/Point/…）走 `Compact` 回退，行为与旧逐值路径完全一致。
///
/// `nulls[i] == true` 表示第 i 行为 NULL（此时 typed values[i] 无意义，置默认值）；
/// `Compact` 变体直接以 `CompactValue::Null` 表示空值。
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
    // 五变体 typed 逆映射本就是一个 match 的事，拆分反而散射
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

/// 列式扫描结果块 — 存储层到 SQL 执行层的列直出载体（P0 改造）。
///
/// 设计目标：消除「列存 → Vec<Row> 行物化 → 再转列」的双重旋转税。
/// PAX 后端直接把列块按投影字段输出（零行组装）；行存后端（bitcask 等）
/// 走 trait 默认实现（行扫描后按列重排，行数少，代价可忽略）。
///
/// 列值用 `ChunkColumn` typed 载体（见其文档）；Arrow 转换只发生在
/// datafusion 适配层（`arrow_conv`），存储层不依赖 Arrow。
pub struct ColumnarChunk {
    /// 主键列（与各行一一对应，升序由实现保证；SQL 语义无序但保序可稳定 LIMIT）
    pub keys: Vec<i64>,
    /// 每列一个 typed 列载体，与 `field_names` 一一对应
    pub columns: Vec<ChunkColumn>,
    /// 本块的列名（投影子集，顺序即输出列顺序）
    pub field_names: Vec<String>,
}

impl ColumnarChunk {
    /// 行数（以 keys 为准；columns 应与 keys 等长，由构造方保证）
    pub fn num_rows(&self) -> usize {
        self.keys.len()
    }

    /// 从行列表按投影字段重排成列块（trait 默认实现使用；行存后端小数据量路径）
    pub fn from_rows(rows: Vec<Row>, fields: &[String]) -> Self {
        let n = rows.len();
        let mut keys = Vec::with_capacity(n);
        let mut columns: Vec<ChunkColumn> = fields
            .iter()
            .map(|_| ChunkColumn::Compact(Vec::with_capacity(n)))
            .collect();
        for row in rows {
            // 与 Row.field_names 对齐（同表共享 Arc，首行建映射即可；此处逐行 map 开销可接受，
            // 因为默认路径仅行存小热区使用；PAX 主路径不走这里）
            for (ci, fname) in fields.iter().enumerate() {
                let v = row
                    .field_names
                    .iter()
                    .position(|n| n == fname)
                    .and_then(|i| row.values.get(i).cloned())
                    .unwrap_or(CompactValue::Null);
                // columns 与 fields 等长（同源构建），get_mut 双保险消除 panic 家族索引
                if let Some(ChunkColumn::Compact(col)) = columns.get_mut(ci) {
                    col.push(v);
                }
            }
            keys.push(row.key);
        }
        Self {
            keys,
            columns,
            field_names: fields.to_vec(),
        }
    }

    /// 校验内部一致性（columns 与 keys 等长）——测试与 debug_assert 用
    pub fn is_consistent(&self) -> bool {
        self.columns.len() == self.field_names.len()
            && self.columns.iter().all(|c| c.len() == self.keys.len())
    }
}

/// 后端无关的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）。
///
/// 由具体后端（如 BitcaskBackend）从自身 RegionManager 转换而来。
/// `field_min`/`field_max` 为该字段在该 Region 内的数值 min/max（None = 无统计）。
#[derive(Debug, Clone, Default)]
pub struct SealedRegionMeta {
    /// Region ID
    pub region_id: u32,
    /// 字段 → (min, max) ZoneMap
    pub field_ranges: std::collections::HashMap<String, (Option<f64>, Option<f64>)>,
}

/// 剪枝提示的区间端点（plan30）。
///
/// 数值族（I64/U64/F64/Date/Timestamp/Decimal）为数值序；字符串为 UTF-8 字典序
/// （`YYYY-MM-DD` 等定长格式字典序 = 时间序，可安全剪枝）。端点 None = 该侧无界。
#[derive(Debug, Clone, PartialEq)]
pub enum RangeBound {
    /// 含端点（>= low / <= high）
    Inclusive(NumericOrStr),
    /// 不含端点（> low / < high）
    Exclusive(NumericOrStr),
}

/// `RangeBound` 承载的单值：数值族或字符串（字典序）。
#[derive(Debug, Clone, PartialEq)]
pub enum NumericOrStr {
    I64(i64),
    U64(u64),
    F64(f64),
    /// Decimal 裸 i128 unscaled + scale（跨 scale 由剪枝侧 rescale 归一，禁走 f64）
    Decimal128(i128, u8),
    Str(String),
}

/// 块级剪枝提示（plan30）：列 → 值域区间。
///
/// 语义：块内该列的值域与区间**求交，交空可安全跳块**；实现拿不准（类型不匹配/
/// zone map 缺失/更新后未重算）必须放行整块——**允许保守多扫，漏扫才是错**。
/// 过滤权威始终在 DataFusion FilterExec（provider 侧范围/`$ne` 算子声明
/// `Inexact` 剪枝提示——DF54 的 Unsupported 会被挡在 scan 外），本提示只减少数据搬运。
#[derive(Debug, Clone, Default)]
pub struct RangeHint {
    /// 下界（None = 无下界）
    pub low: Option<RangeBound>,
    /// 上界（None = 无上界）
    pub high: Option<RangeBound>,
}

#[cfg(test)]
mod chunk_column_tests {
    use super::*;

    fn nm(bits: &[bool]) -> NullMask {
        NullMask::new(bits.to_vec())
    }

    #[test]
    fn i64_column_get_compact_and_nulls() {
        let col = ChunkColumn::I64 {
            values: vec![1, 2, 3],
            nulls: nm(&[false, true, false]),
        };
        assert_eq!(col.len(), 3);
        assert!(!col.is_empty());
        assert_eq!(col.null_count(), 1);
        assert_eq!(col.get_compact(0), CompactValue::I64(1));
        assert_eq!(col.get_compact(1), CompactValue::Null, "null 位返回 Null");
        assert_eq!(col.get_compact(2), CompactValue::I64(3));
    }

    #[test]
    fn compact_fallback_column() {
        let col = ChunkColumn::Compact(vec![
            CompactValue::I64(10),
            CompactValue::Null,
            CompactValue::SmallStr(SmallStr::new("x").unwrap()),
        ]);
        assert_eq!(col.len(), 3);
        assert_eq!(col.get_compact(0), CompactValue::I64(10));
        assert_eq!(col.get_compact(1), CompactValue::Null);
        assert!(matches!(col.get_compact(2), CompactValue::SmallStr(_)));
    }

    #[test]
    fn shared_i64_zero_copy_semantics() {
        // plan32 G0：Arc 共享列与 owned 语义逐一相同
        let owned = ChunkColumn::I64 {
            values: vec![5, 6],
            nulls: nm(&[false, false]),
        };
        let shared = ChunkColumn::SharedI64 {
            values: std::sync::Arc::new(vec![5, 6]),
            nulls: std::sync::Arc::new(nm(&[false, false])),
        };
        assert_eq!(owned.get_compact(0), shared.get_compact(0));
        assert_eq!(owned.get_compact(1), shared.get_compact(1));
        assert_eq!(shared.len(), 2);
    }

    #[test]
    fn varstr_column_slice_access() {
        // bytes="abcd" offsets=[0,2,4] → "ab","cd"
        let col = ChunkColumn::VarStr {
            bytes: b"abcd".to_vec(),
            offsets: vec![0, 2, 4],
            nulls: nm(&[false, false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::SmallStr(SmallStr::new("ab").unwrap()));
        assert_eq!(col.get_compact(1), CompactValue::SmallStr(SmallStr::new("cd").unwrap()));
    }

    #[test]
    fn from_rows_builds_consistent_chunk() {
        let rows = vec![
            Row {
                key: 1,
                field_names: std::sync::Arc::new(vec!["id".into()]),
                values: smallvec::smallvec![CompactValue::I64(1)],
            },
            Row {
                key: 2,
                field_names: std::sync::Arc::new(vec!["id".into()]),
                values: smallvec::smallvec![CompactValue::I64(2)],
            },
        ];
        let chunk = ColumnarChunk::from_rows(rows, &["id".to_string()]);
        assert_eq!(chunk.num_rows(), 2);
        assert!(chunk.is_consistent(), "行块一致");
    }
}

/// R15 覆盖率实测补缺（columns.rs 63.88%）：null_count/len/get_compact 的
/// 全变体矩阵——owned 六变体 + plan32 Shared 五变体 + Compact 回退 + VarStr
/// 三态（SmallStr/堆 String/非法 UTF-8）。
#[cfg(test)]
mod chunk_column_variant_matrix {
    use super::*;
    use std::sync::Arc as StdArc;

    fn mask(flags: &[bool]) -> NullMask {
        NullMask::new(flags.to_vec())
    }

    fn varlen(items: &[Option<&str>]) -> VarLenBuffer {
        let mut vb = VarLenBuffer::with_capacity(items.len());
        for it in items {
            match it {
                Some(s) => vb.push(s.as_bytes()),
                None => vb.push(&[]),
            }
        }
        vb
    }

    #[test]
    fn null_count_all_owned_variants() {
        let m = mask(&[false, true, false]);
        assert_eq!(
            ChunkColumn::I64 { values: vec![1, 0, 3], nulls: m }.null_count(),
            1
        );
        let m = mask(&[true, true]);
        assert_eq!(
            ChunkColumn::U64 { values: vec![0, 0], nulls: m }.null_count(),
            2
        );
        let m = mask(&[false]);
        assert_eq!(
            ChunkColumn::F64 { values: vec![1.0], nulls: m }.null_count(),
            0
        );
        let m = mask(&[false, true]);
        assert_eq!(
            ChunkColumn::Bool { values: vec![true, false], nulls: m }.null_count(),
            1
        );
        let m = mask(&[true]);
        assert_eq!(
            ChunkColumn::VarStr {
                bytes: b"a".to_vec(),
                offsets: vec![0, 1],
                nulls: m
            }
            .null_count(),
            1
        );
        let m = mask(&[false, false, true]);
        assert_eq!(
            ChunkColumn::Decimal128 {
                values: vec![1, 2, 0],
                scale: 2,
                nulls: m
            }
            .null_count(),
            1
        );
        // Compact 逐值回退：Null unit 计 1
        assert_eq!(
            ChunkColumn::Compact(vec![CompactValue::Null, CompactValue::I64(1)]).null_count(),
            1
        );
    }

    #[test]
    fn null_count_shared_variants() {
        let m = StdArc::new(mask(&[false, true]));
        assert_eq!(
            ChunkColumn::SharedI64 {
                values: StdArc::new(vec![1, 0]),
                nulls: m
            }
            .null_count(),
            1
        );
        let m = StdArc::new(mask(&[true]));
        assert_eq!(
            ChunkColumn::SharedF64 {
                values: StdArc::new(vec![0.0]),
                nulls: m
            }
            .null_count(),
            1
        );
        let m = StdArc::new(mask(&[false, false]));
        assert_eq!(
            ChunkColumn::SharedBool {
                values: StdArc::new(vec![true, false]),
                nulls: m
            }
            .null_count(),
            0
        );
        let m = StdArc::new(mask(&[false]));
        assert_eq!(
            ChunkColumn::SharedDecimal128 {
                values: StdArc::new(vec![7]),
                scale: 0,
                nulls: m
            }
            .null_count(),
            0
        );
        let m = StdArc::new(mask(&[false]));
        assert_eq!(
            ChunkColumn::SharedVarStr {
                buf: StdArc::new(varlen(&[Some("x")])),
                nulls: m
            }
            .null_count(),
            0
        );
    }

    #[test]
    fn len_covers_all_variants() {
        assert_eq!(
            ChunkColumn::I64 {
                values: vec![1, 2, 3],
                nulls: mask(&[false; 3])
            }
            .len(),
            3
        );
        assert_eq!(
            ChunkColumn::U64 {
                values: vec![1],
                nulls: mask(&[false])
            }
            .len(),
            1
        );
        assert_eq!(
            ChunkColumn::F64 {
                values: vec![1.0],
                nulls: mask(&[false])
            }
            .len(),
            1
        );
        assert_eq!(
            ChunkColumn::Bool {
                values: vec![true],
                nulls: mask(&[false])
            }
            .len(),
            1
        );
        // VarStr：offsets.len() == n+1
        assert_eq!(
            ChunkColumn::VarStr {
                bytes: b"abc".to_vec(),
                offsets: vec![0, 1, 3],
                nulls: mask(&[false, false])
            }
            .len(),
            2
        );
        assert_eq!(
            ChunkColumn::Decimal128 {
                values: vec![1, 2],
                scale: 0,
                nulls: mask(&[false, false])
            }
            .len(),
            2
        );
        assert_eq!(ChunkColumn::Compact(vec![CompactValue::Null]).len(), 1);
        assert_eq!(
            ChunkColumn::SharedI64 {
                values: StdArc::new(vec![1, 2]),
                nulls: StdArc::new(mask(&[false, false]))
            }
            .len(),
            2
        );
        assert_eq!(
            ChunkColumn::SharedF64 {
                values: StdArc::new(vec![]),
                nulls: StdArc::new(mask(&[]))
            }
            .len(),
            0
        );
        assert_eq!(
            ChunkColumn::SharedBool {
                values: StdArc::new(vec![true]),
                nulls: StdArc::new(mask(&[false]))
            }
            .len(),
            1
        );
        assert_eq!(
            ChunkColumn::SharedDecimal128 {
                values: StdArc::new(vec![5]),
                scale: 1,
                nulls: StdArc::new(mask(&[false]))
            }
            .len(),
            1
        );
        assert_eq!(
            ChunkColumn::SharedVarStr {
                buf: StdArc::new(varlen(&[Some("ab"), None])),
                nulls: StdArc::new(mask(&[false, true]))
            }
            .len(),
            2
        );
        assert!(ChunkColumn::Compact(vec![]).is_empty());
    }

    #[test]
    fn get_compact_typed_variants_with_null_and_oob() {
        let col = ChunkColumn::I64 {
            values: vec![10, 0, 30],
            nulls: mask(&[false, true, false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::I64(10));
        assert_eq!(col.get_compact(1), CompactValue::Null);
        assert_eq!(col.get_compact(99), CompactValue::Null, "越界 → Null 不 panic");

        let col = ChunkColumn::U64 {
            values: vec![7],
            nulls: mask(&[false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::U64(7));

        let col = ChunkColumn::F64 {
            values: vec![1.5],
            nulls: mask(&[false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::F64(1.5));

        let col = ChunkColumn::Bool {
            values: vec![true],
            nulls: mask(&[false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::Bool(true));

        let col = ChunkColumn::Decimal128 {
            values: vec![250],
            scale: 2,
            nulls: mask(&[false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::Decimal128(250, 2));
        assert_eq!(col.get_compact(5), CompactValue::Null);
    }

    #[test]
    fn get_compact_varstr_three_states() {
        let long = "a-string-deliberately-longer-than-22b";
        let col = ChunkColumn::VarStr {
            bytes: format!("short{long}").into_bytes(),
            offsets: vec![0, 5, 5 + long.len() as u32],
            nulls: mask(&[false, false]),
        };
        // SmallStr inline（≤22B）
        assert!(matches!(col.get_compact(0), CompactValue::SmallStr(_)));
        // 堆 String（>22B）
        assert!(matches!(col.get_compact(1), CompactValue::String(_)));

        // 非法 UTF-8 → Null（fail-safe）
        let col = ChunkColumn::VarStr {
            bytes: vec![0xFF, 0xFE],
            offsets: vec![0, 2],
            nulls: mask(&[false]),
        };
        assert_eq!(col.get_compact(0), CompactValue::Null);
    }

    #[test]
    fn get_compact_shared_variants_match_owned() {
        let owned = ChunkColumn::I64 {
            values: vec![1, 0],
            nulls: mask(&[false, true]),
        };
        let shared = ChunkColumn::SharedI64 {
            values: StdArc::new(vec![1, 0]),
            nulls: StdArc::new(mask(&[false, true])),
        };
        for i in 0..2 {
            assert_eq!(owned.get_compact(i), shared.get_compact(i), "Shared 对拍 owned @ {i}");
        }

        let shared_f = ChunkColumn::SharedF64 {
            values: StdArc::new(vec![2.5]),
            nulls: StdArc::new(mask(&[false])),
        };
        assert_eq!(shared_f.get_compact(0), CompactValue::F64(2.5));

        let shared_b = ChunkColumn::SharedBool {
            values: StdArc::new(vec![false]),
            nulls: StdArc::new(mask(&[false])),
        };
        assert_eq!(shared_b.get_compact(0), CompactValue::Bool(false));

        let shared_d = ChunkColumn::SharedDecimal128 {
            values: StdArc::new(vec![300]),
            scale: 1,
            nulls: StdArc::new(mask(&[false])),
        };
        assert_eq!(shared_d.get_compact(0), CompactValue::Decimal128(300, 1));

        let shared_s = ChunkColumn::SharedVarStr {
            buf: StdArc::new(varlen(&[
                Some("tiny"),
                Some("a-very-long-string-over-22-bytes!!"),
            ])),
            nulls: StdArc::new(mask(&[false, false])),
        };
        assert!(matches!(shared_s.get_compact(0), CompactValue::SmallStr(_)));
        assert!(matches!(shared_s.get_compact(1), CompactValue::String(_)));
        assert_eq!(shared_s.get_compact(9), CompactValue::Null, "越界 → Null");

        let shared_bad = ChunkColumn::SharedVarStr {
            buf: StdArc::new(varlen(&[None])),
            nulls: StdArc::new(mask(&[false])),
        };
        // 空槽是 Some(空切片) → 空串 SmallStr（None 分支只在越界时触发，见上 i=9）
        assert_eq!(shared_bad.get_compact(0), CompactValue::from(""));
    }
}
