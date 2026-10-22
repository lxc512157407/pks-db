use super::*;

use sqlparser::dialect::GenericDialect;

use sqlparser::parser::Parser;



#[test]

fn test_extract_simple_filter() {

    let sql = "SELECT * FROM users WHERE age > 18";

    let dialect = GenericDialect {};

    let mut statement = Parser::parse_sql(&dialect, sql).unwrap().into_iter();

    let query = match statement.next().unwrap() {

        sqlparser::ast::Statement::Query(q) => q,

        _ => panic!("Expected query"),

    };



    let filters = extract_filters_from_query(&query).unwrap();

    assert!(filters.contains_key("age"));

}



#[test]

fn test_extract_and_filter() {

    let sql = "SELECT * FROM users WHERE age > 18 AND status = 'active'";

    let dialect = GenericDialect {};

    let mut statement = Parser::parse_sql(&dialect, sql).unwrap().into_iter();

    let query = match statement.next().unwrap() {

        sqlparser::ast::Statement::Query(q) => q,

        _ => panic!("Expected query"),

    };



    let filters = extract_filters_from_query(&query).unwrap();

    assert!(filters.contains_key("age"));

    assert!(filters.contains_key("status"));

}



#[test]

fn test_extract_expr_value() {

    // 通过解析 SQL 获取 Expr，避免手工构造带 span 的 Value

    let dialect = GenericDialect {};

    let sql = "SELECT 42";

    let stmts = Parser::parse_sql(&dialect, sql).unwrap();

    let query = match stmts.into_iter().next().unwrap() {

        sqlparser::ast::Statement::Query(q) => q,

        _ => panic!("Expected query"),

    };

    // 从 SELECT 42 提取投影里的 Expr::Value(42)

    let expr = match &*query.body {

        sqlparser::ast::SetExpr::Select(s) => s.projection.first().and_then(|p| match p {

            sqlparser::ast::SelectItem::UnnamedExpr(e) => Some(e.clone()),

            _ => None,

        }),

        _ => None,

    }

    .expect("should have a projection expr");

    let result = extract_expr_value(&expr).unwrap();

    assert!(result.is_some());

}



// ══ BATCH-13 第十批：MySQL 字面量变体补全（防"静默 NULL"回归）══

// 根因：原 extract_expr_value 只认 Number/String/Boolean，其余落 Ok(None)，

// 调用方 extract_values_from_query 把 None 映射成 json!(null) → INSERT 整列

// 静默写 NULL。以下用例逐个钉住新增分支的真实取值。



/// 从 `SELECT <expr>` 取第一个投影表达式（走真实 parser，非手工构造 AST）

fn first_projection_expr(sql: &str) -> sqlparser::ast::Expr {

    let dialect = GenericDialect {};

    let stmts = Parser::parse_sql(&dialect, sql).unwrap();

    let query = match stmts.into_iter().next().unwrap() {

        sqlparser::ast::Statement::Query(q) => q,

        other => panic!("expected query, got {other:?}"),

    };

    match &*query.body {

        sqlparser::ast::SetExpr::Select(s) => match s.projection.first().unwrap() {

            sqlparser::ast::SelectItem::UnnamedExpr(e) => e.clone(),

            other => panic!("expected unnamed expr, got {other:?}"),

        },

        other => panic!("expected select, got {other:?}"),

    }

}



#[test]

fn hex_literal_decodes_to_string() {

    // 0x41 → "A"（MySQL：十六进制字面量是二进制字节串，非 NULL；
    // ASCII 字节 = 同码位字符，latin1 往返对 ASCII 无感）

    let e = first_projection_expr("SELECT 0x41");

    assert_eq!(

        extract_expr_value(&e).unwrap(),

        Some(serde_json::json!("A")),

        "0x41 应解码为 A，不得为 null"

    );

    // 0x00 → NUL 字节（ctype_ujis_ucs2.slt:46 的 PK 列实锤形态；U+0000 同码位）

    let e = first_projection_expr("SELECT 0x00");

    assert_eq!(

        extract_expr_value(&e).unwrap(),

        Some(serde_json::json!("\u{0}"))

    );

    // plan62 挂账①：0xFF → U+00FF（latin1 映射，读侧逆映射还原 [0xFF]；
    // 旧 from_utf8 失败回落 "FF" 文本 → 读侧 [0x46,0x46] 双重编码）

    let e = first_projection_expr("SELECT 0xFF");

    assert_eq!(extract_expr_value(&e).unwrap(), Some(serde_json::json!("\u{FF}")));

    // 非 hex / 奇数位 → 原文本兜底（不猜、不静默 NULL）

    let e = first_projection_expr("SELECT 0x4");

    assert_eq!(extract_expr_value(&e).unwrap(), Some(serde_json::json!("4")));

}



