use super::*;
use crate::entity::{EntityDef, FieldDef, FieldType};
use datafusion::arrow::datatypes::{DataType, Field, Fields, Schema, SchemaRef};
use std::sync::Arc;
/// `FieldType` → Arrow `DataType`
pub fn field_type_to_arrow(ft: &FieldType) -> DataType {
    match ft {
        // 原有基础类型
        FieldType::I64 => DataType::Int64,
        FieldType::F64 => DataType::Float64,
        FieldType::String => DataType::Utf8,
        FieldType::Bool => DataType::Boolean,
        FieldType::Bytes => DataType::Binary,
        FieldType::Json => DataType::Utf8, // JSON 序列化为字符串存储
        // batch-3：向量 → Arrow FixedSizeList<Float32>（DataFusion 向量检索标准形态）
        FieldType::Vector { dim } => DataType::FixedSizeList(
            Arc::new(datafusion::arrow::datatypes::Field::new("item", DataType::Float32, true)),
            *dim as i32,
        ),

        // 🎯 新增类型的 Arrow 映射
        FieldType::Date => DataType::Date32, // Date 类型映射到 Arrow Date32
        FieldType::Time => DataType::Time64(datafusion::arrow::datatypes::TimeUnit::Microsecond),
        // plan54 D4 修复（2026-09-22）：秒级 → 微秒——原 Timestamp(Second)
        // 使亚秒数据经 Arrow 出口丢失。盘上恒 UTC 微秒（plan46 附录 C
        // PHYS 7），时区显示/转换归 SQL 层函数（§4.2 实测项）。
        // plan65 S1：naive 与 timestamptz 分离——前者 Timestamp(µs, None)，
        // 后者 Timestamp(µs, Some("+00:00"))（存储均 UTC 微秒；tz 串是
        // 类型/渲染语义，information_schema 依此报 with/without time zone）。
        FieldType::Timestamp => DataType::Timestamp(
            datafusion::arrow::datatypes::TimeUnit::Microsecond,
            None,
        ),
        FieldType::TimestampTz => DataType::Timestamp(
            datafusion::arrow::datatypes::TimeUnit::Microsecond,
            Some("+00:00".into()),
        ),
        // plan54 D11①：Interval 原生变体 → Arrow Interval(MonthDayNano) 同构
        // （months/days/nanos 三元组全域承载，PG 语义全集；FieldType 的
        // leading_field/second_precision 是 DDL 保真元数据，不进值形态）
        FieldType::Interval { .. } => {
            DataType::Interval(datafusion::arrow::datatypes::IntervalUnit::MonthDayNano)
        }
        FieldType::Decimal { precision, scale } => {
            // Decimal 类型映射到 Arrow Decimal128。
            // 边界（§11.55 PG 语料实锤）：PG numeric 允许 precision 到 1000，而
            // Decimal128 上限 38——外部 DDL 解析路径的 FieldType 不保证域内
            // （构造校验不变量对外来 schema 为假）。超域降级 Utf8 文本保真
            // （i128 也装不下 210 位数字，数值化必然失真），与数组构建侧
            // 同规则降级，schema/数组两侧类型一致。
            if *precision > 38 {
                DataType::Utf8
            } else {
                DataType::Decimal128(*precision, *scale as i8)
            }
        }
        FieldType::Enum { .. } => DataType::Utf8, // Enum 作为字符串存储
        FieldType::Array { .. } => DataType::List(
            Arc::new(datafusion::arrow::datatypes::Field::new(
                "item",
                DataType::Utf8,
                true,
            )), // 简化：数组字段
        ),
        FieldType::Struct { .. } => DataType::Struct(
            Fields::empty(), // 简化：空字段集合
        ),
        FieldType::Uuid => DataType::FixedSizeBinary(16), // UUID 固定16字节
        FieldType::Serial => DataType::Int64,             // Serial 映射到 Int64
    }
}

/// `&[FieldDef]` → Arrow `Schema`（字段顺序、nullability 对齐）。
/// 支持任意列子集，便于投影下推（#2）。
///
/// **hidden 列排除**：`FieldDef.hidden` 的列不进 Arrow schema——DataFusion 路径
/// 的 `SELECT *` 不暴露 hidden 列（与 DSQP 路径 field_security 语义对齐；
/// 归属列 `_pks_owner` 依赖此机制对用户不可见）。显式引用 hidden 列会因
/// schema 中不存在而报"列不存在"（与 PG 对系统目录列的处理相当）。
/// 批量构建路径（`columnar_chunk_to_record_batch`）传"全字段"作为投影目标，
/// 因此同样受益于此过滤。
pub fn fields_to_schema(fields: &[FieldDef]) -> SchemaRef {
    let arrow_fields: Vec<Field> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| Field::new(&f.name, field_type_to_arrow(&f.field_type), f.nullable))
        .collect();
    Arc::new(Schema::new(arrow_fields))
}

