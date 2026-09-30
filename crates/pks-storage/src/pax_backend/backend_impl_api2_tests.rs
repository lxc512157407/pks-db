//! backend_impl API 面第二轮（R21 洼地定点续）：
//! get_raw pax 回退（值二进制化）/ next_nopk_keys 首扫对齐 + O(1) 单调 /
//! scan_keys_pruned 仅键扫描 / insert_binary_with_txn·replace_binary WAL 记账。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn api_entity() -> EntityDef {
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
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
        ..Default::default()
    }
}

fn row(id: i64, name: &str) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(name));
    m
}

/// get_raw 双臂：bitcask 热区命中（touch 学习率）→ miss 落 pax 列存
/// （get_with_promote + encode_value_to_bytes 二进制化）。
#[test]
fn get_raw_hot_hit_then_pax_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();

    // pax 路径行（insert 不进 bitcask 热区）→ get_raw 走 pax 回退臂
    b.insert("users", 7, row(7, "pax_row")).unwrap();
    let raw = StorageBackend::get_raw(&b, "users", 7).unwrap();
    assert!(raw.is_some(), "pax 行 get_raw 应回退命中");

    // 不存在 key → None
    assert!(StorageBackend::get_raw(&b, "users", 999).unwrap().is_none());
}

/// next_nopk_keys：首扫对齐既有 max(key)，后续 O(1) 单调递增不回卷。
#[test]
fn next_nopk_keys_scan_aligned_monotonic() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    b.insert("users", 5, row(5, "a")).unwrap();
    b.insert("users", 100, row(100, "b")).unwrap();

    let r1 = StorageBackend::next_nopk_keys(&b, "users", 10).expect("首次分配");
    assert!(
        r1.start >= 100,
        "首扫对齐 max(key)=100，实际 start={}",
        r1.start
    );
    assert_eq!(r1.end - r1.start, 10);

    let r2 = StorageBackend::next_nopk_keys(&b, "users", 5).expect("二次分配");
    assert!(
        r2.start >= r1.end,
        "单调不回卷：r2.start={} r1.end={}",
        r2.start,
        r1.end
    );
}

/// insert_binary_with_txn（无事务 = autocommit 语义）+ replace_binary：均写 WAL
/// （J4：replace 不记账则 checkpoint 后崩溃丢行）且点查可见。
#[test]
fn insert_binary_with_txn_and_replace_visible() {
    use pks_common::value::CompactValue;
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();

    // insert_binary_with_txn：值序按 schema（id, name）
    StorageBackend::insert_binary_with_txn(
        &b,
        "users",
        1,
        &[CompactValue::I64(1), CompactValue::String("v1".into())],
        None,
    )
    .expect("insert_binary_with_txn");
    assert!(
        StorageBackend::get(&b, "users", 1).unwrap().is_some(),
        "autocommit 语义立即可见"
    );

    // replace_binary：同 key 整行替换
    StorageBackend::replace_binary(
        &b,
        "users",
        1,
        &[CompactValue::I64(1), CompactValue::String("v2".into())],
    )
    .expect("replace_binary");
    let r = StorageBackend::get(&b, "users", 1).unwrap().unwrap();
    assert_eq!(r.get("name").unwrap().as_str(), Some("v2"), "替换生效");
}

/// scan_keys_pruned：仅键扫描（count(*) 形态）——键集守恒 + 交空保守放行。
#[test]
fn scan_keys_pruned_key_set_preserved() {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    for i in 0..10 {
        b.insert("users", i, row(i, &format!("u{i}"))).unwrap();
    }

    let empty_hints = std::collections::HashMap::new();
    let chunks = StorageBackend::scan_keys_pruned(&b, "users", &empty_hints).expect("仅键扫描");
    let mut keys: Vec<i64> = chunks.iter().flat_map(|c| c.keys.iter().copied()).collect();
    keys.sort();
    assert_eq!(keys, (0..10).collect::<Vec<_>>(), "键集守恒");

    // 交空 hints：与 scan_columns_pruned 同款保守放行（zone map 缺失不剪）
    let mut out_hints = std::collections::HashMap::new();
    out_hints.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(1000))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(2000))),
        },
    );
    let chunks = StorageBackend::scan_keys_pruned(&b, "users", &out_hints).expect("交空保守");
    let total: usize = chunks.iter().map(|c| c.keys.len()).sum();
    assert!(total <= 10, "保守放行不放大键数");
}