#[test]

fn hex_literal_invalid_falls_back_to_text_not_null() {

    // 奇数位 / 非 hex：兜底保留原文本，绝不静默变 NULL

    assert_eq!(decode_hex_literal("4"), "4");

    assert_eq!(decode_hex_literal("zz"), "zz");

    assert_eq!(decode_hex_literal(""), "");

}



#[test]

fn typed_string_literals_keep_inner_value() {

    // range_types.slt:49/124/199/280 的 PK 列形态

    for (sql, want) in [

        ("SELECT DATE'2020-01-01'", "2020-01-01"),

        ("SELECT TIME'01:02:03'", "01:02:03"),

        ("SELECT TIMESTAMP'2022-01-01 00:00:00'", "2022-01-01 00:00:00"),

    ] {

        let e = first_projection_expr(sql);

        assert_eq!(

            extract_expr_value(&e).unwrap(),

            Some(serde_json::json!(want)),

            "{sql} 应取内层字符串值，不得为 null"

        );

    }

}



#[test]

fn bit_string_literal_keeps_digits() {

    // archive_bitfield.slt:7 的 b'111...' 形态（BIT 列已映射 String 存储）

    let e = first_projection_expr("SELECT b'101'");

    assert_eq!(

        extract_expr_value(&e).unwrap(),

        Some(serde_json::json!("101"))

    );

}



#[test]

fn null_literal_stays_none_by_contract() {

    // 既有契约（test_extract_expr_value_kinds 同口径）：NULL 落 Ok(None)，

    // 由 extract_binary_op_filter 转 Err 交 DataFusion 处理三值逻辑。

    // 本次字面量补全**不**改这条路径。

    let e = first_projection_expr("SELECT NULL");

    assert_eq!(extract_expr_value(&e).unwrap(), None);

}



#[test]

fn unsupported_expr_still_returns_none() {

    // 函数调用等非常量表达式仍走 Ok(None)（交 DataFusion），不被本次补全误吞

    let e = first_projection_expr("SELECT UUID()");

    assert_eq!(extract_expr_value(&e).unwrap(), None);

}



#[test]

fn where_binary_family_literals_defer_to_datafusion() {

    // INSERT 路径要"别静默写 NULL"，但 WHERE 路径必须继续交 DataFusion：

    // DSQP 的 JSON $eq 过滤器表达不了二进制串相等语义，放行会把 UPDATE

    // 从"0 行静默成功"改成"No records matched"报错（ctype_ujis_ucs2.slt

    // 一类文件净增约 950 条 err 的实锤回归）。

    for sql in [

        "SELECT * FROM t WHERE a = 0xA1A1",

        "SELECT * FROM t WHERE a = X'42'",

        "SELECT * FROM t WHERE a = b'101'",

        "SELECT * FROM t WHERE a = DATE'2020-01-01'",

        "SELECT * FROM t WHERE a = TIME'01:02:03'",

    ] {

        let q = parse_query(sql);

        let sqlparser::ast::SetExpr::Select(s) = &*q.body else {

            panic!("expected select");

        };

        let Some(sqlparser::ast::Expr::BinaryOp { op, right, .. }) = &s.selection else {

            panic!("expected binary op");

        };

        assert!(

            extract_binary_op_filter(op, right).is_err(),

            "{sql} 应被拒交 DataFusion，不得进 DSQP 过滤器"

        );

    }

    // 普通字符串/数字等值仍正常提取（不被本门误伤）

    let q = parse_query("SELECT * FROM t WHERE a = 'x'");

    let sqlparser::ast::SetExpr::Select(s) = &*q.body else {

        panic!("expected select")

    };

    let Some(sqlparser::ast::Expr::BinaryOp { op, right, .. }) = &s.selection else {

        panic!("expected binary op")

    };

    assert_eq!(

        extract_binary_op_filter(op, right).unwrap(),

        ("$eq".to_string(), serde_json::json!("x"))

    );

}



// ══ plan41 #19 第 12 轮 mutants 热区补测（expr_depth 9 + 六算子映射）══



