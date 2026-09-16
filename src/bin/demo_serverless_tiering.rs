// ─────────────────────────────────────────────────────────────────────────────
// PKS-DB Serverless 冷热分层演示
//
// 模拟 Serverless 场景下的冷热分层生命周期：
//   Hot  (L1) — 内存中的 WarmBlock（LZ4 压缩）
//   Warm (L2) — 降级到本地盘 / 对象存储
//   Cold (L3) — S3/OSS/MinIO 对象存储，成本更低
//
// 演示内容：
//   1. 创建 primary（本地热存储）+ cold（S3 冷存储）两个 BlockPersistence
//   2. 写入 3 个 WarmBlock 到 primary
//   3. 模拟冷分层淘汰（evict）：primary → cold
//   4. 模拟热访问触发提升（promote）：cold → primary
//   5. 展示完整生命周期：Hot → Warm → Cold → Warm → Hot
//
// 运行方式：
//   cargo run --bin demo_serverless_tiering
// ─────────────────────────────────────────────────────────────────────────────

use pks_db::storage::tiered_store::backends::ObjectStoreBlockPersistence;
use pks_db::storage::tiered_store::{BlockPersistence, WarmBlock};

// ── 工具函数 ────────────────────────────────────────────────────────────────

fn section(title: &str) {
    println!("\n╔═══════════════════════════════════════════════════════════════╗");
    println!("║  {:<63}║", title);
    println!("╚═══════════════════════════════════════════════════════════════╝");
}

fn block_info(label: &str, block: &WarmBlock) {
    println!(
        "   📦 {} block_idx={} rows={} orig={}B compressed={}B keys={:?}",
        label,
        block.block_idx,
        block.row_count,
        block.original_size,
        block.compressed_size,
        block.keys,
    );
}

// ── 核心逻辑 ────────────────────────────────────────────────────────────────

/// 构造一个演示用 WarmBlock
fn make_block(block_idx: usize, keys: Vec<i64>, row_count: usize) -> WarmBlock {
    let original_size = row_count * 64; // 估算每行 64 字节
    let compressed_size = original_size / 2; // LZ4 压缩比 ~50%
    WarmBlock {
        block_idx,
        compressed_columns: Vec::new(),
        raw_columns: Vec::new(),
        keys,
        deleted: vec![false; row_count],
        row_count,
        original_size,
        compressed_size,
        last_access: None,
    }
}

/// 阶段 1：写入热存储（模拟数据库正常运行）
/// 返回 (block_idx, handle) 列表，供后续 evict 使用
fn phase_write_hot(primary: &(dyn BlockPersistence + Send + Sync)) -> Vec<(usize, Vec<u8>)> {
    section("阶段 1：写入热存储（Hot → Warm）");

    let blocks = vec![
        make_block(0, vec![1, 2, 3, 4, 5], 5),
        make_block(1, vec![6, 7, 8, 9, 10], 5),
        make_block(2, vec![11, 12, 13], 3),
    ];

    let mut handles = Vec::new();
    for block in &blocks {
        let handle = primary
            .write_block("events", block.block_idx, block)
            .expect("primary write_block 失败");
        println!(
            "   ✅ 写入 block_idx={} → handle={} bytes",
            block.block_idx,
            handle.len()
        );
        handles.push((block.block_idx, handle));
    }

    // 验证 primary 中有 3 个块
    let list = primary.list_blocks("events").expect("list_blocks 失败");
    println!("   📋 primary 当前块数: {}", list.len());
    for (idx, handle) in &list {
        println!("      block_idx={} handle_len={}", idx, handle.len());
    }

    handles
}

