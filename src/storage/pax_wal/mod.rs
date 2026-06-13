/// WAL 与 PaxBackend 集成 + 知识流订阅（纯二进制编解码）
///
/// 提供 WAL 条目的二进制编解码、PaxWalManager 管理器
/// 和 ChangeSubscriber 订阅机制。

mod codec;
mod types;
mod manager;
#[cfg(test)]
mod tests;

pub use types::{PaxWalEntry, PaxWalOp, ChangeNotification, ChangeSubscriber};
pub use manager::PaxWalManager;
