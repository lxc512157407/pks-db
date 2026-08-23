//! 图域模块树（保持根包 src/storage/ 嵌套层形态，Plan34 S3-a2 迁入）

pub mod auto_embed;
pub mod graph_rag;
pub mod graph_store;
pub mod graph_stream;
pub mod kg_reasoner;

#[cfg(test)]
mod graph_sketch_boundary_tests;
#[cfg(test)]
mod graph_stream_boundary_tests;
#[cfg(test)]
mod graph_stream_sketch_boundary_tests;
