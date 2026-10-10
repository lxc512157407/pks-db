//! tests（自 mysql_type_bridge.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use datafusion::arrow::datatypes::{Field, Schema};
use datafusion::common::DFSchema;
use datafusion::logical_expr::{col, lit};
use super::analyzer::rewrite_one;

#[test]
fn rule_name_stable() {
    assert_eq!(MysqlCompatTypeBridge.name(), NAME);
}

fn test_schema() -> datafusion::common::DFSchemaRef {
    Arc::new(
        DFSchema::try_from(Schema::new(vec![
            Field::new("b", DataType::Binary, true),
            Field::new("n", DataType::Int64, true),
            Field::new("f", DataType::Float64, true),
            Field::new("s", DataType::Utf8, true),
        ]))
        .expect("schema"),
    )
}

#[test]
fn parse_bits_mysql_bit_semantics() {
    // MySQL b'...'+0 位值语义：b'101' = 4+0+1 = 5（不是 101）
    assert_eq!(parse_bits("101"), Some(5));
    assert_eq!(parse_bits("0"), Some(0));
    assert_eq!(parse_bits("1"), Some(1));
    assert_eq!(parse_bits("111111111111111111111111111111111111111111111111111111111111111"), Some(i64::MAX)); // 63 位满
    assert_eq!(parse_bits("1111111111111111111111111111111111111111111111111111111111111111"), None); // 64 位溢出 i64 域
    // 防御面：空串=0（MySQL b''+0=0）、非位字符 → NULL（BINARY blob 混入）
    assert_eq!(parse_bits(""), Some(0));
    assert_eq!(parse_bits("12"), None);
    assert_eq!(parse_bits("abc"), None);
}

#[test]
fn bin_to_num_scalar_invoke() {
    let udf = BinToNumUdf;
    let mk = |v: Option<&str>| ScalarFunctionArgs {
        args: vec![ColumnarValue::Scalar(ScalarValue::Utf8(v.map(String::from)))],
        arg_fields: vec![Arc::new(Field::new("arg", DataType::Utf8, true))],
        number_rows: 1,
        return_field: Arc::new(Field::new("x", DataType::Int64, true)),
        config_options: Default::default(),
    };
    let as_i64 = |args| match udf.invoke_with_args(args).expect("invoke") {
        ColumnarValue::Scalar(ScalarValue::Int64(v)) => v,
        other => panic!("expect scalar int64, got {other:?}"),
    };
    assert_eq!(as_i64(mk(Some("101"))), Some(5));
    assert_eq!(as_i64(mk(Some("0"))), Some(0));
    assert_eq!(as_i64(mk(None)), None);
    assert_eq!(as_i64(mk(Some("12"))), None);
}

/// BIT 算术在本规则层**零动作**（BATCH-49 双层架构契约）：Binary 算术
/// 在 SqlToRel 求类型即炸、规则不可达——该面由文本层
/// rewrite_bit_arith_text 桥接（见 context.rs）。若有人把 BIT 分支
/// 加回规则层，此测试红——那是死代码伪装修复。
#[test]
fn bit_arithmetic_not_bridged_at_rule_layer() {
    let schema = test_schema();
    for e in [
        Expr::BinaryExpr(BinaryExpr::new(
            Box::new(col("b")),
            Operator::Plus,
            Box::new(lit(0i64)),
        )),
        Expr::BinaryExpr(BinaryExpr::new(
            Box::new(lit(1i64)),
            Operator::Multiply,
            Box::new(col("b")),
        )),
    ] {
        let out = rewrite_one(e, &schema).expect("rewrite ok");
        assert!(
            !out.transformed,
            "规则层不得桥接 Binary 算术（文本层职责，双层架构）"
        );
    }
}

/// 非桥接组合零动作：Utf8 列 + 数值（保守边界——不是 DF 必报错组合的
/// 已知修复面，不越界改写）。
#[test]
fn utf8_arithmetic_not_bridged() {
    let schema = test_schema();
    let e = Expr::BinaryExpr(BinaryExpr::new(
        Box::new(col("s")),
        Operator::Plus,
        Box::new(lit(0i64)),
    ));
    let out = rewrite_one(e, &schema).expect("rewrite ok");
    assert!(!out.transformed, "非桥接组合必须零动作");
}

