//! DSQP 向量搜索端到端测试（使用 SIFT1M 语料）
//!
//! 验证 DSQP 协议层 `VectorSearch` 操作能正确调用 pks-vector HNSW 索引，
//! 并返回正确结果。补充 pgvector slt 缺失的方向——测的是 PKS 原生 DSQP 路径，
//! 不是 PostgreSQL SQL 方言。
//!
//! 跑法（smoke，1000 条）：
//! `cargo test -p pks-executor --lib dsqp_vector_e2e --features vector-search -- --nocapture --test-threads=1`
//!
//! 环境变量：
//! - `SIFT1M_DIR`: 语料目录（默认自动探测 `../../../pks-corpus/external/ann-benchmarks/sift1m`）
//! - `DSQP_VECTOR_E2E_MAX`: 插入向量数量上限（默认 1000）

use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::DsqpExecutor;
use pks_auth::{Principal, principal_context::scope_with_auth_sync};
use serde_json::json;
use std::sync::Arc;

fn sift1m_dir() -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("SIFT1M_DIR") {
        let p = std::path::PathBuf::from(dir);
        return if p.is_dir() { Some(p) } else { None };
    }
    let default = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../pks-corpus/external/ann-benchmarks/sift1m");
    if default.is_dir() {
        Some(default)
    } else {
        None
    }
}

/// 读 fvecs：每条 [dim:i32 LE][dim*f32 LE]
fn read_fvecs(path: &std::path::Path) -> std::io::Result<(Vec<Vec<f32>>, usize)> {
    let bytes = std::fs::read(path)?;
    let mut vectors = Vec::new();
    let mut dim = 0;
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let d = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        if dim == 0 { dim = d; }
        let vec_len = d * 4;
        assert!(off + vec_len <= bytes.len());
        let floats: Vec<f32> = bytes[off..off + vec_len]
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        off += vec_len;
        vectors.push(floats);
    }
    Ok((vectors, dim))
}

/// L2 向量归一化（转 Cosine 距离等价）
fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

