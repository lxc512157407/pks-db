//! WAL 线上契约类型（Plan34：自 src/storage/wal/types.rs 下沉）
//!
//! 定位：WalEntry / WalOpType / LSN newtype 族是 storage、distributed、hooks、
//! executor 四域共同引用的**线上数据结构**（WAL 记录格式即跨域契约），
//! 下沉 common 后各域共享一份定义；storage 侧原位 re-export 保持
//! 全库 `crate::storage::wal::{...}` 引用零改动。
//! WalWriteRequest（内部通道消息）与 WalConfig（存储配置）留 storage 域。

// ── LSN / TxnId Newtypes ──────────────────────────────────────────────
//
// 这些类型的存在是为了在**编译期**区分 4 个独立的 u64 序列号空间。
// 历史上 codebase 把它们全写成裸 u64，导致跨空间比较/赋值混用：
//   - WalEntry.lsn 和 prev_lsn 位置参数可静默交换（破坏 ARIES Undo 链）
//   - CDC 的 observe_lsn 被当作 WAL lsn 传入 read_from（导致拉取重复/漏取，
//     见 group_commit.rs:36 的 post-mortem 注释）
//   - SharedWal.global_lsn 与 GroupCommitWal.local_lsn 双分配（shared_wal.rs:417）
//
// 跟随 NodeId(u64) 模式：tuple struct + pub 内部 + From<u64> + Display。

macro_rules! lsn_newtype {
    ($name:ident, $doc:expr) => {
        #[doc = $doc]
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            serde::Serialize,
            serde::Deserialize,
        )]
        #[repr(transparent)]
        pub struct $name(pub u64);

        impl $name {
            #[inline]
            pub const fn new(v: u64) -> Self {
                Self(v)
            }
            #[inline]
            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl From<u64> for $name {
            #[inline]
            fn from(v: u64) -> Self {
                Self(v)
            }
        }

        impl From<$name> for u64 {
            #[inline]
            fn from(v: $name) -> u64 {
                v.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl std::ops::Add<u64> for $name {
            type Output = Self;
            #[inline]
            fn add(self, rhs: u64) -> Self {
                Self(self.0 + rhs)
            }
        }
    };
}

lsn_newtype!(
    WalLsn,
    "WAL-local Log Sequence Number (`WalEntry.lsn` / `prev_lsn` / the LSN allocated by GroupCommitWal)."
);
lsn_newtype!(
    GlobalLsn,
    "Distributed global LSN (`SharedWal.global_lsn`) — a **different numbering space** from WalLsn; not interchangeable."
);
lsn_newtype!(
    ObserveLsn,
    "CDC / ChangeBus observation-stream LSN (`ChangeBus.lsn` / `cdc.rs` pseudo_lsn) — a different space from WalLsn."
);
lsn_newtype!(TxnId, "Transaction ID (`WalEntry.txn_id`, 0 = non-transactional system operation).");

/// WAL 单条记录
#[derive(Debug, Clone)]
pub struct WalEntry {
    /// LSN (Log Sequence Number)
    pub lsn: WalLsn,
    /// 事务 ID（0 表示系统操作，非事务性）
    pub txn_id: TxnId,
    /// 前一条同事务记录的 LSN（用于 Undo 链）
    pub prev_lsn: WalLsn,
    /// 操作类型
    pub op_type: WalOpType,
    /// 表名
    pub table: String,
    /// key
    pub key: i64,
    /// 序列化后的数据（bincode）
    pub data: Vec<u8>,
    /// CRC32 校验和
    pub checksum: u32,
}

impl WalEntry {
    /// 创建新的 WAL 条目（自动计算 checksum）。
    ///
    /// **签名用 newtype 而非裸 u64**：lsn/txn_id/prev_lsn 是不同的语义空间，
    /// 交换 lsn 与 prev_lsn 在旧签名下会静默编译通过但破坏 ARIES Undo 链。
    pub fn new(
        lsn: WalLsn,
        txn_id: TxnId,
        prev_lsn: WalLsn,
        op_type: WalOpType,
        table: String,
        key: i64,
        data: Vec<u8>,
    ) -> Self {
        let mut entry = Self {
            lsn,
            txn_id,
            prev_lsn,
            op_type,
            table,
            key,
            data,
            checksum: 0,
        };
        entry.checksum = entry.compute_checksum();
        entry
    }

    /// 计算 CRC32 校验和（覆盖除 checksum 字段外的所有字段）
    pub fn compute_checksum(&self) -> u32 {
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&self.lsn.0.to_le_bytes());
        hasher.update(&self.txn_id.0.to_le_bytes());
        hasher.update(&self.prev_lsn.0.to_le_bytes());
        hasher.update(&[self.op_type as u8]);
        hasher.update(self.table.as_bytes());
        hasher.update(&self.key.to_le_bytes());
        hasher.update(&self.data);
        hasher.finalize()
    }

    /// 验证校验和
    pub fn verify_checksum(&self) -> bool {
        self.checksum == self.compute_checksum()
    }
}