fn parse_query(sql: &str) -> sqlparser::ast::Query {

    let dialect = GenericDialect {};

    match Parser::parse_sql(&dialect, sql)

        .unwrap()

        .into_iter()

        .next()

        .unwrap()

    {

        sqlparser::ast::Statement::Query(q) => *q,

        _ => panic!("expected query"),

    }

}



fn where_filters(sql_where: &str) -> Result<HashMap<String, serde_json::Value>, String> {

    let sql = format!("SELECT * FROM t WHERE {sql_where}");

    extract_filters_from_query(&parse_query(&sql))

}



#[test]

fn test_filter_operator_mapping_all_six() {

    // $eq 裸值（DSQP 不识别 $eq，等值必须裸值）

    assert_eq!(where_filters("age = 18").unwrap().get("age"), Some(&json!(18)));

    // 其余五算子对象形式

    assert_eq!(

        where_filters("age != 18").unwrap().get("age"),

        Some(&json!({"$ne": 18, "$is_null": false}))

    );

    assert_eq!(

        where_filters("age < 5").unwrap().get("age"),

        Some(&json!({"$lt": 5}))

    );

    assert_eq!(

        where_filters("age > 5").unwrap().get("age"),

        Some(&json!({"$gt": 5}))

    );

    assert_eq!(

        where_filters("age <= 5").unwrap().get("age"),

        Some(&json!({"$lte": 5}))

    );

    assert_eq!(

        where_filters("age >= 5").unwrap().get("age"),

        Some(&json!({"$gte": 5}))

    );

    // 字符串 / 浮点值

    assert_eq!(where_filters("name = 'bob'").unwrap().get("name"), Some(&json!("bob")));

    assert_eq!(

        where_filters("score = 1.5").unwrap().get("score"),

        Some(&json!(1.5))

    );

}



#[test]

fn test_filter_same_field_multi_op_merges() {

    let f = where_filters("age > 5 AND age < 20").unwrap();

    assert_eq!(f.get("age"), Some(&json!({"$gt": 5, "$lt": 20})));

}



// SLT between/1 实锤回归：矛盾区间 `col3 = 9 AND col3 <= 7` 此前被静默
// 覆盖成单边条件错误返回行。plan66 S9（2026-10-22）起契约升级：$eq 与范围
// 条件组合改为**合并**（标量 → `$eq` 归一），AND 语义由 parser 跨类别算子
// 收集合成 AllOf 承载——不再可能丢条件，快路径保留（S9 前 Err 交 DF）。
// 同字段两条标量等值：相同值幂等合并；互斥值 → 顶层 `$and` 包裹（恒假
// 谓词仍走 DSQP，parser logical $and 交集语义）。
#[test]

fn test_filter_eq_plus_range_merges_as_and() {

    let f = where_filters("col3 = 9 AND col3 <= 7").unwrap();

    assert_eq!(f.get("col3"), Some(&json!({"$eq": 9, "$lte": 7})));

    let f2 = where_filters("col3 <= 7 AND col3 = 9").unwrap();

    assert_eq!(f2.get("col3"), Some(&json!({"$eq": 9, "$lte": 7})));

    let dup = where_filters("col3 = 9 AND col3 = 9").unwrap();

    assert_eq!(dup.get("col3"), Some(&json!(9)));

    let contra = where_filters("col3 = 9 AND col3 = 8").unwrap();

    assert_eq!(
        contra.get("$and"),
        Some(&json!([{"col3": 9}, {"col3": 8}]))
    );

}

// plan66 S9 路由 pin 实锤（diff_bool.slt:355）：`IS NOT NULL AND col = TRUE`
// 此前 merge_fragments 判"对象 × 标量冲突"整条拒交 DF，A 侧静默回退——
// 双通道语料退化成单通道。修后标量按 $eq 归一合并，parser 侧 AllOf 求值。
#[test]

fn test_filter_is_not_null_and_eq_scalar_merges() {

    let f = where_filters("f1 IS NOT NULL AND f1 = TRUE").unwrap();

    assert_eq!(f.get("f1"), Some(&json!({"$is_null": false, "$eq": true})));

    let f2 = where_filters("f1 = TRUE AND f1 IS NOT NULL").unwrap();

    assert_eq!(f2.get("f1"), Some(&json!({"$is_null": false, "$eq": true})));

}



#[test]

