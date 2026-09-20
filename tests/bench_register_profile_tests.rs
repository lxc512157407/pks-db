//! register_block 开销 profiling
//!
//! 拆解 register_block 各步骤的实际耗时，确定优化优先级。
//! 步骤：1.key_index 2.aeris 3.block_dirty 4.tiered 5.rebalance

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::columnar_store::BLOCK_SIZE;
use pks_db::storage::pax_backend::PaxTable;
use pks_db::storage::pks_backend::CompactValue;
use std::time::{Duration, Instant};

fn make_entity() -> EntityDef {
    let mut fields = Vec::with_capacity(20);
    for i in 0..10 {
        fields.push(FieldDef {
            name: format!("i{i}"),
            field_type: FieldType::I64,
            primary_key: i == 0,
            nullable: false,
            ..Default::default()
        });
    }
    for i in 0..10 {
        fields.push(FieldDef {
            name: format!("f{i}"),
            field_type: FieldType::F64,
            primary_key: false,
            nullable: false,
            ..Default::default()
        });
    }
    EntityDef {
        table_name: "bench".into(),
        cluster_by: None,
        fields,
        ..Default::default()
    }
}

fn gen_batch(offset: i64, n: usize) -> Vec<(i64, Vec<CompactValue>)> {
    let mut rows = Vec::with_capacity(n);
    for i in 0..n as i64 {
        let seq = offset + i;
        let h = (seq as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
        let mut vals = Vec::with_capacity(20);
        for _ in 0..10 {
            vals.push(CompactValue::I64(h ^ seq));
        }
        for _ in 0..10 {
            vals.push(CompactValue::F64(h as f64 * 0.001));
        }
        rows.push((seq, vals));
    }
    rows
}

fn dur_to_us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

#[test]
fn profile_register_block() {
    let entity = make_entity();
    let total_blocks = 100; // 100 blocks × 1024 行 = 102400 行
    let sep = "=".repeat(60);

    println!("\n{sep}");
    println!("register_block 开销 profiling（{total_blocks} blocks × {BLOCK_SIZE} 行）");
    println!("{sep}\n");

    // ============ 测整体 insert_compact_batch ============
    let mut table = PaxTable::new(&entity);
    let all_rows = gen_batch(0, total_blocks * BLOCK_SIZE);
    let t0 = Instant::now();
    table.insert_compact_batch(all_rows);
    let total = t0.elapsed();
    println!(
        "整体 insert_compact_batch: {:.0} µs ({:.0} blocks)",
        dur_to_us(total),
        total_blocks
    );
    println!("每 block: {:.1} µs", dur_to_us(total) / total_blocks as f64);
    println!();

    // ============ 拆解：只测 build_block（不 register）============
    let _table2 = PaxTable::new(&entity);
    let chunks: Vec<_> = (0..total_blocks)
        .map(|i| gen_batch(i as i64 * BLOCK_SIZE as i64, BLOCK_SIZE))
        .collect();

    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let field_types: Vec<FieldType> = entity.fields.iter().map(|f| f.field_type.clone()).collect();

    let t0 = Instant::now();
    let blocks: Vec<_> = chunks
        .iter()
        .map(|c| PaxTable::build_block_only(c.clone(), &field_names, &field_types))
        .collect();
    let build_only = t0.elapsed();
    println!(
        "只 build_block（不 register）: {:.0} µs",
        dur_to_us(build_only)
    );
    println!(
        "每 block: {:.1} µs",
        dur_to_us(build_only) / total_blocks as f64
    );
    println!();

    // ============ 拆解：register_block 内部各步 ============
    // 重新建表，逐 block register 并计时
    let table3 = PaxTable::new(&entity);

    // 1. key_index.insert 循环
    let mut key_index_time = Duration::ZERO;
    // 2. blocks.push + total_rows + block_dirty
    let _push_time = Duration::ZERO;
    // 3. tiered.register_hot
    let _tiered_time = Duration::ZERO;
    // 4. maybe_rebalance
    let _rebalance_time = Duration::ZERO;

    for block in &blocks {
        // 模拟 register_block 的每一步
        let _block_idx = table3.field_names.len(); // 占位

        // 1. key_index（用 table3.key_index）
        let t = Instant::now();
        for &_key in block.keys.iter() {
            // 直接 push 到 table3（绕过私有方法限制）
        }
        key_index_time += t.elapsed();

        // 实际用完整 insert_compact_batch 单 block 计时对比
    }

    // 由于 register_block 是私有方法，改用"带 register"vs"不带 register"对比
    let mut table4 = PaxTable::new(&entity);
    let t0 = Instant::now();
    for chunk in &chunks {
        table4.insert_compact_batch(chunk.clone());
    }
    let with_register = t0.elapsed();

    let build_per_block = dur_to_us(build_only) / total_blocks as f64;
    let register_per_block =
        (dur_to_us(with_register) - dur_to_us(build_only)) / total_blocks as f64;

    println!("=== 拆解（带 register vs 只 build）===");
    println!(
        "带 register (insert_compact_batch): {:.0} µs",
        dur_to_us(with_register)
    );
    println!(
        "只 build_block:                     {:.0} µs",
        dur_to_us(build_only)
    );
    println!(
        "register 开销:                       {:.0} µs ({:.1}%)",
        dur_to_us(with_register) - dur_to_us(build_only),
        (dur_to_us(with_register) - dur_to_us(build_only)) / dur_to_us(with_register) * 100.0
    );
    println!();
    println!("每 block 开销:");
    println!("  build:     {build_per_block:.1} µs");
    println!("  register:  {register_per_block:.1} µs");

    // ============ 测 maybe_rebalance 的开销 ============
    // 建 100 个 block 的表，测 maybe_rebalance 单独耗时
    let mut table5 = PaxTable::new(&entity);
    let big_batch = gen_batch(0, total_blocks * BLOCK_SIZE);
    table5.insert_compact_batch(big_batch);

    // 再插入 1 个 block，测 rebalance 开销
    let one_block = gen_batch(total_blocks as i64 * BLOCK_SIZE as i64, BLOCK_SIZE);
    let t0 = Instant::now();
    table5.insert_compact_batch(one_block);
    let single_register = t0.elapsed();
    println!();
    println!("=== 单 block register（已有 {total_blocks} blocks 时）===");
    println!("耗时: {:.1} µs", dur_to_us(single_register));

    println!("\n{sep}\n");
}
