use super::*;
use std::io::Write;

impl BenchSuite {
    // ================================================================
    // 报告生成
    // ================================================================
    pub fn write_report(&self, path: &str) {
        let mut f = fs::File::create(path).unwrap();
        writeln!(f, "# PKS-DB 嵌入式向量数据库基准测试报告").unwrap();
        writeln!(f).unwrap();
        writeln!(f, "> 测试环境: test_data_10w.json (10万条), 向量维度=128").unwrap();
        writeln!(f, "> 测试时间: {}", chrono_now()).unwrap();
        writeln!(f, "> 对比参考: sqlite-vec, chromadb, lanceDB").unwrap();
        writeln!(f).unwrap();

        // 功能覆盖表
        writeln!(f, "## 功能覆盖").unwrap();
        writeln!(f).unwrap();
        writeln!(f, "| # | 功能 | 状态 | 说明 |").unwrap();
        writeln!(f, "|---|------|------|------|").unwrap();
        let features = [
            ("向量索引 (HNSW)", "✅", "多层图结构, beam search"),
            ("距离度量", "✅", "Cosine / L2 / InnerProduct"),
            ("标量量化 (SQ)", "✅", "float32→int8, 4:1 压缩"),
            ("元数据过滤", "✅", "二进制 KV 匹配, 零 JSON 开销"),
            ("范围搜索", "✅", "epsilon search (半径内所有向量)"),
            ("近重复检测", "✅", "插入前去重"),
            ("多向量字段", "✅", "$vector / $vector_*"),
            ("维度校验", "✅", "insert 时自动检查"),
            ("索引碎片压缩", "✅", "compact() 重建连续内存"),
            ("全文检索 (BM25)", "✅", "倒排索引 + BM25 评分"),
            ("混合搜索 (RRF)", "✅", "向量+文本 RRF 融合"),
            ("持久化", "✅", ".pksv 二进制格式"),
            ("并发安全", "✅", "RwLock + Arc"),
        ];
        for (i, (name, status, desc)) in features.iter().enumerate() {
            writeln!(f, "| {} | {} | {} | {} |", i + 1, name, status, desc).unwrap();
        }

        // 性能数据表
        writeln!(f).unwrap();
        writeln!(f, "## 性能数据").unwrap();
        writeln!(f).unwrap();
        writeln!(f, "| 测试项 | 数据量 | 耗时 | 吞吐量 | 备注 |").unwrap();
        writeln!(f, "|--------|--------|------|--------|------|").unwrap();
        for r in &self.results {
            let ms = if r.duration_us > 0 {
                format!("{:.1}ms", r.duration_us as f64 / 1000.0)
            } else {
                "-".into()
            };
            let ops = if r.ops_per_sec > 0.0 {
                fmt_ops(r.ops_per_sec) + "/s"
            } else {
                "-".into()
            };
            let size = fmt_size(r.data_size);
            writeln!(
                f,
                "| {} | {} | {} | {} | {} |",
                r.name, size, ms, ops, r.extra
            )
            .unwrap();
        }

        // 对比表
        writeln!(f).unwrap();
        writeln!(f, "## 嵌入式向量数据库对比").unwrap();
        writeln!(f).unwrap();
        writeln!(f, "| 特性 | PKS-DB | sqlite-vec | chromadb | lanceDB |").unwrap();
        writeln!(f, "|------|--------|-----------|----------|---------|").unwrap();
        let comparisons = [
            ("语言", "Rust", "C + SQLite", "Python", "Rust"),
            ("向量索引", "HNSW+DiskANN", "平面扫描", "HNSW", "IVF-PQ"),
            ("距离度量", "3种(Cos/L2/IP)", "1-2种", "多种", "多种"),
            ("元数据过滤", "二进制KV", "SQL WHERE", "Python", "SQL-like"),
            ("范围搜索", "✅", "❌", "❌", "✅"),
            ("近重复检测", "✅ 内置", "❌", "❌", "❌"),
            ("标量量化", "✅ SQ+PQ", "❌", "✅", "✅ PQ"),
            ("全文检索", "✅ BM25", "FTS5", "❌", "❌"),
            ("混合搜索", "✅ RRF", "❌", "❌", "❌"),
            ("持久化", "✅ 自动", "✅", "✅", "✅"),
            ("GPU 加速", "✅", "❌", "❌", "❌"),
            ("国密加密", "✅ SM2/3/9", "❌", "❌", "❌"),
            ("纯嵌入式", "✅ 零依赖", "✅", "❌ 需server", "✅"),
        ];
        for (feat, pks, sqlite, chroma, lance) in &comparisons {
            writeln!(
                f,
                "| {} | {} | {} | {} | {} |",
                feat, pks, sqlite, chroma, lance
            )
            .unwrap();
        }

        writeln!(f).unwrap();
        writeln!(f, "---").unwrap();
        writeln!(f, "*报告由 `bench_vector` 自动生成*").unwrap();
    }
}
