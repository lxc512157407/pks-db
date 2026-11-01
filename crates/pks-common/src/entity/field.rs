/// 字段与类型定义
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    // 原有基础类型
    I64,
    F64,
    String,
    Bool,
    Bytes,
    Json,

    // 🎯 新增：日期时间类型（P0 优先级）
    /// 日期类型（YYYY-MM-DD）
    Date,
    /// 时间类型（HH:MM:SS[.ffffff]；存储为当天微秒整型。2026-09-15
    /// read_csv 时间列提升链——type_detection 语料 TIME 列实锤）
    Time,
    /// 时间戳类型（支持秒级和毫秒级）
    Timestamp,
    /// 带时区时间戳（PG `timestamptz`；plan65 S1）。存储恒 UTC 微秒，
    /// 时区仅影响输入解析与输出渲染（会话 timezone 语义）。
    TimestampTz,

    // 🎯 新增：精确数值类型（P0 优先级）
    /// 定点数类型（高精度数值，金融场景）
    /// 参数：精度（总位数）和 标度（小数位数）
    #[serde(rename = "decimal")]
    Decimal {
        precision: u8, // 总位数，如 38
        scale: u8,     // 小数位数，如 4
    },

    // 🎯 新增：枚举类型（P1 优先级）
    /// 枚举类型（有限值集合，约束性）
    #[serde(rename = "enum")]
    Enum {
        values: Vec<String>, // 允许的枚举值
        /// MySQL SET 语义标记（BATCH-68）：true = 多值集合（合法值为成员的
        /// 逗号连接子集，如 'a,d'），false = 单值枚举。serde default 兼容
        /// 旧持久化数据（缺省即单值枚举行为不变）。
        #[serde(default)]
        is_set: bool,
    },

    // 🎯 新增：数组类型（P2 优先级）
    /// 数组类型（同类型元素的有序集合）
    #[serde(rename = "array")]
    Array {
        element_type: Box<FieldType>, // 元素类型
        length: Option<usize>,        // 可选的长度限制
    },

    // 🎯 新增：结构体类型（P2 优先级）
    /// 结构体类型（命名字段集合，有 schema 校验）
    #[serde(rename = "struct")]
    Struct {
        fields: Vec<FieldDef>, // 结构体字段定义
    },

    // 🎯 新增：UUID 类型（P3 优先级）
    /// UUID 类型（16 字节原生存储）
    Uuid,

    // 🎯 新增：序列类型（P3 优先级）
    /// 序列类型（自增 ID，声明式）
    Serial,

    // 🎯 batch-3：向量类型（AI 原生形态）
    /// 向量类型（定维 f32 元素序列；dim 由参数携带——enc 12 VECTOR 帧的
    /// scalar_type 首版恒 f32，f16/f8 量化后续按 §4.3.3 增量）
    #[serde(rename = "vector")]
    Vector { dim: u16 },

    // 🎯 INTERVAL 原生类型（plan54 D11①，2026-09-22 用户拍板：无法映射
    // 到既有类型就新编原生变体，不削足适履塞 String/F64——月不定长塞
    /// 秒数丢月语义，塞文本丢类型语义）
    /// 区间类型（PG 语义：years/months/days/hours/minutes/seconds 复合量）。
    /// leading_field 记 DDL 的限定域（如 `INTERVAL YEAR TO MONTH` 的
    /// YearToMonth；裸 INTERVAL 为 None = 全域）；second_precision 记
    /// 亚秒精度（`INTERVAL SECOND(3)`）。存储值形态 = Arrow MonthDayNano
    /// 同构三元组（months/days/nanos 独立带符号），见 arrow_conv。
    #[serde(rename = "interval")]
    Interval {
        leading_field: Option<String>,
        second_precision: Option<u8>,
    },
}

