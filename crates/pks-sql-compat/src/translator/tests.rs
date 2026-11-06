use super::*;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

fn first_stmt(sql: &str) -> Statement {
    Parser::parse_sql(&GenericDialect {}, sql)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
}

fn translate_ok(sql: &str) -> DsqpRequest {
    translate_statement_to_dsqp(first_stmt(sql)).unwrap()
}

fn translate_err(sql: &str) -> String {
    translate_statement_to_dsqp(first_stmt(sql)).unwrap_err()
}

fn dbg_ft(ft: &crate::entity::field::FieldType) -> String {
    format!("{ft:?}")
}

/// CAST(1 AS <ty>) → 取真实 DataType 走映射（避免手工构造带参变体）
fn cast_ft(ty_sql: &str) -> Result<crate::entity::field::FieldType, String> {
    let Statement::Query(q) = first_stmt(&format!("SELECT CAST(1 AS {ty_sql})")) else {
        panic!("expected query");
    };
    let SetExpr::Select(sel) = &*q.body else {
        panic!("expected select");
    };
    let expr = match &sel.projection[0] {
        sqlparser::ast::SelectItem::UnnamedExpr(e) => e,
        _ => panic!("expected unnamed expr"),
    };
    let Expr::Cast { data_type, .. } = expr else {
        panic!("expected cast expr");
    };
    sql_data_type_to_field_type(data_type)
}

/// MySQL 方言 CREATE TABLE 首列类型（ENUM/UNSIGNED/BLOB 等 MySQL 系类型）
fn mysql_ddl_ft(sql: &str) -> crate::entity::field::FieldType {
    match Parser::parse_sql(&sqlparser::dialect::MySqlDialect {}, sql)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
    {
        Statement::CreateTable(ct) => {
            sql_data_type_to_field_type(&ct.columns[0].data_type).unwrap()
        }
        _ => panic!("expected create table"),
    }
}

/// 指定方言的 CREATE TABLE 首列类型（D10：ARRAY/STRUCT 括号形态按方言能力面分流）
fn ddl_ft_with(
    sql: &str,
    dialect: &dyn sqlparser::dialect::Dialect,
) -> Result<crate::entity::field::FieldType, String> {
    match Parser::parse_sql(dialect, sql)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
    {
        Statement::CreateTable(ct) => sql_data_type_to_field_type(&ct.columns[0].data_type),
        _ => panic!("expected create table"),
    }
}

/// GenericDialect CREATE TABLE 首列类型（ARRAY<>/[] 后缀 / STRUCT<> 尖括号形）
fn generic_ddl_ft(sql: &str) -> Result<crate::entity::field::FieldType, String> {
    ddl_ft_with(sql, &GenericDialect {})
}

/// 回归（plan54 D10，2026-09-22）：VECTOR/ARRAY/STRUCT 的 SQL DDL 入口。
/// 此前三类落 `_ => Err`（"暂未映射"）→ CREATE TABLE 建不出，向量/嵌套
/// 列只能走 DSQP schema API。存储层 enc 12/13/14 帧读写 + 值层
/// TypedColumn::Vector/List/Struct + Arrow 桥全就绪，本测试钉死 DDL 门面
/// 映射；错误面（缺参/非法 dim/裸 ARRAY）同步锚定。
#[test]
fn test_type_map_vector_array_struct_ddl() {
use crate::entity::field::FieldType;
use sqlparser::ast::DataType as Dt;

// ── VECTOR(dim)：Custom(name, modifiers) 匹配（先例 YEAR/FIXED）──
assert_eq!(
    dbg_ft(&generic_ddl_ft("create table t (v vector(128))").unwrap()),
    "Vector { dim: 128 }"
);
assert_eq!(
    dbg_ft(&generic_ddl_ft("create table t (v VECTOR(3))").unwrap()),
    "Vector { dim: 3 }",
    "大小写不敏感"
);
// 错误面：缺参 / 非法值 / 零维 / 超 u16 域
assert!(
    generic_ddl_ft("create table t (v vector)")
        .unwrap_err()
        .contains("VECTOR"),
    "裸 VECTOR 缺 dim 应报错"
);
assert!(generic_ddl_ft("create table t (v vector(abc))").is_err());
assert!(generic_ddl_ft("create table t (v vector(0))").is_err());
assert!(generic_ddl_ft("create table t (v vector(99999))").is_err());

// ── ARRAY<INT> / INT[]：sqlparser 原生 Array 变体，两种括号形态 ──
assert_eq!(
    dbg_ft(&generic_ddl_ft("create table t (a array<int>)").unwrap()),
    "Array { element_type: I64, length: None }"
);
// INT[10] 定长语义 → length
assert_eq!(
    dbg_ft(&generic_ddl_ft("create table t (a int[10])").unwrap()),
    "Array { element_type: I64, length: Some(10) }"
);
// 嵌套递归：ARRAY<ARRAY<INT>> 走同一映射
assert_eq!(
    dbg_ft(&generic_ddl_ft("create table t (a array<array<int>>)").unwrap()),
    "Array { element_type: Array { element_type: I64, length: None }, length: None }"
);
// 递归错误传播：元素类型未映射 → 整体报错（不静默降级）
assert!(generic_ddl_ft("create table t (a array<vector>)").is_err());
// 裸 ARRAY 两层拒绝：
// ① 文本层——GenericDialect 不支持无元素类型的 ARRAY（探针实证：parse
//    直接报 "Expected: <"），ddl_ft_with 内部 unwrap parse 不可用；
// ② AST 层——手工构造 ArrayElemTypeDef::None 测映射层错误消息。
assert!(Parser::parse_sql(&GenericDialect {}, "create table t (a array)").is_err());
let bare = sql_data_type_to_field_type(&Dt::Array(sqlparser::ast::ArrayElemTypeDef::None));
assert!(bare.unwrap_err().contains("元素类型"));

// ── STRUCT：尖括号形（GenericDialect）/ 括号形（DuckDB 方言）──
let st = generic_ddl_ft("create table t (s struct<a int, b varchar(10)>)").unwrap();
match st {
    FieldType::Struct { fields } => {
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name, "a");
        assert!(matches!(fields[0].field_type, FieldType::I64));
        assert_eq!(fields[1].name, "b");
        assert!(matches!(fields[1].field_type, FieldType::String));
    }
    other => panic!("expected Struct, got {other:?}"),
}
let st2 = ddl_ft_with(
    "create table t (s struct(x double, y double))",
    &sqlparser::dialect::DuckDbDialect {},
)
.unwrap();
assert!(
    matches!(&st2, FieldType::Struct { fields } if fields.len() == 2
        && matches!(fields[1].field_type, FieldType::F64)),
    "DuckDB 括号形 STRUCT"
);
// 匿名位置字段 → col0/col1 占位名（enc 14 字段名节要求非空，plan46 附录 C）
let anon = sql_data_type_to_field_type(&Dt::Struct(
    vec![sqlparser::ast::StructField {
        field_name: None,
        field_type: Dt::Int(None),
        options: None,
    }],
    sqlparser::ast::StructBracketKind::Parentheses,
))
.unwrap();
assert!(
    matches!(&anon, FieldType::Struct { fields } if fields[0].name == "col0"),
    "匿名字段按序占位命名"
);
}

