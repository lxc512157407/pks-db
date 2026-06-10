// DiskANN - Disk-based Vector Index for Billion-scale ANN Search
//
// Design:
//   1. Vamana Graph (DiskANN core): single-layer directed graph for disk-friendly access
//   2. PQ Compression (Product Quantization): 32:1 compression, PQ codes in memory, raw vectors on disk
//   3. Adaptive index selection: <10K brute force, 10K-1M HNSW, >1M DiskANN
//   4. Asymmetric distance estimation: query not compressed, PQ code lookup for distance

pub mod helpers;
pub mod pq;
pub mod vamana;
pub mod index;
#[cfg(test)]
mod tests;

// Re-export all public types for backward compatibility
pub use index::{select_index_type, DiskAnnIndex, VectorIndexType};
pub use pq::{PqCodec, PqConfig};
pub use vamana::{VamanaConfig, VamanaGraph};