fn test_filter_unsupported_exprs_err() {

    // 真正不可直译的形态 → Err 交 DataFusion。
    // 下列形态已陆续直译、不再在此断言（各自有专项用例）：
    // - IN 常量列表 → $in（#48，见 test_extract_in_list_translates_to_in_operator）
    // - IS NULL / IS NOT NULL / LIKE → $is_null / $like（15c908e9，见
    //   where_is_null_routes_to_dsqp / where_like_routes_to_dsqp 端到端）
    // - NOT (expr) → $not 片段（15c908e9，translate_expr_to_fragment）

    // 算术左侧：column 提取为空串 → 显式 Err 交 DataFusion（SLT 修复⑦同族：

    // 静默插入 "" 列曾致空列名全 NULL 行为，已废弃）

    let err = where_filters("age + 1 > 5").expect_err("非列引用左值应显式拒绝");

    assert!(err.contains("DataFusion") || err.contains("列引用"), "{err}");

}



#[test]

fn test_filter_expr_depth_boundaries() {

    // ── 解析路径：小规模括号（10 层）实证 Nested 臂提取语义（sqlparser

    //    解析器递归限制 ~50 层，深度边界走下面的程序构造路径）──

    let ok10 = format!("{}a = 1{}", "(".repeat(10), ")".repeat(10));

    let f = where_filters(&ok10).unwrap();

    assert_eq!(f.get("a"), Some(&json!(1)), "10 层括号应正常提取 a=1");



    // ── 程序构造路径：绕开 sqlparser 解析递归限制（~100 条 AND 链解析即

    //    RecursionLimitExceeded），手工构造 Expr 精确打深度边界 ──

    //    杀伤面：Nested/BinaryOp 臂的 +→- 与 max→min、检查的 > →>=

    let leaf = || Expr::Identifier(sqlparser::ast::Ident::new("a".to_string()));

    let nest = |n: usize| {

        let mut e = leaf();

        for _ in 0..n {

            e = Expr::Nested(Box::new(e));

        }

        e

    };

    // Nested 深度恰 100：过深度闸 → 落"不支持表达式"分支（按消息区分两道防线；
    // 断言 locale 解耦：En 模板/zh 目录双语判据，同 6397c340 批做法）

    let err = extract_filters_from_expr(&nest(99)).unwrap_err();

    assert!(
        err.contains("不支持") || err.contains("unsupported WHERE expression"),
        "depth 100 应过闸: {err}"
    );

    // Nested 深度 101：嵌套过深

    let err = extract_filters_from_expr(&nest(100)).unwrap_err();

    assert!(
        err.contains("嵌套过深") || err.contains("nested too deep"),
        "depth 101 应拒绝: {err}"
    );



    // 左深 AND 链（BinaryOp max 臂）：底座 BinaryOp{leaf,leaf} 深 2，每包一层 +1

    // → chain(n) 深度恰为 n。100/101 双侧：100 恰过闸（杀 > → >= 变异），

    // 101 拒绝（max→min 变异下深度塌缩为 2 → 断言失败 → 变异被杀）

    let chain = |n: usize| {

        let mut e = Expr::BinaryOp {

            left: Box::new(leaf()),

            op: BinaryOperator::And,

            right: Box::new(leaf()),

        };

        for _ in 0..n.saturating_sub(2) {

            e = Expr::BinaryOp {

                left: Box::new(e),

                op: BinaryOperator::And,

                right: Box::new(leaf()),

            };

        }

        e

    };

    // depth 100：恰过闸 → 叶子 Identifier 不支持（> 改 >= 时此处变"嵌套过深"→变异被杀；
    // 断言 locale 解耦：En/zh 双语判据）

    let err = extract_filters_from_expr(&chain(100)).unwrap_err();

    assert!(
        err.contains("不支持") || err.contains("unsupported WHERE expression"),
        "depth 100 恰过闸: {err}"
    );

    // depth 101：嵌套过深

    let err = extract_filters_from_expr(&chain(101)).unwrap_err();

    assert!(
        err.contains("嵌套过深") || err.contains("nested too deep"),
        "depth 101 应拒绝: {err}"
    );

}



#[test]

fn test_filter_nested_parens_distributed_and() {

    // 嵌套括号内分布式 AND（Nested 臂）

    let f = where_filters("((a = 1) AND (b = 2))").unwrap();

    assert_eq!(f.get("a"), Some(&json!(1)));

    assert_eq!(f.get("b"), Some(&json!(2)));

}



#[test]

fn test_extract_filters_no_where_and_union() {

    let q = parse_query("SELECT * FROM t");

    assert!(extract_filters_from_query(&q).unwrap().is_empty());

    let q = parse_query("SELECT * FROM t UNION SELECT * FROM u");

    assert!(extract_filters_from_query(&q).unwrap().is_empty());

}