#[test]
fn test_dsqp_vector_search_e2e_sift1m() {
    let Some(dir) = sift1m_dir() else {
        eprintln!("[dsqp-vector-e2e] 语料目录不存在，跳过");
        return;
    };
    let max_vecs: usize = std::env::var("DSQP_VECTOR_E2E_MAX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);

    // ---- 加载 SIFT 语料（归一化转 Cosine 口径）----
    let t0 = std::time::Instant::now();
    let (mut base, dim) = read_fvecs(&dir.join("sift_base.fvecs")).expect("读 sift_base.fvecs");
    let (queries, _) = read_fvecs(&dir.join("sift_query.fvecs")).expect("读 sift_query.fvecs");
    
    // 归一化：L2 距离搜索等价于 Cosine 距离搜索
    for v in &mut base {
        normalize(v);
    }
    let mut q_normalized: Vec<Vec<f32>> = Vec::new();
    for q in queries.iter().take(10) {
        let mut qn = q.clone();
        normalize(&mut qn);
        q_normalized.push(qn);
    }
    eprintln!(
        "[dsqp-vector-e2e] 语料加载 {:.1}s：base {} 条(dim={})，query {} 条",
        t0.elapsed().as_secs_f64(),
        base.len(),
        dim,
        q_normalized.len()
    );

    // ---- 用 Admin 操作显式建表（参数走 req.data）----
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().expect("打开内存存储"),
    );
    // fail-closed 鉴权：无 Authorizer 时 DML 被拒——注入 RBAC（默认注册表
    // + super_admin principal 即放行，与 dispatch_guard.rs 测试同法）
    let db = DsqpExecutor::new(storage)
        .with_admin_enabled(true)
        .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::RoleRegistry::default(),
        ))));

    // Admin 操作需要 super_admin principal
    let create_result = scope_with_auth_sync(Some(Principal::super_admin("dsqp-vector-e2e")), None, || {
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "sift_vectors".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "sift_vectors",
                "fields": [
                    {"name": "key", "field_type": "i64", "primary_key": true},
                    {"name": "name", "field_type": "string"}
                ]
                // 注：$vector 不是 schema 字段——insert 时数据行带 $vector 键
                // 即自动进向量索引（insert.rs index_vector_if_present），无需声明
            }),
            ..Default::default()
        };
        db.execute(&create_req)
    });
    let create_resp = create_result.expect("建表成功");
    assert_eq!(create_resp.status, "success", "建表应成功: {:?}", create_resp.error);

    // ---- 分批插入向量（100K JSON 节点上限：128维×500条=64K 安全）----
    const BATCH_SIZE: usize = 500;
    let t_insert = std::time::Instant::now();
    let all_vecs: Vec<(usize, &Vec<f32>)> = base.iter().take(max_vecs).enumerate().collect();
    for chunk in all_vecs.chunks(BATCH_SIZE) {
        let insert_batch: Vec<serde_json::Value> = chunk
            .iter()
            .map(|(i, v)| {
                json!({
                    "key": *i as i64,
                    "$vector": *v,
                    "name": format!("vec_{}", i)
                })
            })
            .collect();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "sift_vectors".into(),
            data: serde_json::Value::Array(insert_batch),
            ..Default::default()
        };
        let insert_resp = scope_with_auth_sync(Some(Principal::super_admin("dsqp-vector-e2e")), None, || db.execute(&insert_req)).expect("插入成功");
        assert_eq!(insert_resp.status, "success", "插入失败: {:?}", insert_resp.error);
    }
    eprintln!(
        "[dsqp-vector-e2e] 插入 {} 条，用时 {:.1}s",
        max_vecs,
        t_insert.elapsed().as_secs_f64()
    );

    // ---- 执行向量搜索（Cosine 口径）----
    // 注：向量已通过上述 executor Insert 路径自动索引（G6 修复保证冷表首批带 $vector 入库），
    // 无需手动 hack——手动索引会导致 HNSW 重复条目。

    // 自洽 GT：在插入的向量集合内暴力计算 top-k 作为基准
    // 原因：只插入了 base 前 max_vecs 条（1000条），官方 GT 的邻居池是全量 100万条，
    // 任凭引擎完美邻居落进前 1000 条的概率也趋近 0——正确做法是"插入范围自洽"。
    const K: usize = 10;
    let mut self_gt: Vec<Vec<i64>> = Vec::new();
    for q in q_normalized.iter() {
        let mut candidates: Vec<(i64, f32)> = base.iter().take(max_vecs).enumerate()
            .map(|(i, v)| {
                // Cosine: dot(a,b) = sum(a_i*b_i)，已归一化向量等价于 cos(θ)
                let dot: f32 = q.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                (i as i64, dot)
            })
            .collect();
        candidates.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        self_gt.push(candidates.into_iter().take(K).map(|(i, _)| i).collect());
    }

    // 官方 GT 仅作信息输出（评估偏保守——GT 邻居池 > 插入集）
    let gt_path = dir.join("sift_groundtruth.ivecs");
    let gt: Vec<Vec<i64>> = if gt_path.exists() {
        read_ivecs(&gt_path).expect("读 sift_groundtruth.ivecs")
    } else {
        eprintln!("[dsqp-vector-e2e] groundtruth 文件缺失");
        Vec::new()
    };

    let k = K;
    let mut hits = 0usize;
    let mut total_gt = 0usize;
    let t_search = std::time::Instant::now();

    for (qi, q) in q_normalized.iter().enumerate() {
        let search_req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "sift_vectors".into(),
            vector: Some(q.clone()),
            top_k: Some(k),
            vector_field: Some("$vector".to_string()),
            ..Default::default()
        };
        let resp = db.execute(&search_req).expect("搜索成功");

        // 验证返回结构
        assert_eq!(resp.operation, "VectorSearch", "操作类型应匹配");
        assert_eq!(resp.status, "success", "状态应为 success");
        assert_eq!(resp.error, None, "不应有错误: {:?}", resp.error);
        assert!(!resp.data.is_empty(), "query {} 返回空结果", qi);
        eprintln!("[dsqp-vector-e2e] query {} 返回 top{}: {:?}", qi, k, &resp.data[..resp.data.len().min(3)]);

        // _id = insert 时的 key（index_ops: store.insert(key as u64, ...)）
        let returned: Vec<i64> = resp.data
            .iter()
            .filter_map(|row| row.get("_id").and_then(|v| v.as_i64()))
            .collect();

        // 自洽 GT 比对
        if let Some(gt_row) = self_gt.get(qi) {
            let gt_topk: std::collections::HashSet<i64> = gt_row.iter().copied().collect();
            hits += returned.iter().filter(|id| gt_topk.contains(id)).count();
            total_gt += k;
        }

        // 官方 GT 比对（信息输出，评估偏保守）
        if let Some(gt_row) = gt.get(qi) {
            let official_topk: std::collections::HashSet<i64> =
                gt_row.iter().take(k).cloned().collect();
            let official_hits = returned.iter().filter(|id| official_topk.contains(id)).count();
            if qi == 0 {
                eprintln!("[dsqp-vector-e2e] 官方GT recall@{} (参考): {:.1}%", k, official_hits as f32 / k as f32 * 100.0);
            }
        }
    }
    let qps = q_normalized.len() as f64 / t_search.elapsed().as_secs_f64();

    eprintln!("\n=== DSQP VectorSearch E2E (Cosine, k={}) ===", k);
    eprintln!("[dsqp-vector-e2e] base={}, query={}", max_vecs, q_normalized.len());
    if total_gt > 0 {
        let recall = hits as f32 / total_gt as f32;
        eprintln!("[dsqp-vector-e2e] recall@10 (自洽GT): {:.1}%", recall * 100.0);
        // 功能门 0.7：自洽 GT 下 top-10 至少有 7 条命中（功能验证 + 索引质量）
        assert!(
            recall > 0.70,
            "DSQP 向量搜索 recall@10 = {:.1}% 低于 70%（功能验证失败）",
            recall * 100.0
        );
    }
    eprintln!("[dsqp-vector-e2e] QPS: {:.0}", qps);
}

/// 读 ivecs：每条 [count:i32 LE][count×i32 LE]
fn read_ivecs(path: &std::path::Path) -> std::io::Result<Vec<Vec<i64>>> {
    let bytes = std::fs::read(path)?;
    let mut rows = Vec::new();
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let n = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        assert!(off + n * 4 <= bytes.len(), "ivecs 截断");
        let row: Vec<i64> = bytes[off..off + n * 4]
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes(c.try_into().unwrap()) as i64)
            .collect();
        off += n * 4;
        rows.push(row);
    }
    Ok(rows)
}
