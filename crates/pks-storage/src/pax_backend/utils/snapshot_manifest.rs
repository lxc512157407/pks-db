//! 表级快照 manifest（plan53 §2.3 地基，2026-10-09 落地）。
//!
//! # 定位（方案 A/D 路线的第一步——"文件集 + seq"登记）
//!
//! 分层主张 = **存储与格式无关**：快照面只约定 `(seq, 文件集)` 抽象，不绑死
//! 任何具体格式。本模块是冷区（pax 文件）侧的登记器：
//!
//! - 每次 flush 成功（新写代际 `seq` 落盘）后，把 `(seq, 文件名, 元数据)`
//!   追加进 `<table>.paxmanifest`（与 `.pax` 同目录同生命周期的 sidecar）；
//! - manifest 记录**文件身份的代际链**：AS OF seq=S 的读，取 ≤S 的最新登记
//!   即当时可见的冷区状态（文件级快照，Iceberg/Delta 同款形态——见
//!   plan53 §2.3 对位论证）；
//! - 热区（bitcask）不在本登记器范围——方案 A 的第二步（行级提交序过滤）
//!   挂账 plan53 §2.3；当前 AS OF 语义 = "rotate 边界降级"（方案 D）。
//!
//! # plan64 v2（2026-10-13，本文件即 plan53 §2.3 挂账的销账件）
//!
//! - `SnapshotEntry` 增 `commit_watermark` / `generation_file` / `name`
//!   （全部 `#[serde(default)]`——v1 sidecar 照常加载，见 `v2_fields_default_for_v1_sidecar`）；
//! - `entry_as_of_commit_ts`：commit_ts 轴选代（统一时间轴 = TimestampOracle
//!   counter；v5 seq 退化为代际号）；
//! - `register_with`：登记带代际文件（`snapshots/{table}/seq-N.pax`，采集时
//!   全量 flush 产出，不可变）与显式名（同名幂等替换）；
//! - `enforce_retention`：匿名代按保留数裁链（显名代不裁——用户点名资产），
//!   返回被裁代供调用方删代际文件；
//! - `live_generation_files`：GC 引用保护集。
//!
//! # 为什么是 sidecar 而不是嵌进 .pax 头
//!
//! v5 头的 seq 是**单代际戳**（当前文件内容属于哪个代际），manifest 需要的
//! 是**代际链**（历史上每个代际对应什么文件身份）。嵌进头部意味着每次登记
//! 重写整个 pax 文件；sidecar 追加一行即可，且不干扰 `.pax` 的读路径与
//! 兼容性（旧版本忽略 sidecar = 无 manifest 降级，无破坏）。
//!
//! # 防后悔论证（本轮立此地基的动因）
//!
//! compaction/flush 重写会**物理覆盖** `table.pax`（pks_atomic_write 的
//! rename）。若不留代际登记，未来的 AS OF 需要历史文件时，链已经断了——
//! 事后补登记拿不回已被覆盖的过去。现在起每代登记一条，快照链从今天开始
//! 连续；旧代文件本体仍会被覆盖（retention 挂账 §2.3 第二步，登记先行，
//! 本体保留策略随后），但**身份链**完整，后续按需升级 retention 即可。
//!
//! # 持久化纪律
//!
//! 与 ZSet 落盘协议同款：`.tmp` → `fs::rename` 原子替换 + 全量重写（条目数
//! 为代际数，量级 = flush 次数，全量重写成本可忍；避免 append-only 的截断
//! 损坏面）。写入失败不阻塞 flush 主路径（manifest 是增强面，不是正确性面
//! ——`.pax` 本体 + v5 头 seq 才是正确性凭据），仅 warn。

use std::io::Write;
use std::path::{Path, PathBuf};