/// 回归（2026-09-21，plan55 外部语料兼容；BATCH-11 第一/二批）：
/// MySQL BIT/SET 类型此前落入 `_ => Err` 分支 → CREATE TABLE 报"暂未映射"
/// → 表建不出 → 后续语句 table not found 级联。
/// 第一批 BIT→String；第二批一度试 BIT→I64（数字语义对齐 MySQL），
/// 但触发 bitcask fast_scan.rs:287 V3 位 packed 协议 shift overflow，
/// 回退到 Bytes（位串字节序列；fast_scan 走 V2 Bytes 路径稳定）。
#[test]
fn test_type_map_mysql_bit_set_family() {
// MySQL 方言真实解析路径（BIT(n)/SET('a','b') 仅 MySQL 方言可解析）
assert_eq!(
    dbg_ft(&mysql_ddl_ft("create table t1 (a bit)")),
    "Bytes",
    "MySQL BIT 无参形态"
);
assert_eq!(
    dbg_ft(&mysql_ddl_ft("create table t1 (a bit(8))")),
    "Bytes",
    "MySQL BIT(8) 带参形态"
);
assert_eq!(
    dbg_ft(&mysql_ddl_ft("create table t1 (a set('x','y'))")),
    // BATCH-147 收口批（2026-11-06）：BATCH-68 给 Enum 加 is_set 字段后
    // Debug 快照未同步（功能正确——SET 映射产 is_set:true 是 type_map:137
    // 的既定行为；此断言滞后红挂多日）
    "Enum { values: [\"x\", \"y\"], is_set: true }",
    "MySQL SET 多值枚举"
);
// PG 方言 BIT（BitVarying/VarBit 变体直接构造）
use sqlparser::ast::DataType as Dt;
assert_eq!(
    dbg_ft(&sql_data_type_to_field_type(&Dt::BitVarying(Some(4))).unwrap()),
    "Bytes"
);
assert_eq!(
    dbg_ft(&sql_data_type_to_field_type(&Dt::VarBit(None)).unwrap()),
    "Bytes"
);
// TINYINT / YEAR（BATCH-11 第二批）已映射 → Ok(I64)
    assert_eq!(dbg_ft(&cast_ft("TINYINT").unwrap()), "I64");
    assert_eq!(dbg_ft(&cast_ft("YEAR").unwrap()), "I64");
    // BIT v2 回归：first_batch（PG BIT VARYING） → Bytes
    assert_eq!(dbg_ft(&cast_ft("BIT VARYING(4)").unwrap()), "Bytes");
}

/// 回归（BATCH-14，2026-09-21）：GEOMETRY 族 / FIXED Custom 类型映射。
/// 此前落 `_ => Err`（"暂未映射"）→ CREATE 失败 → gis-rtree / fk_datatypes
/// 全文件 table not found 级联。GEOMETRY 族→Bytes（WKB 原始字节），
/// FIXED→String（DECIMAL 同义词、精度缺席降级）。
#[test]
fn test_type_map_geometry_fixed_custom() {
    for ty in ["GEOMETRY", "POINT", "LINESTRING", "POLYGON"] {
        assert_eq!(
            dbg_ft(&mysql_ddl_ft(&format!("create table t1 (g {ty} not null)"))),
            "Bytes",
            "{ty} 应映射 Bytes"
        );
    }
    assert_eq!(
        dbg_ft(&mysql_ddl_ft("create table t1 (c FIXED not null)")),
        "String",
        "FIXED 应映射 String"
    );
    // 未知 Custom 兜底 String（plan71 解锁⑱ 045d255df 有意变更：文本同构
    // 承载 DDL-插值-查询全链，解锁级联语料 544 条；原"显式报错"断言随之
    // 过时——BATCH-147 收口批同步）
    assert!(cast_ft("UNKNOWN_TYPE_XYZ").is_ok());
    assert_eq!(dbg_ft(&cast_ft("UNKNOWN_TYPE_XYZ").unwrap()), "String");
}

