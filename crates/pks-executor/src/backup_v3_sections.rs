//! B14: 备份格式 v3 扩展段读写模块
//!
//! 职责：
//! - Backup: 将 KG 三元组、文本索引表名、图流索引边写入备份文件
//! - Restore: 从备份文件恢复 KG、重建 TextIndex、恢复 GraphIndex
//!
//! 设计说明：
//! - KG 三元组使用 JSON 序列化（Triple 已实现 Serialize/Deserialize）
//! - TextIndex 仅备份表名列表，恢复时从 KV 行扫描重建（避免序列化整个倒排索引）
//! - GraphIndex 导出 heavy_edges（重量级边），恢复时逐条 add_edge

use super::DsqpExecutor;
#[cfg(feature = "vector-search")]
use crate::error::PksResult;
#[cfg(all(feature = "vector-search", any(feature = "graph", feature = "fulltext")))]
use crate::error::PksError;
#[cfg(all(feature = "vector-search", feature = "graph"))]
use serde_json::json;
#[cfg(all(feature = "vector-search", any(feature = "graph", feature = "fulltext")))]
use std::io::Read;
#[cfg(feature = "vector-search")]
use std::io::Write;

impl DsqpExecutor {
    /// B14: 写入 v3 扩展段（KG + TextIndex + GraphIndex）
    ///
    /// 返回 (kg_triples, text_tables, graph_edges) 统计数据。
    #[cfg(feature = "vector-search")]
    #[allow(unused_mut, unused_variables, unused_assignments)]
    pub(super) fn write_v3_extra_sections<W: Write>(
        &self,
        w: &mut W,
    ) -> PksResult<(u64, u32, u64)> {
        let mut kg = 0u64;
        let mut text = 0u32;
        let mut graph = 0u64;
        #[cfg(feature = "graph")]
        {
            kg = self.write_kg_section(w)?;
        }
        #[cfg(feature = "fulltext")]
        {
            text = self.write_text_index_tables(w)?;
        }
        #[cfg(feature = "graph")]
        {
            graph = self.write_graph_edges(w)?;
        }
        Ok((kg, text, graph))
    }

    /// B14: 写入 KG 三元组段
    #[cfg(all(feature = "vector-search", feature = "graph"))]
    fn write_kg_section<W: Write>(&self, w: &mut W) -> PksResult<u64> {
        let kg = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire KG read lock: {}", e)))?;
        let all_triples = kg.export_all_triples();
        let mut total = 0u64;
        w.write_all(&(all_triples.len() as u32).to_le_bytes())?;
        for (graph_name, triples) in &all_triples {
            Self::write_string_entry(w, graph_name)?;
            let json = serde_json::to_vec(triples)
                .map_err(|e| PksError::Internal(format!("KG triple serialization failed: {}", e)))?;
            w.write_all(&(json.len() as u32).to_le_bytes())?;
            w.write_all(&json)?;
            total += triples.len() as u64;
        }
        Ok(total)
    }

    /// B14: 写入文本索引表名段（仅表名，恢复时从 KV 重建索引）
    #[cfg(all(feature = "vector-search", feature = "fulltext"))]
    fn write_text_index_tables<W: Write>(&self, w: &mut W) -> PksResult<u32> {
        let indexes = self
            .text_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire TextIndex read lock: {}", e)))?;
        let table_names: Vec<&String> = indexes.keys().collect();
        w.write_all(&(table_names.len() as u32).to_le_bytes())?;
        for name in &table_names {
            Self::write_string_entry(w, name)?;
        }
        Ok(table_names.len() as u32)
    }

    /// B14: 写入图流索引边段
    #[cfg(all(feature = "vector-search", feature = "graph"))]
    fn write_graph_edges<W: Write>(&self, w: &mut W) -> PksResult<u64> {
        let indexes = self
            .graph_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire GraphIndex read lock: {}", e)))?;
        w.write_all(&(indexes.len() as u32).to_le_bytes())?;
        let mut total = 0u64;
        for (table_name, index) in indexes.iter() {
            Self::write_string_entry(w, table_name)?;
            let edges: Vec<serde_json::Value> = index
                .heavy_edges()
                .iter()
                .map(|e| json!({ "src": e.src, "dst": e.dst, "weight": e.weight }))
                .collect();
            let json = serde_json::to_vec(&edges)
                .map_err(|e| PksError::Internal(format!("GraphEdge serialization failed: {}", e)))?;
            w.write_all(&(json.len() as u32).to_le_bytes())?;
            w.write_all(&json)?;
            total += edges.len() as u64;
        }
        Ok(total)
    }

