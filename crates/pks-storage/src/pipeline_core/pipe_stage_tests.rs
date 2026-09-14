//! pipeline_core PipeStage trait 默认语义（首测）

mod pipe_stage_tests {
    use crate::pax_backend::core::PaxCore;
    use crate::pipeline_core::PipeStage;
    use pks_bitcask::core::StorageCore;

    /// 直通 Stage（全默认实现）
    struct IdentityStage {
        inner: PaxCore,
    }

    impl PipeStage for IdentityStage {} // 全默认实现（forward/backward/is_reversible）

    impl StorageCore for IdentityStage {
        fn get_raw(&self, key: &[u8]) -> pks_common::error::PksResult<Option<Vec<u8>>> {
            self.inner.get_raw(key)
        }
        fn put_raw(&self, key: &[u8], value: &[u8]) -> pks_common::error::PksResult<()> {
            self.inner.put_raw(key, value)
        }
        fn delete_raw(&self, key: &[u8]) -> pks_common::error::PksResult<()> {
            self.inner.delete_raw(key)
        }
        fn exists_raw(&self, key: &[u8]) -> pks_common::error::PksResult<bool> {
            self.inner.exists_raw(key)
        }
        fn flush(&self) -> pks_common::error::PksResult<()> {
            self.inner.flush()
        }
        fn engine_name(&self) -> &str {
            "identity"
        }
    }

    #[test]
    fn default_forward_backward_identity() {
        let s = IdentityStage {
            inner: PaxCore::new(),
        };
        // 默认 forward/backward 恒等
        assert_eq!(s.forward(b"abc").unwrap(), b"abc".to_vec());
        assert_eq!(s.backward(b"xyz").unwrap(), b"xyz".to_vec());
        // 默认可逆
        assert!(s.is_reversible());
        // StorageCore 能力保留
        s.put_raw(b"k", b"v").unwrap();
        assert_eq!(s.get_raw(b"k").unwrap().as_deref(), Some(&b"v"[..]));
        assert!(s.exists_raw(b"k").unwrap());
        s.delete_raw(b"k").unwrap();
        assert!(!s.exists_raw(b"k").unwrap());
        assert_eq!(s.engine_name(), "identity");
    }
}
