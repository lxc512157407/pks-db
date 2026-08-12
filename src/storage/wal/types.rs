use std::path::{Path, PathBuf};
use std::time::Duration;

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

lsn_newtype!(WalLsn, "WAL 本地 Log Sequence Number（`WalEntry.lsn` / `prev_lsn` / GroupCommitWal 分配的 LSN）。");
lsn_newtype!(GlobalLsn, "分布式全局 LSN（`SharedWal.global_lsn`）——与 WalLsn 是**不同的编号空间**，不可互赋。");
lsn_newtype!(ObserveLsn, "CDC / ChangeBus 观察流 LSN（`ChangeBus.lsn` / `cdc.rs` pseudo_lsn）——与 WalLsn 不同空间。");
lsn_newtype!(TxnId, "事务 ID（`WalEntry.txn_id`，0 = 非事务系统操作）。");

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
        matches!(
            self,
            Self::Insert | Self::Update | Self::Delete | Self::CLR
        )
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

/// WAL 写入请求（内部通道消息）
///
/// 一次请求可携带多条 entry：单条写入路径放入 `vec![entry]`，
/// 批量写入路径直接放入整批，实现「1 次 channel 交互 + 1 次批量 LSN 分配」。
pub(crate) struct WalWriteRequest {
    pub entries: Vec<WalEntry>,
    /// 写入完成通知（仅单条同步写入路径使用；批量异步路径为 None）
    pub done_tx: Option<std::sync::mpsc::Sender<Result<u64, String>>>,
}

/// Group Commit WAL 配置
pub struct WalConfig {
    /// WAL 文件路径
    pub path: PathBuf,
    /// 最大攒批数（达到此数量立即 fsync）
    pub max_batch_size: usize,
    /// 最大攒批等待时间（超过此时间强制 fsync）
    pub max_batch_wait: Duration,
    /// WAL 文件最大大小（超过后轮转）
    pub max_file_size: u64,
    /// OPT-2: eMMC 自适应刷盘阈值（字节数）
    ///
    /// 攒批数据达到此字节数立即 fsync，对齐 eMMC 擦除块大小（默认 4KB），
    /// 避免小于擦除块的写入触发 Read-Modify-Write，显著提升小写性能。
    /// 设为 0 表示不按字节触发，仅按 max_batch_size/max_batch_wait 触发。
    pub flush_bytes_threshold: usize,
}

impl WalConfig {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 64,
            max_batch_wait: Duration::from_millis(1),
            max_file_size: 256 * 1024 * 1024, // 256MB
            // OPT-2: 默认 4KB 对齐 eMMC 擦除块，小写性能 +50-100%
            flush_bytes_threshold: 4096,
        }
    }

    /// 激进配置：高吞吐场景
    pub fn high_throughput(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 256,
            max_batch_wait: Duration::from_millis(2),
            max_file_size: 1024 * 1024 * 1024, // 1GB
            // 高吞吐场景下放大阈值，进一步降低 fsync 次数
            flush_bytes_threshold: 16 * 1024,
        }
    }

    /// OPT-2: 嵌入式 eMMC 优化配置
    ///
    /// 针对 eMMC 小写场景调优：4KB 对齐刷盘 + 短超时防饿死。
    pub fn embedded_emmc(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            max_batch_size: 128,
            max_batch_wait: Duration::from_millis(100),
            max_file_size: 64 * 1024 * 1024, // 64MB
            flush_bytes_threshold: 4096,
        }
    }
}