    /// B14: 写入 [u32 len][UTF-8 bytes] 格式的字符串
    #[cfg(all(feature = "vector-search", any(feature = "graph", feature = "fulltext")))]
    fn write_string_entry<W: Write>(w: &mut W, s: &str) -> PksResult<()> {
        let bytes = s.as_bytes();
        w.write_all(&(bytes.len() as u32).to_le_bytes())?;
        w.write_all(bytes)?;
        Ok(())
    }

    /// B14: 读取 KG 三元组段并恢复
    #[cfg(all(feature = "vector-search", feature = "graph"))]
    pub(super) fn read_kg_section<R: Read>(&self, r: &mut R) -> PksResult<u64> {
        // EXEC-003 修复：KG 段长度上限校验
        const MAX_NAME_LEN: usize = 256;
        const MAX_JSON_LEN: usize = 256 * 1024 * 1024; // 256 MB
        const MAX_GRAPHS: usize = 100_000;

        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_graphs = u32::from_le_bytes(buf4) as usize;
        if num_graphs > MAX_GRAPHS {
            return Err(PksError::CapacityExceeded(format!(
                "graph count {} exceeds limit {} (EXEC-003 guard)",
                num_graphs, MAX_GRAPHS
            )));
        }
        let mut total = 0u64;

        let mut kg = self
            .kg_graphs()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire KG write lock: {}", e)))?;

        for _ in 0..num_graphs {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let name_len = u32::from_le_bytes(buf4) as usize;
            if name_len > MAX_NAME_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "graph name length {} exceeds limit {} (EXEC-003 guard)",
                    name_len, MAX_NAME_LEN
                )));
            }
            let mut name_buf = vec![0u8; name_len];
            r.read_exact(&mut name_buf).map_err(Self::io_err)?;
            let graph_name = String::from_utf8(name_buf)
                .map_err(|e| PksError::Internal(format!("failed to decode graph name: {}", e)))?;

            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let json_len = u32::from_le_bytes(buf4) as usize;
            if json_len > MAX_JSON_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "KG JSON length {} exceeds limit {} (EXEC-003 guard)",
                    json_len, MAX_JSON_LEN
                )));
            }
            let mut json_buf = vec![0u8; json_len];
            r.read_exact(&mut json_buf).map_err(Self::io_err)?;

            let triples: Vec<crate::storage::kg_reasoner::Triple> =
                serde_json::from_slice(&json_buf)
                    .map_err(|e| PksError::Internal(format!("KG triple deserialization failed: {}", e)))?;
            total += triples.len() as u64;
            kg.import_triples(&graph_name, &triples);
        }
        Ok(total)
    }

    /// B14: 读取文本索引表名段，从已恢复的 KV 行重建全文索引
    ///
    /// 读取备份时记录的表名列表，然后扫描每个表的所有行，
    /// 提取文本字段重建 BM25 索引。
    #[cfg(all(feature = "vector-search", feature = "fulltext"))]
    pub(super) fn rebuild_text_indexes<R: Read>(&self, r: &mut R) -> PksResult<u32> {
        // EXEC-003（E2）：恢复时长度上限校验，防止恶意/损坏备份 OOM
        const MAX_TABLES: usize = 100_000;
        const MAX_NAME_LEN: usize = 256;

        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_tables = u32::from_le_bytes(buf4) as usize;
        if num_tables > MAX_TABLES {
            return Err(PksError::CapacityExceeded(format!(
                "text-index table count {} exceeds limit {} (EXEC-003 guard)",
                num_tables, MAX_TABLES
            )));
        }

        let mut rebuilt = 0u32;
        for _ in 0..num_tables {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let name_len = u32::from_le_bytes(buf4) as usize;
            if name_len > MAX_NAME_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "text-index table name length {} exceeds limit {} (EXEC-003 guard)",
                    name_len, MAX_NAME_LEN
                )));
            }
            let mut name_buf = vec![0u8; name_len];
            r.read_exact(&mut name_buf).map_err(Self::io_err)?;
            let table_name = String::from_utf8(name_buf)
                .map_err(|e| PksError::Internal(format!("failed to decode table name: {}", e)))?;

            let rows = self.storage.scan(&table_name)?;
            if rows.is_empty() {
                continue;
            }

            let mut indexes = self
                .text_indexes()
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire TextIndex write lock: {}", e)))?;
            let index = indexes
                .entry(table_name.clone())
                .or_insert_with(crate::storage::bm25::TextPostingIndex::new);

            for row in &rows {
                // A-41: 使用与 index_text_if_present 一致的字段名优先顺序查找文本字段
                let text = Self::find_text_field(row);
                if let Some(text) = text {
                    index.insert_doc(row.key as u64, text);
                }
            }
            rebuilt += 1;
        }

        Ok(rebuilt)
    }

    /// A-41: 使用与 index_text_if_present 一致的字段名优先顺序查找文本字段
    #[cfg(all(feature = "vector-search", feature = "fulltext"))]
    fn find_text_field(row: &crate::storage::pks_backend::Row) -> Option<&str> {
        const PRIORITY_FIELDS: &[&str] =
            &["$text", "content", "text", "body", "description", "title"];
        for &field in PRIORITY_FIELDS {
            if let Some(idx) = row.field_names.iter().position(|n| n == field)
                && let Some(v) = row.values.get(idx).and_then(|v| v.as_str())
                && !v.is_empty()
            {
                return Some(v);
            }
        }
        None
    }

    /// B14: 读取图流索引边段并恢复
    #[cfg(all(feature = "vector-search", feature = "graph"))]
    pub(super) fn read_graph_edges<R: Read>(&self, r: &mut R) -> PksResult<u64> {
        // EXEC-003（E2）：恢复时长度上限校验，防止恶意/损坏备份 OOM
        const MAX_TABLES: usize = 100_000;
        const MAX_NAME_LEN: usize = 256;
        const MAX_JSON_LEN: usize = 256 * 1024 * 1024; // 256 MB

        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_tables = u32::from_le_bytes(buf4) as usize;
        if num_tables > MAX_TABLES {
            return Err(PksError::CapacityExceeded(format!(
                "graph edge-table count {} exceeds limit {} (EXEC-003 guard)",
                num_tables, MAX_TABLES
            )));
        }
        let mut total = 0u64;

        let mut indexes = self
            .graph_indexes()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire GraphIndex write lock: {}", e)))?;

        for _ in 0..num_tables {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let name_len = u32::from_le_bytes(buf4) as usize;
            if name_len > MAX_NAME_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "graph edge-table name length {} exceeds limit {} (EXEC-003 guard)",
                    name_len, MAX_NAME_LEN
                )));
            }
            let mut name_buf = vec![0u8; name_len];
            r.read_exact(&mut name_buf).map_err(Self::io_err)?;
            let table_name = String::from_utf8(name_buf)
                .map_err(|e| PksError::Internal(format!("failed to decode table name: {}", e)))?;

            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let json_len = u32::from_le_bytes(buf4) as usize;
            if json_len > MAX_JSON_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "graph edge JSON length {} exceeds limit {} (EXEC-003 guard)",
                    json_len, MAX_JSON_LEN
                )));
            }
            let mut json_buf = vec![0u8; json_len];
            r.read_exact(&mut json_buf).map_err(Self::io_err)?;

            let edges: Vec<serde_json::Value> = serde_json::from_slice(&json_buf)
                .map_err(|e| PksError::Internal(format!("GraphEdge deserialization failed: {}", e)))?;

            let index = indexes
                .entry(table_name)
                .or_insert_with(crate::storage::graph_stream::GraphStreamIndex::with_default);
            for edge in &edges {
                let src = edge.get("src").and_then(|v| v.as_str()).unwrap_or("");
                let dst = edge.get("dst").and_then(|v| v.as_str()).unwrap_or("");
                let weight = edge.get("weight").and_then(|v| v.as_u64()).unwrap_or(1);
                if !src.is_empty() && !dst.is_empty() {
                    index.add_edge(src, dst, weight);
                }
            }
            total += edges.len() as u64;
        }
        Ok(total)
    }
}