/// 一条代际登记：seq N 的 flush 产出的冷区文件身份。
///
/// plan64（2026-10-13）：v2 字段（`#[serde(default)]` + `Option`——旧 sidecar
/// 无这些字段照常加载，身份链语义不变）：
/// - `commit_watermark`：登记时刻 TimestampOracle 的提交水位。AS OF(commit_ts)
///   按此选代（≤ts 的最新代），v5 seq 仅作代际号与 `commit_ts` 双轴并存。
/// - `generation_file`：该代的基线 .pax 代际文件（快照采集路径写入，与
///   `entry_as_of` 指向的 `table.pax` 覆盖写本体不同——代际文件不可变，
///   供 AS OF 读与 GC 引用保护）。
/// - `name`：显式快照名（SNAPSHOT TABLE t AS name）；None = 周期/隐式代。
///   同名重登 = 幂等替换（同 seq 直接覆盖）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotEntry {
    /// 写代际（= flush 后的 `PaxTable.seq`，v5 头内同值可对拍）。
    pub seq: u64,
    /// 该代际文件的身份标识（内容摘要——同路径重写后内容变即身份变）。
    /// 当前实现 = 文件字节长 + 内容哈希（首次 flush 时计算；后续代际同理）。
    pub content_hash: u64,
    pub file_bytes: u64,
    /// 登记时刻（Unix ms，审计/排查用，不参与查找判定）。
    pub registered_at_ms: u64,
    /// plan64：登记时刻的提交水位（TimestampOracle counter 快照）。
    /// AS OF(commit_ts ≤ watermark) 可见本代；None = v1 旧登记（无水位，
    /// commit_ts 轴查询视为不可达，仅 seq 轴可用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_watermark: Option<u64>,
    /// plan64：该代的基线代际文件（相对 manifest 所在目录，如
    /// `snapshots/t/seq-3.pax`）。None = v1 旧登记（无独立代际文件，AS OF
    /// 只能指向 `table.pax` 覆盖写本体——被后续 flush 覆盖后即不可回溯）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_file: Option<String>,
    /// plan64：显式快照名（幂等键）。None = 周期/隐式代。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl SnapshotEntry {
    /// 本代基线文件解析为绝对路径（相对 manifest 目录）。v1 旧代无代际文件
    /// → None（调用方降级：该代不可回溯）。
    pub fn generation_path(&self, dir: &Path) -> Option<PathBuf> {
        self.generation_file
            .as_ref()
            .map(|rel| dir.join(rel))
    }
}

/// 表级 manifest（内存形态 = 登记链，盘上 = JSON sidecar）。
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct TableSnapshotManifest {
    pub table: String,
    /// 按追加序（seq 单调不减）。重放/覆盖后仍保留历史登记——身份链不断。
    pub entries: Vec<SnapshotEntry>,
}

impl TableSnapshotManifest {
    /// sidecar 路径：`<dir>/<table>.paxmanifest`（与 `.pax` 同目录）。
    pub fn sidecar_path(dir: &Path, table: &str) -> PathBuf {
        dir.join(format!("{table}.paxmanifest"))
    }