/// `EntityDef` → Arrow `Schema`（全字段）。
pub fn entity_to_arrow_schema(entity: &EntityDef) -> SchemaRef {
    fields_to_schema(&entity.fields)
}

/// `Arrow DataType` → `PKS FieldType`（反向推断，用于导入时从源数据自动推断目标类型）。
///
/// # 映射规则
///
/// | Arrow DataType | PKS FieldType | 说明 |
/// |---------------|---------------|------|
/// | `Int64/Int32/UInt32` | `I64` | 整数统一映射 |
/// | `Float64/Float32` | `F64` | 浮点数统一映射 |
/// | `Boolean` | `Bool` | 布尔 |
/// | `Utf8/Utf8View/LargeUtf8` | `String` | 文本统一映射 |
/// | `Binary/LargeBinary` | `Bytes` | 二进制 |
/// | `Date32/Date64` | `Date` | 日期 |
/// | `Timestamp(_, _)` | `Timestamp` | 时间戳（精度信息丢失，统一为秒级） |
/// | `Decimal128(p, s)` | `Decimal { precision, scale }` | 精度标度保留 |
/// | `FixedSizeBinary(16)` | `Uuid` | UUID |
/// | `List(_)` | `Array { element_type, length: None }` | 递归推断元素类型 |
/// | `Struct(_)` | `Struct { fields }` | 递归推断字段 |
/// | 其余 | `String` | 兜底为字符串 |
pub fn arrow_to_pks(dt: &DataType) -> FieldType {
    use datafusion::arrow::datatypes::DataType;
    match dt {
        DataType::Int64 | DataType::Int32 | DataType::UInt32 => FieldType::I64,
        DataType::Float64 | DataType::Float32 => FieldType::F64,
        DataType::Boolean => FieldType::Bool,
        DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8 => FieldType::String,
        DataType::Binary | DataType::LargeBinary => FieldType::Bytes,
        DataType::Date32 | DataType::Date64 => FieldType::Date,
        DataType::Timestamp(_, None) => FieldType::Timestamp,
        // plan65 S1：带时区串的 Timestamp → timestamptz 原生变体
        DataType::Timestamp(_, Some(_)) => FieldType::TimestampTz,
        DataType::Decimal128(p, s) => FieldType::Decimal {
            precision: *p,
            scale: *s as u8,
        },
        DataType::FixedSizeBinary(16) => FieldType::Uuid,
        // D11① 反向（2026-09-22）：Interval 三种单元 → 原生 Interval 变体
        // （YearMonth/DayTime/MonthDayNano 值域均可由三元组全域承载，限定域
        // 信息 Arrow 侧不携带 → leading_field=None 全域）
        DataType::Interval(_) => FieldType::Interval {
            leading_field: None,
            second_precision: None,
        },
        DataType::List(f) => {
            let elem = arrow_to_pks(f.data_type());
            FieldType::Array {
                element_type: Box::new(elem),
                length: None,
            }
        }
        DataType::Struct(fields) => {
            let pks_fields: Vec<FieldDef> = fields
                .iter()
                .map(|f| FieldDef {
                    name: f.name().clone(),
                    field_type: arrow_to_pks(f.data_type()),
                    nullable: f.is_nullable(),
                    ..Default::default()
                })
                .collect();
            FieldType::Struct { fields: pks_fields }
        }
        _ => FieldType::String, // 兜底
    }
}

/// 从推断出的 Arrow Schema 构建 PKS `EntityDef`。
///
/// 用于导入时自动创建 PKS 目标表：源文件/外部库的 schema 经 DataFusion 推断为 Arrow Schema 后，
/// 通过此函数转为 PKS 的 EntityDef，可直接 `create_table`。
pub fn arrow_schema_to_entity(schema: &SchemaRef, table_name: &str) -> EntityDef {
    let fields: Vec<FieldDef> = schema
        .fields()
        .iter()
        .map(|f| FieldDef {
            name: f.name().clone(),
            field_type: arrow_to_pks(f.data_type()),
            nullable: f.is_nullable(),
            ..Default::default()
        })
        .collect();
    EntityDef {
        table_name: table_name.into(),
        fields,
        ..Default::default()
    }
}
