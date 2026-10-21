//! lazy_route_positive_tests（自 backend_impl.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::super::PaxBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint, StorageBackend};
use std::collections::HashMap;
use std::sync::Arc;

fn lz_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn row(id: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(format!("u{id}")));
    m.insert("age".into(), serde_json::json!(20 + id));
    m
}

fn drain(
    stream: &Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>,
) -> Vec<pks_common::storage_backend::ColumnarChunk> {
    let mut out = Vec::new();
    while let Some(chunk) = stream.next_chunk() {
        out.push(chunk.expect("chunk 应 Ok"));
    }
    out
}

/// 造 lazy 可开目录：create_table 落 schema json + PaxStreamTableWriter
/// 流式写 .pax + .pax.idx（save→flush_table_to_file 不产 idx，idx 只在
/// 流式物化路径产出——这正是 lazy 前置）。
fn make_lazy_dir(dir: &std::path::Path, n: i64) {
    {
        let b = PaxBackend::new_with_wal(dir).expect("new_with_wal");
        b.create_table(&lz_entity()).unwrap();
    }
    let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
        &dir.join("users.pax"),
        &lz_entity(),
        n as u64,
        crate::pax_backend::utils::CompressionAlgo::Lz4,
        true,
    )
    .expect("stream create");
    for i in 0..n {
        w.push_row(
            i,
            serde_json::json!({"id": i, "name": format!("u{i}"), "age": 20 + i}),
        )
        .expect("push_row");
    }
    w.finish().expect("finish（.pax + .pax.idx）");
}

/// lazy 端到端：流式落盘（含 idx）→ open_path_lazy 注册 → 子投影流 /
/// keys-only / 全行枚举 / lazy O(1) 计数逐入口消费。
#[test]
fn r22_lazy_e2e_streams_rows_count() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 50);
    let b2 = PaxBackend::open_path_lazy(dir.path()).expect("open_path_lazy");
    assert!(b2.has_lazy_scan("users"), "lazy 源应注册");
    assert_eq!(b2.count("users").unwrap(), 50, "lazy O(1) 计数（stable）");

    // 子投影流
    let hints: HashMap<String, RangeHint> = HashMap::new();
    let (stream, _parts) = b2
          .lazy_chunk_stream("users", &["name".to_string()], &hints, &[])
        .expect("stream")
        .expect("lazy 表应 Some");
    let chunks = drain(&stream);
    let total: usize = chunks.iter().map(|c| c.keys.len()).sum();
    assert_eq!(total, 50, "子投影流行数守恒");
    assert!(
        !chunks.is_empty() && chunks[0].columns.len() == 1,
        "投影应只含 name"
    );

    // keys-only（COUNT(*) 零列跳帧）
    let (ks, _) = b2
        .lazy_chunk_stream_keys_only("users", &hints)
        .expect("keys only")
        .expect("Some");
    let kt: usize = drain(&ks).iter().map(|c| c.keys.len()).sum();
    assert_eq!(kt, 50);

    // 全行枚举（DELETE/UPDATE 行集用）
    let rows = b2.lazy_scan_all_rows("users").expect("rows").expect("Some");
    assert_eq!(rows.len(), 50);
    assert!(rows.iter().all(|r| r.values.len() == 3), "全字段行");
}