/// 阶段 2：冷分层淘汰（Warm → Cold）
/// 模拟 TieredStore 检测到 warm_over_budget，将低频块驱逐到 S3
fn phase_evict_to_cold(
    primary: &(dyn BlockPersistence + Send + Sync),
    cold: &(dyn BlockPersistence + Send + Sync),
    handles: &[(usize, Vec<u8>)],
) -> Vec<(usize, Vec<u8>)> {
    section("阶段 2：冷分层淘汰（Warm → Cold）");

    // 策略：淘汰 block_idx=2（最旧、行数最少）
    let evict_idx = 2;
    let Some((_, handle)) = handles.iter().find(|(idx, _)| *idx == evict_idx) else {
        eprintln!("未找到待淘汰块 block_idx={evict_idx}");
        std::process::exit(1);
    };

    // 1. 从 cold 读取（模拟从 primary 读出）
    let block_opt = primary
        .read_block("events", evict_idx, handle)
        .expect("primary read_block 失败");
    let block = block_opt.expect("block 已被删除");
    block_info("evict-candidate", &block);

    // 2. 写入 cold（S3）
    let cold_handle = cold
        .write_block("events", evict_idx, &block)
        .expect("cold write_block 失败");
    println!("   ❄️  写入 cold store → handle_len={}", cold_handle.len());

    // 3. 从 primary 删除（模拟 eviction）
    primary
        .delete_block("events", evict_idx, handle)
        .expect("primary delete_block 失败");
    println!("   🗑️  从 primary 删除 block_idx={}", evict_idx);

    // 4. 验证
    let primary_list = primary.list_blocks("events").expect("list_blocks 失败");
    let cold_list = cold.list_blocks("events").expect("cold list_blocks 失败");
    println!("   📋 primary 剩余块数: {}", primary_list.len());
    println!("   📋 cold 块数: {}", cold_list.len());

    // 返回 cold handle 供后续 promotion 使用
    vec![(evict_idx, cold_handle)]
}

/// 阶段 3：热访问触发提升（Cold → Warm）
/// 模拟查询 block_idx=2 时，发现 primary miss，自动从 S3 拉回
fn phase_promote_from_cold(
    primary: &(dyn BlockPersistence + Send + Sync),
    cold: &(dyn BlockPersistence + Send + Sync),
    cold_handles: &[(usize, Vec<u8>)],
) {
    section("阶段 3：热访问触发提升（Cold → Warm）");

    let Some((block_idx, cold_handle)) = cold_handles.first() else {
        eprintln!("cold_handles 为空，无可提升块");
        std::process::exit(1);
    };

    // 1. 尝试从 primary 读取（预期 miss）
    let miss = primary
        .read_block("events", *block_idx, cold_handle)
        .expect("read_block 失败");
    println!(
        "   🔍 primary miss: block_idx={} → {:?}",
        block_idx,
        miss.is_some()
    );

    // 2. 从 cold 读取（S3 回源）
    let block_opt = cold
        .read_block("events", *block_idx, cold_handle)
        .expect("cold read_block 失败");
    let block = block_opt.expect("cold block 丢失");
    block_info("promoted", &block);

    // 3. 写回 primary（提升到 Warm）
    let new_handle = primary
        .write_block("events", block.block_idx, &block)
        .expect("primary write_block 失败");
    println!("   🚀 提升到 primary → handle_len={}", new_handle.len());

    // 4. 从 cold 删除（可选：已提升的块不再保留冷拷贝）
    cold.delete_block("events", *block_idx, cold_handle)
        .expect("cold delete_block 失败");
    println!("   🗑️  从 cold 删除 block_idx={}", block_idx);

    // 5. 验证
    let primary_list = primary.list_blocks("events").expect("list_blocks 失败");
    let cold_list = cold.list_blocks("events").expect("cold list_blocks 失败");
    println!("   📋 primary 块数: {}", primary_list.len());
    println!("   📋 cold 块数: {}", cold_list.len());
}

