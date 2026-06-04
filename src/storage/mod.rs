/// 存储后端
pub mod emdb_backend;
pub use emdb_backend::{StorageBackend, Row};

// 保留 redb 作为备用后端
#[cfg(feature = "redb-backend")]
pub mod redb_backend;