/// WAL 操作类型（ARIES 完整版）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WalOpType {
    /// 事务开始
    Begin = 0,
    /// 插入操作
    Insert = 1,
    /// 更新操作
    Update = 2,
    /// 删除操作
    Delete = 3,
    /// 事务提交
    Commit = 4,
    /// 检查点
    Checkpoint = 5,
    /// 补偿日志记录（CLR，用于 Undo）
    CLR = 6,
    /// 事务中止（显式回滚完成标记）
    Abort = 7,
    /// DDL：创建表（data 字段为 EntityDef 的 JSON 序列化）
    CreateTable = 8,
    /// DDL：删除表
    DropTable = 9,
    /// 冷分层淘汰（data = bincode 序列化的 WarmBlock）
    ColdBlockEviction = 10,
    /// 集群级分片配置变更（data = serde_json 序列化的 (ShardConfig, ShardMap)）
    ///
    /// 走 Raft 决议：全集群 apply → 各节点切路由 + rebuild coordinator。
    /// 两阶段正确性：搬数据在提交此 entry 前完成。
    ShardConfigChange = 11,
    /// ACL：创建角色（data = serde_json 序列化的 Role）
    CreateRole = 12,
    /// ACL：删除角色（data = role_name 字符串）
    DropRole = 13,
    /// ACL：给角色授予权限（data = serde_json 序列化的 (String, Permission)）
    GrantPermission = 14,
    /// ACL：撤销角色权限（data = serde_json 序列化的 (role_name: String, privilege: Privilege, resource: Resource)）
    RevokePermission = 15,
}