/// 阶段 4：完整生命周期总结
fn phase_summary(
    primary: &(dyn BlockPersistence + Send + Sync),
    cold: &(dyn BlockPersistence + Send + Sync),
) {
    section("阶段 4：Serverless 分层生命周期总结");

    println!("\n   🗂️  最终存储分布：");
    let primary_list = primary.list_blocks("events").unwrap_or_default();
    let cold_list = cold.list_blocks("events").unwrap_or_default();
    println!("      Primary (Hot/Warm): {} 块", primary_list.len());
    for (idx, handle) in &primary_list {
        println!(
            "         block_idx={} handle={}...",
            idx,
            hex::encode(handle.get(..8).unwrap_or(handle))
        );
    }
    println!("      Cold (S3/OSS):      {} 块", cold_list.len());
    for (idx, handle) in &cold_list {
        println!(
            "         block_idx={} handle={}...",
            idx,
            hex::encode(handle.get(..8).unwrap_or(handle))
        );
    }

    println!("\n   🔄 生命周期示意：");
    println!("      block 0: Hot → Hot (never evicted)");
    println!("      block 1: Hot → Hot (never evicted)");
    println!("      block 2: Hot → Cold → Hot (evicted then promoted)");
    println!("\n   💡 Serverless 价值：");
    println!("      - 冷数据自动落到 S3，存储成本降 10-50x");
    println!("      - 热数据命中时自动提升，查询延迟不变");
    println!("      - ObjectStore 后端支持 S3/OSS/MinIO/Azure Blob/GCS");
    println!("      - 按量付费：S3 PUT/GET/GB/月，无需预置容量");
}

// ── 主流程 ───────────────────────────────────────────────────────────────────

fn main() {
    println!("╔═══════════════════════════════════════════════════════════════╗");
    println!("║   PKS-DB Serverless 冷热分层演示 — Hot/Warm/Cold 生命周期  ║");
    println!("║   模拟 S3 对象存储上的自动分层降级与提升                  ║");
    println!("╚═══════════════════════════════════════════════════════════════╝");

    // 1. 构造两个 BlockPersistence
    //    primary: 模拟本地热存储（内存）
    //    cold:    模拟 S3 冷存储（内存 InMemory，生产换 ObjectStore）
    // in_memory 返回 Result（InMemory 构造无失败路径，demo 直接 expect）
    let primary = ObjectStoreBlockPersistence::in_memory("primary")
        .expect("primary in_memory")
        .into_arc();
    let cold = ObjectStoreBlockPersistence::in_memory("s3-cold")
        .expect("cold in_memory")
        .into_arc();

    println!("\n🔧 存储后端初始化完成");
    println!("   primary = ObjectStoreBlockPersistence::in_memory(\"primary\")");
    println!("   cold    = ObjectStoreBlockPersistence::in_memory(\"s3-cold\")");

    // 2. 执行四个阶段
    let handles = phase_write_hot(primary.as_ref());
    let cold_handles = phase_evict_to_cold(primary.as_ref(), cold.as_ref(), &handles);
    phase_promote_from_cold(primary.as_ref(), cold.as_ref(), &cold_handles);
    phase_summary(primary.as_ref(), cold.as_ref());

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("🎯 Serverless 冷热分层演示完成");
    println!();
    println!("   关键 takeaways：");
    println!("   1. BlockPersistence trait 抽象冷存储后端");
    println!("   2. ObjectStoreBlockPersistence 支持 S3/OSS/MinIO/GCS");
    println!("   3. TieredStore 三層架构：Hot(内存) → Warm(压缩) → Cold(对象存储)");
    println!("   4. 生产部署只需把 in_memory() 换成 from_config(s3_cfg)");
    println!();
    println!("   对标竞品：");
    println!("   - DynamoDB:    自动 TTL + S3 export，但无自动回源");
    println!("   - S3 Select:   纯对象存储查询，无热层缓存");
    println!("   - TiDB:        TiFlash 列存隔离，冷分层需手动迁移");
    println!("   - PKS-DB:      三层内存 + 自动升降级 + 插件化冷后端");
}
