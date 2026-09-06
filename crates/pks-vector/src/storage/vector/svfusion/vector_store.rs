//! SVFusion 向量持久化存储模块
//!
//! 实现成熟的向量存储文件格式（.svf），支持：
//! - 真实的异步 Disk I/O（tokio::fs）
//! - 高效随机访问（VectorId → 文件偏移）
//! - 批量顺序读取优化
//!
//! 文件格式：
//! ```text
//! Header (64 bytes):
//!   [0..8]   magic: u64 = 0x5356_4655_5349_4F4E ("SVFUSION")
//!   [8..16]  version: u64
//!   [16..24] dim: u64
//!   [24..32] vector_count: u64
//!   [32..40] index_offset: u64
//!   [40..48] data_offset: u64 (固定为 INDEX_REGION_SIZE + HEADER_SIZE)
//!   [48..64] reserved: [u8; 16]
//!
//! Index Region (INDEX_REGION_SIZE bytes, 1MB):
//!   每个条目 24 bytes: [id: u64, offset: u64, size: u64]
//!   最多支持 43690 个向量（1MB / 24）
//!
//! Data Region:
//!   每个向量 dim * 4 bytes: [f32; dim]
//! ```

use super::super::hnsw::VectorId;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};

const MAGIC: u64 = 0x5356_4655_5349_4F4E; // "SVFUSION"
const VERSION: u64 = 1;
const HEADER_SIZE: u64 = 64;
/// 索引区域大小：1MB，最多支持 ~43690 个向量
const INDEX_REGION_SIZE: u64 = 1024 * 1024;
const INDEX_ENTRY_SIZE: u64 = 24;
/// 索引区域最大容量（条目数）
const INDEX_CAPACITY: usize = (INDEX_REGION_SIZE / INDEX_ENTRY_SIZE) as usize;

/// 向量存储头信息
#[derive(Debug, Clone)]
struct VectorStoreHeader {
    dim: usize,
    vector_count: u64,
    index_offset: u64,
    data_offset: u64,
}

impl VectorStoreHeader {
    fn new(dim: usize) -> Self {
        Self {
            dim,
            vector_count: 0,
            index_offset: HEADER_SIZE,
            data_offset: HEADER_SIZE + INDEX_REGION_SIZE,
        }
    }

    fn to_bytes(&self) -> [u8; 64] {
        let mut buf = [0u8; 64];
        buf[0..8].copy_from_slice(&MAGIC.to_le_bytes());
        buf[8..16].copy_from_slice(&VERSION.to_le_bytes());
        buf[16..24].copy_from_slice(&(self.dim as u64).to_le_bytes());
        buf[24..32].copy_from_slice(&self.vector_count.to_le_bytes());
        buf[32..40].copy_from_slice(&self.index_offset.to_le_bytes());
        buf[40..48].copy_from_slice(&self.data_offset.to_le_bytes());
        buf
    }

    fn from_bytes(buf: &[u8; 64]) -> Option<Self> {
        let magic = u64::from_le_bytes(buf[0..8].try_into().ok()?);
        if magic != MAGIC {
            return None;
        }
        let version = u64::from_le_bytes(buf[8..16].try_into().ok()?);
        if version != VERSION {
            return None;
        }
        Some(Self {
            dim: u64::from_le_bytes(buf[16..24].try_into().ok()?) as usize,
            vector_count: u64::from_le_bytes(buf[24..32].try_into().ok()?),
            index_offset: u64::from_le_bytes(buf[32..40].try_into().ok()?),
            data_offset: u64::from_le_bytes(buf[40..48].try_into().ok()?),
        })
    }
}

/// 索引条目
#[derive(Debug, Clone, Copy)]
struct IndexEntry {
    id: VectorId,
    offset: u64,
    size: u64,
}

impl IndexEntry {
    fn to_bytes(self) -> [u8; 24] {
        let mut buf = [0u8; 24];
        buf[0..8].copy_from_slice(&self.id.to_le_bytes());
        buf[8..16].copy_from_slice(&self.offset.to_le_bytes());
        buf[16..24].copy_from_slice(&self.size.to_le_bytes());
        buf
    }

