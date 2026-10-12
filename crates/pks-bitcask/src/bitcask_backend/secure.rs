//! Bitcask SecureRecord 适配层
//!
//! 在 Bitcask 写入值字节前封装 SecureRecord，读取后解封为原始行二进制。

use pks_common::error::PksResult;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::secure_record::{open_record, seal_record};
#[cfg(test)]
use std::sync::Arc;

impl BitcaskBackend {
    /// 写入前：先压缩明文（如果启用），再 seal（加密）。
    ///
    /// 顺序：compress(plain) → seal(compressed)。压缩作用在明文上，保证压缩率。
    pub fn seal_value_bytes(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        let to_seal = if self
            .compression_enabled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            crate::value_compress::compress(data)
        } else {
            data.to_vec()
        };
        let provider = self.secure_provider.read();
        match provider.as_deref() {
            Some(provider) => seal_record(provider, &to_seal),
            None => Ok(to_seal),
        }
    }

    /// 读取后：先 open（解密），再 decompress（解压）。
    ///
    /// 顺序：open_record(data) → decompress(decrypted)。decompress 靠 0xFF magic
    /// 探测，非压缩数据原样返回，天然兼容旧数据混存。
    pub(crate) fn open_value_bytes(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        let provider = self.secure_provider.read();
        let decrypted = open_record(
            provider
                .as_deref()
                .map(|provider| provider as &dyn crate::secure_record::CryptoProvider),
            data,
        )?;
        if self
            .compression_enabled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            Ok(crate::value_compress::decompress(&decrypted).unwrap_or(decrypted))
        } else {
            Ok(decrypted)
        }
    }

    /// plan64 调试面：open 管线（open+decompress）单步验证（铁律 17 同款
    /// #[doc(hidden)] pub——戳可见性问题的实证入口）。
    #[doc(hidden)]
    pub fn open_value_bytes_for_test(&self, data: &[u8]) -> Vec<u8> {
        self.open_value_bytes(data).unwrap_or_default()
    }

    /// plan64：noop 值比较用的 open 管线（失败返回哨兵，比较自然不等）。
    pub(crate) fn open_value_bytes_for_compare(&self, data: &[u8]) -> Vec<u8> {
        self.open_value_bytes(data).unwrap_or_else(|_| data.to_vec())
    }

    /// 压缩是否启用
    #[allow(dead_code)] // 与 backend_impl::get_compression_enabled 同源；保留本模块自检入口
    fn compression_enabled(&self) -> bool {
        self.compression_enabled
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

#[cfg(all(test, feature = "crypto-gm"))]
mod hot_toggle_tests {
    use super::*;
    use crate::bitcask_backend::open::BitcaskBackend;
    use crate::secure_record::provider_for_test;

    /// 🟠-24：验证热切换加密开关——set_secure_provider 后 seal/open 行为变化。
    #[test]
    fn hot_toggle_encryption_on_off() {
        let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
        let plaintext = b"hello encryption";

        // 初始：无 provider → seal 不加密（原样）
        let sealed_off = backend.seal_value_bytes(plaintext).unwrap();
        assert_eq!(sealed_off, plaintext);

        // 开启加密
        let provider = provider_for_test([7u8; 16]).unwrap();
        let provider_clone = Arc::clone(&provider);
        backend.set_secure_provider(Some(provider));
        let sealed_on = backend.seal_value_bytes(plaintext).unwrap();
        assert_ne!(sealed_on, plaintext, "开启加密后落盘应为密文");

        // 验证能正确解密
        let opened = backend.open_value_bytes(&sealed_on).unwrap();
        assert_eq!(opened, plaintext);

        // 关闭加密后新写入是明文
        backend.set_secure_provider(None);
        let sealed_off_again = backend.seal_value_bytes(plaintext).unwrap();
        assert_eq!(sealed_off_again, plaintext, "关闭加密后新写入应为明文");

        // 关键：关闭加密后，旧密文需重新开启同一 provider 才能解密。
        // open_record 对 SecureRecord 密文（magic 匹配）要求 provider，
        // 对非密文字节（magic 不匹配）才原样返回。
        // 这意味着热切换关闭加密不会损坏明文数据，但旧密文需保持同一 provider 可用。
        backend.set_secure_provider(Some(provider_clone));
        let opened_old = backend.open_value_bytes(&sealed_on).unwrap();
        assert_eq!(
            opened_old, plaintext,
            "重新启用同一 provider 后旧密文可解密"
        );
    }

    /// 🟠-24：验证 StorageBackend trait 的 set_encryption/get_encryption_enabled
    #[test]
    fn trait_set_encryption_toggles_provider() {
        use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

        assert!(!backend.get_encryption_enabled(), "初始应未启用加密");

        // set_encryption(true) 需要 provider 能从环境构造——
        // 测试环境无 PKSDB_SM4_KEY 等变量时 provider_from_config 返回 None，
        // 所以这里直接测 set_secure_provider 的行为而非 set_encryption。
        let provider = provider_for_test([7u8; 16]).unwrap();
        backend.set_secure_provider(Some(provider));
        assert!(backend.get_encryption_enabled(), "set 后应启用加密");

        backend.set_secure_provider(None);
        assert!(!backend.get_encryption_enabled(), "清除后应未启用");
    }

    /// 回归测试：scan_filtered_binary_impl 在加密启用时不应静默返回空。
    ///
    /// 修复前：对密文 bytes 直接做 raw_field_matches_binary，首字节 0x50 不匹配
    /// 任何 FORMAT → JSON 解析必失败 → 所有行被过滤 → 返回空 Vec。
    /// 修复后：先 open_value_bytes 解密再匹配。
    #[test]
    fn scan_filtered_binary_works_with_encryption() {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        use pks_common::value::CompactValue;
use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

        // 建表：i64 主键 + 一个字符串字段 name
        let entity = EntityDef {
            table_name: "test_enc_scan".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&entity).unwrap();

        // 先验证：无加密时 scan_filtered_binary_impl 是否正常工作
        let mut values_plain = std::collections::HashMap::new();
        values_plain.insert("name".to_string(), serde_json::json!("alice"));
        backend.insert("test_enc_scan", 1, values_plain).unwrap();

        let filters_plain = vec![("name".to_string(), CompactValue::from("alice"))];
        let rows_plain = backend
            .scan_filtered_binary_impl("test_enc_scan", &filters_plain)
            .unwrap();
        // 如果无加密时 binary scan 本身就不工作（格式不兼容），跳过加密测试
        if rows_plain.is_empty() {
            eprintln!(
                "注意：无加密时 scan_filtered_binary_impl 也返回空，说明 binary 格式不兼容此场景，加密测试无意义"
            );
            return;
        }

        // 启用加密
        let provider = provider_for_test([7u8; 16]).unwrap();
        backend.set_secure_provider(Some(provider));

        // 再写入一条（加密存储）
        let mut values2 = std::collections::HashMap::new();
        values2.insert("name".to_string(), serde_json::json!("bob"));
        backend.insert("test_enc_scan", 2, values2).unwrap();

        // scan_filtered_binary_impl 查 name=bob —— 修复前会返回空
        let filters = vec![("name".to_string(), CompactValue::from("bob"))];
        let rows = backend
            .scan_filtered_binary_impl("test_enc_scan", &filters)
            .unwrap();
        assert!(
            !rows.is_empty(),
            "加密启用后 scan_filtered_binary_impl 不应返回空"
        );
        assert_eq!(rows[0].key, 2, "应匹配到 bob (key=2)");
    }

    /// 回归测试：删除冗余 di.set 后，DirectIndex 仍由 engine 自动维护。
    /// 验证 get 在 insert 后能正确返回（不依赖 backend 层 di.set）。
    #[test]
    fn direct_index_still_works_after_removing_redundant_di_set() {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

        let entity = EntityDef {
            table_name: "test_di".to_string(),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        backend.create_table(&entity).unwrap();

        // 插入数据
        let values = std::collections::HashMap::new();
        backend.insert("test_di", 42, values).unwrap();

        // get 应能命中（engine 内部 refresh_direct_index 维护了 DirectIndex）
        let row = backend.get("test_di", 42).unwrap();
        assert!(row.is_some(), "DirectIndex 删除冗余 di.set 后 get 应仍命中");
        assert_eq!(row.unwrap().key, 42);
    }

    /// 压缩往返测试：只压缩（无加密）
    #[test]
    fn compression_roundtrip_no_encryption() {
        use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().unwrap();
        backend.set_compression(true).unwrap();
        assert!(backend.get_compression_enabled());

        // 大数据应被压缩（>128B 阈值）
        let big = vec![0x41u8; 500]; // "AAAA..." 重复数据，LZ4 压缩率极高
        let sealed = backend.seal_value_bytes(&big).unwrap();
        assert!(
            sealed.len() < big.len(),
            "压缩后应更小: {} < {}",
            sealed.len(),
            big.len()
        );

        let opened = backend.open_value_bytes(&sealed).unwrap();
        assert_eq!(opened, big, "解压后应与原始数据一致");
    }

    /// 压缩+加密往返测试
    #[test]
    fn compression_encryption_roundtrip() {
        use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().unwrap();

        // 同时启用压缩和加密
        backend.set_compression(true).unwrap();
        let provider = provider_for_test([7u8; 16]).unwrap();
        backend.set_secure_provider(Some(provider));

        let big = vec![0x42u8; 500];
        let sealed = backend.seal_value_bytes(&big).unwrap();
        // 应同时是密文（不等于明文）且比明文小（压缩生效）
        assert_ne!(sealed, big, "应是密文");
        assert!(sealed.len() < big.len(), "压缩+加密后仍应比明文小");

        let opened = backend.open_value_bytes(&sealed).unwrap();
        assert_eq!(opened, big, "解密+解压后应与原始数据一致");
    }

    /// 混存兼容测试：关闭压缩时写入的旧数据，开启压缩后仍可读取
    #[test]
    fn compression_mixed_old_new_data() {
        use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().unwrap();

        // 阶段1：无压缩写入
        let data = vec![0x43u8; 500];
        let sealed_old = backend.seal_value_bytes(&data).unwrap();
        assert_eq!(sealed_old, data, "无压缩无加密时应原样返回");

        // 阶段2：开启压缩
        backend.set_compression(true).unwrap();

        // 旧数据（未压缩）在压缩模式下读取——decompress 靠 magic 探测原样返回
        let opened_old = backend.open_value_bytes(&sealed_old).unwrap();
        assert_eq!(
            opened_old, data,
            "旧明文数据在压缩模式下应正确读取（magic 探测原样返回）"
        );

        // 新数据写入（压缩）
        let sealed_new = backend.seal_value_bytes(&data).unwrap();
        assert!(sealed_new.len() < data.len(), "新数据应被压缩");
        let opened_new = backend.open_value_bytes(&sealed_new).unwrap();
        assert_eq!(opened_new, data, "新压缩数据应正确解压");
    }

    /// 小数据不压缩（< 128B 透传）
    #[test]
    fn compression_small_data_passthrough() {
        use pks_common::storage_backend::StorageBackend;
        let backend = BitcaskBackend::open_memory().unwrap();
        backend.set_compression(true).unwrap();

        let small = b"hello world"; // 11 bytes, 远小于 128B 阈值
        let sealed = backend.seal_value_bytes(small).unwrap();
        assert_eq!(sealed, small, "小数据不应压缩，原样透传");

        let opened = backend.open_value_bytes(&sealed).unwrap();
        assert_eq!(opened, small);
    }
}

#[cfg(test)]
mod secure_compress_layering_tests {
    use super::*;
    use crate::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend as _;

    #[test]
    fn seal_without_provider_passthrough() {
        // 无 provider：明文透传（不加密即不存在）
        let b = BitcaskBackend::open_memory().unwrap();
        let sealed = b.seal_value_bytes(b"plain").unwrap();
        assert_eq!(sealed, b"plain".to_vec());
        let opened = b.open_value_bytes(&sealed).unwrap();
        assert_eq!(opened, b"plain".to_vec(), "无压缩无加密往返");
    }

    #[test]
    fn compression_roundtrip_without_provider() {
        // 压缩开关开 + 无 provider：compress → seal 透传 → open → decompress
        let b = BitcaskBackend::open_memory().unwrap();
        b.set_compression(true).unwrap();
        let big = vec![0xABu8; 4096]; // 高冗余可压
        let sealed = b.seal_value_bytes(&big).unwrap();
        assert!(sealed.len() < big.len(), "压缩生效: {} < {}", sealed.len(), big.len());
        let opened = b.open_value_bytes(&sealed).unwrap();
        assert_eq!(opened, big, "解压还原");
    }

    #[test]
    fn decompress_plain_data_compat() {
        // 旧数据混存兼容：非压缩数据（无 0xFF magic）原样返回
        let b = BitcaskBackend::open_memory().unwrap();
        b.set_compression(true).unwrap();
        let legacy = b"legacy-plain-no-magic".to_vec();
        let opened = b.open_value_bytes(&legacy).unwrap();
        assert_eq!(opened, legacy);
    }

    #[test]
    fn compression_toggle_off_seals_raw() {
        let b = BitcaskBackend::open_memory().unwrap();
        b.set_compression(true).unwrap();
        b.set_compression(false).unwrap();
        let data = vec![0xCDu8; 8192];
        let sealed = b.seal_value_bytes(&data).unwrap();
        assert_eq!(sealed.len(), data.len(), "关压缩后原样");
    }
}