// 手动实现 PartialEq，因为包含 Vec<FieldDef> 的变体
impl PartialEq for FieldType {
    fn eq(&self, other: &Self) -> bool {
        use FieldType::*;
        match (self, other) {
            (I64, I64)
            | (F64, F64)
            | (String, String)
            | (Bool, Bool)
            | (Bytes, Bytes)
            | (Json, Json) => true,
            (Date, Date) | (Timestamp, Timestamp) | (TimestampTz, TimestampTz)
            | (Uuid, Uuid) | (Serial, Serial) => true,
            // R14 修复：Time 变体漏进 PartialEq——Time==Time 走 `_ => false`
            // 恒不等（同类两值判不等，serde 往返断言即炸）
            (Time, Time) => true,
            (
                Decimal {
                    precision: p1,
                    scale: s1,
                },
                Decimal {
                    precision: p2,
                    scale: s2,
                },
            ) => p1 == p2 && s1 == s2,
            (
                Enum {
                    values: v1,
                    is_set: s1,
                },
                Enum {
                    values: v2,
                    is_set: s2,
                },
            ) => s1 == s2 && v1.len() == v2.len() && v1.iter().zip(v2.iter()).all(|(a, b)| a == b),
            (
                Array {
                    element_type: e1,
                    length: l1,
                },
                Array {
                    element_type: e2,
                    length: l2,
                },
            ) => e1 == e2 && l1 == l2,
            (Struct { fields: f1 }, Struct { fields: f2 }) => {
                // 简化比较：只比较字段数量和名称
                f1.len() == f2.len()
                    && f1
                        .iter()
                        .zip(f2.iter())
                        .all(|(a, b)| a.name == b.name && a.field_type == b.field_type)
            }
            (Vector { dim: d1 }, Vector { dim: d2 }) => d1 == d2,
            (
                Interval {
                    leading_field: l1,
                    second_precision: p1,
                },
                Interval {
                    leading_field: l2,
                    second_precision: p2,
                },
            ) => l1 == l2 && p1 == p2,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub nullable: bool,
    /// 脱敏字段：返回时掩码处理（如手机号 138****5678）
    #[serde(default)]
    pub sensitive: bool,
    /// 隐藏字段：完全不回显（如密码、token）
    #[serde(default)]
    pub hidden: bool,
    pub default: Option<serde_json::Value>,
    /// 为该字段构建 Roaring Bitmap 字段索引（仅限已封存 region）。
    /// 仅对高选择性字段有意义（status, type, category）。
    #[serde(default)]
    pub indexed: bool,
    /// 为该字段构建 Stripe 级别 Zone Map（min/max）。
    /// 仅对有序字段有意义（timestamp, 自增ID, 枚举）。
    #[serde(default)]
    pub zone_map: bool,
    /// 为该 JSON/数组字段构建持久化 JSON 键 GIN 倒排（C-2 存储层）：插入/下刷时
    /// 抽取 JSON top-level 键与数组元素建 posting（键→PK 集），`@>`/`?`/`?|`/`?&` 与
    /// 数组 `&&`/`@>` 谓词据键命中候选集剪枝。与 indexed(整列等值)/zone_map(范围) 互补，
    /// 是所有 JSON 包含谓词加速的真正落点。加在字段尾部 + serde(default)，理由同 auto_increment。
    #[serde(default)]
    pub json_gin: bool,
    /// 自动向量化：Insert 时自动将该文本字段的值嵌入为向量（存入 $vector）。
    /// 适用于 title / content / description 等文本字段。
    #[serde(default)]
    pub embed: bool,
    /// 字符串字段的最大长度限制（仅对 FieldType::String / Bytes 有意义）。
    /// 设定时，字段映射引擎会检测源数据超长 → LengthTruncation 风险。
    /// None 表示无限制（默认）。
    ///
    /// 禁止加 `skip_serializing_if`：postcard 是非自描述格式，跳过写入会让
    /// 按位置读取的反序列化错位（schema roundtrip 断裂，2026-08 实测）；
    /// 该属性只适用于 JSON 等自描述格式。
    #[serde(default)]
    pub max_length: Option<usize>,
    /// MySQL AUTO_INCREMENT 列标记（BATCH-31）：DDL 的 DialectSpecific token
    /// 识别后置位；INSERT 时显式 NULL / 缺列 → 引擎分配 key 并同步列值。
    /// 加在字段尾部 + serde(default)——entity_graph 持久化是 JSON（自描述，
    /// 旧 schema 反序列化取默认 false 兼容）；postcard wire 面（schema.rs）
    /// 项目无旧数据（该文件自述），尾部追加安全。
    #[serde(default)]
    pub auto_increment: bool,
    /// 确定性时间函数默认表达式（plan60 G-07）：`DEFAULT NOW()` /
    /// `CURRENT_TIMESTAMP` / `CURRENT_DATE` / `CURRENT_TIME` 捕获为规范形
    /// （如 `"CURRENT_TIMESTAMP"`），INSERT 缺列填充时刻求值（SQL 标准：函数
    /// 默认值按行插入时刻求值，ALTER/CREATE 时刻求值存死是语义错误）。
    /// 与 `default`（静态字面量）互斥：设置一方时另一方为 None。
    /// 加在字段尾部 + serde(default)，理由同 auto_increment。
    #[serde(default)]
    pub default_expr: Option<String>,
    /// 源 DDL 的窄浮点标记（plan71 P1-①，BATCH-144）：`float4/real` 列
    /// type_map 折 F64 存储，此位保留窄域事实——INSERT 值超 f32 域时报
    /// PG 同款 `out of range for type real`（float4.slt:23 `10e70` 应拒
    /// 而非静默收，17 行 vs 期望 5 实锚）。加在字段尾部 + serde(default)，
    /// 理由同 auto_increment。
    #[serde(default)]
    pub narrow_float: bool,
    /// 源 DDL 的 range/multirange 列标记（plan71 P0-④）：range 列按 String
    /// 文本承载，但 PG 值有**规范内部形**（`[, 5)` 装载 → `[,5)` 渲染、
    /// `[3,]` → `[3,)`——rangetypes.out 源铁证）。此位驱动装载侧归一化
    ///（insert_main parse→format），谓词/界函数族同享规范形态。加在字段
    /// 尾部 + serde(default)，理由同 auto_increment。
    #[serde(default)]
    pub range_text: bool,
    /// 窄整型位宽（plan71 三十二，BATCH-144）：int2/smallint→16、
    /// int4/integer→32，type_map 折 I64 存储后此位保真窄域事实——
    /// INSERT 值越域报 PG 同款 `out of range for type
    /// smallint/integer`（int2.slt:8 `'100000'`/int4 `'1000000000000'`
    /// 应拒而非静默收，行数差 1 级联全文件实锚）。0 = 非窄整型。
    /// 加在字段尾部 + serde(default)，理由同 narrow_float。
    #[serde(default)]
    pub narrow_int_bits: u8,
}

impl Default for FieldDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            json_gin: false,
            embed: false,
            max_length: None,
            auto_increment: false,
            default_expr: None,
            narrow_float: false,
            range_text: false,
            narrow_int_bits: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── FieldType serde rename 契约 ─────────────────────────────

    #[test]
    fn scalar_field_types_serde_names() {
        let cases = [
            (FieldType::I64, "\"i64\""),
            (FieldType::F64, "\"f64\""),
            (FieldType::String, "\"string\""),
            (FieldType::Bool, "\"bool\""),
            (FieldType::Bytes, "\"bytes\""),
            (FieldType::Json, "\"json\""),
            (FieldType::Date, "\"date\""),
            (FieldType::Time, "\"time\""),
            (FieldType::Timestamp, "\"timestamp\""),
            (FieldType::TimestampTz, "\"timestamptz\""),
            (FieldType::Uuid, "\"uuid\""),
            (FieldType::Serial, "\"serial\""),
        ];
        for (ft, expected) in cases {
            let json = serde_json::to_string(&ft).unwrap();
            assert_eq!(json, expected, "{:?} 的 wire 名应为 {}", ft, expected);
            let back: FieldType = serde_json::from_str(&json).unwrap();
            assert_eq!(back, ft);
        }
    }

    #[test]
    fn decimal_field_type_serde_rename_and_payload() {
        let ft = FieldType::Decimal { precision: 38, scale: 4 };
        let v: serde_json::Value = serde_json::to_value(&ft).unwrap();
        assert!(
            v.get("decimal").is_some(),
            "decimal 必须 rename 为小写对象键，实际: {}",
            v
        );
        assert_eq!(v["decimal"]["precision"], 38);
        assert_eq!(v["decimal"]["scale"], 4);

        let back: FieldType = serde_json::from_value(v).unwrap();
        assert_eq!(back, ft);
    }

    #[test]
    fn enum_field_type_serde_roundtrip() {
        let ft = FieldType::Enum { values: vec!["low".into(), "high".into()], is_set: false };
        let v: serde_json::Value = serde_json::to_value(&ft).unwrap();
        assert!(v.get("enum").is_some());
        assert_eq!(v["enum"]["values"], serde_json::json!(["low", "high"]));
        let back: FieldType = serde_json::from_value(v).unwrap();
        assert_eq!(back, ft);
    }

    #[test]
    fn array_field_type_serde_roundtrip() {
        let ft = FieldType::Array {
            element_type: Box::new(FieldType::F64),
            length: Some(3),
        };
        let v: serde_json::Value = serde_json::to_value(&ft).unwrap();
        assert_eq!(v["array"]["length"], 3);
        let back: FieldType = serde_json::from_value(v).unwrap();
        assert_eq!(back, ft);

        // length 是可选的
        let no_len = FieldType::Array { element_type: Box::new(FieldType::I64), length: None };
        let back: FieldType = serde_json::from_value(serde_json::to_value(&no_len).unwrap()).unwrap();
        assert_eq!(back, no_len);
    }

    #[test]
    fn struct_field_type_serde_roundtrip() {
        let ft = FieldType::Struct {
            fields: vec![
                FieldDef { name: "x".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "y".into(), field_type: FieldType::F64, ..Default::default() },
            ],
        };
        let v: serde_json::Value = serde_json::to_value(&ft).unwrap();
        assert!(v.get("struct").is_some());
        let back: FieldType = serde_json::from_value(v).unwrap();
        assert_eq!(back, ft);
    }

    // ── FieldType PartialEq 语义 ────────────────────────────────

    #[test]
    fn decimal_eq_requires_precision_and_scale_match() {
        assert_eq!(
            FieldType::Decimal { precision: 38, scale: 4 },
            FieldType::Decimal { precision: 38, scale: 4 }
        );
        assert_ne!(
            FieldType::Decimal { precision: 38, scale: 4 },
            FieldType::Decimal { precision: 38, scale: 2 },
            "scale 不同必须不等（金融精度语义）"
        );
        assert_ne!(
            FieldType::Decimal { precision: 10, scale: 4 },
            FieldType::Decimal { precision: 38, scale: 4 }
        );
    }

    #[test]
    fn enum_eq_is_order_sensitive() {
        let a = FieldType::Enum { values: vec!["low".into(), "high".into()], is_set: false };
        let b = FieldType::Enum { values: vec!["high".into(), "low".into()], is_set: false };
        assert_ne!(a, b, "枚举值集合按序比较（zip 语义）");

        let c = FieldType::Enum { values: vec!["low".into(), "high".into(), "mid".into()], is_set: false };
        assert_ne!(a, c, "长度不同必须不等");
    }

    #[test]
    fn struct_eq_compares_name_and_type_only() {
        // 简化比较契约：只比字段数量+名称+类型，忽略 nullable 等修饰
        let a = FieldType::Struct {
            fields: vec![
                FieldDef { name: "x".into(), field_type: FieldType::F64, nullable: true, ..Default::default() },
            ],
        };
        let b = FieldType::Struct {
            fields: vec![
                FieldDef { name: "x".into(), field_type: FieldType::F64, nullable: false, ..Default::default() },
            ],
        };
        assert_eq!(a, b, "Struct 比较忽略 nullable 修饰（简化比较契约）");

        let c = FieldType::Struct {
            fields: vec![
                FieldDef { name: "z".into(), field_type: FieldType::F64, ..Default::default() },
            ],
        };
        assert_ne!(a, c, "字段名不同必须不等");
    }

    #[test]
    fn cross_variant_types_never_equal() {
        assert_ne!(FieldType::I64, FieldType::F64);
        assert_ne!(FieldType::Date, FieldType::Timestamp, "语义独立类型不得混等");
        assert_ne!(FieldType::Uuid, FieldType::Serial);
        assert_ne!(FieldType::String, FieldType::Bytes);
    }

    // ── FieldDef 默认值与 serde default 契约 ────────────────────

    #[test]
    fn field_def_defaults() {
        let d = FieldDef::default();
        assert!(d.name.is_empty());
        assert_eq!(d.field_type, FieldType::String);
        assert!(!d.primary_key);
        assert!(d.nullable, "默认可空");
        assert!(!d.sensitive);
        assert!(!d.hidden);
        assert!(d.default.is_none());
        assert!(!d.indexed);
        assert!(!d.zone_map);
        assert!(!d.embed);
        assert!(d.max_length.is_none());
    }

    #[test]
    fn field_def_optional_flags_default_on_deserialize() {
        // 最小 JSON：只给 name/field_type，其余 serde(default) 兜底
        let json = serde_json::json!({"name": "age", "field_type": "i64"});
        let f: FieldDef = serde_json::from_value(json).unwrap();
        assert_eq!(f.name, "age");
        assert_eq!(f.field_type, FieldType::I64);
        assert!(!f.primary_key);
        // ⚠️ 语义怪点钉死：serde(default) 走 bool::default()=false（NOT NULL），
        // 与 FieldDef::default() 的 nullable=true 不一致——JSON 定义的字段
        // 缺省为必填，Rust 构造的缺省为可空。改此断言前先改 wire 语义。
        assert!(!f.nullable);
        assert!(f.max_length.is_none());
    }

    #[test]
    fn field_def_flags_roundtrip() {
        let f = FieldDef {
            name: "phone".into(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: false,
            sensitive: true,
            hidden: false,
            default: None,
            default_expr: None,
            indexed: true,
            zone_map: false,
            json_gin: false,
            embed: false,
            max_length: Some(11),
            auto_increment: false,
            narrow_float: false,
            range_text: false,
            narrow_int_bits: 0,
        };
        let v = serde_json::to_value(&f).unwrap();
        let back: FieldDef = serde_json::from_value(v).unwrap();
        assert!(back.sensitive, "sensitive 必须往返保留");
        assert!(back.indexed, "indexed 必须往返保留");
        assert_eq!(back.max_length, Some(11));
        assert!(!back.nullable);
        assert!(!back.auto_increment, "auto_increment serde(default) 往返");
    }
}
