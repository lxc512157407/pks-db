//! plan64：文件级快照 AS OF（采集 + 代际读 + 链维护）。
//!
//! 形态 = 基线 + 不可变块集（v2 终态规格）：
//! - **采集**（`snapshot_table`）：强制 rotate 热区 → 全表 flush 到
//!   `data_dir/snapshots/{table}/seq-N.pax`（不可变代际文件，与 `table.pax`
//!   覆盖写本体隔离）→ manifest v2 登记（seq + commit_watermark + 可选名）。
//! - **AS OF 读**（`scan_table_as_of`）：manifest 选代（commit_ts 轴）→
//!   `load_table_from_file` 直接读代际文件 → 叠加热区 `commit_ts ≤ ts` 的行
//!   （行戳见 `pks-bitcask` row_codec 戳段）→ 剔除热区墓碑已删的 key。
//! - **链维护**：`drop_table_snapshot_chain`（DROP 清链删文件）、
//!   `enforce_snapshot_retention`（匿名代按保留数裁链）。
//!
//! 统一时间轴 = `TimestampOracle` counter（`current_ts` 快照作水位）；
//! v5 seq 退化为代际号（`entry_as_of` 旧轴保留）。v5 头格式零改动——
//! 代际文件是标准 v5 .pax（`flush_table_to_file` 同一写路径）。
//!
//! 快照间隔内的中间态不可回溯（plan53 §3 粒度声明）：代间 UPDATE 的
//! 中间版本在热区是 LWW 单版本，旋转后只留终值——两代间查询取前代基线。

use super::*;
use crate::pax_backend::utils::snapshot_manifest::TableSnapshotManifest;

