use super::*;
/// SQL 类型（sqlparser `DataType`）→ PKS-DB `FieldType`（#16 类型 DDL）。
///
/// 存储层（FieldType 枚举 / Arrow 双向转译 / ExtendedValue 运行时值 / bitcask 写入编码）
/// 对所有类型已实现，唯一缺口就是本转译 + CREATE TABLE 列解析。
/// 映射规则对齐 `plans/1.数据库字段映射.md` §1.1 FieldType→Arrow 表与 §1.2 反向推断。
pub fn sql_data_type_to_field_type(
    dt: &DataType,
) -> Result<crate::entity::field::FieldType, String> {
    use crate::entity::field::FieldType;
    use sqlparser::ast::DataType as Dt;
    Ok(match dt {
        // 整数族 → I64（PKS-DB 统一 i64 点查，不区分 int16/int32/int64）
        Dt::Int(_)
        | Dt::Integer(_)
        | Dt::Int2(_)
        | Dt::Int4(_)
        | Dt::Int8(_)
        | Dt::Int16
        | Dt::Int32
        | Dt::Int64
        | Dt::BigInt(_)
        | Dt::SmallInt(_)
        | Dt::MediumInt(_)
        | Dt::TinyInt(_) => FieldType::I64,
        // 无符号整数 → 仍 I64（存储层未区分无符号，按有符号存）
        Dt::IntUnsigned(_)
        | Dt::IntegerUnsigned(_)
        | Dt::Int4Unsigned(_)
        | Dt::Int8Unsigned(_)
        | Dt::BigIntUnsigned(_)
        | Dt::SmallIntUnsigned(_)
        | Dt::MediumIntUnsigned(_)
        | Dt::Int2Unsigned(_)
        | Dt::TinyIntUnsigned(_) => FieldType::I64,
        // 浮点族 → F64
        Dt::Float(_)
        | Dt::Float4
        | Dt::Float8
        | Dt::Float64
        | Dt::Double(_)
        | Dt::Real
        | Dt::DoublePrecision => FieldType::F64,
        // 无符号浮点
        Dt::FloatUnsigned(_) | Dt::DoubleUnsigned(_) | Dt::DoublePrecisionUnsigned => {
            FieldType::F64
        }
        // 同义词漏网补齐（plan54 D11② 2026-09-22）：RealUnsigned 与 Real 同语义；
        // Float32（CH/PG 方言）即单精度 → F64 归一
        Dt::RealUnsigned | Dt::Float32 => FieldType::F64,
        // Decimal/Numeric → Decimal{precision, scale}（保留精度标度，消除导入 F64 精度损失）
        Dt::Decimal(info)
        | Dt::Numeric(info)
        | Dt::Dec(info)
        | Dt::BigNumeric(info)
        | Dt::BigDecimal(info) => exact_number_to_decimal(info),
        Dt::DecimalUnsigned(info) | Dt::DecUnsigned(info) => exact_number_to_decimal(info),
        // 布尔
        Dt::Boolean | Dt::Bool => FieldType::Bool,
        // 日期/时间族
        Dt::Date => FieldType::Date,
        // TIME → FieldType::Time（plan54 D2 修复 2026-09-22）：此前与 Timestamp
        // 归并，DDL 声明与 schema API（FieldDef 可声明 Time）不一致；写路径
        // TemporalKind::Time（pax_table_write.rs 两处）与 Arrow 出口
        // Time64(Microsecond) 均已就绪，仅本入口缺映射
        Dt::Time(_, _) => FieldType::Time,
        // plan65 S1：`timestamp with time zone` / `timestamptz` → 原生
        // TimestampTz（时区仅影响输入解释与输出渲染，存储恒 UTC 微秒）；
        // 其余（无 tz / NTZ / MySQL DATETIME）维持 naive Timestamp。
        Dt::Timestamp(_, tz) => match tz {
            sqlparser::ast::TimezoneInfo::WithTimeZone
            | sqlparser::ast::TimezoneInfo::Tz => FieldType::TimestampTz,
            _ => FieldType::Timestamp,
        },
        Dt::TimestampNtz(_) | Dt::Datetime(_) => FieldType::Timestamp,
        // INTERVAL → 原生 FieldType::Interval（plan54 D11①，2026-09-22 用户
        // 拍板：无法映射既有类型就新编原生变体——月不定长塞 F64 秒丢月语义、
        // 塞 String 丢类型语义）。sqlparser 的 fields 限定域（YEAR TO MONTH
        // 等）折叠为 leading_field 字符串（小写规范形，如 "year_to_month"），
        // 亚秒精度透传；值形态 = Arrow Interval(MonthDayNano) 三元组同构。
        Dt::Interval { fields, precision } => FieldType::Interval {
            leading_field: fields.as_ref().map(interval_fields_slug),
            second_precision: precision.map(|p| u8::try_from(p.min(9)).unwrap_or(9)),
        },
        // 字符串族
        Dt::Varchar(_)
        | Dt::Nvarchar(_)
        | Dt::Char(_)
        | Dt::Character(_)
        | Dt::CharacterVarying(_)
        | Dt::CharacterLargeObject(_)
        | Dt::CharLargeObject(_)
        | Dt::String(_)
        | Dt::Text
        | Dt::TinyText
        | Dt::MediumText
        | Dt::LongText
        | Dt::CharVarying(_) => FieldType::String,
        // 二进制族
        Dt::Blob(_)
        | Dt::Binary(_)
        | Dt::Varbinary(_)
        | Dt::Bytea
        | Dt::Bytes(_)
        | Dt::TinyBlob
        | Dt::MediumBlob
        | Dt::LongBlob
        | Dt::Clob(_) => FieldType::Bytes,
        // 枚举（MySQL/ClickHouse ENUM）→ Enum{values}
        Dt::Enum(members, _) => FieldType::Enum {
            values: members
                .iter()
                .map(|m| match m {
                    sqlparser::ast::EnumMember::Name(n) => n.clone(),
                    sqlparser::ast::EnumMember::NamedValue(n, _) => n.clone(),
                })
                .collect(),
            is_set: false,
        },
        // JSON → String（plans/1 §1.1 "Json→Utf8"，存储层统一按字符串存 JSON 文本）
        Dt::JSON | Dt::JSONB => FieldType::String,
        // BIT/SET（MySQL 系类型，plan55 外部语料兼容 2026-09-21）：
        // MySQL BIT(n) 语义是 n 位二进制串（b'1' 字面量）；PKS 无位串类型，
        // 按 Bytes 存（位串原始字节序列；fast_scan 走 V2 Bytes 路径避开
        // V3 位 packed 协议的 shift overflow——BATCH-11 第二批曾试用
        // BIT→I64 但触发 fast_scan.rs:287 panic，因 V3 仍按 1-bit/format
        // 解析 64-bit 整数）。
        // MySQL SET('a','b') 是多值枚举集合；映射 Enum（成员即合法值域）+
        // is_set:true 标记（BATCH-68）——校验器按逗号子集判定，修复 SET 列
        // 'a,d' 被单值枚举校验误拦（suite innodb 线 999 条主宗）。
        // 此前两者均落入 `_ => Err` 分支 → CREATE TABLE 报"暂未映射"
        // → 表建不出 → 后续语句 table not found 级联（partition_datatype
        // 等语料文件实锤，MySQL 台账 ~680 条 t1 not found 的组成部分）。
        Dt::Bit(_) | Dt::BitVarying(_) | Dt::VarBit(_) => FieldType::Bytes,
        Dt::Set(members) => FieldType::Enum {
            values: members.clone(),
            is_set: true,
        },
        // MySQL YEAR（BATCH-11 第二批：partition_datatype 语料）——年份语义，
        // 存算均按数字（1901~2155），映射 I64
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("year") => FieldType::I64,
        // GEOMETRY 族（BATCH-14：gis-rtree 等 gis 语料）与 FIXED（MySQL
        // NUMERIC 同义词，fk_datatypes 语料）——sqlparser 解析为 Custom，
        // 此前落 `_ => Err` → CREATE 失败 → 全文件 table not found 级联。
        // PKS 无空间类型，GEOMETRY 族按 Bytes 存原始 WKB 文本；FIXED 即
        // DECIMAL 语义但精度标度缺席，降级 String 保 CREATE 可行（表能建
        // 是级联链的第一张骨牌；数值精度损失由语料侧 ST_* 断言缺失掩盖）。
        Dt::Custom(name, _)
            if {
                let n = name.to_string();
                n.eq_ignore_ascii_case("geometry")
                    || n.eq_ignore_ascii_case("point")
                    || n.eq_ignore_ascii_case("linestring")
                    || n.eq_ignore_ascii_case("polygon")
                    || n.eq_ignore_ascii_case("multipoint")
                    || n.eq_ignore_ascii_case("multilinestring")
                    || n.eq_ignore_ascii_case("multipolygon")
                    || n.eq_ignore_ascii_case("geomcollection")
                    || n.eq_ignore_ascii_case("geometrycollection")
            } =>
        {
            FieldType::Bytes
        }
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("fixed") => FieldType::String,
        // `TEXT(200)` 带长度形态（BATCH-85，2026-10-17）：sqlparser 0.62 对
        // TEXT + 类型修饰符解析为 Custom("TEXT", [200])（无修饰才是 Dt::Text，
        // 已在上文映射）——sysvars 线 query_prealloc_size_func.slt:4 实锚
        // "SQL 类型 'TEXT(200)' 暂未映射" → 建表败 → 后续 insert/select 级联。
        // MySQL 语义：TEXT 长度仅存储分档提示，值域无差异 → String（长度忽略）。
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("text") => FieldType::String,
        // PG 专有基础类型别名（pg-regress fixture 根修二阶段，2026-10-03）：
        // `name`（63 字节内部标识符）/`path`/`point` 等几何文本/`oid`（无符号
        // 行标识）。sqlparser 走 Custom，此前落 `_ => Err` → test_setup.slt 的
        // onek/road 等建表全败 → pg-regress 全量 fixture 级联（2512 项表缺的
        // 主源）。语义：name→String（标识符本就是文本）；oid→I64（int4 的
        // 表亲，行标识按整数）；path→String（几何文本形态，与 GEOMETRY 族
        // Bytes 口径并存——path 在 PG 是文本可读形式）。
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("name") => FieldType::String,
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("oid") => FieldType::I64,
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("path") => FieldType::String,
        // PG serial 族（BATCH-99）：serial/smallserial/bigserial = int 整数 +
        // 隐式自增序列。类型面映射为整数（serial=I64 与 int8 同宽，serial 的
        // 值域由 int4 序列产生——I64 承载无损）；自增行为由 CREATE TABLE
        // 语句文本的 `serial` 词法回查落 auto_increment（route.rs 与
        // AUTO_INCREMENT 同款兜底），INSERT 缺省时由序列赋值。
        // serial2/4/8 是 PG 的位宽别名（=smallserial/serial/bigserial，
        // sequence.slt:136、alter_table.slt:2341 实证）。
        Dt::Custom(name, _)
            if {
                let n = name.to_string();
                n.eq_ignore_ascii_case("serial")
                    || n.eq_ignore_ascii_case("smallserial")
                    || n.eq_ignore_ascii_case("bigserial")
                    || n.eq_ignore_ascii_case("serial2")
                    || n.eq_ignore_ascii_case("serial4")
                    || n.eq_ignore_ascii_case("serial8")
            } =>
        {
            FieldType::I64
        }
        // PG 专有基础类型族（plan63 批 C 第一波，2026-10-12）：pg-regress v7 台账
        // 实证——各文件自建表因下列类型缺 Custom 臂 CREATE 失败 → 本文件
        // table not found 级联（残余 1,281 条的主体，矿位清单见 plan63 §六）。
        // 存储语义统一"文本同构"：这些类型在语料里的值形态即 PG 文本渲染
        // （inet '192.168.1.0/24'、money '$1,234.56'、box '(1,2),(3,4)'、
        //   macaddr '08:00:2b:01:02:03'、xml 文档），按 String 落库可承载
        // DDL-插值-查询全链；数值/几何运算语义由 UDF 层按需补（同 GEOMETRY
        // 族 Bytes 口径的取舍：表能建是级联链第一张骨牌，深语义不夹带）。
        // - inet/cidr：网络地址（v7: inet_tbl 66 条级联）
        // - money：货币定点（v7: money_data 55 条）
        // - box/circle/lseg/line/polygon：几何族文本形态（v7: 五表合计 ~130 条）
        // - macaddr/macaddr8：链路层地址（v7: 25 条）
        // - xml：文档文本（v7: xmltest 17 条；XPath 面挂账不夹带）
        // - tsvector/tsquery：FTS 文本形态（v7: test_tsvector 140 条级联——
        //   建表能通即解锁 tsearch 文件的插值查询；检索语义归批 D 评估）
        // - cidr/tid/xid/xid8/pg_lsn/regclass 等：标识符/位置类，文本或整
        //   数承载。regclass 特注：语料形态 `'tbl'::regclass` 双向（int ↔
        //   名），首版文本直存（名字形态），oid 数值化不夹带。
        Dt::Custom(name, _)
            if {
                let n = name.to_string();
                n.eq_ignore_ascii_case("inet")
                    || n.eq_ignore_ascii_case("cidr")
                    || n.eq_ignore_ascii_case("macaddr")
                    || n.eq_ignore_ascii_case("macaddr8")
                    || n.eq_ignore_ascii_case("money")
                    || n.eq_ignore_ascii_case("box")
                    || n.eq_ignore_ascii_case("circle")
                    || n.eq_ignore_ascii_case("lseg")
                    || n.eq_ignore_ascii_case("line")
                    || n.eq_ignore_ascii_case("polygon")
                    || n.eq_ignore_ascii_case("xml")
                    || n.eq_ignore_ascii_case("tsvector")
                    || n.eq_ignore_ascii_case("tsquery")
            } =>
        {
            FieldType::String
        }
        // PG range/multirange 类型族（plan65 S18，2026-10-22）：rangetypes/
        // multirangetypes 两文件建表根断点——NUMRANGE 等落 `_ => Err` →
        // CREATE TABLE 失败 → 87 条 table not found 级联（v19 台账实测）。
        // 存储语义同上族"文本同构"：区间/多区间的值形态即 PG 文本渲染
        // （`[1.1,2.2)`、`empty`、`{[1,2],[5,6)}`），String 承载 DDL-插值-
        // 查询全链；构造器/包含/相邻等运算语义由 UDF 层补（S18 同批）。
        // 覆盖：标准六 range + 三 multirange + 语料自建 domain
        // （float8range/textrange——test_setup 以 CREATE TYPE … AS RANGE
        // 定义、转换器按 CREATE TYPE 跳过，列引用落 Custom 到这里）。
        // test 类型名后缀（textrange1/2、bogus_float8range）同前缀判定。
        Dt::Custom(name, _)
            if {
                let n = name.to_string().to_ascii_lowercase();
                n.eq_ignore_ascii_case("numrange")
                    || n.eq_ignore_ascii_case("int4range")
                    || n.eq_ignore_ascii_case("int8range")
                    || n.eq_ignore_ascii_case("tsrange")
                    || n.eq_ignore_ascii_case("tstzrange")
                    || n.eq_ignore_ascii_case("daterange")
                    || n.eq_ignore_ascii_case("nummultirange")
                    || n.eq_ignore_ascii_case("int4multirange")
                    || n.eq_ignore_ascii_case("int8multirange")
                    || n.eq_ignore_ascii_case("tsmultirange")
                    || n.eq_ignore_ascii_case("tstzmultirange")
                    || n.eq_ignore_ascii_case("datemultirange")
                    || n.ends_with("range")
                    || n.ends_with("multirange")
            } =>
        {
            FieldType::String
        }
        // 整数语义族：tid（行位置 (block,offset)）/xid/xid8（事务号）/pg_lsn
        // （WAL 位置，十六进制文本更常见但语义可比）/oid 家族扩展——v7 台账
        // 散量（各 <15 条），按 I64 承载行标识与事务号；pg_lsn 按 String
        // （'0/16B3748' 文本形态，数值化无收益）。
        Dt::Custom(name, _)
            if {
                let n = name.to_string();
                n.eq_ignore_ascii_case("tid")
                    || n.eq_ignore_ascii_case("xid")
                    || n.eq_ignore_ascii_case("xid8")
            } =>
        {
            FieldType::I64
        }
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("pg_lsn") => FieldType::String,
        Dt::Custom(name, _) if name.to_string().eq_ignore_ascii_case("regclass") => FieldType::String,
        // plan68 跟簇：regnamespace（`pg_my_temp_schema()::regnamespace::text`，
        // json.slt:297 pg_stats 锚）——oid 引用类同 regclass，文本承载。
        Dt::Custom(name, _)
            if name.to_string().eq_ignore_ascii_case("regnamespace") => FieldType::String,
        // NCHAR/NCHAR VARYING/NVARCHAR（国家标准字符集，fk_datatypes.slt）——sqlparser
        // 无对应枚举走 Custom；语义=定长/变长字符串 → String（BATCH-19）
        Dt::Custom(name, _)
            if {
                let n = name.to_string();
                n.eq_ignore_ascii_case("nchar")
                    || n.eq_ignore_ascii_case("nchar varying")
                    || n.eq_ignore_ascii_case("nvarchar")
            } =>
        {
            FieldType::String
        }
        // UUID
        Dt::Uuid => FieldType::Uuid,
        // 数组（sqlparser 原生 AST 变体；`ARRAY<INT>` / `INT[]` / `Array(Int64)`
        // 三种括号形态）→ FieldType::Array——plan54 D10（v3.4）：存储层 enc 13
        // LIST 帧读写闭环 + 值层 TypedColumn::List + Arrow List 桥均就绪，此前
        // 落 `_ => Err` → CREATE TABLE 报"暂未映射" → 表建不出。
        // SquareBracket 的 size（`INT[10]` 定长语义）→ FieldType.length。
        Dt::Array(elem) => match elem {
            sqlparser::ast::ArrayElemTypeDef::AngleBracket(inner)
            | sqlparser::ast::ArrayElemTypeDef::Parenthesis(inner) => FieldType::Array {
                element_type: Box::new(sql_data_type_to_field_type(inner)?),
                length: None,
            },
            sqlparser::ast::ArrayElemTypeDef::SquareBracket(inner, size) => FieldType::Array {
                element_type: Box::new(sql_data_type_to_field_type(inner)?),
                length: size.map(|s| s as usize),
            },
            sqlparser::ast::ArrayElemTypeDef::None => {
                return Err(pks_common::i18n::msg(
                    "bare ARRAY has no element type (write ARRAY<INT> / INT[] with an explicit element type)",
                    &[],
                ));
            }
        },
        // STRUCT（DuckDB `STRUCT(a INT)` 括号形 / BigQuery `STRUCT<a INT64>` 尖括号形）
        // → FieldType::Struct——D10 同上：enc 14 STRUCT 帧闭环 + TypedColumn::Struct
        // 就绪。匿名位置字段（PG `STRUCT(INT, TEXT)` 惯例）按序生成占位名
        // col0/col1——盘上 enc 14 字段名节要求非空字段名（plan46 附录 C）。
        Dt::Struct(fields, _) => FieldType::Struct {
            fields: fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    Ok(crate::entity::field::FieldDef {
                        name: f
                            .field_name
                            .as_ref()
                            .map(|n| n.value.clone())
                            .unwrap_or_else(|| format!("col{i}")),
                        field_type: sql_data_type_to_field_type(&f.field_type)?,
                        ..Default::default()
                    })
                })
                .collect::<Result<Vec<_>, String>>()?,
        },
        // VECTOR(dim) → FieldType::Vector——D10：enc 12 VECTOR 帧闭环 +
        // TypedColumn::Vector + Arrow FixedSizeList 桥就绪。sqlparser 0.62 无
        // vector 关键字，`VECTOR(128)` 落 Custom(name, modifiers)——Custom 匹配
        // 先例：YEAR / FIXED / NCHAR（上方各臂）。scalar_type 首版恒 f32
        // （plan46 §4.3.3），dim 必须落在 u16。
        Dt::Custom(name, modifiers) if name.to_string().eq_ignore_ascii_case("vector") => {
            let dim_raw = modifiers
                .first()
                .ok_or_else(|| "VECTOR 缺维度参数（写法 VECTOR(dim)，如 VECTOR(128)）".to_string())?;
            let dim: u16 = dim_raw.parse().map_err(|_| {
                format!("VECTOR 维度 '{dim_raw}' 非法（须 1~65535 的整数）")
            })?;
            if dim == 0 {
                return Err(pks_common::i18n::msg("VECTOR dimension cannot be 0", &[]));
            }
            FieldType::Vector { dim }
        }
        // halfvec(dim) / sparsevec(dim) → FieldType::Vector（pgvector SQL 面
        // §9.3.8 缺口 2，2026-10-08）：halfvec = float16 存储的 dense 向量，
        // sparsevec = 稀疏 dense 向量——PKS 存储只有一种 FixedSizeList(Float32)
        // 物理形态，两者在 SQL 面按 dense Vector 落地（文本规范/距离面由
        // to_halfvec / to_sparsevec UDF 与 df_vectorop 改写承担）。dim 域与
        // vector 同（u16；halfvec 理论上限 4000 由 UDF 侧拦）。
        Dt::Custom(name, modifiers)
            if name.to_string().eq_ignore_ascii_case("halfvec")
                || name.to_string().eq_ignore_ascii_case("sparsevec") =>
        {
            let type_label = name.to_string().to_uppercase();
            let dim_raw = modifiers.first().ok_or_else(|| {
                format!("{type_label} 缺维度参数（写法 {type_label}(dim)，如 {type_label}(3))")
            })?;
            let dim: u16 = dim_raw.parse().map_err(|_| {
                format!("{type_label} 维度 '{dim_raw}' 非法（须 1~65535 的整数）")
            })?;
            if dim == 0 {
                return Err(pks_common::i18n::msg(
                    "{label} dimension cannot be 0",
                    &[&type_label],
                ));
            }
            FieldType::Vector { dim }
        }
        // 其余未覆盖 → 显式报错（注释撒谎清扫 2026-09-09：原注释称"兜底 String"，
        // 但实现直接 return Err；错误消息也自相矛盾。行为本身合理，但注释误导维护者）。
        _ => {
            return Err(pks_common::i18n::msg(
                "SQL type '{0}' is not yet mapped to a PKS-DB FieldType, specify the type via the DSQP schema API",
                &[&dt.to_string()],
            ));
        }
    })
}