/// IS NOT TRUE 的 NULL 行保留语义（BATCH-49 修复核心）：
/// NULL IS NOT TRUE = true → 改写必须含 `OR (col IS NULL)` 分支。
/// 旧版产 `col = 0`——NULL 行被 WHERE 错误丢弃。
#[test]
fn is_not_true_keeps_null_rows() {
    let schema = test_schema();
    for e in [
        Expr::IsNotTrue(Box::new(col("n"))),
        Expr::IsNotFalse(Box::new(col("f"))),
    ] {
        let out = rewrite_one(e, &schema).expect("rewrite ok").data;
        let s = out.to_string();
        assert!(
            s.contains("IS NULL"),
            "IS NOT TRUE/FALSE 改写必须含 NULL 保留分支: {s}"
        );
        assert!(s.contains(" OR "), "必须为 OR 组合（NULL 行并入真域）: {s}");
    }
}

/// IS TRUE / IS FALSE 的 NULL 过滤语义（旧行为在此两变体上正确，钉死）：
/// 改写为裸比较、不得引入 IS NULL 分支。
#[test]
fn is_true_is_false_bare_comparison() {
    let schema = test_schema();
    let out = rewrite_one(Expr::IsTrue(Box::new(col("n"))), &schema)
        .expect("rewrite ok")
        .data;
    let s = out.to_string();
    assert!(s.contains("!="), "IS TRUE → col != 0: {s}");
    assert!(!s.contains("IS NULL"), "IS TRUE 不含 NULL 分支: {s}");

    let out = rewrite_one(Expr::IsFalse(Box::new(col("f"))), &schema)
        .expect("rewrite ok")
        .data;
    let s = out.to_string();
    assert!(s.contains("=") && !s.contains("!="), "IS FALSE → col = 0: {s}");
    assert!(!s.contains("IS NULL"), "IS FALSE 不含 NULL 分支: {s}");
}

/// LIKE 数值左操作数 → CAST AS TEXT（原正确行为保持）。
#[test]
fn like_numeric_left_casts_to_text() {
    let schema = test_schema();
    let like = Expr::Like(datafusion::logical_expr::expr::Like {
        expr: Box::new(col("n")),
        negated: false,
        pattern: Box::new(lit("1%")),
        escape_char: None,
        case_insensitive: false,
    });
    let out = rewrite_one(like, &schema).expect("rewrite ok").data;
    let s = out.to_string();
    assert!(s.contains("CAST") && s.contains("Utf8"), "{s}");
}

/// 重复投影名消重（BATCH-49 49-🟠-13）。
#[test]
fn dedup_projection_basic() {
    // 无别名同推导名（括号规范化同名——parser_precedence 实面）
    assert_eq!(
        dedup_projection_names("select (NOT NULL) IS TRUE, NOT (NULL IS TRUE), NOT NULL IS TRUE;"),
        "select (NOT NULL) IS TRUE, NOT (NULL IS TRUE) as __pks_dup2, NOT NULL IS TRUE as __pks_dup3;"
    );
    // 重复别名（448 实面）：后两个加序号
    assert_eq!(
        dedup_projection_names("select hex(b)=hex(n) as t, bin(b)=bin(n) as t from bug15583;"),
        "select hex(b)=hex(n) as t, bin(b)=bin(n) as t__2 from bug15583;"
    );
    // 无重复零动作
    assert_eq!(
        dedup_projection_names("select a, b, a+0 from t1;"),
        "select a, b, a+0 from t1;"
    );
    // 字符串内逗号/括号不误分割
    assert_eq!(
        dedup_projection_names("select 'a,b(c', x from t;"),
        "select 'a,b(c', x from t;"
    );
    // 子查询括号内的 select 不受外层消重破坏（顶层项各异零动作）
    assert_eq!(
        dedup_projection_names("select (select max(v) from s), y from t;"),
        "select (select max(v) from s), y from t;"
    );
}

