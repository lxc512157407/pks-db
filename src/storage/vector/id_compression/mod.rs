//! 向量 ID 无损压缩模块（Lossless Vector ID Compression — Meta/arXiv 2025）
//!
//! 实现成熟度: [Partial]
//!
//! 核心思想：HNSW 邻居列表和 IVF 倒排列表中的向量 ID（u32/u64）
//! 存在大量冗余，利用以下特性进行无损压缩：
//! 1. **排序无关性**：邻居/倒排列表中的 ID 顺序不影响搜索结果
//!    → 排序后可用差分编码（delta encoding），大幅降低熵
//! 2. **ANS（非对称数字系统）**：比 Huffman 更快且压缩率更高的熵编码
//!    论文: Duda, J. (2009). "Asymmetric Numeral Systems". arXiv:0902.0271.
//! 3. **位打包（bit-packing）**：排序差分后的值通常很小，用 ⌈log₂(max+1)⌉ 位存储
//!
//! 压缩效果：
//! - HNSW 邻居 ID（u32 → 平均 4-5 位）：~7x 压缩
//! - IVF 倒排列表 ID（u64 → 差分后 2-3 字节）：~3-5x 压缩
//! - 总体索引内存节省：~30%（十亿级数据集验证，Meta FAISS 团队）
//!
//! 在线模式：支持随机访问单个元素（解压单个 ID），搜索时按需解压
//! 离线模式：整块压缩/解压，用于持久化和传输

pub mod ans;
pub mod bitpack;
pub mod compressor;

pub use ans::{CompressedInvertedList, CompressedNeighborList};
pub use compressor::{CompressedIdList, PrefixSumIndex};