/// 回归（BATCH-11，2026-09-21）：parse_sql 三级 fallback + 分区剥离链。
/// MySQL PARTITION BY DDL 此前 tokenize 成功但语法失败 → `?` 直接传播，
/// MySQL/Generic fallback 从未生效 → stmt=None 落 DF → DF 同样拒收 →
/// 表建不出 → 后续语句 table not found 级联（partition_pruning 等语料
/// 文件 43+ 条/文件 实锤）。四级降级后：
/// - KEY/HASH 简单形态：Generic 直接解析（partition_by 字段进 AST）
/// - RANGE/LIST + 分区定义列表：strip_partition_clause 剥离后解析
#[test]
fn test_parse_sql_partition_ddl_fallback() {
    // 简单形态：Generic 级接住
    let stmts = crate::parser::parse_sql("create table t1 (a int) partition by key (a)")
        .expect("KEY 形态应经 fallback 解析成功");
    assert!(matches!(stmts[0], Statement::CreateTable(_)));

    // 带分区定义列表：剥离降级后解析
    let stmts = crate::parser::parse_sql(
        "create table t1 (a int) partition by range (a) (partition p0 values less than (1))",
    )
    .expect("RANGE+分区列表形态应经剥离降级解析成功");
    match &stmts[0] {
        Statement::CreateTable(ct) => {
            assert_eq!(ct.columns.len(), 1, "列定义在剥离后必须保留");
            assert!(
                ct.partition_by.is_none(),
                "分区子句剥离后 AST 不应含 partition_by"
            );
        }
        _ => panic!("expected create table"),
    }

    // 纯 SELECT 正常解析路径不受降级链影响
    assert!(crate::parser::parse_sql("select * from t").is_ok());
}

/// strip_partition_clause 单元：括号深度感知——列定义内的 `partition`
/// 字样（列名）不误剥；顶层 PARTITION BY 截断到尾。
#[test]
fn test_strip_partition_clause_depth_aware() {
    use crate::parser::strip_partition_clause;
    // 顶层分区子句：截断
    let s = strip_partition_clause(
        "create table t1 (a int, b int) partition by range (a) (partition p0 values less than (1))",
    )
    .expect("应剥离");
    assert!(s.to_lowercase().contains("partition by") == false);
    assert!(s.contains("b int)"), "列定义完整保留: {s}");

    // 列名含 partition：不剥（深度 > 0）——返回 None（顶层无 PARTITION BY 词组）
    assert!(
        strip_partition_clause("create table t1 (partition int)").is_none(),
        "列定义内的 partition 字样不误剥"
    );

    // 非 CREATE TABLE：None
    assert!(strip_partition_clause("select 1 partition by x").is_none());
}

#[test]
fn test_type_map_int_family() {
    for sql in ["INT", "INTEGER", "BIGINT", "SMALLINT"] {
        assert_eq!(dbg_ft(&cast_ft(sql).unwrap()), "I64", "ty={sql}");
    }
    // 无参单变体直接构造；带参变体 Int2/Int4/Int8 传 None
    use sqlparser::ast::DataType as Dt;
    for dt in [
        Dt::Int2(None),
        Dt::Int4(None),
        Dt::Int8(None),
        Dt::Int16,
        Dt::Int32,
        Dt::Int64,
    ] {
        assert_eq!(dbg_ft(&sql_data_type_to_field_type(&dt).unwrap()), "I64");
    }
}

#[test]
fn test_type_map_float_family() {
    for sql in ["DOUBLE", "REAL", "FLOAT", "DOUBLE PRECISION"] {
        assert_eq!(dbg_ft(&cast_ft(sql).unwrap()), "F64", "ty={sql}");
    }
    use sqlparser::ast::DataType as Dt;
    for dt in [Dt::Float4, Dt::Float8, Dt::Float64, Dt::DoublePrecision] {
        assert_eq!(dbg_ft(&sql_data_type_to_field_type(&dt).unwrap()), "F64");
    }
}

/// plan54 D2（2026-09-22）：TIME 独立映射 FieldType::Time，不再归并 Timestamp
#[test]
fn test_type_map_time_not_timestamp() {
    assert_eq!(dbg_ft(&cast_ft("TIME").unwrap()), "Time");
    // 带精度形态 TIME(6) 同臂
    assert_eq!(dbg_ft(&cast_ft("TIME(6)").unwrap()), "Time");
    // TIMESTAMP 族回归：仍 Timestamp（未被误伤）
    assert_eq!(dbg_ft(&cast_ft("TIMESTAMP").unwrap()), "Timestamp");
    assert_eq!(dbg_ft(&cast_ft("DATETIME").unwrap()), "Timestamp");
}

/// plan54 D11①（2026-09-22）：INTERVAL → 原生 Interval 变体（leading_field
/// slug 化、second_precision 透传封顶 9）
#[test]
fn test_type_map_interval_native() {
    use sqlparser::ast::DataType as Dt;
    // 裸 INTERVAL：全域
    assert_eq!(
        dbg_ft(&sql_data_type_to_field_type(&Dt::Interval { fields: None, precision: None }).unwrap()),
        r#"Interval { leading_field: None, second_precision: None }"#
    );
    // INTERVAL YEAR TO MONTH：限定域 slug
    assert_eq!(
        dbg_ft(&sql_data_type_to_field_type(&Dt::Interval {
            fields: Some(sqlparser::ast::IntervalFields::YearToMonth),
            precision: None,
        }).unwrap()),
        r#"Interval { leading_field: Some("year_to_month"), second_precision: None }"#
    );
    // CAST 路径：INTERVAL SECOND(3)
    let ft = cast_ft("INTERVAL SECOND(3)").unwrap();
    match ft {
        crate::entity::field::FieldType::Interval { leading_field, second_precision } => {
            assert_eq!(leading_field.as_deref(), Some("second"));
            assert_eq!(second_precision, Some(3));
        }
        other => panic!("expected Interval, got {other:?}"),
    }
}

/// plan54 D11②（2026-09-22）：四个同义词臂补齐
#[test]
fn test_type_map_synonym_arms() {
    use sqlparser::ast::DataType as Dt;
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::RealUnsigned).unwrap()), "F64");
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Float32).unwrap()), "F64");
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Bytes(None)).unwrap()), "Bytes");
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::CharLargeObject(None)).unwrap()), "String");
}