/// 文本层 BIT 算术桥接（BATCH-49 双层架构的文本半层）。
#[test]
fn text_bridge_bit_col_arith() {
    let cols = ["a".to_string(), "b".to_string()];
    // MTR 探针主形态：a+0 / a+0, b+0 / 0+a
    assert_eq!(
        rewrite_bit_arith_text_sql("select a+0 from t1", &cols),
        "select BIN_TO_NUM(CAST(a AS TEXT))+0 from t1"
    );
    assert_eq!(
        rewrite_bit_arith_text_sql("select a+0, b+0 from t1", &cols),
        "select BIN_TO_NUM(CAST(a AS TEXT))+0, BIN_TO_NUM(CAST(b AS TEXT))+0 from t1"
    );
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0 + a from t1", &cols),
        "select 0 + BIN_TO_NUM(CAST(a AS TEXT)) from t1"
    );
    // 词边界：ab 列不误伤（仅 a/b 在集合，ab 不匹配）
    assert_eq!(
        rewrite_bit_arith_text_sql("select ab+0 from t1", &cols),
        "select ab+0 from t1"
    );
    // 限定形态不桥（窄化声明：MTR 实面为裸列名）
    assert_eq!(
        rewrite_bit_arith_text_sql("select t.a+0 from t1 t", &cols),
        "select t.a+0 from t1 t"
    );
    // 函数参数位桥接（pre 允 '('：hex(b + 0)/conv(b + 0, 10, 2) 实面）
    assert_eq!(
        rewrite_bit_arith_text_sql("select hex(b + 0), bin(b + 0) from t1", &cols),
        "select hex(BIN_TO_NUM(CAST(b AS TEXT)) + 0), bin(BIN_TO_NUM(CAST(b AS TEXT)) + 0) from t1"
    );
    // 非算术不桥（hex(a) 等合法面零动作）
    assert_eq!(
        rewrite_bit_arith_text_sql("select hex(a) from t1", &cols),
        "select hex(a) from t1"
    );
    // 非 Bytes 列（集合外）零动作
    assert_eq!(
        rewrite_bit_arith_text_sql("select c+0 from t1", &cols),
        "select c+0 from t1"
    );
    // WHERE 谓词比较（op 集含比较符——Bytes 列与数字比较同炸面）
    assert_eq!(
        rewrite_bit_arith_text_sql(
            "select a+0, b+0 from t1 where a > 40 and b >= 200",
            &cols
        ),
        "select BIN_TO_NUM(CAST(a AS TEXT))+0, BIN_TO_NUM(CAST(b AS TEXT))+0 from t1 where BIN_TO_NUM(CAST(a AS TEXT)) > 40 and BIN_TO_NUM(CAST(b AS TEXT)) >= 200"
    );
}

#[test]
fn text_bridge_bit_string_literal_arith() {
    let cols: Vec<String> = vec![];
    // ② 原始位串前缀形态（挂链在位串改写之前——b'101' 前缀保留）
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0 + b'101'", &cols),
        "select 0 + BIN_TO_NUM('101')"
    );
    assert_eq!(
        rewrite_bit_arith_text_sql("select b'101' + 0", &cols),
        "select BIN_TO_NUM('101') + 0"
    );
    // 空位串：b''+0 = 0（MySQL 语义）
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0 + b''", &cols),
        "select 0 + BIN_TO_NUM('')"
    );
    // **同形异义防误伤**：普通字符串常量 '101'+0 是合法 MySQL 语义
    //（=101，字符串数字转换），不得按位串桥成 5
    assert_eq!(
        rewrite_bit_arith_text_sql("select '101' + 0", &cols),
        "select '101' + 0"
    );
    // 非 01 体不桥（普通字符串算术是另一病灶面，窄化不动）
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0 + 'abc'", &cols),
        "select 0 + 'abc'"
    );
    // 字符串字面量内部的 "a+0" 形态不被列规则误伤
    assert_eq!(
        rewrite_bit_arith_text_sql("select 'say a+0 ok'", &["a".to_string()]),
        "select 'say a+0 ok'"
    );
}

