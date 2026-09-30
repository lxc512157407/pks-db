//! GraphStore — 持久化 (.pksg 格式)
//!
//! 文件布局：
//! ```text
//! [4]  magic "PKSG" (0x50 0x4B 0x53 0x47)
//! [4]  version u32 LE (= 1)
//! [8]  vertex_count u64 LE
//! [8]  edge_count u64 LE
//! [8]  next_edge_id u64 LE
//! [1]  frozen u8 (0/1)
//!
//! // 顶点段
//! for each vertex:
//!   [8]  rowid u64 LE
//!   [4]  label_len u32 LE (0 = None)
//!   [?]  label UTF-8 bytes
//!
//! // 边段
//! for each edge:
//!   [8]  edge_id u64 LE
//!   [8]  src u64 LE
//!   [8]  dst u64 LE
//!   [4]  label_len u32 LE (0 = None)
//!   [?]  label UTF-8 bytes
//! ```

use std::io::Read;
use std::path::Path;

use crate::error::{PksError, PksResult};

use super::types::{EdgeTarget, GraphStore, VertexId};

const MAGIC: &[u8; 4] = b"PKSG";
const VERSION: u32 = 1;

// ──────────────────────────────────────────────────────────
// 写入辅助
// ──────────────────────────────────────────────────────────

fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn write_u8(buf: &mut Vec<u8>, v: u8) {
    buf.push(v);
}

fn write_string_opt(buf: &mut Vec<u8>, s: &Option<String>) {
    match s {
        Some(label) => {
            let bytes = label.as_bytes();
            write_u32(buf, bytes.len() as u32);
            buf.extend_from_slice(bytes);
        }
        None => {
            write_u32(buf, 0);
        }
    }
}

// ──────────────────────────────────────────────────────────
// 读取辅助
// ──────────────────────────────────────────────────────────

fn read_u32<R: Read>(r: &mut R) -> PksResult<u32> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)
        .map_err(|e| PksError::IoError(format!("pksg: failed to read u32: {e}")))?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64<R: Read>(r: &mut R) -> PksResult<u64> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)
        .map_err(|e| PksError::IoError(format!("pksg: failed to read u64: {e}")))?;
    Ok(u64::from_le_bytes(buf))
}

fn read_u8<R: Read>(r: &mut R) -> PksResult<u8> {
    let mut buf = [0u8; 1];
    r.read_exact(&mut buf)
        .map_err(|e| PksError::IoError(format!("pksg: failed to read u8: {e}")))?;
    Ok(buf[0])
}

fn read_string_opt<R: Read>(r: &mut R) -> PksResult<Option<String>> {
    let len = read_u32(r)? as usize;
    if len == 0 {
        return Ok(None);
    }
    let mut bytes = vec![0u8; len];
    r.read_exact(&mut bytes)
        .map_err(|e| PksError::IoError(format!("pksg: failed to read string: {e}")))?;
    Ok(Some(String::from_utf8(bytes).map_err(|e| {
        PksError::ValidationError(format!("pksg: invalid UTF-8: {e}"))
    })?))
}

// ──────────────────────────────────────────────────────────
// GraphStore save / load
// ──────────────────────────────────────────────────────────