    /// 从 sidecar 加载；文件不存在 = 从未登记（空 manifest，非错误——
    /// 兼容既有库目录：老表第一次 flush 后才开始有链）。
    pub fn load(dir: &Path, table: &str) -> std::io::Result<Self> {
        let path = Self::sidecar_path(dir, table);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("manifest corrupt for table '{table}': {e}"),
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                table: table.to_string(),
                entries: Vec::new(),
            }),
            Err(e) => Err(e),
        }
    }

    /// 登记一个新代际（不写盘——`persist` 显式调用）。
    ///
    /// seq 单调性语义（2026-10-09 修正）：**正常演进**（flush 在同一 PaxTable
    /// 上递增）要求 seq 严格递增——回退是调用方 bug。但**表级替换**（fresh
    /// PaxTable 对同一路径覆盖写，`pax_io_overwrite_semantics` 语义：文件
    /// 完全覆盖非追加）会从 seq=1 重新起算——此时旧链描述的是被替换掉的
    /// 历史，**整链作废重开**（同 Iceberg 快照链被表级 replace 截断）：
    /// 检测到新 seq ≤ 末尾登记 seq 即视为替换，清空后从新 seq 起链。
    /// （清空而非保留前缀：覆盖写后旧代文件本体已被 rename 替换，旧链
    /// 指向的身份已不存在，保留只会制造指向幻觉。）
    pub fn register(&mut self, seq: u64, content_hash: u64, file_bytes: u64) {
        self.register_with(seq, content_hash, file_bytes, None, None, None);
    }

    /// plan64 v2 登记：带提交水位 / 代际文件 / 显式名。
    /// 同名（`name` 相同）重登 = 幂等替换（覆盖旧条目，seq 仍须单调）。
    pub fn register_with(
        &mut self,
        seq: u64,
        content_hash: u64,
        file_bytes: u64,
        commit_watermark: Option<u64>,
        generation_file: Option<String>,
        name: Option<String>,
    ) {
        if let Some(last) = self.entries.last()
            && seq <= last.seq
        {
            // 表级替换：旧链身份已被覆盖写替换，整链作废重开
            self.entries.clear();
        }
        // plan64：显式名幂等——同名旧条目先移除（重登覆盖，保代际序）
        if let Some(n) = name.as_ref() {
            self.entries.retain(|e| e.name.as_deref() != Some(n.as_str()));
        }
        self.entries.push(SnapshotEntry {
            seq,
            content_hash,
            file_bytes,
            registered_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            commit_watermark,
            generation_file,
            name,
        });
    }

    /// AS OF 查找：≤`seq` 的最新登记（该代际当时可见的冷区文件身份）。
    /// 无任何 ≤seq 登记（含空 manifest）= 该时点冷区不存在/未落盘 → None。
    pub fn entry_as_of(&self, seq: u64) -> Option<&SnapshotEntry> {
        self.entries.iter().rev().find(|e| e.seq <= seq)
    }

    /// plan64：commit_ts 轴 AS OF 选代——水位 ≤`ts` 的最新代。
    /// v1 旧登记（`commit_watermark=None`）不参与此轴（无水位不可判可见性）。
    pub fn entry_as_of_commit_ts(&self, ts: u64) -> Option<&SnapshotEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.commit_watermark.is_some_and(|w| w <= ts))
    }

    /// plan64：按显式名取代。
    pub fn entry_by_name(&self, name: &str) -> Option<&SnapshotEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.name.as_deref() == Some(name))
    }

    /// plan64：全部存活代的代际文件清单（GC 引用保护集——这些 .pax
    /// 代际文件及 manifest 本身不可被快照清理删）。
    pub fn live_generation_files(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|e| e.generation_file.clone())
            .collect()
    }

    /// plan64：按保留代数裁链（retention）。返回被裁掉的代（调用方负责
    /// 删除其代际文件）。显名代（`name=Some`）不参与裁剪——用户点名的
    /// 快照不随 retention 过期，须显式删（防误删用户资产）。
    pub fn enforce_retention(&mut self, retain: usize) -> Vec<SnapshotEntry> {
        let unnamed: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.name.is_none())
            .map(|(i, _)| i)
            .collect();
        if unnamed.len() <= retain {
            return Vec::new();
        }
        let evict = unnamed.len() - retain;
        let evict_seq: std::collections::HashSet<u64> =
            unnamed[..evict].iter().map(|&i| self.entries[i].seq).collect();
        let mut removed = Vec::with_capacity(evict);
        let mut kept = Vec::with_capacity(self.entries.len());
        for e in self.entries.drain(..) {
            if evict_seq.contains(&e.seq) {
                removed.push(e);
            } else {
                kept.push(e);
            }
        }
        self.entries = kept;
        removed
    }

    /// 原子持久化（`.tmp` → rename，与 ZSet 协议同款）。失败不致命——
    /// 调用方（flush 收尾）warn 后继续：manifest 是增强面非正确性面。
    pub fn persist(&self, dir: &Path) -> std::io::Result<()> {
        let path = Self::sidecar_path(dir, &self.table);
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("manifest encode: {e}"))
        })?;
        let tmp = path.with_extension("paxmanifest.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

#[cfg(test)]
mod manifest_tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn register_and_as_of_lookup() {
        let mut m = TableSnapshotManifest {
            table: "t".into(),
            entries: vec![],
        };
        m.register(1, 0xaaaa, 100);
        m.register(2, 0xbbbb, 200);
        m.register(3, 0xcccc, 300);
        // AS OF 精确命中与区间命中
        assert_eq!(m.entry_as_of(2).unwrap().seq, 2);
        assert_eq!(m.entry_as_of(5).unwrap().seq, 3, "超上界取最新");
        assert_eq!(m.entry_as_of(1).unwrap().seq, 1);
        assert!(m.entry_as_of(0).is_none(), "早于首代 = 冷区不存在");
    }

    #[test]
    fn persist_load_roundtrip_and_missing() {
        let d = dir();
        let mut m = TableSnapshotManifest {
            table: "t".into(),
            entries: vec![],
        };
        m.register_with(1, 7, 42, Some(99), Some("snapshots/t/seq-1.pax".into()), Some("n1".into()));
        m.persist(d.path()).unwrap();
        let loaded = TableSnapshotManifest::load(d.path(), "t").unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].seq, 1);
        assert_eq!(loaded.entries[0].content_hash, 7);
        assert_eq!(loaded.entries[0].commit_watermark, Some(99));
        assert_eq!(loaded.entries[0].name.as_deref(), Some("n1"));
        // 不存在的表 = 空 manifest（非错误）
        let empty = TableSnapshotManifest::load(d.path(), "never").unwrap();
        assert!(empty.entries.is_empty());
    }

    #[test]
    fn register_seq_regression_is_table_replace() {
        // 表级替换语义（2026-10-09 修正）：fresh 表覆盖写同路径，seq 从 1
        // 重新起算——旧链身份已被覆盖，整链作废重开（非 panic：覆盖写是
        // pax_io_overwrite_semantics 的合法语义，非调用方 bug）。
        let mut m = TableSnapshotManifest {
            table: "t".into(),
            entries: vec![],
        };
        m.register(1, 0x1, 10);
        m.register(2, 0x2, 20);
        m.register(3, 0x3, 30);
        assert_eq!(m.entries.len(), 3);
        // 覆盖写：fresh 表 seq=1 ≤ 末尾 3 → 整链重开
        m.register(1, 0xaaaa, 99);
        assert_eq!(m.entries.len(), 1, "旧链作废，单条新链");
        assert_eq!(m.entries[0].seq, 1);
        assert_eq!(m.entries[0].content_hash, 0xaaaa);
        assert!(m.entry_as_of(3).is_some(), "新链对旧 seq 查询仍降级可用（最新身份）");
    }

    // ===== plan64 v2 =====

    #[test]
    fn v2_fields_default_for_v1_sidecar() {
        // 旧 sidecar JSON 无 v2 字段 → serde default 加载成功（兼容矩阵）
        let legacy = r#"{"table":"t","entries":[{"seq":1,"content_hash":7,"file_bytes":42,"registered_at_ms":100}]}"#;
        let m: TableSnapshotManifest = serde_json::from_str(legacy).unwrap();
        assert_eq!(m.entries.len(), 1);
        assert_eq!(m.entries[0].commit_watermark, None, "v1 登记无水位");
        assert_eq!(m.entries[0].generation_file, None);
        assert!(m.entry_as_of_commit_ts(9999).is_none(), "无水位不参与 commit_ts 轴");
    }

    #[test]
    fn commit_ts_as_of_picks_latest_watermarked_generation() {
        let mut m = TableSnapshotManifest {
            table: "t".into(),
            entries: vec![],
        };
        m.register_with(1, 0x1, 10, Some(100), Some("snapshots/t/seq-1.pax".into()), None);
        m.register_with(2, 0x2, 20, Some(200), Some("snapshots/t/seq-2.pax".into()), None);
        m.register_with(3, 0x3, 30, Some(300), Some("snapshots/t/seq-3.pax".into()), None);
        // 精确代 / 代间（前代水位 ≤ ts < 本代水位 → 前代）
        assert_eq!(m.entry_as_of_commit_ts(200).unwrap().seq, 2);
        assert_eq!(m.entry_as_of_commit_ts(250).unwrap().seq, 2, "代间取前代");
        assert_eq!(m.entry_as_of_commit_ts(500).unwrap().seq, 3, "超上界取最新");
        assert!(m.entry_as_of_commit_ts(99).is_none(), "早于首代水位 = 拒绝");
    }

    #[test]
    fn named_snapshot_idempotent_reregister() {
        let mut m = TableSnapshotManifest {
            table: "t".into(),
            entries: vec![],
        };
        m.register_with(1, 0x1, 10, Some(10), Some("a.pax".into()), Some("daily".into()));
        m.register_with(2, 0x2, 20, Some(20), None, None);
        m.register_with(5, 0x5, 50, Some(50), Some("c.pax".into()), Some("daily".into()));
        assert_eq!(m.entries.len(), 2, "同名重登覆盖不追加");
        let daily = m.entry_by_name("daily").unwrap();
        assert_eq!(daily.seq, 5, "幂等替换取新代");
    }

    #[test]
    fn retention_keeps_named_and_latest() {
        let mut m = TableSnapshotManifest {
            table: "t".into(),
            entries: vec![],
        };
        m.register_with(1, 0x1, 10, Some(10), Some("g1.pax".into()), None);
        m.register_with(2, 0x2, 20, Some(20), Some("g2.pax".into()), Some("keep".into()));
        m.register_with(3, 0x3, 30, Some(30), Some("g3.pax".into()), None);
        m.register_with(4, 0x4, 40, Some(40), Some("g4.pax".into()), None);
        let removed = m.enforce_retention(1);
        assert_eq!(removed.len(), 2, "3 个匿名代留最新 1 个（裁 g1+g3）；显名代不裁");
        let removed_seqs: std::collections::HashSet<u64> = removed.iter().map(|e| e.seq).collect();
        assert!(removed_seqs.contains(&1) && removed_seqs.contains(&3));
        assert_eq!(m.entries.len(), 2, "keep(显名) + g4");
        assert!(m.entry_by_name("keep").is_some());
        // GC 保护集 = 全部存活代的代际文件
        let live = m.live_generation_files();
        assert_eq!(live.len(), 2);
        assert!(live.contains(&"g2.pax".to_string()));
        assert!(live.contains(&"g4.pax".to_string()));
    }

    #[test]
    fn generation_path_resolves_relative_to_dir() {
        let e = SnapshotEntry {
            seq: 1,
            content_hash: 0,
            file_bytes: 0,
            registered_at_ms: 0,
            commit_watermark: Some(1),
            generation_file: Some("snapshots/t/seq-1.pax".into()),
            name: None,
        };
        let p = e.generation_path(Path::new("/data")).unwrap();
        assert!(p.ends_with("snapshots/t/seq-1.pax"));
        let v1 = SnapshotEntry {
            seq: 2,
            content_hash: 0,
            file_bytes: 0,
            registered_at_ms: 0,
            commit_watermark: None,
            generation_file: None,
            name: None,
        };
        assert!(v1.generation_path(Path::new("/data")).is_none(), "v1 代不可回溯");
    }
}
