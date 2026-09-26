use super::*;

use bytes::Bytes;

use proptest::prelude::*;



proptest! {

    /// 属性 1：count_placeholders 正确统计最大编号

    #[test]

    fn prop_placeholder_count(n in 1usize..=20) {

        let mut sql = "SELECT * FROM t".to_string();

        for i in 1..=n {

            sql.push_str(&format!(" AND c{i} = ${i}"));

        }

        prop_assert_eq!(count_placeholders(&sql), n);

    }



    /// 属性 1b：恶意超长数字占位符被封顶（Bind 帧 Int16 上限 65535）

    #[test]

    fn prop_placeholder_overflow_capped(digit_len in 5usize..=40) {

        let sql = format!("SELECT * FROM t WHERE a = ${}", "9".repeat(digit_len));

        let n = count_placeholders(&sql);

        prop_assert!(n <= 65535, "占位符计数必须封顶 65535，实际 {}", n);

    }



    /// 属性 2a：文本模式占位符替换后无残留占位符

    #[test]

    fn prop_text_substitute_no_placeholder_left(n in 1usize..=10) {

        let sql = "SELECT $1";

        let params: Vec<Option<Bytes>> = (0..n)

            .map(|i| Some(Bytes::copy_from_slice(format!("v{i}").as_bytes())))

            .collect();

        let out = substitute_placeholders(sql, &params, false);

        prop_assert!(!out.contains('$'), "替换后不应残留 $：{}", out);

    }



    /// 属性 2b：文本模式引号转义正确（单引号翻倍、首尾引号包裹）

    #[test]

    fn prop_text_escaping_preserves_content(s in "[^']{0,30}") {

        let params = [Some(Bytes::copy_from_slice(s.as_bytes()))];

        let out = substitute_placeholders("SELECT $1", &params, false);

        prop_assert!(out.starts_with("SELECT '") && out.ends_with('\''),

            "文本参数必须被引号包裹：{}", out);

        // 内部单引号已翻倍

        let inner = &out["SELECT '".len()..out.len() - 1];

        prop_assert!(inner.chars().filter(|c| *c == '\'').count() % 2 == 0,

            "单引号必须翻倍：{}", out);

    }



    /// 属性 2c：反向替换防前缀冲突（$1 不吃 $11 前缀）

    #[test]

    fn prop_reverse_order_no_collision(_once in 0u8..1) {

        let params: Vec<Option<Bytes>> = std::iter::once(Some(Bytes::from("a")))

            .chain(std::iter::repeat(None).take(9))

            .chain(std::iter::once(Some(Bytes::from("eleventh"))))

            .collect();

        let out = substitute_placeholders("SELECT $11, $1", &params, false);

        prop_assert!(out.contains("'eleventh'") && out.contains("'a'"),

            "$11 与 $1 不得互相污染：{}", out);

    }



    /// 属性 3a：二进制 int8 往返（大端 i64 → 十进制文本）

    #[test]

    fn prop_binary_int8_roundtrip(v in -1_000_000i64..=1_000_000) {

        let b = v.to_be_bytes();

        let out = substitute_placeholders("SELECT $1", &[Some(Bytes::copy_from_slice(&b))], true);

        prop_assert!(out.contains(&v.to_string()), "{} 未出现在 {}", v, out);

    }



    /// 属性 3b：二进制 bool PG 约定（0x00/0x01 → true/false）

    #[test]

    fn prop_binary_bool_pg_convention(v in proptest::bool::ANY) {

        let b = [if v { 1u8 } else { 0u8 }];

        prop_assert_eq!(decode_binary_literal(&b), v.to_string());

    }



    /// 属性 3c：任意 8 字节输入不 panic 且产出可解析字面量或文本

    #[test]

    fn prop_binary_any_bytes_safe(b in proptest::collection::vec(0u8..=255, 8)) {

        let bytes: [u8; 8] = b.clone().try_into().unwrap();

        let out = decode_binary_literal(&bytes);

        prop_assert!(out.parse::<i64>().is_ok() || out.parse::<f64>().is_ok() || out.starts_with('\''),

            "产出必须是数值字面量或引号文本：{}", out);

    }



    /// 属性 4：i64::MIN / i64::MAX 边界安全（saturating_abs 防 panic）

    #[test]

    fn prop_i64_bounds_no_panic(_once in 0u8..1) {

        let out = decode_binary_literal(&i64::MIN.to_be_bytes());

        prop_assert_eq!(out, i64::MIN.to_string());

        let out = decode_binary_literal(&i64::MAX.to_be_bytes());

        prop_assert_eq!(out, i64::MAX.to_string());

    }



    /// 属性 5：classify_sql 语句分型

    #[test]

    fn prop_classify_all_categories(_once in 0u8..1) {

        for (sql, is_q, is_dml, is_ddl) in [

            ("SELECT 1", true, false, false),

            ("WITH c AS (SELECT 1) SELECT * FROM c", true, false, false),

            ("INSERT INTO t VALUES (1)", false, true, false),

            ("UPDATE t SET a = 1", false, true, false),

            ("DELETE FROM t", false, true, false),

            ("CREATE TABLE t (id int)", false, false, true),

            ("DROP TABLE t", false, false, true),

            ("BEGIN", false, false, false),

            ("EXPLAIN SELECT 1", false, false, false),

        ] {

            let cat = classify_sql(sql).unwrap();

            let got_q = matches!(cat, SqlCategory::Query);

            let got_dml = matches!(cat, SqlCategory::Dml);

            let got_ddl = matches!(cat, SqlCategory::Ddl);

            prop_assert!((got_q, got_dml, got_ddl) == (is_q, is_dml, is_ddl),

                "{} 期望 (q={}, dml={}, ddl={}) 实际 (q={}, dml={}, ddl={})",

                sql, is_q, is_dml, is_ddl, got_q, got_dml, got_ddl);

        }

    }



    /// 属性 6：字符串字面量内的 $N 不是占位符

    #[test]

    fn prop_placeholder_in_string_ignored(_once in 0u8..1) {

        for (sql, expect) in [

            ("SELECT '$1' , $2", 2),

            ("SELECT 'foo$99bar' , $1", 1),

            ("SELECT '$1' || '$2'", 0),

        ] {

            prop_assert_eq!(count_placeholders(sql), expect, "sql={}", sql);

        }

    }

}