/// lazy 开库后写入：delta 尾块并入流 + 主键 hint 剪枝 + scan_columns_iter
/// 的 lazy Some 臂。
#[test]
fn r22_lazy_delta_tail_hints_iter() {
    let dir = tempfile::tempdir().unwrap();
    make_lazy_dir(dir.path(), 30);
    let b2 = PaxBackend::open_path_lazy(dir.path()).expect("open lazy");
    // 本测试守护「lazy 开库后单写 → delta 尾块入流（不走 rotate）」语义，依赖单行走
    // pax buffer（sort_cold_flush_by_pk 关时）。默认开后单行走 bitcask、不进 pax
    // delta 层，断言不再成立；故显式关开关以守护 delta 尾契约。
    b2.set_sort_cold_flush_by_pk(false);
    // delta 尾：lazy 开库后写入（WAL 记账 + delta 表 buffer）
    b2.insert("users", 100, row(100)).unwrap();

    let hints: HashMap<String, RangeHint> = HashMap::new();
    let (stream, _) = b2
          .lazy_chunk_stream("users", &[], &hints, &[])
        .expect("stream")
        .expect("Some");
    let mut keys = std::collections::HashSet::new();
    for ch in drain(&stream) {
        keys.extend(ch.keys);
    }
    assert!(keys.contains(&100), "delta 尾行应入流");
    assert_eq!(keys.len(), 31, "stable 30 + delta 1（覆盖语义去重）");

    // 主键范围 hint：块级剪枝契约（v1 整块粒度——块 key 区间与窗口无交
    // 才跳块，"多扫不算错、漏扫才是错"）。窗口取块外 500..=600 →
    // stable 块 [0,29] 整块剪掉；delta 尾行 100 也在窗外被 key_range
    // 行过滤（尾块只是不参与块级 zone-map 剪枝，行过滤仍生效）。
    let mut rng: HashMap<String, RangeHint> = HashMap::new();
    rng.insert(
        "id".into(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(500))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(600))),
        },
    );
    let (stream, _) = b2
          .lazy_chunk_stream("users", &[], &rng, &[])
        .expect("stream")
        .expect("Some");
    let mut pruned = Vec::new();
    for ch in drain(&stream) {
        pruned.extend(ch.keys);
    }
    pruned.sort();
    assert!(pruned.is_empty(), "窗外整块与尾行均应被剪：{pruned:?}");

    // scan_columns_iter：lazy 表走 LazyChunkIter Some 臂
    let (iter, _p) = StorageBackend::scan_columns_iter(&b2, "users", &[], &hints).expect("iter");
    let mut n = 0;
    for ch in iter {
        n += ch.expect("iter chunk").keys.len();
    }
    assert_eq!(n, 31);
}

/// 热区尾块三兄弟 + update_atomic 位点 + RMW 回退 + count 回退 + 配置委托。
#[test]
fn r22_hot_tail_and_misc_arms() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new");
    b.create_table(&lz_entity()).unwrap();
    for i in 0..10 {
        b.insert("users", i, row(i)).unwrap();
    }
    // bitcask 热区直写（不经 pax 表）
    for i in 10..13 {
        b.insert_binary(
            "users",
            i,
            &[
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::String(format!("hot{i}")),
                pks_common::value::CompactValue::I64(20 + i),
            ],
        )
        .unwrap();
    }

    // scan_columns / pruned / keys_pruned：热区投影行 + 尾块追加臂
    let hints: HashMap<String, RangeHint> = HashMap::new();
    let total: usize = b
        .scan_columns("users", &[])
        .unwrap()
        .iter()
        .map(|c| c.keys.len())
        .sum();
    assert_eq!(total, 13, "pax 10 + 热区 3");
    let total: usize = b
        .scan_columns_pruned("users", &[], &hints)
        .unwrap()
        .iter()
        .map(|c| c.keys.len())
        .sum();
    assert_eq!(total, 13);
    let total: usize = b
        .scan_keys_pruned("users", &hints)
        .unwrap()
        .iter()
        .map(|c| c.keys.len())
        .sum();
    assert_eq!(total, 13);

    // update_atomic 命中 bitcask 键 → 热区同步原子更新臂
    let mut patch = HashMap::new();
    patch.insert("age".to_string(), serde_json::json!(99));
    b.update_atomic_with_txn("users", 11, &patch, None).unwrap();
    let r11 = b.get("users", 11).unwrap().expect("key 11");
    assert_eq!(r11.get("age").unwrap().as_i64(), Some(99));

    // RMW 回退：bitcask 已有键整行 insert → update_row false → insert_row
    // （本断言钉的是"回退追加已发生且不 panic"）。
    //
    // ⚠️ 语义变更（P1-S4 修复，见 docs/code-review-20260927.md §9.8）：
    // 修复前 JSON 通道只写 pax，热区旧行在点查/scan 上盖住新值——读回
    // `hot12`（写入对读者不可见 = 静默丢失）。修复后 JSON insert 会回写
    // 热区，读回 `u12`（"谁最后写谁赢"）。本断言随之改为钉新契约。
    b.insert("users", 12, row(12)).unwrap();
    let r12 = b.get("users", 12).unwrap().expect("key 12");
    assert_eq!(
        r12.get("name").unwrap().as_str(),
        Some("u12"),
        "P1-S4 修复后 JSON 写入对读者可见（热区旧值不再遮蔽新值）"
    );

    // count 回退：表不在 pax tables → bitcask 行数兜底
    assert_eq!(b.count("ghost_table").unwrap(), 0);
    // 配置委托 get_compression_enabled
    let _ = b.get_compression_enabled();
    // inject_entity_graph（放最后：整图替换）
    b.inject_entity_graph(Arc::new(dashmap::DashMap::new()));
}