    fn from_bytes(buf: &[u8; 24]) -> Option<Self> {
        Some(Self {
            id: u64::from_le_bytes(buf[0..8].try_into().ok()?),
            offset: u64::from_le_bytes(buf[8..16].try_into().ok()?),
            size: u64::from_le_bytes(buf[16..24].try_into().ok()?),
        })
    }
}

/// 向量持久化存储引擎
pub struct VectorStore {
    path: PathBuf,
    dim: usize,
    header: VectorStoreHeader,
    /// 内存中的索引（id → file offset）
    index: HashMap<VectorId, u64>,
    /// 写入文件句柄
    writer: Option<File>,
    /// 当前写入位置（data 区域）
    write_pos: u64,
}

impl VectorStore {
    /// 创建新的向量存储文件
    pub async fn create(path: impl AsRef<Path>, dim: usize) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_path_buf();
        let header = VectorStoreHeader::new(dim);
        let data_offset = header.data_offset;

        // 创建文件并写入头信息
        let mut writer = File::create(&path).await?;
        writer.write_all(&header.to_bytes()).await?;

        // 预留索引区域（填充 0）
        let index_buf = vec![0u8; INDEX_REGION_SIZE as usize];
        writer.write_all(&index_buf).await?;
        writer.flush().await?;

        Ok(Self {
            path,
            dim,
            header,
            index: HashMap::new(),
            writer: Some(writer),
            write_pos: data_offset,
        })
    }

    /// 打开已存在的向量存储文件（只读模式）
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path).await?;

        // 读取头信息
        let mut header_buf = [0u8; 64];
        file.read_exact(&mut header_buf).await?;
        let header = VectorStoreHeader::from_bytes(&header_buf).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Invalid SVFUSION file format",
            )
        })?;

        // 读取索引区域
        let mut index = HashMap::new();
        file.seek(SeekFrom::Start(header.index_offset)).await?;
        let mut index_buf = vec![0u8; INDEX_REGION_SIZE as usize];
        file.read_exact(&mut index_buf).await?;

        // 解析索引条目（顺序存储，直到遇到全零条目）
        for chunk in index_buf.chunks(INDEX_ENTRY_SIZE as usize) {
            if chunk.len() == INDEX_ENTRY_SIZE as usize
                && let Some(entry) = IndexEntry::from_bytes(&chunk.try_into().expect("chunk 定长为 IndexEntry 帧"))
            {
                // 检查是否是有效条目（offset 非零表示有效）
                if entry.offset > 0 {
                    index.insert(entry.id, entry.offset);
                } else {
                    break; // 遇到空条目，停止解析
                }
            }
        }

        // 在 header 被移动前先保存 data_offset
        let data_offset = header.data_offset;
        // 🟠-4 审计（已修复）：header.dim 来自文件头 u64 直接 cast usize，
        // 未校验上界 → 恶意 .svf 声明超大 dim → `vec![0u8; dim*4]` OOM。
        // 现加 MAX_DIM=65536 校验，对齐 persist.rs / VectorStore::new。
        const MAX_DIM: usize = 1 << 16;
        let dim = header.dim;
        if dim > MAX_DIM {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("SVFUSION: dim={dim} exceeds limit {MAX_DIM}"),
            ));
        }

        Ok(Self {
            path,
            dim,
            header,
            index,
            writer: None, // 只读模式
            write_pos: data_offset,
        })
    }

    /// 写入单个向量
    pub async fn put(&mut self, id: VectorId, vector: &[f32]) -> Result<(), std::io::Error> {
        if vector.len() != self.dim {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "Vector dimension mismatch: expected {}, got {}",
                    self.dim,
                    vector.len()
                ),
            ));
        }

        // 🟠-5 审计（已修复）：flush_all 仅把 self.index  entries 顺序写进固定 1MB
        // index_buf，超出 INDEX_CAPACITY 的条目会被静默丢弃（pos+size > buf.len 不写入）。
        // 现提前在 put() 拒绝，close/flush_all 再防一遍，避免数据丢失。
        if self.index.len() >= INDEX_CAPACITY {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "SVFUSION: index capacity exceeded ({} >= {})",
                    self.index.len(),
                    INDEX_CAPACITY
                ),
            ));
        }

        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| std::io::Error::other("Store opened in read-only mode"))?;

        // 计算当前写入偏移
        let data_size = (self.dim * 4) as u64;
        let offset = self.write_pos;

        // 写入向量数据
        writer.seek(SeekFrom::Start(offset)).await?;
        let bytes: Vec<u8> = vector.iter().flat_map(|f| f.to_le_bytes()).collect();
        writer.write_all(&bytes).await?;

        // 更新索引
        self.index.insert(id, offset);
        self.write_pos += data_size;
        self.header.vector_count += 1;

        Ok(())
    }

    /// 批量读取向量（真实异步 Disk I/O）
    pub async fn get_batch(
        &self,
        ids: &[VectorId],
    ) -> Result<HashMap<VectorId, Vec<f32>>, std::io::Error> {
        let data_size = (self.dim * 4) as u64;
        let mut result = HashMap::new();
        let mut file = File::open(&self.path).await?;

        // 读取每个向量
        for &id in ids {
            if let Some(&offset) = self.index.get(&id) {
                file.seek(SeekFrom::Start(offset)).await?;
                let mut vector_buf = vec![0u8; data_size as usize];
                file.read_exact(&mut vector_buf).await?;

                // 转换为 f32 数组
                let vector: Vec<f32> = vector_buf
                    .chunks(4)
                    .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                    .collect();

                result.insert(id, vector);
            }
        }

        Ok(result)
    }

    /// 异步预取向量（W12 核心）
    ///
    /// BATCH14-🔴-3 修复：原实现对每个向量 `tokio::spawn` + `File::open`，
    /// 即 N 个向量 = N 次 open 系统调用。改为单次 open + 顺序异步读取
    /// （tokio async I/O 天然并发交叠，无需 spawn 即可隐藏延迟）。
    pub async fn prefetch_batch(
        &self,
        ids: &[VectorId],
        prefetch_window: usize,
    ) -> Result<HashMap<VectorId, Vec<f32>>, std::io::Error> {
        let mut result = HashMap::new();
        let data_size = self.dim * 4;

        // 单次打开文件句柄，全部分批读取复用
        let mut file = File::open(&self.path).await?;

        for chunk in ids.chunks(prefetch_window) {
            for &id in chunk {
                if let Some(&offset) = self.index.get(&id) {
                    file.seek(SeekFrom::Start(offset)).await?;
                    let mut vector_buf = vec![0u8; data_size];
                    file.read_exact(&mut vector_buf).await?;

                    let vector: Vec<f32> = vector_buf
                        .chunks(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    result.insert(id, vector);
                }
            }
        }

        Ok(result)
    }

    /// 刷新头信息和索引到磁盘
    pub async fn flush_all(&mut self) -> Result<(), std::io::Error> {
        if let Some(writer) = &mut self.writer {
            // 🟠-5 审计（已修复）：索引条目数超过 INDEX_CAPACITY 时，
            // 1MB index_buf 写不下 → 旧实现静默截断。现提前拒绝，避免数据丢失。
            if self.index.len() > INDEX_CAPACITY {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "SVFUSION: index size {} exceeds capacity {}",
                        self.index.len(),
                        INDEX_CAPACITY
                    ),
                ));
            }

            // 写入更新后的头信息
            writer.seek(SeekFrom::Start(0)).await?;
            writer.write_all(&self.header.to_bytes()).await?;

            // 写入索引区域（顺序存储，避免哈希冲突）
            writer
                .seek(SeekFrom::Start(self.header.index_offset))
                .await?;
            let mut index_buf = vec![0u8; INDEX_REGION_SIZE as usize];
            let mut pos = 0;
            for (&id, &offset) in &self.index {
                let entry = IndexEntry {
                    id,
                    offset,
                    size: (self.dim * 4) as u64,
                };
                if pos + INDEX_ENTRY_SIZE as usize <= index_buf.len() {
                    index_buf[pos..pos + INDEX_ENTRY_SIZE as usize]
                        .copy_from_slice(&entry.to_bytes());
                    pos += INDEX_ENTRY_SIZE as usize;
                }
            }
            writer.write_all(&index_buf).await?;
            writer.flush().await?;
        }
        Ok(())
    }

    /// 关闭存储（刷新所有数据）
    pub async fn close(mut self) -> Result<(), std::io::Error> {
        self.flush_all().await?;

        if let Some(mut writer) = self.writer.take() {
            writer.flush().await?;
        }

        Ok(())
    }

    /// 获取存储信息
    pub fn info(&self) -> (usize, u64) {
        (self.dim, self.header.vector_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    #[tokio::test]
    async fn test_vector_store_create_and_write() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 128;

        let mut store = VectorStore::create(&path, dim).await.unwrap();

        // 写入 10 个向量
        for i in 0..10 {
            let vector: Vec<f32> = (0..dim).map(|j| (i * dim + j) as f32 / 100.0).collect();
            store.put(i as VectorId, &vector).await.unwrap();
        }

        store.close().await.unwrap();

        // 重新打开验证
        let store = VectorStore::open(&path).await.unwrap();
        let (stored_dim, count) = store.info();
        assert_eq!(stored_dim, dim);
        assert_eq!(count, 10);
    }

    #[tokio::test]
    async fn test_vector_store_read() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 64;

        let mut store = VectorStore::create(&path, dim).await.unwrap();

        // 写入向量
        let vector: Vec<f32> = (0..dim).map(|j| j as f32).collect();
        store.put(1 as VectorId, &vector).await.unwrap();
        store.close().await.unwrap();

        // 读取向量
        let store = VectorStore::open(&path).await.unwrap();
        let result = store.get_batch(&[1 as VectorId]).await.unwrap();

        let retrieved = result.get(&(1 as VectorId)).unwrap();
        assert_eq!(retrieved.len(), dim);
        assert!((retrieved[0] - 0.0).abs() < f32::EPSILON);
        assert!((retrieved[63] - 63.0).abs() < f32::EPSILON);
    }

    #[tokio::test]
    async fn test_vector_store_batch_prefetch() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 128;

        let mut store = VectorStore::create(&path, dim).await.unwrap();

        // 写入 100 个向量
        for i in 0..100 {
            let vector: Vec<f32> = (0..dim).map(|j| (i + j) as f32).collect();
            store.put(i as VectorId, &vector).await.unwrap();
        }
        store.close().await.unwrap();

        // 批量预取
        let store = VectorStore::open(&path).await.unwrap();
        let ids: Vec<VectorId> = (0..50).map(|i| i as VectorId).collect();
        let result = store.prefetch_batch(&ids, 10).await.unwrap();

        assert_eq!(result.len(), 50);

        // 验证数据正确性
        for (id, vector) in &result {
            assert_eq!(vector.len(), dim);
            assert!((vector[0] - *id as f32).abs() < f32::EPSILON);
        }
    }

    #[tokio::test]
    async fn test_vector_store_large_scale() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 256;

        let mut store = VectorStore::create(&path, dim).await.unwrap();

        // 写入 1000 个向量
        let start = std::time::Instant::now();
        for i in 0..1000 {
            let vector: Vec<f32> = (0..dim).map(|j| (i * dim + j) as f32 / 1000.0).collect();
            store.put(i as VectorId, &vector).await.unwrap();
        }
        let write_elapsed = start.elapsed();
        store.close().await.unwrap();

        // 批量读取
        let store = VectorStore::open(&path).await.unwrap();
        let ids: Vec<VectorId> = (0..100).map(|i| i as VectorId).collect();

        let start = std::time::Instant::now();
        let _result = store.prefetch_batch(&ids, 50).await.unwrap();
        let read_elapsed = start.elapsed();

        println!("写入 1000 个向量 (dim={}): {:?}", dim, write_elapsed);
        println!("预取 100 个向量: {:?}", read_elapsed);
    }
}