#[test]

fn test_extract_expr_value_kinds() {

    let proj_expr = |sql: &str| -> Expr {

        let q = parse_query(sql);

        let sqlparser::ast::SetExpr::Select(s) = &*q.body else {

            panic!("expected select");

        };

        match &s.projection[0] {

            sqlparser::ast::SelectItem::UnnamedExpr(e) => e.clone(),

            _ => panic!("expected unnamed expr"),

        }

    };

    // NULL → None

    assert_eq!(extract_expr_value(&proj_expr("SELECT NULL")).unwrap(), None);

    // 标识符 → None（非值表达式）

    assert_eq!(extract_expr_value(&proj_expr("SELECT a FROM t")).unwrap(), None);

    // 布尔字面量 → Some(true)（pgwire v1.1 DML 面补齐：INSERT ... VALUES

    // (..., true) 的 BOOLEAN 列值此前被丢）——2026-09-08 起覆盖该变体

    assert_eq!(

        extract_expr_value(&proj_expr("SELECT true")).unwrap(),

        Some(json!(true))

    );

    assert_eq!(

        extract_expr_value(&proj_expr("SELECT false")).unwrap(),

        Some(json!(false))

    );

    // 负数字面量（一元负号修复回归，plan41 §9.7：PostGIS 负坐标误拒 bug）

    assert_eq!(

        extract_expr_value(&proj_expr("SELECT -5")).unwrap(),

        Some(json!(-5))

    );

    assert_eq!(

        extract_expr_value(&proj_expr("SELECT -5.5")).unwrap(),

        Some(json!(-5.5))

    );

    // 负号包非字面量（标识符）→ None（仅数字字面量取负，其余交 DataFusion）

    assert_eq!(extract_expr_value(&proj_expr("SELECT -x")).unwrap(), None);

}



#[test]

fn test_extract_column_name_shapes() {

    let q = parse_query("SELECT t.age FROM t");

    let sqlparser::ast::SetExpr::Select(s) = &*q.body else {

        panic!("expected select");

    };

    match &s.projection[0] {

        sqlparser::ast::SelectItem::UnnamedExpr(e) => {

            assert_eq!(extract_column_name(e), "t.age"); // CompoundIdentifier join "."

        }

        _ => panic!("expected unnamed"),

    }

    // 函数调用 → 空串（_ 兜底）

    let q = parse_query("SELECT COUNT(*) FROM t");

    let sqlparser::ast::SetExpr::Select(s) = &*q.body else {

        panic!("expected select");

    };

    match &s.projection[0] {

        sqlparser::ast::SelectItem::UnnamedExpr(e) => {

            assert_eq!(extract_column_name(e), "");

        }

        _ => panic!("expected unnamed"),

    }

}



#[test]

fn test_extract_in_list_translates_to_in_operator() {

    // `col IN (a, b, c)` → DSQP `{"$in": [a, b, c]}` 集合过滤（索引下推可命中）。

    let f = where_filters("cat IN ('a', 'b', 'c')").expect("IN 应被直译而非回退");

    assert_eq!(f.get("cat"), Some(&json!({ "$in": ["a", "b", "c"] })), "IN 列表应转译为 $in 算子对象");



    // 数值 IN 列表同样成立。

    let f = where_filters("id IN (1, 2, 3)").expect("IN 应被直译而非回退");

    assert_eq!(f.get("id"), Some(&json!({ "$in": [1, 2, 3] })));

}



#[test]

fn test_extract_in_list_falls_back_to_datafusion() {

    // 含非常量元素（子查询）→ 直译失败（Err）→ router 回退 DataFusion，不静默丢过滤。

    assert!(where_filters("cat IN (SELECT x FROM other)").is_err(), "IN 子查询不应被直译");

}



#[test]

fn test_extract_not_in_list_translates_to_nin_operator() {

    // `col NOT IN (a, b, c)` → DSQP `{"$nin": [a, b, c]}` 否定集合过滤（真实现，非回退）；

    // DSQP 协议解析层（object_ops.rs）已把 `$nin` 解析为 `FilterOp::Nin`，行匹配 `!values.contains(val)`。

    let f = where_filters("cat NOT IN ('a', 'b', 'c')").expect("NOT IN 应被直译为 $nin 而非回退");

    assert_eq!(

        f.get("cat"),

        Some(&json!({ "$nin": ["a", "b", "c"], "$is_null": false })),

        "NOT IN 列表应转译为 $nin 算子对象"

    );



    // 数值 NOT IN 列表同样成立。

    let f = where_filters("id NOT IN (1, 2, 3)").expect("NOT IN 应被直译为 $nin 而非回退");

    assert_eq!(f.get("id"), Some(&json!({ "$nin": [1, 2, 3], "$is_null": false })));

}