/// WAL replay 三臂：无 .pax 开库 → schema 自动建表 + Insert/Update/Delete
/// 重放终态守恒。
#[test]
fn r22_wal_replay_reopen_arms() {
    let dir = tempfile::tempdir().unwrap();
    {
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        b.create_table(&lz_entity()).unwrap();
        b.insert("users", 1, row(1)).unwrap();
        b.insert("users", 2, row(2)).unwrap();
        let mut upd = row(1);
        upd.insert("name".to_string(), serde_json::json!("updated"));
        b.insert("users", 1, upd).unwrap();
        b.delete("users", 2).unwrap();
        // 不 save：全部只存在于 WAL
    }
    let b2 = PaxBackend::open_path(dir.path()).expect("open（WAL replay）");
    let r1 = b2.get("users", 1).unwrap().expect("key 1 重放");
    assert_eq!(
        r1.get("name").unwrap().as_str(),
        Some("updated"),
        "Update 重放"
    );
    assert!(b2.get("users", 2).unwrap().is_none(), "Delete 重放");
    assert!(b2.get("users", 3).unwrap().is_none());
}

/// drop_table 物理删除失败显式报错 + create_table schemas 目录创建失败被吞。
#[test]
fn r22_drop_create_file_guards() {
    let dir = tempfile::tempdir().unwrap();
    // .pax 是目录 → remove_file 非 NotFound → Err（表复活告警路径）
    std::fs::create_dir_all(dir.path().join("t1.pax")).unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new");
    assert!(b.drop_table("t1").is_err(), ".pax 删除失败应显式报错");

    // schema json 是目录 → schema 删除失败 Err
    std::fs::create_dir_all(dir.path().join("schemas/t2.json")).unwrap();
    assert!(b.drop_table("t2").is_err(), "schema 删除失败应显式报错");

    // schemas 路径被文件占用 → create_dir_all 失败被吞（create_table 仍 Ok）
    std::fs::remove_dir_all(dir.path().join("schemas")).unwrap();
    std::fs::write(dir.path().join("schemas"), b"occupied").unwrap();
    b.create_table(&lz_entity()).unwrap();
}

/// pitr_scan_as_of：as_of 过滤臂 / Delete 按 LSN 生效 / 撕裂尾帧截停。
#[test]
fn r22_pitr_as_of_arms() {
    let dir = tempfile::tempdir().unwrap();
    {
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        b.create_table(&lz_entity()).unwrap();
        b.insert("users", 1, row(1)).unwrap();
        b.insert("users", 2, row(2)).unwrap();
        let mut upd = row(1);
        upd.insert("name".to_string(), serde_json::json!("asof"));
        b.insert("users", 1, upd).unwrap();
        b.delete("users", 2).unwrap();
    }
    let b2 = PaxBackend::open_path(dir.path()).expect("open");

    // as_of=0：所有 LSN 被过滤
    let rows = b2.pitr_scan_as_of("users", 0).unwrap();
    assert!(rows.is_empty(), "as_of=0 应全过滤");
    // as_of=MAX：Insert/Update/Delete 按序重放，终态 = key1 更新值
    let rows = b2.pitr_scan_as_of("users", u64::MAX).unwrap();
    assert_eq!(rows.len(), 1, "delete 后应只剩 key 1");
    assert_eq!(rows[0].get("name").unwrap().as_str(), Some("asof"));

    // 撕裂尾帧：坏帧截停重放，前缀状态完整返回
    drop(b2);
    let wal = dir.path().join("pax.wal");
    assert!(wal.exists(), "WAL 文件应存在");
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&wal).unwrap();
    f.write_all(&[0xFF, 0x00, 0xEE, 0x11]).unwrap();
    drop(f);
    let b3 = PaxBackend::open_path(dir.path()).expect("reopen");
    let rows = b3.pitr_scan_as_of("users", u64::MAX).unwrap();
    assert_eq!(rows.len(), 1, "撕裂帧前缀重放不受影响");
    assert_eq!(rows[0].get("name").unwrap().as_str(), Some("asof"));
}
