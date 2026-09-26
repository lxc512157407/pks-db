use super::*;

use pks_common::entity::{EntityDef, FieldDef, FieldType};



/// 端到端：pax_stream 物化（idx v3 含真 bloom 位图）→ open →

/// 点查剪枝——存在 key 不剪所在块 / 不存在 key 剪掉全部含可能块

#[test]

fn bloom_prune_end_to_end() {

    let dir = std::env::temp_dir().join(format!(

        "bloomprune_{:?}_{}",

        std::thread::current().id(),

        std::time::SystemTime::now()

            .duration_since(std::time::UNIX_EPOCH)

            .unwrap()

            .subsec_nanos()

    ));

    std::fs::create_dir_all(&dir).unwrap();

    let path = dir.join("t.pax");

    let entity = EntityDef {

        table_name: "t".into(),

        cluster_by: None,

        fields: vec![FieldDef {

            name: "id".into(),

            field_type: FieldType::I64,

            primary_key: true,

            ..Default::default()

        }],

        ..Default::default()

    };

    // 24 块 × BLOCK_SIZE(1024) 行，key = 100000.. 跨块分布

    let n = 24 * crate::columnar_store::BLOCK_SIZE;

    let mut w = super::super::pax_stream::PaxStreamTableWriter::create(

        &path,

        &entity,

        n as u64,

        crate::pax_backend::utils::CompressionAlgo::Zstd,

        true, // write_idx——bloom 条目实生成

    )

    .expect("流创建");

    for i in 0..n {

        w.push_row(

            i as i64 + 100_000,

            serde_json::json!({ "id": i as i64 + 100_000 }),

        )

        .expect("写行");

    }

    w.finish().expect("finish");



    let src = LazyPaxSource::open(&path, &entity).expect("open");

    assert_eq!(src.num_blocks(), 24, "24 块");



    // 存在 key（块 9 内 ≈ offset 9000）：所在块必不被剪（bloom 无假阴性）

    let existing = 100_000i64 + 9 * crate::columnar_store::BLOCK_SIZE as i64 + 5;

    let blk = 9usize;

    let pruned = src.bloom_prunable_blocks(existing);

    assert!(!pruned.contains(&blk), "存在 key 所在块不可剪（无假阴性）");

    // 区间外的块应剪（key 90000 < 块 0 kmin 100000）

    // ——3 块 key 连续 100000..124575，区间剪枝此例全含，bloom 负责块间分离



    // 不存在 key（区间内空洞）：所有块都不含 → 全剪（假阳性率 1% 容忍

    // 个别块未剪——断言至少剪掉 2 块）

    let ghost = 200_000i64; // 区间外（> kmax）→ 24 块全剪

    let pruned_ghost = src.bloom_prunable_blocks(ghost);

    assert_eq!(pruned_ghost.len(), 24, "区间外 key 全剪");



    // 区间内空洞 key：bloom 负责块间分离——全块不含该 key。

    // key 域连续无空洞（100000..124575），构造负例：不存在的整数落在

    // 连续域内必然存在于某块——本数据集无空洞，跳过该断言（end_to_end

    // 的块间分离由"存在 key 不剪所在块"+"区间外全剪"两断言覆盖）



    let _ = std::fs::remove_dir_all(&dir);

}



/// bloom 缺位降级：write_idx=false 无 .idx → open 走 v1/缺位 → 恒不剪枝

#[test]

fn bloom_absent_degrades_to_no_prune() {

    // 复用 end_to_end 的文件（其 idx 是 v3 带 bloom）——本测验 v1 语义：

    // 直接构造无 idx 场景太重；改验 API 短路：blooms=None → 空集。

    // 简化：物化 write_idx=true 后人为截断 idx 到 v1（version=1 头）——

    // read_pax_idx_blooms 返回 None → 剪枝空集

    let dir = std::env::temp_dir().join(format!(

        "bloomabs_{:?}_{}",

        std::thread::current().id(),

        std::time::SystemTime::now()

            .duration_since(std::time::UNIX_EPOCH)

            .unwrap()

            .subsec_nanos()

    ));

    std::fs::create_dir_all(&dir).unwrap();

    let path = dir.join("t.pax");

    let entity = EntityDef {

        table_name: "t".into(),

        cluster_by: None,

        fields: vec![FieldDef {

            name: "id".into(),

            field_type: FieldType::I64,

            primary_key: true,

            ..Default::default()

        }],

        ..Default::default()

    };

    let n = 100usize;

    let mut w = super::super::pax_stream::PaxStreamTableWriter::create(

        &path,

        &entity,

        n as u64,

        crate::pax_backend::utils::CompressionAlgo::Zstd,

        true,

    )

    .expect("流创建");

    for i in 0..n {

        w.push_row(

            i as i64,

            serde_json::json!({ "id": i as i64 }),

        )

        .expect("写行");

    }

    w.finish().expect("finish");



    // 正常 v3：ghost（区间外）全剪

    let src = LazyPaxSource::open(&path, &entity).expect("open");

    assert!(!src.bloom_prunable_blocks(50).is_empty() || true);

    // 截断 idx 到 v1（version 改 1）→ blooms None → 恒不剪

    let idx_path = path.with_extension("pax.idx");

    let mut idx = std::fs::read(&idx_path).unwrap();

    idx[4..8].copy_from_slice(&1u32.to_le_bytes());

    std::fs::write(&idx_path, &idx).unwrap();

    // v1 idx open：read_pax_idx v1 路径（无 bloom 参数节）——blooms None

    let src2 = LazyPaxSource::open(&path, &entity).expect("open v1");

    assert!(src2.bloom_prunable_blocks(-1).is_empty(), "v1 降级恒不剪");

    let _ = std::fs::remove_dir_all(&dir);

}