/// ④⑤ 十六进制字面量算术（varbinary 语料实面）。
#[test]
fn text_bridge_hex_literal_arith() {
    let cols: Vec<String> = vec![];
    // ⑥ 0b 前缀二进制整数字面量 → 十进制（type_bit 769 实锤）
    assert_eq!(
        rewrite_bit_arith_text_sql("select bin(0b11111111)", &cols),
        "select bin(255)"
    );
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0b101", &cols),
        "select 5"
    );
    // 0b 后非 01 体不误伤（如 0bx 标识符形态）
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0bx", &cols),
        "select 0bx"
    );
    // ⑥' 链式位运算孤儿段兜底（parser_precedence 154 实锤：
    // 0xF0 | 0x0F | 0x55 第三段前缀是 ')' 非 ⑤ 算术紧邻形态）
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0x55", &cols),
        "select CAST(CONV('55',16,10) AS BIGINT)"
    );
}

/// bytes_bitop UDF 值语义（49R-🟠-17）：按字节 & | ^、左补零对齐、
/// NULL 传播。
#[test]
fn bytes_bitop_udf_semantics() {
    use super::hex_to_bytes;
    // 左补零对齐：0x31 & 0x3139 → 0x0031（MySQL VARBINARY 语义）
    let a = hex_to_bytes("31").expect("a");
    let b = hex_to_bytes("3139").expect("b");
    assert_eq!(super::bytes_bitop(&a, &b, 0), vec![0x00, 0x31], "AND 左补零");
    assert_eq!(super::bytes_bitop(&a, &b, 1), vec![0x31, 0x39], "OR 左补零");
    assert_eq!(super::bytes_bitop(&a, &b, 2), vec![0x31, 0x08], "XOR 左补零");
    assert_eq!(hex_to_bytes(""), Some(Vec::new()), "空串合法");
    assert_eq!(hex_to_bytes("3x"), None, "非 hex → None");
    // UDF 标量端到端
    use datafusion::arrow::datatypes::{DataType, Field};
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
    let udf = super::BytesBitopUdf;
    let mk = |a: Option<&str>, b: Option<&str>, op: i64| ScalarFunctionArgs {
        args: vec![
            ColumnarValue::Scalar(ScalarValue::Utf8(a.map(String::from))),
            ColumnarValue::Scalar(ScalarValue::Utf8(b.map(String::from))),
            ColumnarValue::Scalar(ScalarValue::Int64(Some(op))),
        ],
        arg_fields: vec![],
        number_rows: 1,
        return_field: Arc::new(Field::new("o", DataType::Binary, true)),
        config_options: Arc::new(datafusion::config::ConfigOptions::default()),
    };
    // plan62 F-02① 出参改 Binary（MySQL 字节串语义，修 HEX() 双重编码：
    // 0x31 | 0x3139 = 0x3139 → 字节 [0x31, 0x39]；HEX(字节串) 才产 "3139"，
    // 首版 hex 文本出参被外层 HEX 再编码为 "33313339"）
    match udf.invoke_with_args(mk(Some("31"), Some("3139"), 1)).expect("invoke") {
        ColumnarValue::Scalar(ScalarValue::Binary(Some(bs))) => assert_eq!(bs, vec![0x31, 0x39]),
        o => panic!("字节串出参: {o:?}"),
    }
    // NULL 传播
    match udf.invoke_with_args(mk(None, Some("31"), 0)).expect("null") {
        ColumnarValue::Scalar(ScalarValue::Binary(None)) => {}
        o => panic!("NULL 入 NULL 出: {o:?}"),
    }
}