#[test]
fn test_type_map_scalar_kinds() {
    use sqlparser::ast::DataType as Dt;
    // BOOLEAN 走 CAST；Bool 单变体直接构造
    assert_eq!(dbg_ft(&cast_ft("BOOLEAN").unwrap()), "Bool");
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Bool).unwrap()), "Bool");
    assert_eq!(dbg_ft(&cast_ft("DATE").unwrap()), "Date");
    assert_eq!(dbg_ft(&cast_ft("TIMESTAMP").unwrap()), "Timestamp");
    assert_eq!(dbg_ft(&cast_ft("VARCHAR(50)").unwrap()), "String");
    assert_eq!(dbg_ft(&cast_ft("CHAR(2)").unwrap()), "String");
    assert_eq!(dbg_ft(&cast_ft("TEXT").unwrap()), "String");
    // 单变体：Text 族 / 二进制 Bytea / JSON→String / JSONB / Uuid
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Text).unwrap()), "String");
    assert_eq!(
        dbg_ft(&sql_data_type_to_field_type(&Dt::TinyText).unwrap()),
        "String"
    );
    assert_eq!(
        dbg_ft(&sql_data_type_to_field_type(&Dt::Bytea).unwrap()),
        "Bytes"
    );
    assert_eq!(
        dbg_ft(&sql_data_type_to_field_type(&Dt::JSON).unwrap()),
        "String"
    );
    assert_eq!(
        dbg_ft(&sql_data_type_to_field_type(&Dt::JSONB).unwrap()),
        "String"
    );
    assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Uuid).unwrap()), "Uuid");
}

#[test]
fn test_type_map_decimal_variants() {
    use sqlparser::ast::DataType as Dt;
    // 无精度 → 默认 38/0；Precision(p) → p/0；PrecisionAndScale → 保留；负 scale 钳 0
    let cases: [(Dt, &str); 6] = [
        (Dt::Decimal(ExactNumberInfo::None), "Decimal { precision: 38, scale: 0 }"),
        (Dt::Numeric(ExactNumberInfo::Precision(12)), "Decimal { precision: 12, scale: 0 }"),
        (
            Dt::Decimal(ExactNumberInfo::PrecisionAndScale(10, 2)),
            "Decimal { precision: 10, scale: 2 }",
        ),
        (
            Dt::Dec(ExactNumberInfo::PrecisionAndScale(10, -1)),
            "Decimal { precision: 10, scale: 0 }",
        ),
        // MySQL 允许 DECIMAL(0,11)（p=0）；translator 原样保留，Arrow 层见 arrow_conv.rs
        // 边界守卫（p<1 → 降级 Utf8，不 panic）
        (
            Dt::Decimal(ExactNumberInfo::PrecisionAndScale(0, 11)),
            "Decimal { precision: 0, scale: 11 }",
        ),
        (Dt::BigDecimal(ExactNumberInfo::None), "Decimal { precision: 38, scale: 0 }"),
    ];
    for (dt, want) in cases {
        assert_eq!(dbg_ft(&sql_data_type_to_field_type(&dt).unwrap()), want);
    }
}

#[test]
fn test_type_map_enum_and_unsigned_mysql() {
    // ENUM('a','b') → Enum{values:[a,b], is_set:false}（BATCH-68 加字段后 Debug 快照同步）
    let ft = mysql_ddl_ft("CREATE TABLE t (c ENUM('a','b'))");
    assert_eq!(dbg_ft(&ft), "Enum { values: [\"a\", \"b\"], is_set: false }");
    // 无符号整族 → 仍 I64
    let ft = mysql_ddl_ft("CREATE TABLE t (c BIGINT UNSIGNED)");
    assert_eq!(dbg_ft(&ft), "I64");
    // MySQL BLOB / VARBINARY → Bytes
    assert_eq!(dbg_ft(&mysql_ddl_ft("CREATE TABLE t (c BLOB)")), "Bytes");
    assert_eq!(dbg_ft(&mysql_ddl_ft("CREATE TABLE t (c VARBINARY(10))")), "Bytes");
}

#[test]
fn test_type_map_unmapped_err() {
    // 未映射类型 → Err（响亮报错契约不变）。原用 INTERVAL 验证，plan54
    // D11①（2026-09-22）已映射为原生 Interval 变体——换 TsVector（PG
    // 全文检索，§2.1a ④类显式拒绝名单）继续锚定"未映射=响亮报错"
    assert!(cast_ft("TSVECTOR").is_err());
    let err = cast_ft("TSVECTOR").unwrap_err();
    assert!(err.contains("暂未映射"), "actual: {err}");
    // INTERVAL 映射回归：Ok(Interval)（D11①）
    assert!(cast_ft("INTERVAL").is_ok());
    // TINYINT / YEAR（BATCH-11 第二批）已映射 → Ok(I64)
    assert_eq!(dbg_ft(&cast_ft("TINYINT").unwrap()), "I64");
    assert_eq!(dbg_ft(&cast_ft("YEAR").unwrap()), "I64");
    // PG BIT 变体（BATCH-11 回退到 Bytes 语义，避开 bitcask V3 shift overflow）
    assert_eq!(dbg_ft(&cast_ft("BIT VARYING(4)").unwrap()), "Bytes");
}

#[test]
fn test_select_full_pipeline() {
    let req = translate_ok(
        "SELECT name, age FROM users WHERE age > 18 ORDER BY age DESC, id LIMIT 5 OFFSET 3",
    );
    assert!(matches!(req.operation, DsqpOperation::Select));
    assert_eq!(req.table, "users");
    assert_eq!(req.filters.get("age"), Some(&serde_json::json!({"$gt": 18})));
    assert_eq!(
        req.fields.get("users"),
        Some(&vec!["name".to_string(), "age".to_string()])
    );
    let p = req.pagination.expect("pagination");
    assert_eq!((p.limit, p.offset), (5, 3));
    assert_eq!(req.order_by.len(), 2);
    assert_eq!(req.order_by[0].field, "age");
    assert!(matches!(req.order_by[0].direction, SortDirection::Desc));
    assert_eq!(req.order_by[1].field, "id");
    assert!(matches!(req.order_by[1].direction, SortDirection::Asc));
}