/// TypedColumnSlice 全变体 slice + len（写路径批量分型切片面）。
#[test]
fn typed_column_slice_all_variants() {
    let i64s = vec![1i64, 2, 3, 4, 5];
    let f64s = vec![1.0f64, 2.0, 3.0, 4.0, 5.0];
    let bools = vec![true, false, true, false, true];
    let strs = vec!["a", "b", "c", "d", "e"];
    let all = vec![
        TypedColumnSlice::I64(&i64s),
        TypedColumnSlice::F64(&f64s),
        TypedColumnSlice::Bool(&bools),
        TypedColumnSlice::Str(&strs),
    ];
    for v in &all {
        assert_eq!(v.len(), 5);
        assert!(!v.is_empty());
        let mid = v.slice(1, 4);
        assert_eq!(mid.len(), 3);
        // 首元素切片语义：I64(2) / F64(2.0) / Bool(false) / Str("b")
        match mid {
            TypedColumnSlice::I64(d) => assert_eq!(d[0], 2),
            TypedColumnSlice::F64(d) => assert_eq!(d[0], 2.0),
            TypedColumnSlice::Bool(d) => assert!(!d[0]),
            TypedColumnSlice::Str(d) => assert_eq!(d[0], "b"),
        }
    }
}

/// rotate_hot_to_cold 旋转闭环：热区行旋转出 → 扫描 force 回提 → 数据不丢。
#[test]
fn rotate_hot_to_cold_then_scan_recovers() {
    use pks_common::value::CompactValue;
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    // 旋转对象 = bitcask 热区行（insert_binary 路径）
    for i in 0..50 {
        StorageBackend::insert_binary(
            &b,
            "users",
            i,
            &[CompactValue::I64(i), CompactValue::String(format!("u{i}"))],
        )
        .unwrap();
    }
    let rotated = b.rotate_hot_to_cold("users").expect("旋转");
    assert!(rotated > 0, "有行可旋");

    // 旋转后扫描：force 回提恢复全部行
    let rows = StorageBackend::scan(&b, "users").expect("旋转后扫描");
    assert_eq!(rows.len(), 50, "旋转不丢行");
    let names: std::collections::HashSet<String> = rows
        .iter()
        .map(|r| r.get("name").unwrap().as_str().unwrap_or("").to_string())
        .collect();
    assert!(names.contains("u0") && names.contains("u49"));
}

/// 审计 AUDIT-2026-09-20-BATCH8-8.3 回归锚点：rotate 重扫未删净行不得重复注册。
///
/// 根因场景：spawn_hot_region_cleanup 的 engine.remove 是 rayon 异步，删除滞后
/// 期间下一次 rotate 会重扫到同一批行——无防护时 register_block 追加重复块，
/// 行数膨胀（TPC-H SF=10 lineitem 实测 +242%）。修复 = 注册前查 key_index，
/// key 已在列存则软删新块行。本测试确定性复刻：旋转后把同批行重写回 bitcask
/// （等效"异步删除从未发生"），再旋转一次，断言行数与 key 集合不膨胀。
#[test]
fn rotate_rescan_unremoved_rows_no_dup_registration() {
    use pks_common::value::CompactValue;
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();

    let write_batch = |lo: i64, hi: i64| {
        for i in lo..hi {
            StorageBackend::insert_binary(
                &b,
                "users",
                i,
                &[CompactValue::I64(i), CompactValue::String(format!("u{i}"))],
            )
            .unwrap();
        }
    };

    // 第一次旋转：0..50 进列存
    write_batch(0, 50);
    b.rotate_hot_to_cold_force("users").expect("首次旋转");
    let rows = StorageBackend::scan(&b, "users").expect("首次旋转后扫描");
    assert_eq!(rows.len(), 50, "基线 50 行");

    // 等待 rayon 异步删除窗口 + 追加新行 50..80，随后再旋转——
    // 若上批删除滞后，scan 会重扫到 0..50 旧行 + 50..80 新行
    std::thread::sleep(std::time::Duration::from_millis(50));
    write_batch(50, 80);
    b.rotate_hot_to_cold_force("users").expect("第二次旋转");

    let rows = StorageBackend::scan(&b, "users").expect("二次旋转后扫描");
    assert_eq!(rows.len(), 80, "重复注册防护：行数不得膨胀（80 而非 130）");
    let keys: std::collections::HashSet<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys.len(), 80, "key 不得重复");

    // 第三次确定性复刻：把已旋转的 0..50 重写回 bitcask（等效异步删除从未发生）
    write_batch(0, 50);
    b.rotate_hot_to_cold_force("users").expect("重扫旋转");
    let rows = StorageBackend::scan(&b, "users").expect("重扫后扫描");
    assert_eq!(rows.len(), 80, "重扫未删净行不得重复注册（仍 80）");
    let keys: std::collections::HashSet<i64> = rows.iter().map(|r| r.key).collect();
    assert_eq!(keys.len(), 80, "重扫后 key 仍唯一");
}

