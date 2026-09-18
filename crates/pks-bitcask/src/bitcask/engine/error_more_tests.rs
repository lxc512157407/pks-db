//! bitcask::engine::error 补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 21.21%——Display 全变体 / source 链 /
//! From<PksError> 双分支零覆盖。错误消息是下游 is_table_missing 宽严匹配
//! （R7 语义分层）的契约面，逐变体钉死。

use super::error::{EngineError, EngineResult};
use std::error::Error;

/// Display 七变体逐一断言（错误文案 = 下游匹配契约）
#[test]
fn display_all_variants_exact_text() {
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "no file");
    let cases: Vec<(EngineError, &str)> = vec![
        (EngineError::Io(io_err), "IO: no file"),
        (
            EngineError::Corrupted {
                offset: 42,
                reason: "bad magic".to_string(),
            },
            "corrupted at offset 42: bad magic",
        ),
        (
            EngineError::InvalidConfig("tiny".to_string()),
            "invalid config: tiny",
        ),
        (
            EngineError::NamespaceNotFound("t1".to_string()),
            "namespace not found: t1",
        ),
        (
            EngineError::NamespaceExists("t1".to_string()),
            "namespace already exists: t1",
        ),
        (EngineError::NamespaceIdExhausted, "namespace id exhausted"),
        (EngineError::KeyNotFound, "key not found"),
    ];
    for (e, want) in cases {
        assert_eq!(e.to_string(), want, "variant {} 文案漂移", e);
    }
}

/// source 链：Io 透传内层 io::Error；其余变体无 source
#[test]
fn source_chain_only_for_io() {
    let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
    let e = EngineError::Io(io_err);
    let src = e.source().expect("Io 必有 source");
    assert_eq!(
        src.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::PermissionDenied
    );

    assert!(EngineError::KeyNotFound.source().is_none());
    assert!(
        EngineError::Corrupted {
            offset: 0,
            reason: "x".into()
        }
        .source()
        .is_none()
    );
}

/// From<io::Error>：? 传播路径
#[test]
fn from_io_error() {
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
    let e: EngineError = io_err.into();
    assert!(matches!(e, EngineError::Io(_)));
    assert_eq!(e.to_string(), "IO: gone");
}

/// From<EngineError> for PksError：Box 负载 + source 链保留（铁律 19）
#[test]
fn into_pks_error_preserves_source_chain() {
    let io_err = std::io::Error::new(std::io::ErrorKind::Other, "disk full");
    let e = EngineError::Io(io_err);
    let pks: pks_common::error::PksError = e.into();
    let display = pks.to_string();
    assert!(display.contains("disk full"), "PksError 透传引擎文案: {display}");
    // source 链经 Box<dyn Error> 保留
    let src = std::error::Error::source(&pks).expect("Box 负载应可作 source");
    assert!(
        src.downcast_ref::<std::io::Error>().is_some()
            || src.to_string().contains("disk full"),
        "source 链未断"
    );
}

/// From<PksError> for EngineError：StorageError 走 reason 直传，其他走 Debug 兜底
#[test]
fn from_pks_error_two_branches() {
    let storage = pks_common::error::PksError::StorageError("wal torn".to_string());
    let e: EngineError = storage.into();
    match &e {
        EngineError::Corrupted { offset, reason } => {
            assert_eq!(*offset, 0);
            assert_eq!(reason, "wal torn");
        }
        other => panic!("StorageError 应转 Corrupted，实得 {other:?}"),
    }

    let other = pks_common::error::PksError::NotImplemented("x".into());
    let e2: EngineError = other.into();
    match &e2 {
        EngineError::Corrupted { reason, .. } => {
            assert!(reason.contains("NotImplemented"), "Debug 兜底应含变体名: {reason}");
        }
        other2 => panic!("非 Storage 应转 Debug 兜底 Corrupted，实得 {other2:?}"),
    }
}

/// EngineResult 别名冒烟（往返 Ok/Err）
#[test]
fn engine_result_alias_smoke() -> EngineResult<()> {
    let r: EngineResult<u8> = Ok(7);
    assert_eq!(r?, 7);
    Ok(())
}