#[test]
fn test_extract_not_in_list_falls_back_on_non_constant() {
    // NOT IN 含非常量元素（子查询）→ 直译失败，回退 DataFusion。
    assert!(
        where_filters("cat NOT IN (SELECT x FROM other)").is_err(),
        "NOT IN 子查询不应被直译"
    );
}

#[test]
fn test_ilike_translates_to_case_insensitive_operator() {
    // `col ILIKE 'pat'` → DSQP 大小写无关算子 `$ilike`
    let f = where_filters("name ILIKE 'abc%'").unwrap();
    assert_eq!(
        f.get("name"),
        Some(&json!({"$ilike": "abc%"})),
        "ILIKE 应映射 $ilike"
    );

    // `col NOT ILIKE 'pat'` → `$not_ilike`
    let f = where_filters("name NOT ILIKE 'abc%'").unwrap();
    assert_eq!(
        f.get("name"),
        Some(&json!({"$not_ilike": "abc%", "$is_null": false})),
        "NOT ILIKE 应映射 $not_ilike"
    );
}

#[test]
fn test_ilike_with_escape_falls_back_to_datafusion() {
    // ILIKE + ESCAPE 子句在 DSQP 直译不支持 → 回退
    assert!(
        where_filters("name ILIKE 'a#_b' ESCAPE '#'").is_err(),
        "带 ESCAPE 的 ILIKE 不应被直译"
    );
}

#[test]
fn test_or_not_between_similar_to_translate() {
    // OR → 顶层 $or
    let f = where_filters("a = 1 OR b = 2").unwrap();
    assert!(f.contains_key("$or"), "OR 应生成顶层 $or");
    // NOT (expr) → plan62 F-05 三值逻辑修复：可取反叶子德摩根下推为互补
    // 比较（NOT (a = 1) → a <> 1 + $is_null 护栏），NULL 行三值语义自动
    // 补偿（UNKNOWN 行两侧都不出行）；不可取反形态维持顶层 $not。
    let f = where_filters("NOT (a = 1)").unwrap();
    assert_eq!(
        f.get("a"),
        Some(&json!({"$ne": 1, "$is_null": false})),
        "NOT (a=1) 应德摩根为互补比较 + NULL 护栏"
    );
    // BETWEEN → 范围算子
    let f = where_filters("age BETWEEN 10 AND 20").unwrap();
    assert_eq!(
        f.get("age"),
        Some(&json!({"$gte": 10, "$lte": 20})),
        "BETWEEN 应展开为 $gte/$lte"
    );
    // NOT BETWEEN → $or 两个越界
    let f = where_filters("age NOT BETWEEN 10 AND 20").unwrap();
    assert!(f.contains_key("$or"), "NOT BETWEEN 应生成 $or");
    // SIMILAR TO → $regex（整串锚定）
    let f = where_filters("name SIMILAR TO 'a%'").unwrap();
    assert_eq!(f.get("name"), Some(&json!({"$regex": "^a.*$"})), "SIMILAR TO 应映射 $regex");
}


// B3 形态探针：OR 链内含两个 AND 组（SLT L40046 族）
#[test]
fn probe_b3_or_chain_two_and_groups() {
    let f = where_filters("col1 < 69.8 OR col0 >= 99 OR col1 >= 72.35 AND col3 > 57 AND col3 <= 36 OR col1 < 98.68 AND col4 < 70.76");
    eprintln!("[B3-FILTERS] {:?}", f);
    // 对照 C4（三支 OR 含一个 AND 组）
    let f2 = where_filters("col0 >= 99 OR col1 < 1.5 AND col4 < 1.5 OR col3 < 5");
    eprintln!("[C4-FILTERS] {:?}", f2);
}

#[test]
fn probe_or_top_and_branches() {
    let f = where_filters("(col4 <= 1908.1) AND col3 > 9206 AND col0 >= 4875 OR col3 > 8093 AND col0 >= 2814 OR col3 > 4217 AND (col3 IN (6458,5873,5432,1148))");
    eprintln!("[ORTOP] {:#?}", f);
}
