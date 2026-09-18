//! trace_id 生成（§10.3.11：请求未携带时服务端自动生成）。
//!
//! 单一实现供 enrich（响应填充）与缓存命中（重放重生成）两处共用——
//! 此前各自 inline 拼格式串，格式漂移风险。
//!
//! 格式：UUID v4 形态（8-4-4-4-12 十六进制段）。workspace 无 uuid 依赖，
//! 唯一性由三要素保证（与 `_pks_uid` 同思路）：纳秒时钟（同请求内两次
//! 生成必然不同）+ 实例序号（多 executor 并发）+ 请求指纹（filters/data
//! 长度混合）。碰撞域远大于请求追踪所需。

/// 生成请求级 trace_id（UUID 形态字符串）。
/// `req_mix`：请求侧混合材料（如 filters.len ^ data 长度），仅作额外熵源。
pub(crate) fn generate_trace_id(instance_id: u64, req_mix: u16) -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    // 纳秒时钟拆四段（低 32 位秒^纳秒 / 纳秒中段 / 纳秒高段）
    let nanos = n.as_nanos();
    format!(
        "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
        (n.as_secs() as u32) ^ (n.subsec_nanos()),
        (instance_id & 0xffff) as u16,
        ((nanos >> 16) & 0xfff) as u16,
        ((std::process::id() as u64 ^ req_mix as u64) & 0xfff) as u16,
        nanos & 0xffff_ffff_ffff
    )
}

// plan41.1 P0 批次C：UUID 形态契约 + 唯一性 + 实例隔离
#[cfg(test)]
#[path = "trace_id_cov_tests.rs"]
mod trace_id_cov_tests;