#[test]
fn test_select_star_and_mixed_projection() {
    // 纯 *：fields 留空（走全表扫）
    let req = translate_ok("SELECT * FROM t");
    assert!(req.fields.is_empty());
    assert!(req.pagination.is_none());
    assert!(req.order_by.is_empty());
    // * 混具体列：只下推具体列
    let req = translate_ok("SELECT *, age FROM t");
    assert_eq!(req.fields.get("t"), Some(&vec!["age".to_string()]));
}

#[test]
fn test_select_alias_and_qualified() {
    // 别名投影现行契约：带 AS 别名的投影**整条 Err 交 DataFusion**
    //（"DSQP 行键无别名语义"——与表达式投影路由修复同族：静默丢弃别名/
    // 下推原始列曾致 SLT 反噬，现显式拒绝由 DF 保证投影序与命名）
    let err = translate_err("SELECT t.age AS a, t.name FROM t");
    assert!(err.contains("别名") && err.contains("DataFusion"), "别名投影显式拒绝：{err}");
    // 无别名限定列仍走 DSQP 下推
    let req = translate_ok("SELECT t.age, t.name FROM t");
    assert_eq!(
        req.fields.get("t"),
        Some(&vec!["t.age".to_string(), "t.name".to_string()])
    );
}

#[test]
fn test_insert_single_row() {
    let req = translate_ok("INSERT INTO users (name, age) VALUES ('bob', 30)");
    assert!(matches!(req.operation, DsqpOperation::Insert));
    assert_eq!(req.table, "users");
    assert_eq!(
        req.data,
        serde_json::json!({"name": "bob", "age": 30})
    );
}

#[test]
fn test_insert_multi_row_bulk() {
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y')");
    assert!(matches!(req.operation, DsqpOperation::BulkInsert));
    assert_eq!(
        req.data,
        serde_json::json!([{"a": 1, "b": "x"}, {"a": 2, "b": "y"}])
    );
}

#[test]
fn test_insert_qualified_table_takes_leaf() {
    // insert_table_name 取末段（db.users → users）
    let req = translate_ok("INSERT INTO db.users (a) VALUES (1)");
    assert_eq!(req.table, "users");
}

// ══ BATCH-13 第十批：MySQL 字面量 INSERT 不再静默变 NULL ══
// 根因回归：extract_expr_value 原先只认 Number/String/Boolean，hex/带类型
// 字符串/位串字面量落 Ok(None)，extract_values_from_query 把 None 映射成
// json!(null) → INSERT 整列静默写 NULL（PK 列报 "Primary key cannot be
// NULL"，普通列静默丢值）。以下用例钉住翻译产物 JSON 的真实取值。

#[test]
fn test_insert_hex_literal_not_null() {
    // ctype_ujis_ucs2.slt:46 的 PK 列实锤形态：insert into t1 (ujis, name)
    // VALUES (0x00, 'U+0000 NULL') —— MySQL 语义 0x00 是 1 字节二进制串。
    let req = translate_ok("INSERT INTO t1 (ujis, name) VALUES (0x41, 'probe')");
    assert_eq!(
        req.data,
        serde_json::json!({"ujis": "A", "name": "probe"}),
        "0x41 应解码为 A，不得为 null"
    );
    // X'..' 形态同口径（sqlparser 统一成 HexStringLiteral）
    let req = translate_ok("INSERT INTO t1 (a, b) VALUES (X'42', 'x')");
    assert_eq!(req.data, serde_json::json!({"a": "B", "b": "x"}));
}

#[test]
fn test_insert_typed_string_literal_not_null() {
    // range_types.slt:49/124/199/280 的 PK 列形态（TIME/DATE/TIMESTAMP 字面量）
    let req = translate_ok("INSERT INTO t1 (pk) VALUES (TIME'01:00:00')");
    assert_eq!(
        req.data,
        serde_json::json!({"pk": "01:00:00"}),
        "TIME'..' 应取内层字符串，不得为 null"
    );
    let req = translate_ok("INSERT INTO t1 (pk) VALUES (DATE'2020-01-31')");
    assert_eq!(req.data, serde_json::json!({"pk": "2020-01-31"}));
}

#[test]
fn test_insert_bit_string_literal_not_null() {
    // archive_bitfield.slt:7 的 b'111...' 形态（BIT 列已映射 String 存储）
    let req = translate_ok("INSERT INTO t1 (b) VALUES (b'101')");
    assert_eq!(
        req.data,
        serde_json::json!({"b": "101"}),
        "b'..' 应保留数字串，不得为 null"
    );
}

#[test]
fn test_insert_explicit_null_still_null() {
    // 显式 NULL 仍落 null（既有语义不变）
    let req = translate_ok("INSERT INTO t1 (a, b) VALUES (NULL, 'x')");
    assert_eq!(req.data, serde_json::json!({"a": null, "b": "x"}));
}

#[test]
fn test_insert_no_columns_schema_alignment() {
    // 无列清单 + schema 回调：用户列对位（_pks_ 前缀系统列被过滤）
    let seen = std::cell::RefCell::new(Vec::new());
    let schema = |t: &str| -> Option<Vec<String>> {
        seen.borrow_mut().push(t.to_string());
        Some(vec!["_pks_id".to_string(), "a".to_string(), "b".to_string()])
    };
    let stmt = first_stmt("INSERT INTO t VALUES (1, 'x')");
    let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
    assert_eq!(seen.borrow().as_slice(), ["t"]);
    assert_eq!(req.data, serde_json::json!({"a": 1, "b": "x"}));
}