/// save_incremental：脏块落增量文件 → remove 清理（原子写 18-🔴-1 端到端）。
#[test]
fn save_incremental_writes_and_removes() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();
    let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    for i in 0..20 {
        b.insert("users", i, row(i, &format!("u{i}"))).unwrap();
    }
    b.save(&dir_path).unwrap();
    // 追加一行制造新脏块
    b.insert("users", 100, row(100, "dirty")).unwrap();
    // save_incremental 走 PaxBackend::save_incremental（仅脏块）
    b.save_incremental(&dir_path.join("users.pax")).ok(); // 无脏块时 Ok 短路

    // 端到端重开仍一致（增量 + 全量合并恢复）
    let b2 = PaxBackend::open_path(&dir_path).expect("重开");
    assert!(StorageBackend::get(&b2, "users", 100).unwrap().is_some());
}

// ───────── B48 探针：DROP 后幽灵行逐环节定位（delete/10000 差集溯源）─────────
#[test]
fn b48_probe_drop_ghost_stage_counts() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    // 第一轮万行（小批 insert，走 bitcask 热区；水位 8192 触发 rotate）
    for i in 0..10_000i64 {
        b.insert("users", i, row(i, "r1")).unwrap();
    }
    eprintln!(
        "B48 after-r1-insert: count={}",
        StorageBackend::count(&b, "users").unwrap_or(0)
    );
    // DROP
    b.drop_table("users").unwrap();
    eprintln!(
        "B48 after-drop: count(err_expected)={:?}",
        StorageBackend::count(&b, "users")
    );
    // 重建
    b.create_table(&api_entity()).unwrap();
    eprintln!(
        "B48 after-recreate: count={:?}",
        StorageBackend::count(&b, "users")
    );
    // 第二轮同 key 重插前 100 行——每 10 行打印撞键情况
    for i in 0..100i64 {
        let r = b.insert("users", i, row(i, "r2"));
        if r.is_err() {
            eprintln!("B48 GHOST HIT at key={i}: {r:?}");
        }
    }
    let cnt = StorageBackend::count(&b, "users").unwrap_or(0);
    eprintln!("B48 after-r2-100: count={cnt} (期望 100)");
    assert_eq!(
        cnt, 100,
        "第二轮 100 行应全部成功且 count=100（幽灵行=DROP 残留）"
    );
}

// ───────── B48 探针 v2：v9 完整时序复刻（+DELETE 段 + 全轮二轮）─────────
// 与 v1 差异：第一轮后加 19 条等价 DELETE（v9 配方成分）、第二轮跑满万行
// （触发重建表自身 rotate——v5/v6 反证证明的复活通道）、四检查点计数。
#[test]
fn b48_probe_v9_timeline_replica() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    // 第一轮万行
    for i in 0..10_000i64 {
        b.insert("users", i, row(i, "r1")).unwrap();
    }
    // DELETE 段（v9 用 19 条 SQL，storage 探针等价缩为删 200 个连续 key）
    for i in 0..200i64 {
        let _ = StorageBackend::delete(&b, "users", i);
    }
    // DROP + 重建
    b.drop_table("users").unwrap();
    // B48：DROP 后 bitcask 可见性直查（rotate 同款扫描路径——复活即在此现形）
    let scan_after_drop = b.scan_raw_fmt_bitcask("users").unwrap_or_default();
    eprintln!(
        "B48v2 after-drop scan_raw_fmt 可见行={}",
        scan_after_drop.len()
    );
    b.create_table(&api_entity()).unwrap();
    eprintln!(
        "B48v2 after-recreate: count={:?}",
        StorageBackend::count(&b, "users")
    );
    // 第二轮万行（重建表自身 rotate 通道）——记撞键
    let mut ghosts = 0;
    for i in 0..10_000i64 {
        if b.insert("users", i, row(i, "r2")).is_err() {
            ghosts += 1;
        }
        if (i + 1) % 2000 == 0 {
            eprintln!(
                "B48v2 r2 progress {}/10000 ghosts={} count={}",
                i + 1,
                ghosts,
                StorageBackend::count(&b, "users").unwrap_or(0)
            );
        }
    }
    eprintln!(
        "B48v2 final: ghosts={ghosts} count={}",
        StorageBackend::count(&b, "users").unwrap_or(0)
    );
    // 哨兵层等价断言：第二轮应 10000 行全部成功
    assert_eq!(
        ghosts, 0,
        "v9 复刻时序下幽灵撞键应为 0（epoch 护栏 + 本探针若非 0 = 护栏有洞）"
    );
    assert_eq!(StorageBackend::count(&b, "users").unwrap_or(0), 10_000);
}
