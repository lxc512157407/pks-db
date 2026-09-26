use super::*;



fn failed(field: &str) -> ConfigFieldFailure {

    ConfigFieldFailure { field: field.into(), error: "test".into() }

}



/// 单字段回退：hnsw.ef_search 恢复旧值

#[test]

fn reverts_hnsw_ef_search() {

    let mut old = PksConfig::default();

    old.hnsw.ef_search = 100;

    let mut new = PksConfig::default();

    new.hnsw.ef_search = 999;

    revert_failed_fields(&mut new, &old, &[failed("hnsw.ef_search")]);

    assert_eq!(new.hnsw.ef_search, 100, "失败字段回退为旧值");

}



/// 成功字段不回退：未列出的字段保持新值

#[test]

fn keeps_applied_fields() {

    let old = PksConfig::default();

    let mut new = PksConfig::default();

    new.bm25.k1 = 2.5;

    new.hnsw.ef_search = 999;

    revert_failed_fields(&mut new, &old, &[failed("hnsw.ef_search")]);

    assert_eq!(new.bm25.k1, 2.5, "成功字段保留新值");

    assert_eq!(new.hnsw.ef_search, old.hnsw.ef_search);

}



/// 复合成组回退：enable_encryption 带 crypto_provider 一起回

#[test]

fn reverts_composite_encryption_pair() {

    let mut old = PksConfig::default();

    old.bitcask.enable_encryption = false;

    old.bitcask.crypto_provider = "sm4".into();

    let mut new = PksConfig::default();

    new.bitcask.enable_encryption = true;

    new.bitcask.crypto_provider = "aes".into();

    revert_failed_fields(&mut new, &old, &[failed("bitcask.enable_encryption")]);

    assert_eq!(new.bitcask.enable_encryption, false, "开关回退");

    assert_eq!(new.bitcask.crypto_provider, "sm4", "provider 成对回退");

}

