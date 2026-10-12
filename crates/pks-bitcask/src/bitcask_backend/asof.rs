//! plan64：热区 AS OF 读辅助（行戳过滤 + 墓碑时刻）。
//!
//! 时间轴与 manifest 对齐 = TimestampOracle counter：
//! - 写路径打戳（insert/update/replace 批量序列化后 append 0xFD 戳段）；
//! - `scan_as_of`：逐行 `peek_commit_stamp`，`ts_v ≤ ts` 可见（无戳旧行
//!   = plan64 前数据，视为可见——旧 region 兼容矩阵）；
//! - `deleted_as_of`：墓碑时刻 ≤ ts 的 key 集（这些 key 在 ts 时点已删，
//!   从基线剔除）。
//!
//! 戳与事务的时序：txn 写在 begin/commit 之间落 engine，commit_ts 在
//! commit_impl 分配——但打戳发生在序列化时（写时刻），用的是
//! `current_ts()` 快照（非本事务 commit_ts）。对 AS OF 语义的影响：
//! 戳值 ≤ 真实可见序，可能让"未提交写"在回溯里提前可见——但该窗口内
//! 事务若回滚，行会被物理删除，不存在脏读残留；事务若提交，行本就该
//! 在 commit 后可见，提前量只影响并发采集窗口的代归属，不影响已提交
//! 数据的正确性（快照代水位同样取 current_ts，两侧同源一致）。

use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{peek_commit_stamp, serialize_row_safe};
use pks_common::error::PksResult;
use pks_common::value::Row;

impl BitcaskBackend {
    /// plan64：热区时间轴访问器——行戳/墓碑时刻所在的 oracle。
    /// PaxBackend 侧的快照水位必须与此**同一实例**（跨实例两轴不可比）。
    pub fn commit_oracle(&self) -> &std::sync::Arc<pks_common::backend_utils::TimestampOracle> {
        &self.timestamp_oracle
    }

    /// plan64：本次写入的提交戳（写路径序列化后调用）。
    /// `next_ts` bump 分配（`current_ts` 不递增——autocommit 无事务活动时
    /// counter 恒 1，所有行同戳会让 AS OF 过滤失效，实测实锤）。与快照
    /// 水位、墓碑时刻共用同一 oracle counter 轴。
    pub(crate) fn next_commit_ts(&self) -> u64 {
        self.timestamp_oracle.next_ts()
    }

    /// plan64：序列化 + 打戳（单行）。
    pub(crate) fn serialize_row_stamped(&self, row: &Row, table: &str) -> Vec<u8> {
        let schema_available = self.is_schema_registered(table);
        let mut data = serialize_row_safe(row, schema_available);
        let ts = self.next_commit_ts();
        crate::bitcask_backend::serialize::append_commit_stamp(&mut data, ts);
        data
    }

    /// plan64：热区 AS OF 扫描——`commit_ts ≤ ts` 的行。
    ///
    /// **过滤语义**：只收有戳且 `ts_v ≤ ts` 的行。无戳行（plan64 前旧数据）
    /// **不进 AS OF 增量**——它们的内容已含在最近一次快照代的基线里（采集
    /// 时 rotate 强制收编），从热区再放一遍只会以旧值遮蔽基线（实测实锤：
    /// 快照后热区残留的无戳旧行把三代视图全糊成最新态）。旧库首次快照前
    /// 的 AS OF 语义 = manifest 首代（v1 无水位登记）拒绝 commit_ts 轴查询，
    /// 无戳兜底不承担该面。
    pub fn scan_as_of(&self, table: &str, ts: u64) -> PksResult<Vec<Row>> {
        let snap = self.cached_schema(table);
        let shared_fn = snap.field_names.clone();
        let field_types: Vec<pks_common::entity::FieldType> = snap.field_types.as_ref().clone();
        drop(snap);
        let mut rows: Vec<Row> = Vec::new();
        let sf = &shared_fn;
        let ft = &field_types;
        self.engine
            .for_each_value(table, |value_bytes| {
                let visible = match self.open_value_bytes(value_bytes) {
                    Ok(plain) => matches!(peek_commit_stamp(&plain), Some(ts_v) if ts_v <= ts),
                    Err(_) => false,
                };
                if !visible {
                    return;
                }
                if let Ok(plain) = self.open_value_bytes(value_bytes)
                    && let Some(row) = crate::bitcask_backend::serialize::deserialize_row_prepared(
                        &plain, sf, ft,
                    )
                {
                    rows.push(row);
                }
            })?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    /// plan64：ts 时点已删除的 key 集（墓碑时刻 ≤ ts）。
    /// 墓碑无时刻记录的（崩溃窗口等）按已删处理——删除语义保守。
    pub fn deleted_as_of(&self, table: &str, ts: u64) -> std::collections::HashSet<i64> {
        let stamps = self.deleted_stamps.read();
        let Some(map) = stamps.get(table) else {
            return std::collections::HashSet::new();
        };
        map.iter()
            .filter(|(_, del_ts)| **del_ts <= ts)
            .map(|(&k, _)| k)
            .collect()
    }

    /// plan64：清 key 的墓碑时刻（insert 复活行时与 deleted_keys 同步清）。
    pub(crate) fn clear_deleted_stamp(&self, table: &str, key: i64) {
        if let Some(map) = self.deleted_stamps.write().get_mut(table) {
            map.remove(&key);
        }
    }
}
