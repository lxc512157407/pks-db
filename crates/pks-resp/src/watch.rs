//! BATCH-132：WATCH / MULTI-EXEC 乐观 CAS 的全局 key 版本表。
//!
//! # 语义（对齐 Redis，能力边界诚实登记）
//!
//! - `WATCH key [key...]`：记录各 key 当时的 `(版本, flush 代数)` 快照
//!   （连接私有，存 `MultiState.watched`）。
//! - 任何连接的**写命令**执行成功后递增其触及 key 的版本
//!   （`handlers::dispatch` 尾部 `bump_for_write`；key 集合复用 BATCH-126 的
//!   `touched_keys` 提取表）。
//! - `EXEC` 前逐个比对快照：任一变化 ⇒ 放弃队列并回 null array（Redis：
//!   EXEC 返回 `(nil)`）。成功后清空 watch 集。
//! - `FLUSHDB`/`FLUSHALL` 递增全局 flush 代数（`bump_flush`）——全量变更
//!   让所有 WATCH 一次性失效，不逐 key 记版本。
//!
//! # 诚实边界
//!
//! - **CAS 校验与 EXEC 执行之间存在 check-then-act 窗口**（Redis 单线程天然
//!   无此窗；本实现连接并发执行，WATCH 只保证「执行前最后一次观察」——
//!   校验后、执行中仍可能被其他连接插入写。等价于 Redis 的「乐观锁 + 不保证
//!   原子性」，READ COMMITTED 级并发语义）。README 边界登记。
//! - `MOVE key db` 只递增源库 key（目标库同名 key 的 WATCH 不被失效）——
//!   跨库迁移的窄边界，源侧覆盖主路径。
//! - 版本表只增不清（每 key 8 字节），`FLUSH*` 不清表；长跑进程的内存代价
//!   = O(历史写过的 key 数)。可接受（Redis 同量级元数据），如需回收另案。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use parking_lot::Mutex;

type Key = (u8, Vec<u8>);

static VERSIONS: OnceLock<Mutex<HashMap<Key, u64>>> = OnceLock::new();
/// FLUSHDB/FLUSHALL 的全局代数（全量变更 ⇒ 所有 WATCH 失效）。
static FLUSH_EPOCH: AtomicU64 = AtomicU64::new(0);

fn table() -> &'static Mutex<HashMap<Key, u64>> {
    VERSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 读当前 `(key 版本, flush 代数)` 快照（WATCH 记录 / EXEC 比对共用）。
pub(crate) fn snapshot(db: u8, key: &[u8]) -> (u64, u64) {
    let v = table()
        .lock()
        .get(&(db, key.to_vec()))
        .copied()
        .unwrap_or(0);
    (v, FLUSH_EPOCH.load(Ordering::Acquire))
}

/// 递增单 key 版本。
pub(crate) fn bump(db: u8, key: &[u8]) {
    let mut t = table().lock();
    *t.entry((db, key.to_vec())).or_insert(0) += 1;
}

/// 全库清空：递增 flush 代数。
pub(crate) fn bump_flush() {
    FLUSH_EPOCH.fetch_add(1, Ordering::Release);
}

/// 写命令执行后的记账入口（`handlers::dispatch` 尾部调用；错误回复不记账）。
pub(crate) fn bump_for_write(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) {
    if name == "flushdb" || name == "flushall" {
        bump_flush();
        return;
    }
    if !crate::commands_ext::is_key_write_cmd(name) {
        return;
    }
    let db = h.db.load(Ordering::Acquire);
    for k in crate::commands_ext::touched_keys(name, rest) {
        bump(db, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_bumps_and_snapshot_observes() {
        let db = 9u8; // 专用库号，避免与其它测试的 db0 串扰
        let before = snapshot(db, b"wk1");
        bump(db, b"wk1");
        let after = snapshot(db, b"wk1");
        assert_eq!(after.0, before.0 + 1);
        assert_eq!(after.1, before.1, "flush 代数不受单 key 写影响");
    }

    #[test]
    fn flush_epoch_invalidates_all() {
        let db = 10u8;
        let before = snapshot(db, b"wk2");
        bump_flush();
        let after = snapshot(db, b"wk2");
        assert_eq!(after.1, before.1 + 1);
    }
}