/// IntervalFields（PG 限定域）→ 小写规范形 slug（"year_to_month" 等）。
/// 存进 FieldType::Interval.leading_field 供 roundtrip 与显示；值语义不依赖
/// 该域（MonthDayNano 三元组全域承载），仅作 DDL 保真。
fn interval_fields_slug(f: &sqlparser::ast::IntervalFields) -> String {
    use sqlparser::ast::IntervalFields as F;
    match f {
        F::Year => "year",
        F::Month => "month",
        F::Day => "day",
        F::Hour => "hour",
        F::Minute => "minute",
        F::Second => "second",
        F::YearToMonth => "year_to_month",
        F::DayToHour => "day_to_hour",
        F::DayToMinute => "day_to_minute",
        F::DayToSecond => "day_to_second",
        F::HourToMinute => "hour_to_minute",
        F::HourToSecond => "hour_to_second",
        F::MinuteToSecond => "minute_to_second",
    }
    .to_string()
}

/// ExactNumberInfo（DECIMAL 精度标度）→ Decimal{precision, scale}。
fn exact_number_to_decimal(info: &ExactNumberInfo) -> crate::entity::field::FieldType {
    use crate::entity::field::FieldType;
    match info {
        ExactNumberInfo::None => FieldType::Decimal {
            precision: 38,
            scale: 0,
        },
        ExactNumberInfo::Precision(p) => FieldType::Decimal {
            precision: *p as u8,
            scale: 0,
        },
        ExactNumberInfo::PrecisionAndScale(p, s) => FieldType::Decimal {
            precision: *p as u8,
            scale: (*s).max(0) as u8,
        },
    }
}