#[test]
fn test_insert_no_columns_trailing_columns_take_defaults() {
    // 无列清单 + VALUES 少于用户列：只对位前 N 列，缺列由 executor 的
    // DEFAULT 填充层补齐（PG 语义；fast_default.slt 实锚：两列表
    // `INSERT INTO T VALUES (1)` 两行批量同形）。
    let schema = |_: &str| -> Option<Vec<String>> {
        Some(vec!["pk".to_string(), "c_int".to_string()])
    };
    let stmt = first_stmt("INSERT INTO t VALUES (1)");
    let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
    assert_eq!(
        req.data,
        serde_json::json!({"pk": 1}),
        "缺列不得在 translator 侧补 null/默认字面量，交给引擎 DEFAULT 层"
    );

    // 多行同样只对位前 N 列
    let stmt = first_stmt("INSERT INTO t VALUES (1), (2)");
    let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
    assert_eq!(
        req.data,
        serde_json::json!([{"pk": 1}, {"pk": 2}])
    );
}

#[test]
fn test_insert_default_values_row() {
    // INSERT ... DEFAULT VALUES：source 为 None → 空 data，整行交给引擎
    // DEFAULT 填充层（BATCH-98）。
    let schema = |_: &str| -> Option<Vec<String>> {
        Some(vec!["a".to_string(), "b".to_string()])
    };
    let stmt = first_stmt("INSERT INTO t DEFAULT VALUES");
    let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
    // `{}` 会被 data_array() 判为零行，故用单元素空对象数组表达"一行零显式列"
    assert_eq!(req.data, serde_json::json!([{}]));
}

#[test]
fn test_insert_explicit_default_keyword_omits_column() {
    // VALUES 内显式 DEFAULT = 该列取列默认值（省略该列）；显式 NULL 仍落
    // null（两者语义不同，不得混同）。
    let schema = |_: &str| -> Option<Vec<String>> {
        Some(vec!["a".to_string(), "b".to_string()])
    };
    for sql in [
        "INSERT INTO t VALUES (1, DEFAULT)",
        "INSERT INTO t (a, b) VALUES (1, DEFAULT)",
    ] {
        let stmt = first_stmt(sql);
        let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
        assert_eq!(req.data, serde_json::json!({"a": 1}), "sql: {sql}");
    }

    let stmt = first_stmt("INSERT INTO t VALUES (1, NULL)");
    let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
    assert_eq!(req.data, serde_json::json!({"a": 1, "b": null}));
}

#[test]
fn test_insert_no_columns_mismatch_or_absent_schema() {
    // schema 列数与 VALUES 不匹配 → Err（不静默吞数据）
    let stmt = first_stmt("INSERT INTO t VALUES (1, 'x')");
    let err = translate_statement_to_dsqp_with_schema(stmt, &|_| {
        Some(vec!["a".to_string()])
    })
    .unwrap_err();
    assert!(err.contains("无列清单"), "actual: {err}");
    // 无 schema → Err
    let stmt = first_stmt("INSERT INTO t VALUES (1, 'x')");
    assert!(translate_statement_to_dsqp_with_schema(stmt, &|_| None).is_err());
}

#[test]
fn test_insert_select_source_unsupported() {
    let err = translate_err("INSERT INTO t (a) SELECT 1");
    assert_eq!(err, "INSERT-SELECT not yet supported");
}

#[test]
fn test_insert_row_limit_boundary() {
    let values = |n: usize| {
        format!(
            "INSERT INTO t (a) VALUES {}",
            (0..n).map(|_| "(1)").collect::<Vec<_>>().join(",")
        )
    };
    // 恰好 65536 行放行（杀 >= 变异）；65537 行拒绝
    assert!(translate_statement_to_dsqp(first_stmt(&values(65536))).is_ok());
    let err = translate_statement_to_dsqp(first_stmt(&values(65537))).unwrap_err();
    assert!(err.contains("exceeds limit"), "actual: {err}");
}

#[test]
fn test_update_basic_and_qualified_table() {
    let req = translate_ok("UPDATE users SET name = 'x', age = 5 WHERE id = 1");
    assert!(matches!(req.operation, DsqpOperation::Update));
    assert_eq!(req.table, "users");
    assert_eq!(req.data, serde_json::json!({"name": "x", "age": 5}));
    assert_eq!(req.filters.get("id"), Some(&serde_json::json!(1)));
    // UPDATE 的表名保留全限定（与 INSERT 取末段不同——按实际行为断言）
    let req = translate_ok("UPDATE db.users SET a = 1 WHERE b = 2");
    assert_eq!(req.table, "db.users");
}

#[test]
fn test_update_delete_without_where_rejected() {
    // 无 WHERE 的 UPDATE/DELETE 一律拒绝（防全表误伤）
    assert!(translate_err("UPDATE t SET a = 1").contains("WHERE"));
    assert!(translate_err("DELETE FROM t").contains("WHERE"));
}

#[test]
fn test_delete_basic() {
    let req = translate_ok("DELETE FROM users WHERE id = 1");
    assert!(matches!(req.operation, DsqpOperation::Delete));
    assert_eq!(req.table, "users");
    assert_eq!(req.filters.get("id"), Some(&serde_json::json!(1)));
}

#[test]
fn test_update_set_null_is_preserved() {
    // P2x 回归（UPDATE SET x = NULL 静默丢赋值）：原实现 extract_expr_value
    // 对 NULL 返回 Ok(None) 被 `if let Some` 丢弃——SET note = NULL 报成功
    // 但字段不变。修复后 NULL 字面量必须显式落到 data。
    let req = translate_ok("UPDATE users SET note = NULL WHERE id = 1");
    assert_eq!(req.data.get("note"), Some(&serde_json::Value::Null));

    // 混合赋值：NULL 与常量共存，各自落位
    let req = translate_ok("UPDATE users SET note = NULL, age = 5 WHERE id = 1");
    assert_eq!(req.data.get("note"), Some(&serde_json::Value::Null));
    assert_eq!(req.data.get("age"), Some(&serde_json::json!(5)));
}