/// v3 扩展段防线与恢复语义测试（vector-search+graph+fulltext 全开档）。
#[cfg(all(test, feature = "vector-search", feature = "graph", feature = "fulltext"))]
mod v3_section_guard_tests {
    use super::super::state::DsqpExecutor;
    use pks_bitcask::bitcask_backend::BitcaskBackend;
    use std::io::Cursor;
    use std::sync::Arc;

    fn exec() -> DsqpExecutor {
        let storage = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// 空库 write_v3 → read 三段全零且不报错（空段往返）
    #[test]
    fn empty_roundtrip_across_three_sections() {
        let ex = exec();
        let mut buf = Vec::new();
        let (kg, text, graph) = ex.write_v3_extra_sections(&mut buf).expect("write ok");
        assert_eq!((kg, text, graph), (0, 0, 0), "空库统计全零");

        let mut cur = Cursor::new(buf);
        let kg2 = ex.read_kg_section(&mut cur).expect("kg read ok");
        assert_eq!(kg2, 0);
        let text2 = ex.rebuild_text_indexes(&mut cur).expect("text read ok");
        assert_eq!(text2, 0);
        let graph2 = ex.read_graph_edges(&mut cur).expect("graph read ok");
        assert_eq!(graph2, 0);
    }

    /// EXEC-003：KG 图数超上限拒绝
    #[test]
    fn kg_section_rejects_oversized_graph_count() {
        let ex = exec();
        let mut buf = Vec::new();
        buf.extend_from_slice(&100_001u32.to_le_bytes());
        let mut cur = Cursor::new(buf);
        let err = ex.read_kg_section(&mut cur).unwrap_err();
        assert!(err.to_string().contains("EXEC-003"));
    }

    /// EXEC-003：KG 图名超 256B 拒绝
    #[test]
    fn kg_section_rejects_oversized_graph_name() {
        let ex = exec();
        let mut buf = Vec::new();
        buf.extend_from_slice(&1u32.to_le_bytes()); // 图数
        buf.extend_from_slice(&257u32.to_le_bytes()); // 名长
        let mut cur = Cursor::new(buf);
        assert!(ex.read_kg_section(&mut cur).is_err());
    }

    /// EXEC-003：KG JSON 超 256MB 拒绝
    #[test]
    fn kg_section_rejects_oversized_json() {
        let ex = exec();
        let mut buf = Vec::new();
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.push(b'g');
        buf.extend_from_slice(&(257u32 * 1024 * 1024).to_le_bytes());
        let mut cur = Cursor::new(buf);
        let err = ex.read_kg_section(&mut cur).unwrap_err();
        assert!(err.to_string().contains("EXEC-003"));
    }

    /// EXEC-003：text-index 表数超上限拒绝
    #[test]
    fn text_section_rejects_oversized_table_count() {
        let ex = exec();
        let mut buf = Vec::new();
        buf.extend_from_slice(&100_001u32.to_le_bytes());
        let mut cur = Cursor::new(buf);
        assert!(ex.rebuild_text_indexes(&mut cur).is_err());
    }

    /// EXEC-003：graph edge 表数超上限拒绝
    #[test]
    fn graph_section_rejects_oversized_table_count() {
        let ex = exec();
        let mut buf = Vec::new();
        buf.extend_from_slice(&100_001u32.to_le_bytes());
        let mut cur = Cursor::new(buf);
        assert!(ex.read_graph_edges(&mut cur).is_err());
    }

    /// 截断流：首 4 字节不全即报错
    #[test]
    fn kg_section_truncated_stream_errors() {
        let ex = exec();
        let buf = vec![1u8, 2];
        let mut cur = Cursor::new(buf);
        assert!(ex.read_kg_section(&mut cur).is_err());
    }

    /// find_text_field 优先序：$text > content > text > body > description > title
    #[test]
    fn find_text_field_priority_order() {
        use crate::storage::pks_backend::{CompactValue, Row};
        use std::sync::Arc;
        let mk = |names: &[&str], vals: Vec<CompactValue>| Row {
            key: 1,
            field_names: Arc::new(names.iter().map(|s| s.to_string()).collect()),
            values: vals.into(),
         system_values: std::collections::HashMap::new()};
        // 只有 content
        let row = mk(&["id", "content"], vec![CompactValue::I64(1), CompactValue::String("c".into())]);
        assert_eq!(DsqpExecutor::find_text_field(&row), Some("c"));
        // content 优先于 text
        let row = mk(
            &["content", "text"],
            vec![CompactValue::String("first".into()), CompactValue::String("second".into())],
        );
        assert_eq!(DsqpExecutor::find_text_field(&row), Some("first"));
        // 全空串跳过
        let row = mk(&["content"], vec![CompactValue::String(String::new())]);
        assert_eq!(DsqpExecutor::find_text_field(&row), None);
        // 无文本字段
        let row = mk(&["id"], vec![CompactValue::I64(1)]);
        assert_eq!(DsqpExecutor::find_text_field(&row), None);
    }
}
