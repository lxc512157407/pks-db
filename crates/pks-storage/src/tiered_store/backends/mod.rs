//! 冷层持久化后端实现集合
//!
//! 所有后端实现 `BlockPersistence` trait，按 table + block_idx 隔离存储。
//! trait 保持 sync；需要 async 的后端（如对象存储）在内部持有专用 runtime。
//!
//! ## 后端选择（部署模式驱动）
//!
//! | 后端 | 部署模式 | handle 语义 | 适用场景 |
//! |---|---|---|---|
//! | `LocalFileBlockPersistence` | 单机/默认 | 文件相对路径 bytes | 本地 NVMe/SSD |
//! | `ObjectStoreBlockPersistence` | 共享云存储 | object key bytes | S3/OSS/MinIO |
//! | `SharedWalBlockPersistence` | 分布式 | LSN bytes | 共享日志集群内冷存 |
//! | `RemoteBlockPersistence` | 存算分离 | RPC opaque token | 计算节点转发到存储节点 |

pub mod local_file;

#[cfg(feature = "object-store")]
pub mod object_store;

/// 存算分离 RPC 后端（plan34 #11 破环挪至 `distributed::tiered_rpc`——依赖
/// NodeRpcClient 在 distributed 域；此 re-export 保持 `backends::rpc::*` 路径零改动）
/// 存算分离 RPC 后端：plan34 #11 破环——真身在根包 `distributed::tiered_rpc`
/// （依赖 NodeRpcClient，storage 不能反向依赖）。`backends::rpc::*` 与
/// `backends::{serve_fetch_block, serve_store_block}` 的 re-export 由根包
/// src/storage/mod.rs 转发层补齐。
pub use local_file::LocalFileBlockPersistence;

#[cfg(feature = "object-store")]
pub use object_store::ObjectStoreBlockPersistence;

#[cfg(feature = "distributed")]
pub use rpc::RemoteBlockPersistence;
