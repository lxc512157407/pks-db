/// Admin API - GPU 加速状态与阈值
///
/// 端点：
///  - GET  /api/gpu             — GPU 可用性 + 9 个阈值当前值
///  - PUT  /api/gpu/thresholds  — 运行时调整阈值
///
/// 复用 `storage::gpu` 已有的 `is_gpu_available()` / `set_gpu_thresholds()`
/// / `set_crypto_gpu_thresholds()`，不重复实现。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;
use std::sync::atomic::Ordering;

use crate::mcp::http_helpers::json_response;
use crate::storage::gpu;

use super::{err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// GET /api/gpu — GPU 状态与阈值快照
pub fn handle_gpu_info() -> BoxRes {
    let available = gpu::is_gpu_available();

    // feature 编译标志
    let feature_enabled = cfg!(feature = "gpu");

    let data = json!({
        "available": available,
        "feature_enabled": feature_enabled,
        "backend": if feature_enabled { "vulkan" } else { "cpu-only" },
        "thresholds": {
            "distance": gpu::GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed),
            "bm25": gpu::GPU_BM25_THRESHOLD.load(Ordering::Relaxed),
            "scan": gpu::GPU_SCAN_THRESHOLD.load(Ordering::Relaxed),
            "scan_bytes": gpu::thresholds::GPU_SCAN_BYTES_THRESHOLD.load(Ordering::Relaxed),
            "reduce": gpu::thresholds::GPU_REDUCE_THRESHOLD.load(Ordering::Relaxed),
            "insert": gpu::GPU_INSERT_THRESHOLD.load(Ordering::Relaxed),
            "sm2_verify": gpu::GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed),
            "sm3_hash": gpu::GPU_SM3_HASH_THRESHOLD.load(Ordering::Relaxed),
            "sm9_verify": gpu::GPU_SM9_VERIFY_THRESHOLD.load(Ordering::Relaxed),
        },
        "notes": {
            "sm2_sm9": "SM2/SM9 标量乘法经实测 GPU 无效（串行依赖），当前固定走 CPU",
        }
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// PUT /api/gpu/thresholds — 调整 GPU 阈值
///
/// 请求体（字段全部可选）：
/// ```json
/// { "distance": 1000, "bm25": 5000, "scan": 5000, "scan_bytes": 40960,
///   "reduce": 50000, "insert": 10000,
///   "sm2_verify": 64, "sm3_hash": 256, "sm9_verify": 32 }
/// ```
pub async fn handle_set_thresholds<B>(req: Request<B>) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };

    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {}", e)),
            ));
        }
    };

    // 通用阈值：distance / bm25 / scan / scan_bytes / reduce / insert
    // set_gpu_thresholds 签名为 Option 参数，缺省不改
    let distance = body
        .get("distance")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let bm25 = body
        .get("bm25")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let scan = body
        .get("scan")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let scan_bytes = body
        .get("scan_bytes")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let reduce = body
        .get("reduce")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let insert = body
        .get("insert")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    gpu::set_gpu_thresholds(distance, bm25, scan, insert, scan_bytes, reduce);

    // 密码学阈值：sm2_verify / sm3_hash / sm9_verify
    let sm2 = body
        .get("sm2_verify")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let sm3 = body
        .get("sm3_hash")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    let sm9 = body
        .get("sm9_verify")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize);
    gpu::set_crypto_gpu_thresholds(sm2, sm3, sm9);

    // 回显更新后的值
    let data = json!({
        "distance": gpu::GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed),
        "bm25": gpu::GPU_BM25_THRESHOLD.load(Ordering::Relaxed),
        "scan": gpu::GPU_SCAN_THRESHOLD.load(Ordering::Relaxed),
        "scan_bytes": gpu::thresholds::GPU_SCAN_BYTES_THRESHOLD.load(Ordering::Relaxed),
        "reduce": gpu::thresholds::GPU_REDUCE_THRESHOLD.load(Ordering::Relaxed),
        "insert": gpu::GPU_INSERT_THRESHOLD.load(Ordering::Relaxed),
        "sm2_verify": gpu::GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed),
        "sm3_hash": gpu::GPU_SM3_HASH_THRESHOLD.load(Ordering::Relaxed),
        "sm9_verify": gpu::GPU_SM9_VERIFY_THRESHOLD.load(Ordering::Relaxed),
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}