/// 快照路径段安全化（同 tiered_store::backends::local_file::sanitize_table
/// 口径：仅 [A-Za-z0-9_]，防路径遍历）。
fn sanitize_snap_name(table: &str) -> String {
    table
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

impl PaxBackend {
    /// 当前提交水位（oracle counter 快照，不 bump）——测试/管理面取
    /// "现在"时点用（生产 AS OF 面时点来自 SNAPSHOT TABLE 返回值）。
    /// 与行戳同源（bitcask oracle 实例）。
    pub fn current_commit_watermark(&self) -> u64 {
        self.bitcask.commit_oracle().current_ts()
    }

    /// 快照目录根（`{data_dir}/snapshots`）。纯内存模式（空 data_dir）返回 None。
    fn snapshots_root(&self) -> Option<PathBuf> {
        if self.data_dir.as_os_str().is_empty() {
            return None;
        }
        Some(self.data_dir.join("snapshots"))
    }

    /// 采集一张表的文件级快照（plan64 核心）。
    ///
    /// 步骤（与调用方串行，水位即采集边界）：
    /// 1. `rotate_hot_to_cold_force`——热区全部旋转进列存（含行戳，rotate 从
    ///    bitcask 行字节透传）；
    /// 2. 取 oracle `current_ts` 作本代水位（此后新写 commit_ts 必 > 水位，
    ///    归下一代的增量热区）；
    /// 3. 全表 flush 到代际文件 `snapshots/{table}/seq-{N}.pax`（不可变）；
    /// 4. manifest `register_with` 登记并原子持久化。
    ///
    /// `name`：显式快照名（SNAPSHOT TABLE t AS name），同名重登幂等替换。
    /// 幂等性：同 seq 已存在代际文件时跳过重写（内容相同）。
    pub fn snapshot_table(&self, table: &str, name: Option<&str>) -> PksResult<u64> {
        let Some(root) = self.snapshots_root() else {
            return Err(PksError::InvalidOperation(
                "snapshot_table requires a persistent backend (data_dir empty)".into(),
            ));
        };
        self.rotate_hot_to_cold_force(table)?;

        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };

        // 水位先于 flush 取：**分配制**（`next_ts` bump）而非快照制（
        // `current_ts` 只读）——快照独占一个分界戳，此后任何写的戳（next_ts
        // 分配）必 > 水位；若用只读快照，快照后首个写会与水位同值（fetch_add
        // 返回旧值序列：末写戳 N、counter=N+1、current_ts=N+1、下一写又拿
        // N+1——AS OF(水位) 误收快照后首写，实测实锤）。
        // **时间轴必须与行戳/墓碑同源**（bitcask 的 oracle 实例）——
        // PaxBackend 自有 oracle 是事务轴，两轴独立递增不可比。
        let watermark = self.bitcask.commit_oracle().next_ts();

        let rel = {
            let mut t = table_arc.lock();
            let seq = t.seq + 1;
            let rel = format!("snapshots/{}/seq-{seq}.pax", sanitize_snap_name(table));
            let dest = self.data_dir.join(&rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| PksError::IoContext {
                        context: format!("failed to create snapshot dir {}", parent.display()),
                        source: e,
                    })?;
            }
            let fnames = t.field_names.clone();
            // 代际文件不可变：已存在（同 seq 重登）不重写——幂等。
            if !dest.exists() {
                utils::flush_table_to_file(&mut t, &dest, &fnames)?;
            }
            rel
        };

        // 身份摘要（与 flush.rs register_snapshot_manifest 同口径）
        let gen_path = self.data_dir.join(&rel);
        let (content_hash, file_bytes) = file_identity(&gen_path)?;

        let mut manifest = TableSnapshotManifest::load(&self.data_dir, table)?;
        let seq = {
            let t = table_arc.lock();
            t.seq
        };
        manifest.register_with(
            seq,
            content_hash,
            file_bytes,
            Some(watermark),
            Some(rel),
            name.map(|s| s.to_string()),
        );
        manifest
            .persist(&self.data_dir)
            .map_err(PksError::Io)?;
        Ok(watermark)
    }

    /// 全库快照（调度器/关库路径）：逐表采集，返回 (表名 → 水位)。
    pub fn snapshot_all_tables(&self) -> PksResult<Vec<(String, u64)>> {
        let names: Vec<String> = self.tables.iter().map(|e| e.key().clone()).collect();
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let wm = self.snapshot_table(&name, None)?;
            out.push((name, wm));
        }
        Ok(out)
    }

    /// AS OF 读：重建 `table` 在 commit_ts = `ts` 时点的全表行视图。
    ///
    /// 语义（三态，见 manifest_tests::commit_ts_as_of_*）：
    /// - 精确代：水位 == ts 的代；
    /// - 代间：水位 ≤ ts 的最新代基线 + 热区 commit_ts ≤ ts 的增量行；
    /// - 早于首代：报错（该时点不可回溯）。
    ///
    /// 热区行按行戳过滤（`$commit_ts`，无戳行 = plan64 前旧数据视为可见
    /// ——兼容矩阵：旧 region 无戳 = 不晚于任意 v2 代，归基线可见类）；
    /// 热区墓碑（快照后删除）按 `deleted_ts ≤ ts` 剔除基线行。
    pub fn scan_table_as_of(&self, table: &str, ts: u64) -> PksResult<Vec<Row>> {
        let mut manifest = TableSnapshotManifest::load(&self.data_dir, table)?;
        let Some(entry) = manifest.entry_as_of_commit_ts(ts).cloned() else {
            return Err(PksError::InvalidOperation(format!(
                "AS OF ts={ts} precedes the earliest snapshot generation of table '{table}'"
            )));
        };
        let Some(gen_rel) = entry.generation_file.clone() else {
            return Err(PksError::InvalidOperation(format!(
                "AS OF: generation seq={} of table '{table}' has no immutable baseline \
                 (v1 manifest entry predates plan64)",
                entry.seq
            )));
        };
        let gen_path = self.data_dir.join(&gen_rel);
        if !gen_path.exists() {
            return Err(PksError::StorageError(format!(
                "AS OF: generation file {} missing (retention over-deleted?)",
                gen_path.display()
            )));
        }
        // 基线重建：标准 v5 .pax → 内存 PaxTable（借 entity schema 解码）
        let entity = {
            let eg = self.entity_graph.read();
            eg.get(table)
                .map(|e| e.value().clone())
                .ok_or_else(|| PksError::TableNotFound(table.to_string()))?
        };
        let base_table = utils::load_table_from_file(&gen_path, &entity)
            .map_err(|e| PksError::IoContext {
                context: format!("AS OF: load generation {}", gen_path.display()),
                source: e,
            })?;
        let mut base = base_table.scan_all();

        // 热区增量：commit_ts ≤ ts 的行 + 墓碑剔除
        let hot = self.bitcask.scan_as_of(table, ts)?;
        let tombstoned = self.bitcask.deleted_as_of(table, ts);
        if !tombstoned.is_empty() {
            base.retain(|r| !tombstoned.contains(&r.key));
        }
        Self::merge_rows_by_key(&mut base, hot);
        Ok(base)
    }

    /// 快照代清单（SQL/管理面：SHOW SNAPSHOTS）。
    pub fn snapshot_generations(&self, table: &str) -> PksResult<Vec<super::utils::snapshot_manifest::SnapshotEntry>> {
        let m = TableSnapshotManifest::load(&self.data_dir, table)?;
        Ok(m.entries)
    }

    /// DROP TABLE 清链：manifest 清空 + 快照目录整树删除（表本体由既有
    /// drop 路径删）。快照目录里除代际文件外还有 flush.rs 的
    /// `register_snapshot_manifest` 顺手写的 sidecar（代际文件 flush 的
    /// 副产物）——整树删除一并覆盖，防孤儿目录堆积。
    pub fn drop_table_snapshot_chain(&self, table: &str) -> PksResult<()> {
        // 快照目录整树（snapshots/{table}）——表名校验由调用方 drop_table
        // 的 validate_table_name 把关，此处 defense-in-depth 只删自己的树。
        let snap_dir = self
            .snapshots_root()
            .map(|root| root.join(sanitize_snap_name(table)));
        let mut manifest = TableSnapshotManifest::load(&self.data_dir, table)?;
        if manifest.entries.is_empty() && snap_dir.is_none() {
            return Ok(());
        }
        for e in &manifest.entries {
            if let Some(rel) = &e.generation_file {
                let _ = std::fs::remove_file(self.data_dir.join(rel));
            }
        }
        manifest.entries.clear();
        manifest.persist(&self.data_dir).map_err(PksError::Io)?;
        if let Some(dir) = snap_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }

    /// retention 裁链：匿名代只留最新 `retain` 个（显名代不裁），被裁代的
    /// 代际文件删除。返回被裁代数。
    pub fn enforce_snapshot_retention(&self, table: &str, retain: usize) -> PksResult<usize> {
        let mut manifest = TableSnapshotManifest::load(&self.data_dir, table)?;
        let removed = manifest.enforce_retention(retain);
        if removed.is_empty() {
            return Ok(0);
        }
        for e in &removed {
            if let Some(rel) = &e.generation_file {
                let _ = std::fs::remove_file(self.data_dir.join(rel));
            }
        }
        manifest.persist(&self.data_dir).map_err(PksError::Io)?;
        Ok(removed.len())
    }

    /// 备份导出（plan64 全链清单"备份=文件集复制"）：把 snapshots/ 目录树 +
    /// 全部 `*.paxmanifest` sidecar 复制进 `dst`（`.pksb` 旁挂目录，二进制
    /// 格式零改动）。返回复制的文件数；无快照（内存模式/从未采集）= 0。
    pub fn export_snapshots_to(&self, dst: &Path) -> PksResult<usize> {
        let Some(root) = self.snapshots_root() else {
            return Ok(0);
        };
        let mut count = 0usize;
        // 1) snapshots/ 整树
        if root.exists() {
            copy_tree(&root, &dst.join("snapshots"), &mut count)?;
        }
        // 2) *.paxmanifest sidecar（data_dir 顶层）
        if let Ok(rd) = std::fs::read_dir(&self.data_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("paxmanifest") {
                    let target = dst.join(entry.file_name());
                    std::fs::copy(&p, &target).map_err(PksError::Io)?;
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// 备份导入：从 `src`（export_snapshots_to 的产物）把快照目录树与
    /// manifest sidecar 复制回 data_dir（幂等覆盖——restore 后旧链可回溯）。
    /// 仅持久实例有意义；`src` 不存在 = 无快照可导，静默 0（旧备份兼容）。
    pub fn import_snapshots_from(&self, src: &Path) -> PksResult<usize> {
        if self.data_dir.as_os_str().is_empty() {
            return Err(PksError::InvalidOperation(
                "import_snapshots requires a persistent backend (data_dir empty)".into(),
            ));
        }
        let mut count = 0usize;
        let snap_src = src.join("snapshots");
        if snap_src.exists() {
            let Some(root) = self.snapshots_root() else {
                return Ok(0);
            };
            copy_tree(&snap_src, &root, &mut count)?;
        }
        if let Ok(rd) = std::fs::read_dir(src) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("paxmanifest") {
                    let target = self.data_dir.join(entry.file_name());
                    std::fs::copy(&p, &target).map_err(PksError::Io)?;
                    count += 1;
                }
            }
        }
        Ok(count)
    }
}

/// 递归复制目录树（文件级；快照树无符号链接面——产物全部由本引擎写出）。
fn copy_tree(src: &Path, dst: &Path, count: &mut usize) -> PksResult<()> {
    std::fs::create_dir_all(dst).map_err(PksError::Io)?;
    for entry in std::fs::read_dir(src).map_err(PksError::Io)?.flatten() {
        let p = entry.path();
        let target = dst.join(entry.file_name());
        if p.is_dir() {
            copy_tree(&p, &target, count)?;
        } else {
            std::fs::copy(&p, &target).map_err(PksError::Io)?;
            *count += 1;
        }
    }
    Ok(())
}

/// 文件身份摘要（字节哈希 + 长度；与 flush.rs 登记口径一致）。
fn file_identity(path: &Path) -> PksResult<(u64, u64)> {
    let bytes = std::fs::read(path).map_err(PksError::Io)?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    use std::hash::Hasher;
    hasher.write(&bytes);
    let file_bytes = bytes.len() as u64;
    Ok((hasher.finish(), file_bytes))
}