#[test]
fn test_update_set_non_constant_expression_errors() {
    // P2x 回归（半更新比报错更危险）：非常量表达式（列引用/运算）从静默
    // 丢赋值改为显式报错。
    let err = translate_err("UPDATE users SET a = b WHERE id = 1");
    assert!(
        err.contains("only literal values") || err.contains("non-constant"),
        "unexpected error: {err}"
    );
    let err = translate_err("UPDATE users SET a = 1 + 2 WHERE id = 1");
    assert!(
        err.contains("only literal values") || err.contains("non-constant"),
        "unexpected error: {err}"
    );
}

#[test]
fn test_insert_column_count_mismatch_rejected() {
    // P2x 回归（静默丢值/补空）：显式列清单下表达式数≠列数必须报错
    // （PG："INSERT has more/fewer expressions than target columns"）。
    let err = translate_err("INSERT INTO t (a, b, c) VALUES (1, 2)");
    assert!(
        err.contains("expressions") && err.contains("target columns"),
        "unexpected error: {err}"
    );
    let err = translate_err("INSERT INTO t (a, b) VALUES (1, 2, 3)");
    assert!(
        err.contains("expressions") && err.contains("target columns"),
        "unexpected error: {err}"
    );
    // 恰好相等照常通过
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2)");
    assert!(matches!(req.operation, DsqpOperation::Insert));
}

#[test]
fn test_ddl_marker_strings() {
    // 五类 DDL 返回标记串，交由 lib.rs handle_ddl_statement 分派
    let cases = [
        ("CREATE TABLE t (a INT)", "DDL_STATEMENT:CREATE_TABLE"),
        ("CREATE INDEX i ON t (a)", "DDL_STATEMENT:CREATE_INDEX"),
        ("ALTER TABLE t ADD COLUMN c INT", "DDL_STATEMENT:ALTER_TABLE"),
        ("DROP TABLE t", "DDL_STATEMENT:DROP"),
        ("TRUNCATE TABLE t", "DDL_STATEMENT:TRUNCATE"),
    ];
    for (sql, marker) in cases {
        assert_eq!(translate_err(sql), marker, "sql={sql}");
    }
    // 非 DDL 的不支持语句走通用错误
    assert!(translate_err("BEGIN").contains("unsupported SQL type"));
}

#[test]
fn test_pagination_offset_only_and_limit_clamp() {
    // 仅 OFFSET：limit 兜底 OFFSET_ONLY_LIMIT（真 bug #10：原 1_000_000
    // 被 protocol 10 万门拒；现对齐 executor 部署门 1 万，OFFSET-only
    // 查询直达分页语义，大结果集走 DF 路径）
    let req = translate_ok("SELECT * FROM t OFFSET 3");
    let p = req.pagination.expect("pagination");
    assert_eq!((p.limit, p.offset), (10_000, 3));
    // LIMIT 超上限钳位（与 protocol ABSOLUTE_MAX_LIMIT 一致）
    let req = translate_ok("SELECT * FROM t LIMIT 2000000");
    assert_eq!(req.pagination.unwrap().limit, 100_000);
    // 正常 LIMIT 单独
    let req = translate_ok("SELECT * FROM t LIMIT 7");
    assert_eq!(req.pagination.unwrap().limit, 7);
}

#[test]
fn test_order_by_unextractable_rejects() {
    // 🔴 2026-09-05 修订（SLT orderby_nosort 1810 条 mismatch 实锤）：
    // 原"解析不了的 ORDER BY 项静默过滤"会静默错序（丢首键只按次键排，
    // 输出顺序与 SQL 语义不符）。改为整条拒绝 DSQP 交 DataFusion。
    let err = translate_err("SELECT * FROM t ORDER BY COUNT(*)");
    assert!(err.contains("ORDER BY"), "实际: {err}");
    // 未知键 + 已知键混合：任一键解析不了 → 整条拒绝（不能部分排序）
    let err = translate_err("SELECT * FROM t ORDER BY COUNT(*), id DESC");
    assert!(err.contains("ORDER BY"), "实际: {err}");
}

// ── #54 行级 upsert SQL 翻译 ──
use pks_common::protocol_types::request::UpsertClause;
use std::collections::HashMap as StdHashMap;

/// 把 `{"k": v}` 形式的 serde_json::Value 转成 `HashMap<String, Value>`（UpsertClause::Update 的实际类型）。
fn upsert_map(pairs: serde_json::Value) -> StdHashMap<String, serde_json::Value> {
    pairs
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[test]
fn test_upsert_replace_into() {
    let req = translate_ok("REPLACE INTO t (a, b) VALUES (1, 2)");
    assert!(matches!(req.operation, DsqpOperation::Upsert), "op={:?}", req.operation);
    assert_eq!(req.upsert, Some(UpsertClause::Replace));
    assert_eq!(req.data, serde_json::json!({"a": 1, "b": 2}));
}

#[test]
fn test_upsert_insert_or_replace() {
    let req = translate_ok("INSERT OR REPLACE INTO t (a, b) VALUES (1, 2)");
    assert!(matches!(req.operation, DsqpOperation::Upsert));
    assert_eq!(req.upsert, Some(UpsertClause::Replace));
}

#[test]
fn test_upsert_insert_or_ignore() {
    let req = translate_ok("INSERT OR IGNORE INTO t (a, b) VALUES (1, 2)");
    assert!(matches!(req.operation, DsqpOperation::Upsert));
    assert_eq!(req.upsert, Some(UpsertClause::DoNothing));
}

#[test]
fn test_upsert_on_conflict_do_nothing() {
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2) ON CONFLICT (a) DO NOTHING");
    assert!(matches!(req.operation, DsqpOperation::Upsert));
    assert_eq!(req.upsert, Some(UpsertClause::DoNothing));
}