impl WalOpType {
    /// u8 → WalOpType 反序列化（与 `as u8` 互为逆运算，供外部测试做往返覆盖）
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Begin),
            1 => Some(Self::Insert),
            2 => Some(Self::Update),
            3 => Some(Self::Delete),
            4 => Some(Self::Commit),
            5 => Some(Self::Checkpoint),
            6 => Some(Self::CLR),
            7 => Some(Self::Abort),
            8 => Some(Self::CreateTable),
            9 => Some(Self::DropTable),
            10 => Some(Self::ColdBlockEviction),
            11 => Some(Self::ShardConfigChange),
            12 => Some(Self::CreateRole),
            13 => Some(Self::DropRole),
            14 => Some(Self::GrantPermission),
            15 => Some(Self::RevokePermission),
            _ => None,
        }
    }

    /// 是否是事务性操作（需要 txn_id）
    pub fn is_transactional(&self) -> bool {
        matches!(
            self,
            Self::Begin | Self::Insert | Self::Update | Self::Delete | Self::CLR | Self::Abort
        )
    }

    /// 是否是更新型操作（修改数据）
    pub fn is_update(&self) -> bool {
        matches!(self, Self::Insert | Self::Update | Self::Delete | Self::CLR)
    }

    /// 是否是 DDL 操作（修改 schema）
    pub fn is_ddl(&self) -> bool {
        matches!(self, Self::CreateTable | Self::DropTable)
    }

    /// 是否是 ACL 操作（修改角色/权限）
    pub fn is_acl(&self) -> bool {
        matches!(
            self,
            Self::CreateRole | Self::DropRole | Self::GrantPermission | Self::RevokePermission
        )
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    fn entry(op: WalOpType) -> WalEntry {
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            op,
            "t".into(),
            1,
            vec![1, 2, 3],
        )
    }

    /// from_u8 ↔ as u8 全枚举往返（16 变体）
    #[test]
    fn wal_op_type_u8_roundtrip_all_variants() {
        let all = [
            WalOpType::Begin,
            WalOpType::Insert,
            WalOpType::Update,
            WalOpType::Delete,
            WalOpType::Commit,
            WalOpType::Checkpoint,
            WalOpType::CLR,
            WalOpType::Abort,
            WalOpType::CreateTable,
            WalOpType::DropTable,
            WalOpType::ColdBlockEviction,
            WalOpType::ShardConfigChange,
            WalOpType::CreateRole,
            WalOpType::DropRole,
            WalOpType::GrantPermission,
            WalOpType::RevokePermission,
        ];
        for (i, op) in all.iter().enumerate() {
            assert_eq!(*op as u8, i as u8, "repr(u8) 连续编号");
            assert_eq!(WalOpType::from_u8(*op as u8), Some(*op), "往返 {op:?}");
        }
        assert_eq!(WalOpType::from_u8(16), None, "越界 tag 返回 None");
        assert_eq!(WalOpType::from_u8(255), None);
    }

    /// is_transactional 语义：Begin/Insert/Update/Delete/CLR/Abort = true
    #[test]
    fn wal_is_transactional_semantics() {
        for op in [
            WalOpType::Begin,
            WalOpType::Insert,
            WalOpType::Update,
            WalOpType::Delete,
            WalOpType::CLR,
            WalOpType::Abort,
        ] {
            assert!(op.is_transactional(), "{op:?} 应是事务性");
        }
        for op in [
            WalOpType::Commit,
            WalOpType::Checkpoint,
            WalOpType::CreateTable,
            WalOpType::CreateRole,
        ] {
            assert!(!op.is_transactional(), "{op:?} 非事务性");
        }
    }

    /// is_update 语义：Insert/Update/Delete/CLR = true
    #[test]
    fn wal_is_update_semantics() {
        for op in [
            WalOpType::Insert,
            WalOpType::Update,
            WalOpType::Delete,
            WalOpType::CLR,
        ] {
            assert!(op.is_update(), "{op:?} 应是更新型");
        }
        assert!(!WalOpType::Begin.is_update());
        assert!(!WalOpType::Commit.is_update());
    }

    /// is_ddl 语义：仅 CreateTable/DropTable
    #[test]
    fn wal_is_ddl_semantics() {
        assert!(WalOpType::CreateTable.is_ddl());
        assert!(WalOpType::DropTable.is_ddl());
        assert!(!WalOpType::Insert.is_ddl());
        assert!(!WalOpType::CreateRole.is_ddl(), "ACL 不是 DDL");
    }

    /// is_acl 语义：四 ACL 变体
    #[test]
    fn wal_is_acl_semantics() {
        for op in [
            WalOpType::CreateRole,
            WalOpType::DropRole,
            WalOpType::GrantPermission,
            WalOpType::RevokePermission,
        ] {
            assert!(op.is_acl(), "{op:?} 应是 ACL");
        }
        assert!(!WalOpType::CreateTable.is_acl(), "DDL 不是 ACL");
    }

    /// 校验和：new 自动计算 + verify 通过 + 篡改后失败
    #[test]
    fn wal_entry_checksum_verify_and_tamper() {
        let mut e = entry(WalOpType::Insert);
        assert!(e.verify_checksum(), "new 自动算校验和应通过");
        // 篡改数据 → verify 失败
        e.data.push(0xFF);
        assert!(!e.verify_checksum(), "数据篡改必须被校验和捕获");
        // 篡改表名字段同理
        let mut e2 = entry(WalOpType::Update);
        e2.table = "other".into();
        assert!(!e2.verify_checksum(), "表名篡改必须被捕获");
        // 重算后恢复一致
        e2.checksum = e2.compute_checksum();
        assert!(e2.verify_checksum());
    }

    /// 校验和字段排除自身：相同条目重算稳定（确定性）
    #[test]
    fn wal_entry_checksum_deterministic() {
        let e1 = entry(WalOpType::Delete);
        let e2 = entry(WalOpType::Delete);
        assert_eq!(e1.checksum, e2.checksum, "同内容条目校验和一致");
        assert_ne!(
            entry(WalOpType::Insert).checksum,
            e1.checksum,
            "不同 op 校验和不同"
        );
    }
}