/// ③ atom 对文本规则（b/c 列 & | ^ 0x / 互位运算 → bytes_bitop）。
#[test]
fn text_bridge_bytes_bitop_atoms() {
    let cols = ["b".to_string(), "c".to_string()];
    // 列 op hex（varbinary 100 实面）
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT hex(b & 0x31393838) FROM t1", &cols),
        "SELECT hex(bytes_bitop(hex(b), '31393838', 0)) FROM t1"
    );
    // 列 op 列
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT hex(b ^ c) FROM t1", &cols),
        "SELECT hex(bytes_bitop(hex(b), hex(c), 2)) FROM t1"
    );
    // 列 op NULL → NULL 操作数直传
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT b | NULL FROM t1", &cols),
        "SELECT bytes_bitop(hex(b), NULL, 1) FROM t1"
    );
    // b'位串' 对侧 → hex 化（0b1011 → 'b'）
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT hex(b & b'00001011') FROM t1", &cols),
        "SELECT hex(bytes_bitop(hex(b), 'b', 0)) FROM t1"
    );
}

/// ⑥'' 字符串数值位运算（'12' | '12' → (12+0)|(12+0)——MySQL 数值
/// 前缀解析语义；算术面 '101'+0 合法不动）。
#[test]
fn text_bridge_strnum_bitop() {
    let cols: Vec<String> = vec![];
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT '12' | '12';", &cols),
        "SELECT CAST('12' AS BIGINT) | 12;"
    );
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT '12' | 1;", &cols),
        "SELECT CAST('12' AS BIGINT) | 1;"
    );
    // 算术不受影响（字符串算术是合法 MySQL 语义）
    assert_eq!(
        rewrite_bit_arith_text_sql("SELECT '101' + 0", &cols),
        "SELECT '101' + 0"
    );
    // X'ffff'+0 = 65535（MySQL 十六进制串）
    assert_eq!(
        rewrite_bit_arith_text_sql("select X'ffff'+0", &cols),
        "select CAST(CONV('ffff',16,10) AS BIGINT)+0"
    );
    // 0+x'41'
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0+x'41'", &cols),
        "select 0+CAST(CONV('41',16,10) AS BIGINT)"
    );
    // 0x 前缀整数：0x41+0
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0x41+0", &cols),
        "select CAST(CONV('41',16,10) AS BIGINT)+0"
    );
    // 双边 0x | 0x（位运算）
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0x41 | 0x7f", &cols),
        "select CAST(CONV('41',16,10) AS BIGINT) | CAST(CONV('7f',16,10) AS BIGINT)"
    );
    // 空十六进制串
    assert_eq!(
        rewrite_bit_arith_text_sql("select 0+x''", &cols),
        "select 0+CAST(CONV('',16,10) AS BIGINT)"
    );
}

/// plan62 F-02① 一元位非文本桥改写（~atom → bit_not/bytes_bitnot）。
/// 期望值手工锚定（MySQL 语义）：~5 = -6（i64 取反 -x-1）；
/// ~0x0F = bytes_bitnot('0f')；~vbin = bytes_bitnot(hex(vbin))。
#[test]
fn bitnot_text_rewrite_forms() {
    use super::rewrite_bit_arith_text_sql;
    let cols = vec!["vbin".to_string()];
    // 整数字面量 → bit_not
    assert_eq!(
        rewrite_bit_arith_text_sql("select ~5", &cols),
        "select bit_not(5)"
    );
    // Bytes 列 → bytes_bitnot(hex(col))
    assert_eq!(
        rewrite_bit_arith_text_sql("select ~vbin from t", &cols),
        "select bytes_bitnot(hex(vbin)) from t"
    );
    // 0x 前缀 → bytes_bitnot
    assert_eq!(
        rewrite_bit_arith_text_sql("select ~0x0F", &cols),
        "select bytes_bitnot('0f')"
    );
    // b'位串' → bytes_bitnot（位值 hex 化）
    assert_eq!(
        rewrite_bit_arith_text_sql("select ~b'101'", &cols),
        "select bytes_bitnot('5')"
    );
    // 无 Bytes 语境的通用兜底（cols 为空）：~col → bit_not(col)
    assert_eq!(
        rewrite_bit_arith_text_sql("select ~icol from t", &[]),
        "select bit_not(icol) from t"
    );
}
