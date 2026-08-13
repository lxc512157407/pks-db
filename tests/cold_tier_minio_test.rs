//! MinIO / 真实 S3 冷层端到端集成测试。
//!
//! 验证 `ObjectStoreBlockPersistence` 对接真实 S3 兼容存储（MinIO）的
//! write_block → read_block → delete_block 往返。LocalFile 与 InMemory 的完整
//! cold recovery 闭环已由 lib 单测覆盖（cold_recovery_*_roundtrip），本测试聚焦
//! "真实网络路径"是否闭环——这是云原生冷层（S3/OSS/MinIO）的生产前提。
//!
//! ## 运行方式
//!
//! 1. 启动 MinIO（Docker）：
//!    ```sh
//!    docker run -d -p 9000:9000 -p 9001:9001 \
//!      -e MINIO_ROOT_USER=minio -e MINIO_ROOT_PASSWORD=minio123 \
//!      --name minio minio/minio server /data --console-address ":9001"
//!    ```
//! 2. 创建 bucket（如 `pks-cold`）：可用 mc 或 MinIO 控制台（:9001）。
//! 3. 设置环境变量并跑：
//!    ```sh
//!    PKS_MINIO_ENDPOINT=http://localhost:9000 \
//!    PKS_MINIO_BUCKET=pks-cold \
//!    PKS_MINIO_KEY=minio \
//!    PKS_MINIO_SECRET=minio123 \
//!    PKS_MINIO_REGION=us-east-1 \
//!    cargo test --features object-store --test cold_tier_minio_test -- --nocapture
//!    ```
//!
//! CI 中通过 `PKS_MINIO_ENDPOINT` 环境变量控制是否跳过（CI 容器必有 MinIO 服务）。
//! 无环境变量时 early-return，不报失败。

#![cfg(feature = "object-store")]

use std::sync::Arc;

use object_store::aws::AmazonS3Builder;
use pks_db::storage::tiered_store::{
    BlockPersistence, WarmBlock, backends::ObjectStoreBlockPersistence,
};

/// 读取 MinIO 连接配置；endpoint 缺失 → 跳过（非失败）。
fn minio_env() -> Option<(String, String, String, String, String)> {
    let endpoint = std::env::var("PKS_MINIO_ENDPOINT")
        .ok()
        .filter(|s| !s.is_empty())?;
    let bucket = std::env::var("PKS_MINIO_BUCKET").unwrap_or_else(|_| "pks-cold".to_string());
    let key = std::env::var("PKS_MINIO_KEY").unwrap_or_else(|_| "minio".to_string());
    let secret = std::env::var("PKS_MINIO_SECRET").unwrap_or_else(|_| "minio123".to_string());
    let region = std::env::var("PKS_MINIO_REGION").unwrap_or_else(|_| "us-east-1".to_string());
    Some((endpoint, bucket, key, secret, region))
}

fn sample_warm_block(idx: usize) -> WarmBlock {
    WarmBlock {
        block_idx: idx,
        compressed_columns: vec![],
        raw_columns: vec![],
        keys: vec![
            1000 * idx as i64,
            1000 * idx as i64 + 1,
            1000 * idx as i64 + 2,
        ],
        deleted: vec![false, false, true],
        row_count: 3,
        original_size: 512,
        compressed_size: 128,
        last_access: Some(std::time::Instant::now()),
    }
}

/// MinIO cold tier 往返：write → read → 校验 → delete → 确认读不到。
#[tokio::test]
async fn minio_cold_tier_roundtrip() {
    let Some((endpoint, bucket, key, secret, region)) = minio_env() else {
        eprintln!("PKS_MINIO_ENDPOINT 未设置，跳过 MinIO 集成测试");
        return;
    };

    let store = AmazonS3Builder::new()
        .with_endpoint(&endpoint)
        .with_bucket_name(&bucket)
        .with_access_key_id(&key)
        .with_secret_access_key(&secret)
        .with_region(&region)
        .with_allow_http(true) // MinIO 常用 HTTP
        .build()
        .expect("MinIO/S3 连接失败，检查 endpoint/bucket/凭证");

    let persistence = ObjectStoreBlockPersistence::with_store(Arc::new(store), "pks/ci");

    let table = "ci_cold_roundtrip";
    let block = sample_warm_block(42);

    // write
    let handle = persistence
        .write_block(table, 42, &block)
        .expect("write_block 应成功");
    assert!(
        std::str::from_utf8(&handle).unwrap().ends_with("/42.blk"),
        "object key 布局应含 block_idx"
    );

    // read 回，校验数据一致
    let loaded = persistence
        .read_block(table, 42, &handle)
        .expect("read_block 应成功")
        .expect("应读到刚写入的块");
    assert_eq!(loaded.block_idx, 42);
    assert_eq!(loaded.keys, vec![42000, 42001, 42002]);
    assert_eq!(loaded.row_count, 3);

    // delete 后读不到
    let empty: Vec<u8> = Vec::new();
    persistence
        .delete_block(table, 42, &empty)
        .expect("delete_block 应成功");
    assert!(
        persistence
            .read_block(table, 42, &handle)
            .unwrap()
            .is_none(),
        "删除后应读不到"
    );
}