impl GraphStore {
    /// 保存到 .pksg 文件
    ///
    /// 持久化前会自动 compact（合并 delta + 清除墓碑），确保数据一致。
    pub fn save(&mut self, path: &Path) -> PksResult<()> {
        // 先 compact 确保一致性
        if self.frozen {
            self.compact();
        }

        let mut buf = Vec::with_capacity(1024);

        // Header
        buf.extend_from_slice(MAGIC);
        write_u32(&mut buf, VERSION);
        write_u64(&mut buf, self.vertex_count);
        write_u64(&mut buf, self.edge_count);
        write_u64(&mut buf, self.next_edge_id);
        write_u8(&mut buf, if self.frozen { 1 } else { 0 });

        // 顶点段
        for vid in 0..self.vertex_count as usize {
            let rowid = self.vertex_rowids.get(vid).copied().unwrap_or(vid as u64);
            write_u64(&mut buf, rowid);
            write_string_opt(&mut buf, &self.vertex_labels.get(vid).cloned().flatten());
        }

        // 边段 — 遍历 out_edges 收集所有存活边
        let edges = self.all_edges();
        for (src, dst, edge_id, label) in &edges {
            write_u64(&mut buf, *edge_id);
            write_u64(&mut buf, *src);
            write_u64(&mut buf, *dst);
            write_string_opt(&mut buf, &label.map(|s| s.to_string()));
        }

        // 写文件
        let parent = path.parent();
        if let Some(p) = parent
            && !p.as_os_str().is_empty()
        {
            std::fs::create_dir_all(p)
                .map_err(|e| PksError::IoError(format!("pksg: failed to create directory: {e}")))?;
        }

        // BATCH13-🔴-1 修复：原子写（temp + fsync + rename），防止崩溃损坏 .pksg 文件
        let tmp_path = format!("{}.tmp", path.display());
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp_path)
                .map_err(|e| PksError::IoError(format!("pksg: failed to create temp file: {e}")))?;
            f.write_all(&buf)
                .map_err(|e| PksError::IoError(format!("pksg: failed to write temp file: {e}")))?;
            f.sync_all()
                .map_err(|e| PksError::IoError(format!("pksg: fsync failed: {e}")))?;
        }
        std::fs::rename(&tmp_path, path).map_err(|e| {
            // 清理临时文件
            let _ = std::fs::remove_file(&tmp_path);
            PksError::IoError(format!("pksg: atomic rename failed: {e}"))
        })?;

        self.dirty = false;
        Ok(())
    }

    /// 从 .pksg 文件加载
    pub fn load(path: &Path) -> PksResult<Self> {
        let data =
            std::fs::read(path).map_err(|e| PksError::IoError(format!("pksg: file read failed: {e}")))?;

        let mut cursor = std::io::Cursor::new(data);

        // Header
        let mut magic = [0u8; 4];
        cursor
            .read_exact(&mut magic)
            .map_err(|e| PksError::IoError(format!("pksg: failed to read magic: {e}")))?;
        if &magic != MAGIC {
            return Err(PksError::StorageError(
                "pksg: invalid file header (magic mismatch)".to_string(),
            ));
        }

        let version = read_u32(&mut cursor)?;
        if version != VERSION {
            return Err(PksError::ValidationError(format!(
                "pksg: version incompatible (expected {VERSION}, got {version})"
            )));
        }

        let vertex_count = read_u64(&mut cursor)?;
        let edge_count = read_u64(&mut cursor)?;
        let next_edge_id = read_u64(&mut cursor)?;
        let frozen_flag = read_u8(&mut cursor)?;
        // BATCH4-🟠-11 补充：load() 文件路径同样校验 vertex_count/edge_count 上限，
        // 与 deserialize() 内存路径一致。每个顶点至少 9 字节、每条边至少 25 字节。
        let remaining = cursor.get_ref().len() - cursor.position() as usize;
        let max_vertices = remaining / 9;
        let max_edges = remaining / 25;
        if vertex_count as usize > max_vertices || edge_count as usize > max_edges {
            return Err(PksError::IoError(format!(
                "pksg: file declares vertex_count={vertex_count} edge_count={edge_count} exceeding remaining data capacity (max_v={max_vertices}, max_e={max_edges})"
            )));
        }

        let mut store = GraphStore::new();

        // 顶点段
        for _ in 0..vertex_count {
            let rowid = read_u64(&mut cursor)?;
            let label = read_string_opt(&mut cursor)?;
            let label_str = label.as_deref().unwrap_or("");
            store.add_vertex(rowid, label_str);
        }

        // 边段
        for _ in 0..edge_count {
            let edge_id = read_u64(&mut cursor)?;
            let src = read_u64(&mut cursor)?;
            let dst = read_u64(&mut cursor)?;
            let label = read_string_opt(&mut cursor)?;
            let label_str = label.as_deref().unwrap_or("");

            // 直接使用持久化的 edge_id
            store.ensure_vertices_up_to(src.max(dst));
            let target = EdgeTarget { dst, edge_id };
            let reverse = EdgeTarget { dst: src, edge_id };
            store.out_edges.add_edge(src, target);
            store.in_edges.add_edge(dst, reverse);

            // 存储边元数据
            let idx = edge_id as usize;
            while store.edge_labels.len() <= idx {
                store.edge_labels.push(None);
                store.edge_src.push(0);
                store.edge_dst.push(0);
            }
            store.edge_labels[idx] = if label_str.is_empty() {
                None
            } else {
                Some(label_str.to_string())
            };
            store.edge_src[idx] = src;
            store.edge_dst[idx] = dst;
            store.edge_count += 1;
        }

        // 恢复状态
        store.next_edge_id = next_edge_id;
        store.frozen = frozen_flag != 0;

        // 如果之前是冻结状态，重建 CSR
        if store.frozen {
            let vc = store.vertex_count as usize;
            store.out_edges.freeze(vc);
            store.in_edges.freeze(vc);
        }

        store.dirty = false;
        Ok(store)
    }

    /// 序列化为字节（内存序列化，不走文件 IO）
    pub fn serialize(&mut self) -> PksResult<Vec<u8>> {
        if self.frozen {
            self.compact();
        }

        let mut buf = Vec::with_capacity(1024);
        buf.extend_from_slice(MAGIC);
        write_u32(&mut buf, VERSION);
        write_u64(&mut buf, self.vertex_count);
        write_u64(&mut buf, self.edge_count);
        write_u64(&mut buf, self.next_edge_id);
        write_u8(&mut buf, if self.frozen { 1 } else { 0 });

        for vid in 0..self.vertex_count as usize {
            let rowid = self.vertex_rowids.get(vid).copied().unwrap_or(vid as u64);
            write_u64(&mut buf, rowid);
            write_string_opt(&mut buf, &self.vertex_labels.get(vid).cloned().flatten());
        }

        let edges = self.all_edges();
        for (src, dst, edge_id, label) in &edges {
            write_u64(&mut buf, *edge_id);
            write_u64(&mut buf, *src);
            write_u64(&mut buf, *dst);
            write_string_opt(&mut buf, &label.map(|s| s.to_string()));
        }

        self.dirty = false;
        Ok(buf)
    }

    /// 从字节反序列化
    pub fn deserialize(data: &[u8]) -> PksResult<Self> {
        let mut cursor = std::io::Cursor::new(data);

        let mut magic = [0u8; 4];
        cursor
            .read_exact(&mut magic)
            .map_err(|e| PksError::IoError(format!("pksg: failed to read magic: {e}")))?;
        if &magic != MAGIC {
            return Err(PksError::StorageError("pksg: invalid file header".to_string()));
        }

        let version = read_u32(&mut cursor)?;
        if version != VERSION {
            return Err(PksError::ValidationError(format!(
                "pksg: version incompatible (expected {VERSION}, got {version})"
            )));
        }

        let vertex_count = read_u64(&mut cursor)?;
        let edge_count = read_u64(&mut cursor)?;
        let next_edge_id = read_u64(&mut cursor)?;
        let frozen_flag = read_u8(&mut cursor)?;
        // BATCH4-🟠-11 修复：校验 vertex_count/edge_count 不超过剩余数据可容纳的合理上限。
        // 每条边至少 3×8=24 字节 + 1 字节 label_len；每个顶点至少 8+1=9 字节。
        // 用剩余字节 / 最小记录大小 作为上限，防止恶意 .pksg 触发 OOM。
        let remaining = data.len() - cursor.position() as usize;
        let max_vertices = remaining / 9;
        let max_edges = remaining / 25;
        if vertex_count as usize > max_vertices || edge_count as usize > max_edges {
            return Err(PksError::IoError(format!(
                "pksg: file declares vertex_count={vertex_count} edge_count={edge_count} exceeding remaining data capacity (max_v={max_vertices}, max_e={max_edges})"
            )));
        }

        let mut store = GraphStore::new();

        for _ in 0..vertex_count {
            let rowid = read_u64(&mut cursor)?;
            let label = read_string_opt(&mut cursor)?;
            store.add_vertex(rowid, label.as_deref().unwrap_or(""));
        }

        for _ in 0..edge_count {
            let edge_id = read_u64(&mut cursor)?;
            let src: VertexId = read_u64(&mut cursor)?;
            let dst: VertexId = read_u64(&mut cursor)?;
            let label = read_string_opt(&mut cursor)?;
            let label_str = label.as_deref().unwrap_or("");

            store.ensure_vertices_up_to(src.max(dst));
            let target = EdgeTarget { dst, edge_id };
            let reverse = EdgeTarget { dst: src, edge_id };
            store.out_edges.add_edge(src, target);
            store.in_edges.add_edge(dst, reverse);

            let idx = edge_id as usize;
            while store.edge_labels.len() <= idx {
                store.edge_labels.push(None);
                store.edge_src.push(0);
                store.edge_dst.push(0);
            }
            store.edge_labels[idx] = if label_str.is_empty() {
                None
            } else {
                Some(label_str.to_string())
            };
            store.edge_src[idx] = src;
            store.edge_dst[idx] = dst;
            store.edge_count += 1;
        }

        store.next_edge_id = next_edge_id;
        store.frozen = frozen_flag != 0;
        if store.frozen {
            let vc = store.vertex_count as usize;
            store.out_edges.freeze(vc);
            store.in_edges.freeze(vc);
        }

        store.dirty = false;
        Ok(store)
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 18：persist.rs 补真空——既有测试只覆盖 happy path 往返，
    //! 本批补：标签/属性/墓碑清除/序号延续/损坏容错/serialize 内存路径。

    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering as AOrdering};

    /// 无 tempfile 依赖的临时目录（pks-graph dev-deps 未含 tempfile）
    fn tempdir() -> std::path::PathBuf {
        static CNT: AtomicU32 = AtomicU32::new(0);
        let n = CNT.fetch_add(1, AOrdering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "pksg-test-{}-{}",
            std::process::id(),
            n
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn rich_store() -> GraphStore {
        let mut s = GraphStore::new();
        let a = s.add_vertex(100, "Alice");
        let b = s.add_vertex(200, "Bob");
        let e0 = s.add_edge(a, b, "KNOWS");
        let c = s.add_vertex(300, "Carol");
        let _ = s.add_edge(b, c, "KNOWS");
        s.set_vertex_property(a, "age", pks_common::column_value::ColumnValue::I64(30));
        s.remove_edge(e0); // 墓碑（save 时 compact 清除）
        s
    }

    #[test]
    fn save_load_roundtrip_labels_and_counts() {
        let mut s = rich_store();
        let tmp = tempdir();
        let path = tmp.join("g.pksg");
        s.save(&path).unwrap();

        let loaded = GraphStore::load(&path).unwrap();
        assert_eq!(loaded.vertex_count(), 3);
        // 墓碑边不复活：原 2 边删 1 → 存活 1（b→c）
        assert_eq!(loaded.edge_count(), 1, "已删边不复活");
        // 标签与 rowid 映射保留
        assert_eq!(loaded.vertex_id_by_rowid(100).map(|v| loaded.vertex_label(v)), Some(Some("Alice")));
        assert_eq!(loaded.vertex_id_by_rowid(300).map(|v| loaded.vertex_label(v)), Some(Some("Carol")));
        // 幸存边端点
        let b = loaded.vertex_id_by_rowid(200).unwrap();
        let c = loaded.vertex_id_by_rowid(300).unwrap();
        assert_eq!(loaded.out_degree(b), 1);
        assert_eq!(loaded.in_degree(c), 1);
        // dirty 清零
        assert!(!s.is_dirty(), "save 后 dirty 复位");
    }

    #[test]
    fn load_rejects_bad_magic_and_version() {
        let mut s = rich_store();
        let tmp = tempdir();
        let path = tmp.join("g.pksg");
        s.save(&path).unwrap();
        drop(s);

        let data = std::fs::read(&path).unwrap();
        // 坏 magic
        let mut bad = data.clone();
        bad[0] = b'X';
        std::fs::write(&path, &bad).unwrap();
        let err = match GraphStore::load(&path) {
            Err(e) => e,
            Ok(_) => panic!("bad magic must be rejected on load"),
        };
        assert!(err.to_string().contains("magic"), "坏 magic 拒载：{err}");

        // 坏版本
        let mut bad = data;
        bad[4] = 0xFF; // VERSION 字段首字节
        std::fs::write(&path, &bad).unwrap();
        let err = match GraphStore::load(&path) {
            Err(e) => e,
            Ok(_) => panic!("incompatible version must be rejected on load"),
        };
        assert!(err.to_string().contains("version"), "版本不兼容拒载：{err}");
    }

    #[test]
    fn load_rejects_declared_count_exceeding_capacity() {
        let mut s = rich_store();
        let tmp = tempdir();
        let path = tmp.join("g.pksg");
        s.save(&path).unwrap();
        drop(s);

        // 篡改 vertex_count 为天文数字（BATCH4-🟠-11 容量校验锚）
        let mut data = std::fs::read(&path).unwrap();
        let huge = u64::MAX;
        data[8..16].copy_from_slice(&huge.to_le_bytes());
        std::fs::write(&path, &data).unwrap();
        let err = match GraphStore::load(&path) {
            Err(e) => e,
            Ok(_) => panic!("declared count exceeding capacity must be rejected on load"),
        };
        assert!(err.to_string().contains("capacity"), "超额声明拒载：{err}");
    }

    #[test]
    fn load_missing_file_errors_cleanly() {
        let r = GraphStore::load(Path::new("Z:/definitely/not/exist.pksg"));
        let err_msg = match r {
            Err(e) => e.to_string(),
            Ok(_) => panic!("missing file must be reported as an error"),
        };
        assert!(err_msg.contains("read failed") || err_msg.contains("Io"), "缺文件 IO 错误：{err_msg}");
    }

    #[test]
    fn save_creates_parent_directories() {
        let mut s = GraphStore::build_from_edges(&[(0, 1, "a")]);
        let tmp = tempdir();
        let path = tmp.join("x/y/z/g.pksg");
        s.save(&path).unwrap();
        assert!(path.exists(), "嵌套父目录自动创建");
    }

    #[test]
    fn serialize_deserialize_memory_roundtrip() {
        let mut s = rich_store();
        let bytes = s.serialize().unwrap();
        let loaded = GraphStore::deserialize(&bytes).unwrap();
        assert_eq!(loaded.vertex_count(), 3);
        assert_eq!(loaded.edge_count(), 1, "墓碑清除同款（2 边删 1 存活 1）");
        assert_eq!(loaded.vertex_label(0), Some("Alice"));
    }

    #[test]
    fn deserialize_rejects_garbage() {
        assert!(GraphStore::deserialize(b"").is_err(), "空输入拒");
        assert!(GraphStore::deserialize(b"XXXX-garbage-bytes").is_err(), "坏 magic 拒");
    }

    #[test]
    fn load_rejects_truncated_file() {
        let mut s = rich_store();
        let tmp = tempdir();
        let path = tmp.join("g.pksg");
        s.save(&path).unwrap();
        drop(s);

        // 截断：保留 header + 少量字节
        let data = std::fs::read(&path).unwrap();
        let truncated = &data[..data.len() / 3];
        std::fs::write(&path, truncated).unwrap();
        // 容量校验或读越界都会拒载（两种防御均合法）
        assert!(GraphStore::load(&path).is_err(), "截断文件必须拒载");
    }
}