#[test]
fn test_upsert_on_conflict_do_update_literal() {
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2) ON CONFLICT (a) DO UPDATE SET b = 3");
    assert!(matches!(req.operation, DsqpOperation::Upsert));
    assert_eq!(req.upsert, Some(UpsertClause::Update(upsert_map(serde_json::json!({"b": 3})))));
}

#[test]
fn test_upsert_on_conflict_do_update_excluded() {
    // excluded.b 对位输入行 b=2
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2) ON CONFLICT (a) DO UPDATE SET b = excluded.b");
    assert!(matches!(req.operation, DsqpOperation::Upsert));
    assert_eq!(req.upsert, Some(UpsertClause::Update(upsert_map(serde_json::json!({"b": 2})))));
}

#[test]
fn test_upsert_on_duplicate_key_update() {
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2) ON DUPLICATE KEY UPDATE b = 5");
    assert!(matches!(req.operation, DsqpOperation::Upsert));
    assert_eq!(req.upsert, Some(UpsertClause::Update(upsert_map(serde_json::json!({"b": 5})))));
}

#[test]
fn test_upsert_bulk_on_conflict_do_nothing() {
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2), (3, 4) ON CONFLICT (a) DO NOTHING");
    assert!(matches!(req.operation, DsqpOperation::BulkUpsert), "op={:?}", req.operation);
    assert_eq!(req.upsert, Some(UpsertClause::DoNothing));
}

#[test]
fn test_upsert_plain_insert_unchanged() {
    // 普通 INSERT 不应带 upsert 子句
    let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2)");
    assert!(matches!(req.operation, DsqpOperation::Insert));
    assert_eq!(req.upsert, None);
}

// F1（wire_compare 挂账修复，2026-10-08）：`SET col = col ± 常量` 算术赋值
// 翻译为引擎原子算子对象（$add/$sub/$mul/$div），走 update_atomic 路径。
#[test]
fn test_update_arith_self_assignment_to_atomic_ops() {
    let req = translate_ok("UPDATE users SET age = age + 1 WHERE id = 1");
    assert_eq!(req.data.get("age"), Some(&serde_json::json!({"$add": 1})));

    let req = translate_ok("UPDATE users SET age = age - 5 WHERE id = 1");
    assert_eq!(req.data.get("age"), Some(&serde_json::json!({"$sub": 5})));

    let req = translate_ok("UPDATE users SET score = score * 2 WHERE id = 1");
    assert_eq!(req.data.get("score"), Some(&serde_json::json!({"$mul": 2})));

    let req = translate_ok("UPDATE users SET bal = bal / 3 WHERE id = 1");
    assert_eq!(req.data.get("bal"), Some(&serde_json::json!({"$div": 3})));

    // 混合：字面量 + 算术同一语句
    let req = translate_ok("UPDATE users SET note = 'x', age = age + 1 WHERE id = 1");
    assert_eq!(req.data.get("note"), Some(&serde_json::json!("x")));
    assert_eq!(req.data.get("age"), Some(&serde_json::json!({"$add": 1})));
}

#[test]
fn test_update_arith_cross_column_and_non_numeric_rejected() {
    // 跨列运算（col1 = col2 + 1）不在 DSQP 单行 RMW 语义面——显式报错
    let err = translate_err("UPDATE users SET a = b + 1 WHERE id = 1");
    assert!(
        err.contains("only literal values") || err.contains("non-constant"),
        "unexpected error: {err}"
    );
    // 非数值常量（字符串拼接语义）不猜——拒绝
    let err = translate_err("UPDATE users SET a = a + 'x' WHERE id = 1");
    assert!(
        err.contains("only literal values") || err.contains("non-constant"),
        "unexpected error: {err}"
    );
}

// wire_compare v11：pgbench random 负区间代换产物 `col + -3000`（sqlparser
// 落 UnaryOp{Minus, Value}）此前被拒——补负数常量折算子方向。
#[test]
fn test_update_arith_negative_literal_folds_direction() {
    let req = translate_ok("UPDATE users SET age = age + -5 WHERE id = 1");
    assert_eq!(req.data.get("age"), Some(&serde_json::json!({"$sub": 5})));
    let req = translate_ok("UPDATE users SET age = age - -7 WHERE id = 1");
    assert_eq!(req.data.get("age"), Some(&serde_json::json!({"$add": 7})));
    // 乘除负数不猜语义——仍报既有错误
    let err = translate_err("UPDATE users SET age = age * -2 WHERE id = 1");
    assert!(err.contains("only literal values") || err.contains("non-constant"));
}

// v11 取证：生产坏行序列的 UPDATE 翻译产物逐字段检查
#[test]
fn probe_production_update_translation() {
    // 字面量 SET（第 1 触碰）
    let r1 = translate_ok("UPDATE pgbench_accounts SET abalance = 500 WHERE aid = 2;");
    eprintln!("literal: data={:?}", r1.data);
    // 负数算术（第 2 触碰）
    let r2 = translate_ok("UPDATE pgbench_accounts SET abalance = abalance + -700 WHERE aid = 2;");
    eprintln!("arith: data={:?}", r2.data);
    // 纯减法
    let r3 = translate_ok("UPDATE fc_t SET abalance = abalance - 700 WHERE aid = 3;");
    eprintln!("plain-sub: data={:?}", r3.data);
    // WHERE 只允许单条件 eq——filters 形态检查
    eprintln!("filters1={:?} filters2={:?}", r1.filters, r2.filters);
}
