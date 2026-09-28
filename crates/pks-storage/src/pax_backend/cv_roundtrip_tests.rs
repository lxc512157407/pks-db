//! pax_io_column.rs CV 往返补测（基线 43%）
//! write_cv_to_vec ↔ read_cv_from_slice 各 tag 往返 + 截断防护

mod cv_roundtrip_tests {
    use crate::columnar_store::types::ColumnValue;
    use crate::pax_backend::utils::{read_cv_from_slice, write_cv_to_vec};

    fn rt(cv: ColumnValue) -> ColumnValue {
        let mut buf = Vec::new();
        write_cv_to_vec(&mut buf, &cv);
        let (decoded, consumed) = read_cv_from_slice(&buf).expect("解码失败");
        assert_eq!(consumed, buf.len(), "consumed 应等于写入长度");
        decoded
    }

    #[test]
    fn null_roundtrip() {
        assert!(matches!(rt(ColumnValue::Null), ColumnValue::Null));
    }

    #[test]
    fn i64_roundtrip() {
        assert_eq!(
            rt(ColumnValue::I64(-987654321)),
            ColumnValue::I64(-987654321)
        );
        assert_eq!(rt(ColumnValue::I64(0)), ColumnValue::I64(0));
        assert_eq!(rt(ColumnValue::I64(i64::MIN)), ColumnValue::I64(i64::MIN));
    }

    #[test]
    fn f64_roundtrip() {
        assert_eq!(rt(ColumnValue::F64(2.5)), ColumnValue::F64(2.5));
        assert_eq!(rt(ColumnValue::F64(-0.125)), ColumnValue::F64(-0.125));
    }

    #[test]
    fn bool_roundtrip() {
        assert_eq!(rt(ColumnValue::Bool(true)), ColumnValue::Bool(true));
        assert_eq!(rt(ColumnValue::Bool(false)), ColumnValue::Bool(false));
    }

    #[test]
    fn str_roundtrip() {
        assert_eq!(
            rt(ColumnValue::Str("hello 世界".to_string())),
            ColumnValue::Str("hello 世界".to_string())
        );
        assert_eq!(
            rt(ColumnValue::Str(String::new())),
            ColumnValue::Str(String::new())
        );
    }

    /// Decimal128：unscaled 值往返保留；scale 不入字节流（由 schema 携带，
    /// write 侧忽略 `_`）——读回 scale=0 是当前字节格式的事实契约
    #[test]
    fn decimal_roundtrip() {
        let cv = ColumnValue::Decimal128(123456789012345678, 2);
        let mut buf = Vec::new();
        write_cv_to_vec(&mut buf, &cv);
        let (decoded, consumed) = read_cv_from_slice(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert!(
            matches!(decoded, ColumnValue::Decimal128(v, _) if v == 123456789012345678),
            "unscaled 值应保留"
        );
    }

    /// 截断防护：各 tag 下的短输入应报错而非 panic
    #[test]
    fn truncated_inputs_error_not_panic() {
        // I64 截断到 tag+4
        let mut buf = Vec::new();
        write_cv_to_vec(&mut buf, &ColumnValue::I64(1));
        assert!(read_cv_from_slice(&buf[..buf.len() - 4]).is_err());
        // Str 截断载荷
        let mut sb = Vec::new();
        write_cv_to_vec(&mut sb, &ColumnValue::Str("abcdef".to_string()));
        assert!(read_cv_from_slice(&sb[..sb.len() - 2]).is_err());
        // 空输入
        assert!(read_cv_from_slice(&[]).is_err());
    }
}
