//! BATCH-139：消费者组元数据存取（plan70 Phase A+）。
//!
//! # 模型（Redis 语义的最小同构面）
//!
//! 每条流的组状态整体存于一个 `TAG_SGROUP=0x07` 键（key = stream 名）：
//!
//! ```text
//! StreamGroups {
//!     groups: Vec<GroupState>,          // 组名唯一
//! }
//! GroupState {
//!     name: Vec<u8>,                    // 组名
//!     last_delivered: (u64, u64),       // `>` 语义：此 id 之后才算新消息
//!     pel: Vec<PelEntry>,               // 待确认列表（读走未 ACK）
//! }
//! PelEntry {
//!     id: (u64, u64),
//!     consumer: Vec<u8>,                // 消费者名
//!     deliveries: u32,                  // 投递次数（XPENDING 最小面）
//! }
//! ```
//!
//! 编解码走 codec.rs 同款（count + len-prefixed / u64 BE），整键整读整写——
//! 本实现量级下 O(组数) 重写可接受（诚实边界：无 radix/NACK 索引，XCLAIM/
//! XAUTOCLAIM 不在本批）。`MKSTREAM`（XGROUP CREATE 顺带建空流）由命令层
//! 处理；组键空间独立于流数据（TAG 区分），DEL 流时命令层负责同步 DESTROY。

use super::codec::{read_bytes, read_u32, write_bytes, write_u32};
use super::stream_io::{read_u64_be, write_u64_be};
use super::*;

pub(crate) const TAG_SGROUP: u8 = 0x07;

/// 单条待确认记录（读走未 ACK）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PelEntry {
    pub id_ms: u64,
    pub id_seq: u64,
    pub consumer: Vec<u8>,
    pub deliveries: u32,
    /// 最近一次投递时刻（epoch ms）——XPENDING 明细的空闲时长基准。
    /// 编码随 BATCH-139 定稿；缺省 0 解码兼容（差分对拍抓出初版用 entry id
    /// 当时刻的 bug，空闲时长恒为天文数字）。
    pub delivered_at_ms: u64,
}

/// 一个消费者组的状态。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GroupState {
    pub name: Vec<u8>,
    pub last_delivered_ms: u64,
    pub last_delivered_seq: u64,
    pub pel: Vec<PelEntry>,
}

impl GroupState {
    pub fn find_pel(&self, ms: u64, seq: u64) -> Option<&PelEntry> {
        self.pel.iter().find(|p| p.id_ms == ms && p.id_seq == seq)
    }
}

/// 一条流的全部组状态（TAG_SGROUP 键的解码形）。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct StreamGroups {
    pub groups: Vec<GroupState>,
}

impl StreamGroups {
    pub fn group(&self, name: &[u8]) -> Option<&GroupState> {
        self.groups.iter().find(|g| g.name == name)
    }

    pub fn group_mut(&mut self, name: &[u8]) -> Option<&mut GroupState> {
        self.groups.iter_mut().find(|g| g.name == name)
    }
}

impl StructureIo<'_> {
    /// 组状态加载（无组 = 空结构，非错误——命令层按 NOGROUP 语义报错）。
    pub(crate) fn sgroup_load(&self, stream: &[u8]) -> StreamGroups {
        self.load(TAG_SGROUP, stream)
            .and_then(|buf| sgroup_decode(&buf))
            .unwrap_or_default()
    }

    /// 组状态落库（组全空 = 删键——不留空壳）。
    pub(crate) fn sgroup_store(&self, stream: &[u8], gs: &StreamGroups) -> Result<(), String> {
        if gs.groups.is_empty() {
            self.store(TAG_SGROUP, stream, None)
        } else {
            let buf = sgroup_encode(gs);
            self.store(TAG_SGROUP, stream, Some(&buf))
        }
    }
}

// ── 编解码 ───────────────────────────────────────────────────────────

pub(crate) fn sgroup_encode(gs: &StreamGroups) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + gs.groups.len() * 32);
    write_u32(&mut out, gs.groups.len() as u32);
    for g in &gs.groups {
        write_bytes(&mut out, &g.name);
        write_u64_be(&mut out, g.last_delivered_ms);
        write_u64_be(&mut out, g.last_delivered_seq);
        write_u32(&mut out, g.pel.len() as u32);
        for p in &g.pel {
            write_u64_be(&mut out, p.id_ms);
            write_u64_be(&mut out, p.id_seq);
            write_bytes(&mut out, &p.consumer);
            write_u32(&mut out, p.deliveries);
            write_u64_be(&mut out, p.delivered_at_ms);
        }
    }
    out
}

pub(crate) fn sgroup_decode(buf: &[u8]) -> Option<StreamGroups> {
    let mut pos = 0;
    let n_groups = read_u32(buf, &mut pos)? as usize;
    let mut groups = Vec::with_capacity(n_groups.min(64));
    for _ in 0..n_groups {
        let name = read_bytes(buf, &mut pos)?;
        let last_ms = read_u64_be(buf, &mut pos)?;
        let last_seq = read_u64_be(buf, &mut pos)?;
        let n_pel = read_u32(buf, &mut pos)? as usize;
        let mut pel = Vec::with_capacity(n_pel.min(64));
        for _ in 0..n_pel {
            let id_ms = read_u64_be(buf, &mut pos)?;
            let id_seq = read_u64_be(buf, &mut pos)?;
            let consumer = read_bytes(buf, &mut pos)?;
            let deliveries = read_u32(buf, &mut pos)?;
            let delivered_at_ms = read_u64_be(buf, &mut pos).unwrap_or(0);
            pel.push(PelEntry { id_ms, id_seq, consumer, deliveries, delivered_at_ms });
        }
        groups.push(GroupState {
            name,
            last_delivered_ms: last_ms,
            last_delivered_seq: last_seq,
            pel,
        });
    }
    Some(StreamGroups { groups })
}
