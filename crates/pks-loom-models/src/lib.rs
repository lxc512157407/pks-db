//! pks-loom-models — PKS-DB 并发结构的 loom 确定性仿真模型（plan41 W1-1，差距 1）
//!
//! 定位与双轨关系（见 Cargo.toml 注释）：
//! - 本 crate = 真 loom 枚举档（`RUSTFLAGS="--cfg loom" cargo test`），
//!   模型与库内 std 冒烟模型同构（crates/pks-storage/src/wal/loom_model.rs、
//!   batch_window_model.rs、crates/pks-bitcask/.../txn_journal_model.rs）。
//! - loom 的价值 = 把"调度敏感 bug 的验证"从"碰运气的复现序列"升级为
//!   "全交错枚举的穷举证明"——修复后重跑绿了，等于证明修复对全部交错成立。
//!
//! 模型清单：
//! 1. `broken_vs_cas`     坏/好对照演示：非原子 read-modify-write 丢更新 vs CAS
//!                        （loom 枚举抓 bug 的最小验证面，差距 7 的验证模式）
//! 2. `wal_group_commit`  WAL GroupCommit：并发 LSN 分配不重不漏 + fsync 栅栏
//! 3. `occ_txn_journal`   OCC 撤销日志状态机：终态移除对后续读者立即可见
//!
//! 跑法：
//! - 枚举模式（穷举全交错）：`RUSTFLAGS="--cfg loom" cargo test -p pks-loom-models`
//! - 单遍冒烟（std 转发）  ：`cargo test -p pks-loom-models`
//! - 失败重放：loom 断言失败时打印的 interleaving 日志即最小反例，
//!   `LOOM_MAX_PREEMPTIONS` / `LOOM_MAX_BRANCHES` 可控制枚举规模。

#[cfg(test)]
mod broken_vs_cas;
#[cfg(test)]
mod occ_txn_journal;
#[cfg(test)]
mod wal_group_commit;
