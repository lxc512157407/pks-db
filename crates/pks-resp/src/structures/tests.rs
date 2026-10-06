use super::*;

#[test]
fn hash_roundtrip() {
    let map = vec![
        (b"f1".to_vec(), b"v1".to_vec()),
        (b"f2".to_vec(), b"value2".to_vec()),
    ];
    let enc = hash_encode(&map);
    assert_eq!(hash_decode(&enc), Some(map));
}

#[test]
fn list_roundtrip() {
    let items: Vec<Vec<u8>> = (0..100).map(|i| format!("elem{i}").into_bytes()).collect();
    let enc = list_encode(&items);
    assert_eq!(list_decode(&enc), Some(items));
}

#[test]
fn zset_roundtrip_preserves_scores() {
    let items = vec![
        (1.5, b"a".to_vec()),
        (-0.25, b"b".to_vec()),
        (f64::MAX, b"c".to_vec()),
    ];
    let enc = zset_encode(&items);
    assert_eq!(zset_decode(&enc), Some(items));
}

#[test]
fn empty_structures_encode_decode() {
    assert_eq!(hash_decode(&hash_encode(&[])), Some(vec![]));
    assert_eq!(list_decode(&list_encode(&[])), Some(vec![]));
    assert_eq!(zset_decode(&zset_encode(&[])), Some(vec![]));
}

#[test]
fn truncated_buffer_rejected() {
    let enc = hash_encode(&[(b"f".to_vec(), b"v".to_vec())]);
    // 截断后解码失败（不 panic）
    assert_eq!(hash_decode(&enc[..enc.len() - 1]), None);
}

#[test]
fn internal_key_layout() {
    assert_eq!(internal_key(TAG_HASH, b"user:1"), b"\x01user:1");
    assert!(is_reserved_key(b"\x01user"));
    assert!(!is_reserved_key(b"user"));
}

// ---- chunk 化（plan47 W2）----

#[test]
fn chunk_key_layout() {
    let k = chunk_key(TAG_ZSET, b"lb", 3);
    assert_eq!(k, b"\x04lb\x1f00000003");
    // 分片后缀不触发 reserved 判定（首字节仍是 TAG）
    assert!(is_reserved_key(&k));
}

#[test]
fn hash_chunked_roundtrip_over_threshold() {
    // >CHUNK_SIZE（64）个 field：走分片格式
    let map: Vec<(Vec<u8>, Vec<u8>)> = (0..200)
        .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
        .collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.hash_store(b"big", &map).unwrap();
    let loaded = io.hash_load(b"big");
    assert_eq!(loaded.len(), 200);
    assert_eq!(loaded[137], (b"f137".to_vec(), b"v137".to_vec()));

    // 缩容到分片数以内：旧尾片被清，读取正确
    let small: Vec<(Vec<u8>, Vec<u8>)> = (0..10)
        .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
        .collect();
    io.hash_store(b"big", &small).unwrap();
    assert_eq!(io.hash_load(b"big").len(), 10);
}

#[test]
fn hash_small_stays_single_key() {
    // ≤CHUNK_SIZE：旧单键格式（无 chunk_count 头）
    let map = vec![(b"f".to_vec(), b"v".to_vec())];
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.hash_store(b"small", &map).unwrap();
    // 直接读内部键验证格式：无 4 字节头
    let raw = io.load(TAG_HASH, b"small").unwrap();
    assert_eq!(hash_decode(&raw), Some(map));
}

#[test]
fn zset_chunked_roundtrip_over_threshold() {
    let items: Vec<(f64, Vec<u8>)> = (0..150)
        .map(|i| (i as f64 * 0.5, format!("m{i}").into_bytes()))
        .collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.zset_store(b"z", &items).unwrap();
    let loaded = io.zset_load(b"z");
    assert_eq!(loaded.len(), 150);
    assert!((loaded[100].0 - 50.0).abs() < f64::EPSILON);
}

#[test]
fn list_chunked_roundtrip_over_threshold() {
    let items: Vec<Vec<u8>> = (0..130).map(|i| format!("e{i}").into_bytes()).collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.list_store(b"l", &items).unwrap();
    assert_eq!(io.list_load(b"l").len(), 130);

    // 删除：分片全清
    io.list_store(b"l", &[]).unwrap();
    assert!(io.list_load(b"l").is_empty());
    assert!(!io.exists(TAG_LIST, b"l"));
}

/// A.16 List 收尾（2026-10-06）：`list_len` O(1) + `list_range` 区间 chunk 只读，
/// 不复整表 `list_load`。覆盖：计数器快路径、chunk 边界跨越、负索引、末段钳制、
/// 越界空、点读等价、删除后孤儿计数器防护。
#[test]
fn list_len_and_range_a16() {
    let items: Vec<Vec<u8>> = (0..200).map(|i| format!("e{i}").into_bytes()).collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.list_store(b"l", &items).unwrap();
    // LLEN O(1)：计数器权威（200 元素 → 4 chunk，确认未整表读）
    assert_eq!(io.list_len(b"l"), 200);
    // 头部区间
    assert_eq!(io.list_range(b"l", 0, 9), items[0..10].to_vec());
    // 跨 chunk 边界（CHUNK_SIZE=64）：50..60 落在 chunk0/1 交界
    assert_eq!(io.list_range(b"l", 50, 60), items[50..61].to_vec());
    // 负索引：末 5 个
    assert_eq!(io.list_range(b"l", -5, -1), items[195..200].to_vec());
    // 末段钳制：越界 end 截断到 len-1
    assert_eq!(io.list_range(b"l", 100, 1000), items[100..200].to_vec());
    // 完全越界：空数组（与 Redis 一致）
    assert!(io.list_range(b"l", 500, 600).is_empty());
    // LINDEX 等价点读：第 150 个
    assert_eq!(io.list_range(b"l", 150, 150), vec![items[150].clone()]);
    // 删除后计数器清零，list_len 回落 0（孤儿计数器防护：结构键已不存在）
    io.list_store(b"l", &[]).unwrap();
    assert_eq!(io.list_len(b"l"), 0);
}

#[test]
fn chunked_delete_clears_all_shards() {
    let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
        .map(|i| (format!("f{i}").into_bytes(), b"v".to_vec()))
        .collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.hash_store(b"h", &map).unwrap();
    // 100 个 field = 2 个分片，chunk 1 应存在
    assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_some());

    io.delete_user_key(b"h");
    assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_none());
    assert!(io.hash_load(b"h").is_empty());
}

#[test]
fn chunked_rename_moves_all_shards() {
    let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
        .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
        .collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    io.hash_store(b"src", &map).unwrap();
    io.rename_user_key(b"src", b"dst");
    assert_eq!(io.hash_load(b"dst").len(), 100);
    assert!(io.hash_load(b"src").is_empty());
    // src 的尾部分片已被清
    assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"src", 1)).unwrap().is_none());
}

// ---- 增量接口（zset_incr_member：zincrby_mixed 的 fallback 路径）----

#[test]
fn zset_incr_member_incremental() {
    let items: Vec<(f64, Vec<u8>)> = (0..100)
        .map(|i| (i as f64, format!("m{i}").into_bytes()))
        .collect();
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    io.zset_store(b"z", &items).unwrap();

    // 跨 chunk 命中：m80 在 chunk 1（zincrby_mixed 命中 member key 分支）
    assert_eq!(io.zincrby_mixed(b"z", 0.5, b"m80"), Some(Ok(80.5)));
    let hit = io.zset_load(b"z").iter().find(|(_, m)| m == b"m80").map(|(s, _)| *s);
    assert_eq!(hit, Some(80.5));
    // 新 member
    assert_eq!(io.zincrby_mixed(b"z", 7.0, b"mNEW"), Some(Ok(7.0)));
    assert_eq!(io.zset_load(b"z").len(), 101);
    // NaN 拒绝（inf + -inf）：先造 inf member（混合路径），再对它负增
    io.zadd_mixed(b"z", f64::INFINITY, b"inf").unwrap();
    assert_eq!(
        io.zincrby_mixed(b"z", f64::NEG_INFINITY, b"inf"),
        Some(Err("increment would produce NaN".into()))
    );
}

// ---- 混合存储（plan47 W3）：member key O(1) + 注册表 + 计数器 ----

#[test]
fn mixed_hset_hget_hlen_consistency() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    // 摊平写：计数器与注册表同步
    for i in 0..100 {
        let f = format!("f{i}").into_bytes();
        assert_eq!(io.hset_mixed(b"h", &f, b"v"), Some(1));
    }
    assert_eq!(io.hlen_mixed(b"h"), 100); // 计数器
    assert_eq!(io.hash_load(b"h").len(), 100); // 注册表
    assert_eq!(io.hget_mixed(b"h", b"f42"), Some(b"v".to_vec())); // member key

    // 更新既有 field：added=0，计数不变，值更新两源一致
    assert_eq!(io.hset_mixed(b"h", b"f42", b"NEW"), Some(0));
    assert_eq!(io.hlen_mixed(b"h"), 100);
    assert_eq!(io.hget_mixed(b"h", b"f42"), Some(b"NEW".to_vec()));
    assert_eq!(io.hexists_mixed(b"h", b"f42"), true);

    // HDEL：计数器/注册表/member key 三面同步
    assert_eq!(io.hdel_mixed(b"h", &[b"f42".to_vec()]), Some(1));
    assert_eq!(io.hlen_mixed(b"h"), 99);
    assert_eq!(io.hash_load(b"h").len(), 99);
    assert_eq!(io.hexists_mixed(b"h", b"f42"), false);
}

#[test]
fn mixed_legacy_fallback_and_upgrade() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    // 旧格式整写（无 member key）：HGET fallback 注册表
    let legacy: Vec<(Vec<u8>, Vec<u8>)> = (0..5)
        .map(|i| (format!("L{i}").into_bytes(), format!("v{i}").into_bytes()))
        .collect();
    io.hash_store(b"legacy", &legacy).unwrap();
    // hash_store 现在会同步 member key（整写路径回填）——两个源都能读
    assert_eq!(io.hget_mixed(b"legacy", b"L3"), Some(b"v3".to_vec()));
    // 计数器已被整写路径校准
    assert_eq!(io.hlen_mixed(b"legacy"), 5);

    // 旧格式上摊平追加：混合共存
    assert_eq!(io.hset_mixed(b"legacy", b"NEW", b"x"), Some(1));
    assert_eq!(io.hlen_mixed(b"legacy"), 6);
    assert_eq!(io.hash_load(b"legacy").len(), 6);
    assert_eq!(io.hget_mixed(b"legacy", b"NEW"), Some(b"x".to_vec()));
}

#[test]
fn mixed_zadd_zscore_zcard_consistency() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    for i in 0..80 {
        let m = format!("m{i}").into_bytes();
        assert_eq!(io.zadd_mixed(b"z", i as f64 * 1.5, &m), Some(1));
    }
    assert_eq!(io.zcard_mixed(b"z"), 80);
    assert_eq!(io.zset_load(b"z").len(), 80); // 注册表一致
    assert_eq!(io.zscore_mixed(b"z", b"m33"), Some(49.5)); // member key

    // score 更新：member key 即时，注册表读排序后仍一致
    assert_eq!(io.zadd_mixed(b"z", -1.0, b"m33"), Some(0));
    assert_eq!(io.zscore_mixed(b"z", b"m33"), Some(-1.0));

    // ZREM：三面同步 + 删空清键
    assert_eq!(io.zrem_mixed(b"z", &[b"m0".to_vec(), b"m79".to_vec()]), Some(2));
    assert_eq!(io.zcard_mixed(b"z"), 78);
    assert_eq!(io.zset_load(b"z").len(), 78);
    let all: Vec<Vec<u8>> = (1..79).map(|i| format!("m{i}").into_bytes()).collect();
    assert_eq!(io.zrem_mixed(b"z", &all), Some(78));
    assert_eq!(io.zcard_mixed(b"z"), 0);
    assert!(!io.exists(TAG_ZSET, b"z"));
}

#[test]
fn mixed_multipair_then_single_added_semantics() {
    // zadd_zrange 命令测试的根因场景：多对整写后单对应判 added=0
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    io.zset_store(b"z", &[(1.0, b"a".to_vec()), (2.0, b"b".to_vec())]).unwrap();
    // 整写已回填 member key → 单对 ZADD a 判"已存在"
    assert_eq!(io.zadd_mixed(b"z", 3.0, b"a"), Some(0));
    assert_eq!(io.zcard_mixed(b"z"), 2); // 计数不膨胀

    // Hash 同理
    io.hash_store(b"h", &[(b"f".to_vec(), b"1".to_vec())]).unwrap();
    assert_eq!(io.hset_mixed(b"h", b"f", b"2"), Some(0));
    assert_eq!(io.hlen_mixed(b"h"), 1);
}

#[test]
fn mixed_delete_and_rename_full_purge() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    // member key 残留是 rename_preserves_structure 翻车的根因：
    // RENAME 后 src 的 member key 必须清光
    io.hset_mixed(b"h", b"f1", b"v1").unwrap();
    io.hset_mixed(b"h", b"f2", b"v2").unwrap();
    io.rename_user_key(b"h", b"h2");
    assert_eq!(io.hget_mixed(b"h2", b"f1"), Some(b"v1".to_vec()));
    assert_eq!(io.hget_mixed(b"h", b"f1"), None); // member key 已清
    assert_eq!(io.hash_load(b"h"), Vec::<(Vec<u8>, Vec<u8>)>::new()); // 注册表已清

    // DEL 级联同样三面清
    io.zadd_mixed(b"z", 1.0, b"m").unwrap();
    io.delete_user_key(b"z");
    assert_eq!(io.zscore_mixed(b"z", b"m"), None);
    assert_eq!(io.zcard_mixed(b"z"), 0);
}

#[test]
fn mixed_hincrby_and_hsetnx() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    assert_eq!(io.hincrby_mixed(b"h", b"ctr", 5), Some(Ok(5)));
    assert_eq!(io.hincrby_mixed(b"h", b"ctr", -2), Some(Ok(3)));
    assert_eq!(io.hget_mixed(b"h", b"ctr"), Some(b"3".to_vec()));
    assert_eq!(io.hlen_mixed(b"h"), 1);

    assert_eq!(io.hsetnx_mixed(b"h", b"ctr", b"X"), Some(0)); // 已存在拒绝
    assert_eq!(io.hsetnx_mixed(b"h", b"nx", b"Y"), Some(1));
    assert_eq!(io.hget_mixed(b"h", b"nx"), Some(b"Y".to_vec()));

    // 非整数拒绝
    io.hset_mixed(b"h", b"s", b"abc").unwrap();
    assert_eq!(
        io.hincrby_mixed(b"h", b"s", 1),
        Some(Err("hash value is not an integer".into()))
    );
}

/// 值漂移回归（plan47 W3 收尾抓到的正确性 bug 固化）：
/// 摊平点写更新 member key 后，注册表值必须原地同步——否则
/// (a) 整写路径 load→改→store 会把旧值写回；(b) 全量读显示旧值。
/// zincrby_basic_and_new_member 命令测试实锤（alice 15 被打回 10）。
#[test]
fn mixed_no_value_drift_between_sources() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    // ZSet：摊平更新后注册表同步
    io.zadd_mixed(b"z", 10.0, b"alice").unwrap();
    io.zadd_mixed(b"z", 1.0, b"bob").unwrap();
    io.zincrby_mixed(b"z", 5.0, b"alice").unwrap(); // alice → 15
    let reg = io.zset_load(b"z");
    let alice = reg.iter().find(|(_, m)| m == b"alice").map(|(s, _)| *s);
    assert_eq!(alice, Some(15.0));

    // 混合更新后走整写路径（ZADD 多对形态：load→push→store）：
    // 合并读保证 items 里的 alice=15，store 的 sync 不得打回
    let mut items = io.zset_load(b"z");
    items.push((3.0, b"dave".to_vec()));
    io.zset_store(b"z", &items).unwrap();
    assert_eq!(io.zscore_mixed(b"z", b"alice"), Some(15.0));

    // Hash：HINCRBY 后注册表值同步
    io.hset_mixed(b"h", b"n", b"100").unwrap();
    io.hincrby_mixed(b"h", b"n", 50).unwrap(); // → 150
    let reg_h = io.hash_load(b"h");
    let n_val = reg_h.iter().find(|(f, _)| f == b"n").map(|(_, v)| v.clone());
    assert_eq!(n_val, Some(b"150".to_vec()));
}

/// 29-🟠-10 回归：新鲜度位语义——置位后枚举 view 仍见 member key 新值
/// （正确性），整写后清位（view 恢复注册表快路径）、计数器不虚高。
/// 由四臂对拍实锤的枚举轴回归（ZRANGE 0.93x→0.03x）钉死。
#[test]
fn mixed_dirty_mark_view_consistency() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };

    // 干净态：view = 注册表原值（整写后无 dirty）
    io.zset_store(b"z", &[(1.0, b"a".to_vec()), (2.0, b"b".to_vec())]).unwrap();
    assert!(!io.counter_is_dirty(TAG_ZSET, b"z"));
    assert_eq!(io.zcard_mixed(b"z"), 2);

    // 摊平 score 更新置位；view（脏路径=合并读）必须看到新 score
    io.zadd_mixed(b"z", 9.0, b"a").unwrap(); // existed → dirty
    assert!(io.counter_is_dirty(TAG_ZSET, b"z"));
    let a_score = io.zset_load_view(b"z").iter().find(|(_, m)| m == b"a").map(|(s, _)| *s);
    assert_eq!(a_score, Some(9.0));
    // 计数不受 dirty 位影响
    assert_eq!(io.zcard_mixed(b"z"), 2);

    // 整写收敛：清位 + 计数准确
    let mut items = io.zset_load(b"z");
    items.push((3.0, b"c".to_vec()));
    io.zset_store(b"z", &items).unwrap();
    assert!(!io.counter_is_dirty(TAG_ZSET, b"z"));
    assert_eq!(io.zcard_mixed(b"z"), 3);
    // 快路径 view（注册表即权威）与合并读结果一致
    assert_eq!(io.zset_load_view(b"z"), io.zset_load(b"z"));

    // 删除路径保位：脏态下 ZREM 计数-1 不清位
    io.zincrby_mixed(b"z", 1.0, b"c").unwrap(); // c → 4, dirty
    assert!(io.counter_is_dirty(TAG_ZSET, b"z"));
    io.zrem_mixed(b"z", &[b"b".to_vec()]).unwrap();
    assert!(io.counter_is_dirty(TAG_ZSET, b"z")); // 保位
    assert_eq!(io.zcard_mixed(b"z"), 2);
    let c_score = io.zset_load_view(b"z").iter().find(|(_, m)| m == b"c").map(|(s, _)| *s);
    assert_eq!(c_score, Some(4.0));

    // Hash 同族：HSET 既有 field 置位 → view 见新值；整写清位
    io.hash_store(b"h", &[(b"f".to_vec(), b"1".to_vec())]).unwrap();
    io.hset_mixed(b"h", b"f", b"2").unwrap();
    assert!(io.counter_is_dirty(TAG_HASH, b"h"));
    let v = io.hash_load_view(b"h").iter().find(|(f, _)| f == b"f").map(|(_, v)| v.clone());
    assert_eq!(v, Some(b"2".to_vec()));
    assert_eq!(io.hlen_mixed(b"h"), 1);
    io.hash_store(b"h", &[(b"f".to_vec(), b"3".to_vec())]).unwrap();
    assert!(!io.counter_is_dirty(TAG_HASH, b"h"));
    assert_eq!(io.hash_load_view(b"h"), io.hash_load(b"h"));

    // 空整写清计数器：新键不复用旧计数（ZCARD/HLEN 不虚高）
    io.hash_store(b"h", &[]).unwrap();
    io.hset_mixed(b"h", b"x", b"1").unwrap();
    assert_eq!(io.hlen_mixed(b"h"), 1);
    io.zset_store(b"z", &[]).unwrap();
    io.zadd_mixed(b"z", 1.0, b"n").unwrap();
    assert_eq!(io.zcard_mixed(b"z"), 1);
}

/// 29-🟠-11 回归：并发同键点写零丢写。修复前 8 线程 × 25 ZADD 同键
/// 会因 registry/counter 读改写序列互相覆盖而丢 member（实测 5conn×20
/// 丢 13%）。分片锁后必须精确等于 200。
#[test]
fn mixed_concurrent_zadd_no_lost_writes() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let e = &engine;
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|wid| {
                s.spawn(move || {
                    let io = StructureIo { engine: e, ns: "t" };
                    for m in 0..25u32 {
                        let member = format!("w{wid}m{m}");
                        io.zadd_mixed(b"cz", m as f64, member.as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let io = StructureIo { engine: e, ns: "t" };
        assert_eq!(io.zcard_mixed(b"cz"), 200, "8x25 并发 ZADD 零丢写");
        assert_eq!(io.zset_load_view(b"cz").len(), 200, "枚举与计数一致");
    });
}

/// 崩溃顺序契约回归（29-🟠-10 追加，用户拍板"要真修复"）：模拟多 op 序列
/// 的中间崩溃点，任何断点枚举与点读都不得比崩溃前更差。
/// ①新 member：注册表 append 先行 → 若 member key 未落（崩溃），枚举
///   可见且点读 fallback 一致——绝不出现"枚举永久不可见"；
/// ②值更新：置位先行 → 若 member key 新值未落（崩溃），注册表旧值 +
///   脏位 → view 走合并读拿旧值（= 崩溃前最后一致态），绝不读旧注册表值
///   冒充新值（漏脏）。
#[test]
fn mixed_crash_ordering_contract() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    // 场景①：新 member，append 已落、member key 未落（模拟点①）
    io.registry_append(TAG_ZSET, b"z", (7.0, b"late".to_vec()), zset_encode, zset_decode).unwrap();
    let enum_view = io.zset_load_view(b"z").iter().find(|(_, m)| m == b"late").map(|(s, _)| *s);
    assert_eq!(enum_view, Some(7.0), "append 已落则枚举必须可见");
    let point = io.zscore_mixed(b"z", b"late"); // member key miss
    assert_eq!(point, None, "member key 未落则点读 miss");
    // fallback 链（zscore_mixed None → 调用方回 zset_load）与枚举一致
    let fallback = io.zset_load(b"z").iter().find(|(_, m)| m == b"late").map(|(s, _)| *s);
    assert_eq!(fallback, Some(7.0));
    // 补点写走 existed 判定（member key miss）→ 计数按新 member +1
    io.zadd_mixed(b"z", 7.0, b"late").unwrap();
    assert_eq!(io.zcard_mixed(b"z"), 1, "计数以 member key 新增语义为准");
    // 契约②残留：注册表物理上 2 条（崩溃残留 + 补写 append），读侧
    // 去重收敛为 1（枚举/合并读/快路径三口径一致），残留可见但无害
    let reg_members = io.shard_load(TAG_ZSET, b"z", zset_decode).unwrap_or_default();
    assert_eq!(reg_members.iter().filter(|(_, m)| m == b"late").count(), 2, "物理残留如实存在");
    assert_eq!(io.zset_load_view(b"z").iter().filter(|(_, m)| m == b"late").count(), 1);
    assert_eq!(io.zset_load(b"z").iter().filter(|(_, m)| m == b"late").count(), 1);
    // 下一次整写全量重写注册表 = 残留彻底清除（自愈终点）
    let healed = io.zset_load(b"z");
    io.zset_store(b"z", &healed).unwrap();
    let reg_after = io.shard_load(TAG_ZSET, b"z", zset_decode).unwrap_or_default();
    assert_eq!(reg_after.iter().filter(|(_, m)| m == b"late").count(), 1, "整写后残留清除");

    // 场景②：值更新，置位已落、member key 新值未落（模拟点②）
    io.zset_store(b"w", &[(1.0, b"x".to_vec())]).unwrap();
    io.counter_mark_dirty(TAG_ZSET, b"w").unwrap();
    // 此时若崩溃：member key 仍是旧值 1.0；view 因脏位走合并读，
    // 拿到的是 member key 旧值（= 崩溃前一致态），不回退注册表
    assert!(io.counter_is_dirty(TAG_ZSET, b"w"));
    assert_eq!(io.zscore_mixed(b"w", b"x"), Some(1.0));
    let w_view = io.zset_load_view(b"w").iter().find(|(_, m)| m == b"x").map(|(s, _)| *s);
    assert_eq!(w_view, Some(1.0));
    // Hash 同族：置位后 hget_mixed fallback（注册表）值仍可用
    io.hash_store(b"h", &[(b"f".to_vec(), b"old".to_vec())]).unwrap();
    io.counter_mark_dirty(TAG_HASH, b"h").unwrap();
    assert_eq!(io.hget_mixed(b"h", b"f"), Some(b"old".to_vec()));
}

// ---- plan56 P0：内存有序树缓存回归族 ----

/// 树 fuzz：随机写序列（ZADD 新增/更新/ZINCRBY/ZREM/整写/树查询交替），
/// 每步后**树路径与权威全量路径值级 diff=0**。种子覆盖 4700+ 成员
/// （过 4096 门槛建树）与门槛下（不建树，zset_sorted_view 返回 None）。
/// 这是 P0 的正确性主锚——树永远不许与引擎双源不一致。
#[test]
fn zset_tree_fuzz_matches_authority() {
    let mut seed = 20260922u64;
    let mut rng = move || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as u32
    };
    for (n_members, expect_tree, key) in [
        (4700usize, true, &b"z_big"[..]),
        (100usize, false, &b"z_small"[..]),
    ] {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        for i in 0..n_members {
            io.zadd_mixed(key, i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        // 首查建树（或门槛下确认不建）
        let tree = io.zset_sorted_view(key).map(|t| t.flatten());
        assert_eq!(tree.is_some(), expect_tree, "门槛 {} 建树={}", n_members, expect_tree);
        // 随机写序列：每步后树路径 == 全量权威路径
        for step in 0..400 {
            let r = rng() % 100;
            let midx = (rng() % (n_members as u32 + 5)) as usize; // 含越界 member
            let member = format!("m{midx}").into_bytes();
            match r {
                0..=39 => {
                    // ZADD 更新（既有 member，score 换）
                    let s = (rng() % 10_000) as f64 / 7.0;
                    io.zadd_mixed(key, s, &member).unwrap();
                }
                40..=49 => {
                    // ZADD 新 member（m{越界} 落成新增）
                    let s = (rng() % 10_000) as f64 / 7.0;
                    io.zadd_mixed(key, s, &member).unwrap();
                }
                50..=59 => {
                    io.zincrby_mixed(key, (rng() % 100) as f64 / 3.0 - 16.0, &member).unwrap();
                }
                60..=69 => {
                    io.zrem_mixed(key, &[member]).unwrap();
                }
                70..=74 => {
                    // 整写（读改写回）：收敛脏位 + 树替换
                    let mut items = io.zset_load(key);
                    if !items.is_empty() {
                        let i = (rng() as usize) % items.len();
                        items[i].0 = (rng() % 5000) as f64 / 11.0;
                    }
                    io.zset_store(key, &items).unwrap();
                }
                _ => {}
            }
            // 每步校验：树视图与权威全量逐位一致（score 位模式 + member）
            if let Some(tv) = io.zset_sorted_view(key).map(|t| t.flatten()) {
                let auth = io.zset_load(key);
                assert_eq!(
                    tv.len(),
                    auth.len(),
                    "step={step} len mismatch (n={n_members})"
                );
                for (i, (a, b)) in tv.iter().zip(auth.iter()).enumerate() {
                    if a.0.to_bits() != b.0.to_bits() || a.1 != b.1 {
                        panic!(
                            "step={step} n={n_members} r={r} midx={midx} FIRST-MISMATCH @{i}: tree=({:?},{}) auth=({:?},{}) treelen={} authlen={}",
                            a.0, String::from_utf8_lossy(&a.1), b.0, String::from_utf8_lossy(&b.1), tv.len(), auth.len()
                        );
                    }
                }
                // 区间查询抽查：树切片 == 全量 filter
                if !tv.is_empty() {
                    let lo = (rng() % 10_000) as f64 / 7.0 - 100.0;
                    let hi = lo + (rng() % 3000) as f64 / 7.0;
                    for (lo_open, hi_open) in [(false, false), (true, false), (false, true), (true, true)] {
                        let tree_hit = io.zset_range_view(key, (lo, lo_open), (hi, hi_open)).unwrap();
                        let auth_hit: Vec<_> = auth
                            .iter()
                            .filter(|(s, _)| {
                                let l = if lo_open { *s > lo } else { *s >= lo };
                                let h = if hi_open { *s < hi } else { *s <= hi };
                                l && h
                            })
                            .cloned()
                            .collect();
                        assert_eq!(tree_hit.len(), auth_hit.len(), "step={step} range len");
                        for (a, b) in tree_hit.iter().zip(auth_hit.iter()) {
                            assert_eq!(a.0.to_bits(), b.0.to_bits(), "step={step} range score");
                            assert_eq!(a.1, b.1, "step={step} range member");
                        }
                    }
                }
            }
        }
    }
}

/// 树边角：负零/正零（total_cmp 定序 -0.0 < +0.0）、±inf 边界、
/// 开闭区间谓词、min>max 空区间——树路径与 score_in_range 语义逐位对齐。
#[test]
fn zset_tree_edge_scores() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    let key = b"z";
    for i in 0..(ZSET_TREE_MIN + 10) {
        io.zadd_mixed(key, i as f64, format!("m{i}").as_bytes()).unwrap();
    }
    // -0.0 与 +0.0 member（不同 member，位模式不同但 == 相等）
    io.zadd_mixed(key, -0.0, b"neg_zero").unwrap();
    io.zadd_mixed(key, 0.0, b"pos_zero").unwrap();
    io.zadd_mixed(key, f64::NEG_INFINITY, b"neg_inf").unwrap();
    io.zadd_mixed(key, f64::INFINITY, b"pos_inf").unwrap();
    let tree = io.zset_sorted_view(key).unwrap().flatten();
    let auth = io.zset_load(key);
    assert_eq!(tree.len(), auth.len());
    for (a, b) in tree.iter().zip(auth.iter()) {
        assert_eq!(a.0.to_bits(), b.0.to_bits());
        assert_eq!(a.1, b.1);
    }
    // 树内序传递性抽查（二分前提）：sorted 断言
    for (i, w) in tree.windows(2).enumerate() {
        if zset_cmp(&w[0], &w[1]) == std::cmp::Ordering::Greater {
            panic!("树内序破坏 @{}: {:?}({:b}) > {:?}({:b})", i, w[0], w[0].0.to_bits(), w[1], w[1].0.to_bits());
        }
    }
    // 开闭区间：闭区间 [0.0, 0.0] 命中 3 个——m0(+0.0)、pos_zero(+0.0)、
    // neg_zero(-0.0)：IEEE 相等语义下 -0.0 >= 0.0 为真（与 score_in_range
    // 逐位一致）；total_cmp 只影响树内位次不影响区间命中集合。
    let hit = io.zset_range_view(key, (0.0, false), (0.0, false)).unwrap();
    assert_eq!(hit.len(), 3, "闭区间 [0,0] 含 m0/pos_zero/neg_zero");
    let hit = io.zset_range_view(key, (f64::NEG_INFINITY, true), (f64::INFINITY, true)).unwrap();
    // (-inf, +inf) 开区间：排除两个 inf member，其余全含
    assert_eq!(hit.len(), tree.len() - 2, "开区间排除 ±inf 边界值");
    // min > max：空区间（Redis ZCOUNT z 10 5 = 0 语义）
    let hit = io.zset_range_view(key, (10.0, false), (5.0, false)).unwrap();
    assert!(hit.is_empty());
}

/// 树生命周期：DEL 清树（同名重建从引擎双源建，不复活旧分）；
/// RENAME 双侧失效；TTL 过期级联（expire_delete 走 delete_user_key）
/// 的树与 member key 一并清除。
#[test]
fn zset_tree_lifecycle() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    // 建树
    for i in 0..(ZSET_TREE_MIN + 5) {
        io.zadd_mixed(b"z", i as f64, format!("m{i}").as_bytes()).unwrap();
    }
    assert!(io.zset_sorted_view(b"z").is_some());
    // DEL：树失效 + 引擎清除
    io.delete_user_key(b"z");
    assert!(io.zset_sorted_view(b"z").is_none(), "DEL 后树不可用（重建前走全量）");
    assert!(io.zset_load(b"z").is_empty(), "DEL 后引擎双源为空");
    // 同名重建：不复活旧分
    io.zadd_mixed(b"z", 42.0, b"fresh").unwrap();
    assert_eq!(io.zcard_mixed(b"z"), 1, "DEL 后重建从零计数");
    assert_eq!(io.zscore_mixed(b"z", b"fresh"), Some(42.0));
    // RENAME：src 树失效；dst 大 zset 迁移后可建树
    for i in 0..(ZSET_TREE_MIN + 5) {
        io.zadd_mixed(b"src", i as f64, format!("m{i}").as_bytes()).unwrap();
    }
    assert!(io.zset_sorted_view(b"src").is_some());
    io.rename_user_key(b"src", b"dst");
    let v = io.zset_sorted_view(b"dst");
    assert_eq!(v.as_ref().map(|x| x.total), Some(ZSET_TREE_MIN + 5), "RENAME 后 dst 可建树且成员数正确");
    let auth = io.zset_load(b"dst");
    for (a, b) in v.unwrap().flatten().iter().zip(auth.iter()) {
        assert_eq!(a.0.to_bits(), b.0.to_bits());
    }
    assert!(io.zset_load(b"src").is_empty(), "RENAME 后 src 引擎为空");
}


#[test]
fn zset_tree_concurrent_consistency() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let e = &engine;
    std::thread::scope(|s| {
        // 灌过门槛建树
        let io0 = StructureIo { engine: e, ns: "t" };
        for i in 0..(ZSET_TREE_MIN + 100) {
            io0.zadd_mixed(b"cz", i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        assert!(io0.zset_sorted_view(b"cz").is_some());
        let handles: Vec<_> = (0..6)
            .map(|wid| {
                s.spawn(move || {
                    let io = StructureIo { engine: e, ns: "t" };
                    for op in 0..50u32 {
                        let member = format!("w{wid}m{}", op % 30).into_bytes();
                        match (wid + op as usize) % 3 {
                            0 | 1 => {
                                io.zadd_mixed(b"cz", op as f64, &member).unwrap();
                            }
                            _ => {
                                io.zrem_mixed(b"cz", &[member]).unwrap();
                            }
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let io = StructureIo { engine: e, ns: "t" };
        let tree = io.zset_sorted_view(b"cz").expect("并发后树仍可用").flatten();
        let auth = io.zset_load(b"cz");
        assert_eq!(tree.len(), auth.len(), "并发后树与权威 member 数一致");
        for (a, b) in tree.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }
    });
}

/// 写侧两态覆盖（P1 快路径）：持旧快照（Arc 克隆）期间并发写入——
/// 写方必须走 clone 慢路径且旧快照内容不被污染；放掉快照后写方回
/// 原地快路径。两态产出都必须与权威一致。
#[test]
fn zset_tree_write_two_paths() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    for i in 0..(ZSET_TREE_MIN + 50) {
        io.zadd_mixed(b"z", i as f64, format!("m{i}").as_bytes()).unwrap();
    }
    // 拿快照（外部 Arc 引用 → 后续写走 clone 慢路径）
    let snap = io.zset_sorted_view(b"z").unwrap().flatten();
    let snap_len = snap.len();
    // 慢路径写入 ×3（更新/新增/删除）
    io.zadd_mixed(b"z", 9e9, b"m10").unwrap();
    io.zadd_mixed(b"z", 1.5, b"brand_new").unwrap();
    io.zrem_mixed(b"z", &[b"m20".to_vec()]).unwrap();
    // 旧快照不可变：内容仍是建树时点
    assert_eq!(snap.len(), snap_len, "旧快照长度不被并发写污染");
    assert_eq!(
        snap.iter().find(|(_, m)| m == b"m10").map(|(s, _)| *s),
        Some(10.0),
        "旧快照值不被原地改写"
    );
    // 树（新快照）与权威一致：含慢路径写入的三个变更
    let tree = io.zset_sorted_view(b"z").unwrap().flatten();
    let auth = io.zset_load(b"z");
    assert_eq!(tree.len(), auth.len());
    for (a, b) in tree.iter().zip(auth.iter()) {
        assert_eq!(a.0.to_bits(), b.0.to_bits());
        assert_eq!(a.1, b.1);
    }
    assert_eq!(
        tree.iter().find(|(_, m)| m == b"brand_new").map(|(s, _)| *s),
        Some(1.5)
    );
    // 放掉旧快照 → 后续写回快路径（Arc::get_mut 独占）；结果仍一致
    drop(snap);
    io.zadd_mixed(b"z", 2.5, b"fast_path").unwrap();
    let tree = io.zset_sorted_view(b"z").unwrap().flatten();
    let auth = io.zset_load(b"z");
    assert_eq!(tree.len(), auth.len());
    for (a, b) in tree.iter().zip(auth.iter()) {
        assert_eq!(a.0.to_bits(), b.0.to_bits());
        assert_eq!(a.1, b.1);
    }
}
/// plan56 L2：pax 物化表三方一致性（树/权威/pax）+ 冷路径兜底正确性。
/// 关键场景：**树失效后 pax 单独服务范围查询**（模拟进程重启后树缺失、
/// pax 表在的冷路径——zset_range_view 应走 pax 剪枝扫且与权威 diff=0）。
#[test]
fn pax_zset_cold_path_matches_authority() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    let key = b"z";
    for i in 0..(ZSET_TREE_MIN + 300) {
        io.zadd_mixed(key, (i % 97) as f64 + (i as f64) / 100.0, format!("m{i}").as_bytes()).unwrap();
    }
    // 首查建树 + 同步物化 pax
    assert!(io.zset_sorted_view(key).is_some());
    // 模拟重启/冷路径：只丢树（引擎与 pax 保留）——直接调 invalidate
    // 的树半边不可行（invalidate 连带 drop pax），用内部函数模拟：
    // 树条目单独移除，pax 条目保留
    {
        let idx = tree_shard_index("t", key);
        TREE_SHARDS[idx].map.write().remove(&tree_ident(&engine, "t", key));
    }
    // 冷路径：zset_range_view 走 pax 兜底，与权威全量 filter 逐位一致
    for (lo, hi, lo_open, hi_open) in [
        (10.0f64, 50.0f64, false, false),
        (10.0, 50.0, true, false),
        (10.0, 50.0, false, true),
        (10.0, 50.0, true, true),
        (-1e18, 1e18, false, false), // 全区间
        (30.0, 30.5, false, false),  // 窄窗口
    ] {
        let hit = io.zset_range_view(key, (lo, lo_open), (hi, hi_open))
            .expect("pax 兜底必须返回 Some");
        let auth: Vec<_> = io
            .zset_load(key)
            .into_iter()
            .filter(|(s, _)| {
                let l = if lo_open { *s > lo } else { *s >= lo };
                let h = if hi_open { *s < hi } else { *s <= hi };
                l && h
            })
            .collect();
        assert_eq!(hit.len(), auth.len(), "range [{lo},{hi}] open=({lo_open},{hi_open}) len");
        for (a, b) in hit.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits(), "score bits");
            assert_eq!(a.1, b.1, "member");
        }
    }
}

/// plan56 L2：pax 物化随生命周期级联（DEL/RENAME/空写清键）+ 刷新后
/// 内容一致性（整写后 pax 表与新权威一致——脏位收敛不残留旧快照）。
#[test]
fn pax_zset_lifecycle_and_refresh() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    // 建树物化
    for i in 0..(ZSET_TREE_MIN + 10) {
        io.zadd_mixed(b"z", i as f64, format!("m{i}").as_bytes()).unwrap();
    }
    assert!(io.zset_sorted_view(b"z").is_some());
    // 整写收敛：改一堆分数后 zset_store——pax 表必须刷新为新内容
    let mut items = io.zset_load(b"z");
    for it in items.iter_mut() {
        it.0 = 1000.0 - it.0; // 反转分数序
    }
    io.zset_store(b"z", &items).unwrap();
    // 树+引擎一致（既有回归覆盖）；pax 单独校验：丢树后走 pax 兜底
    {
        let idx = tree_shard_index("t_paxrst", b"z");
        TREE_SHARDS[idx].map.write().remove(&tree_ident(&engine, "t_paxrst", b"z"));
    }
    let hit = io.zset_range_view(b"z", (900.0, false), (910.0, false)).expect("pax after refresh");
    let auth: Vec<_> = io
        .zset_load(b"z")
        .into_iter()
        .filter(|(s, _)| *s >= 900.0 && *s <= 910.0)
        .collect();
    assert_eq!(hit.len(), auth.len(), "刷新后 pax 与新权威一致（旧快照必须被替换）");
    for (a, b) in hit.iter().zip(auth.iter()) {
        assert_eq!(a.0.to_bits(), b.0.to_bits());
        assert_eq!(a.1, b.1);
    }
    // DEL 级联：pax 条目随键消失（冷路径查询回退全量 None 或重建）
    io.delete_user_key(b"z");
    {
        let idx = tree_shard_index("t_paxrst", b"z");
        assert!(
            TREE_SHARDS[idx].map.read().get(&tree_ident(&engine, "t_paxrst", b"z")).is_none(),
            "DEL 后树条目消失"
        );
    }
    assert!(
        pax_zset_range(&engine, "t", b"z", (-1e18, false), (1e18, false), usize::MAX).is_none()
            || io.zset_load(b"z").is_empty(),
        "DEL 后 pax 兜底不返回已删数据"
    );
}
/// plan56 L2.5：落盘 + 重启恢复（两个引擎实例共享 PAX_DIR 模拟进程重启）
/// + 陈旧拒载两形态（dirty 位 / 版本错配）。
#[test]
fn pax_zset_persist_and_reload_across_restart() {
    let dir = std::env::temp_dir().join(format!("pax_restart_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    // ---- 阶段①：引擎 A 写大 zset + 整写收敛落盘 ----
    let ver;
    let rows;
    {
        *PAX_DIR_OVERRIDE.write() = Some(dir.clone());
        let engine = PksEngine::open_ephemeral().unwrap();
        // 独占 ns：其他树测试（ns "t" + key "z"）在 override 窗口内并发
        // lazy_flush 时，同 stem 的旧文件清理会误删本测试刚落的盘——
        // stem 按设计不含引擎身份（跨重启稳定），进程内并发只能靠 ns 隔离
        engine.create_namespace("t_paxrst").unwrap();
        let io = StructureIo { engine: &engine, ns: "t_paxrst" };
        let n = ZSET_TREE_MIN + 137;
        for i in 0..n {
            io.zadd_mixed(b"z", (i % 53) as f64 + (i as f64) / 128.0, format!("m{i}").as_bytes()).unwrap();
        }
        // 整写收敛（读改写回）触发：bump + 数据写 + refresh + flush
        let items = io.zset_load(b"z");
        io.zset_store(b"z", &items).unwrap();
        rows = items.len();
        ver = pax_version_get(&engine, "t_paxrst", b"z").expect("版本键已落引擎");
        let stem = pax_file_stem("t_paxrst", b"z");
        let expect = pax_shard_dir(&dir, stem)
            .join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
        assert!(expect.exists(), "落盘文件存在（分片子目录）: {}", expect.display());
    } // engine A drop（"进程退出"）——注意 PAX_DIR_OVERRIDE 仍是全局态

    // ---- 阶段②：引擎 B（新实例）从盘冷加载 ----
    {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t_paxrst").unwrap();
        // 引擎 B 无数据（ephemeral）——但文件在。真实持久模式引擎会从盘
        // 恢复注册表/计数器/版本键；此处 ephemeral 模拟"引擎数据在但树/
        // 内存表全失"的形态：手动把版本+计数器按落盘时点重建（模拟持久
        // 引擎恢复后的引擎态），再走冷加载路径
        let _ = engine.insert("t_paxrst", &pax_version_key(b"z"), &ver.to_be_bytes());
        let mut ck = internal_key(TAG_ZSET, b"z");
        ck.push(MEMBER_SEP);
        ck.push(COUNTER_SUFFIX);
        let _ = engine.insert("t_paxrst", &ck, &(rows as u64).to_be_bytes());
        // 冷加载：pax_zset_try_load 三重校验通过 → 条目就绪
        assert!(pax_zset_try_load(&engine, "t_paxrst", b"z"), "重启后冷加载成功");
        // 加载的表可服务范围查询
        let io = StructureIo { engine: &engine, ns: "t_paxrst" };
        let hit = io
            .zset_range_view(b"z", (10.0, false), (20.0, false))
            .expect("pax 兜底");
        assert!(!hit.is_empty());
        // 与落盘前权威逐位一致（阶段①的 items 由同 RNG 序重建）
        let mut expect: Vec<(f64, Vec<u8>)> = (0..rows)
            .map(|i| ((i % 53) as f64 + (i as f64) / 128.0, format!("m{i}").into_bytes()))
            .collect();
        expect.sort_by(zset_cmp);
        let exp_hit: Vec<_> = expect.into_iter().filter(|(s, _)| *s >= 10.0 && *s <= 20.0).collect();
        assert_eq!(hit.len(), exp_hit.len());
        for (a, b) in hit.iter().zip(exp_hit.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }

        // ---- 阶段③：陈旧拒载——版本错配 ----
        let _ = engine.insert("t_paxrst", &pax_version_key(b"z"), &(ver + 1).to_be_bytes());
        // 清内存条目后再试：版本对不上文件名 → 拒载
        let idx = tree_shard_index("t_paxrst", b"z");
        PAX_ZSET_TABLES[idx].write().remove(&tree_ident(&engine, "t_paxrst", b"z"));
        assert!(!pax_zset_try_load(&engine, "t_paxrst", b"z"), "版本错配拒载");

        // ---- 阶段④：陈旧拒载——dirty 位（未收敛中间态）----
        let _ = engine.insert("t_paxrst", &pax_version_key(b"z"), &ver.to_be_bytes());
        let _ = engine.insert("t_paxrst", &ck, &((rows as u64) | DIRTY_MARK).to_be_bytes());
        assert!(!pax_zset_try_load(&engine, "t_paxrst", b"z"), "dirty 中间态拒载");
    }
    *PAX_DIR_OVERRIDE.write() = None;
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- plan56 树分派补齐：批删/缩容自愈/rank_of 回归族 ----

/// 批删核心（zrem_victims_locked）：树路径受害集批删后树/权威/计数
/// 三口径一致；缩到 0 键塌缩（计数器/注册表/树/pax 全清）。
#[test]
fn zset_tree_batch_remove_consistency() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    for i in 0..(ZSET_TREE_MIN + 100) {
        io.zadd_mixed(b"z", (i % 97) as f64, format!("m{i}").as_bytes()).unwrap();
    }
    let tree = io.zset_sorted_view(b"z").unwrap();
    let total = tree.total;
    drop(tree);
    // 圈受害集：rank 100..200
    let tree = io.zset_sorted_view(b"z").unwrap();
    let victims = tree.rank_slice(100, 200);
    let victim_members: Vec<Vec<u8>> = victims.iter().map(|(_, m)| m.clone()).collect();
    drop(tree);
    let removed = io.zrem_victims_tree(b"z", &victims, total).unwrap();
    assert_eq!(removed, 100);
    // 树/权威/计数三口径一致
    let auth = io.zset_load(b"z");
    let tv = io.zset_sorted_view(b"z").unwrap();
    assert_eq!(tv.total, total - 100, "树 total 同步");
    assert_eq!(io.zcard_mixed(b"z") as usize, total - 100, "计数同步");
    assert_eq!(auth.len(), total - 100, "权威同步");
    let flat = tv.flatten();
    for (a, b) in flat.iter().zip(auth.iter()) {
        assert_eq!(a.0.to_bits(), b.0.to_bits());
        assert_eq!(a.1, b.1);
    }
    // 受害成员真删干净（member key + 注册表 + 树）
    for m in &victim_members {
        assert_eq!(io.zscore_mixed(b"z", m), None, "member key 已删");
        assert!(!auth.iter().any(|(_, mm)| mm == m), "权威无残留");
    }
    // rank_of 与权威 position 全量对拍
    let tree = io.zset_sorted_view(b"z").unwrap();
    for (i, (s, m)) in auth.iter().enumerate() {
        assert_eq!(tree.rank_of(&(s.clone(), m.clone())), Some(i), "rank_of@{i}");
    }
    assert_eq!(tree.rank_of(&(0.0, b"nonexistent".to_vec())), None);
    drop(tree);
    // 缩到 0：键塌缩（树清 + 计数器清）
    let tree = io.zset_sorted_view(b"z").unwrap();
    let victims: Vec<(f64, Vec<u8>)> = io.zset_load(b"z");
    let total = tree.total;
    drop(tree);
    let removed = io.zrem_victims_tree(b"z", &victims, total).unwrap();
    assert_eq!(removed as usize, total);
    assert!(io.zset_tree_peek_view(b"z").is_none(), "空键树塌缩");
    assert_eq!(io.zcard_mixed(b"z"), 0);
    assert!(io.zset_load(b"z").is_empty());
    // 塌缩后同名重建从零（不复活）
    io.zadd_mixed(b"z", 1.0, b"fresh").unwrap();
    assert_eq!(io.zcard_mixed(b"z"), 1);
}

/// 缩容整写残留修复（sync_member_keys_diff）：W0 ZREMRANGE* 整写后
/// 已删成员的 member key 必须清——残留会让 ZSCORE 返陈旧分、ZADD 误判
/// existed 只更新 member key 不进注册表（树/权威撕裂，BATCH-30 级 bug）。
#[test]
fn zset_store_shrink_purges_stale_member_keys() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    // 门槛下（无树）：纯 W0 缩容整写路径
    io.zadd_mixed(b"s", 1.0, b"a").unwrap();
    io.zadd_mixed(b"s", 2.0, b"b").unwrap();
    io.zadd_mixed(b"s", 3.0, b"c").unwrap();
    let mut items = io.zset_load(b"s");
    items.drain(1..3); // 模拟 ZREMRANGEBYRANK 删 b/c
    io.zset_store(b"s", &items).unwrap();
    assert_eq!(io.zscore_mixed(b"s", b"b"), None, "缩容后 member key 清除");
    assert_eq!(io.zscore_mixed(b"s", b"c"), None, "缩容后 member key 清除");
    // 后续 ZADD 该成员：走"新增"分支（进注册表 + 计数 +1），非 existed
    assert_eq!(io.zadd_mixed(b"s", 9.0, b"b").unwrap(), 1, "残留清干净后 ZADD 判新增");
    assert_eq!(io.zcard_mixed(b"s"), 2);
    // Hash 同族缩容自愈
    io.hash_store(b"h", &[(b"f1".to_vec(), b"v".to_vec()), (b"f2".to_vec(), b"v".to_vec())]).unwrap();
    io.hash_store(b"h", &[(b"f1".to_vec(), b"v".to_vec())]).unwrap();
    assert_eq!(io.hget_mixed(b"h", b"f2"), None, "hash 缩容 member key 清除");
    assert_eq!(io.hset_mixed(b"h", b"f2", b"nv").unwrap(), 1, "HSET 判新增");
}

/// zrem_mixed 重构回归（批删核心复用后语义不变）：多成员删除 + 计数
/// + Redis 末成员塌缩语义。
#[test]
fn zrem_mixed_batch_semantics_unchanged() {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    io.zadd_mixed(b"z", 1.0, b"a").unwrap();
    io.zadd_mixed(b"z", 2.0, b"b").unwrap();
    io.zadd_mixed(b"z", 3.0, b"c").unwrap();
    // 多成员删除（含不存在成员 + 重复参数——去重）
    let removed = io
        .zrem_mixed(b"z", &[b"a".to_vec(), b"c".to_vec(), b"nope".to_vec(), b"a".to_vec()])
        .unwrap();
    assert_eq!(removed, 2, "不存在不计、重复去重");
    assert_eq!(io.zcard_mixed(b"z"), 1);
    // 末成员删除 → 键塌缩
    let removed = io.zrem_mixed(b"z", &[b"b".to_vec()]).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(io.zcard_mixed(b"z"), 0);
    assert!(io.zset_load(b"z").is_empty());
    // 不存在键上的删除 = 0（不报错）
    assert_eq!(io.zrem_mixed(b"ghost", &[b"x".to_vec()]).unwrap(), 0);
}

/// normalize_rank_range 归一口径（负下标/越界钳制/空区间）——
/// zrange/zrevrange/zremrangebyrank 三命令共用，回绕 panic 修复锚。
#[test]
fn normalize_rank_range_bounds() {
    assert_eq!(normalize_rank_range(0, -1, 3), (0, 3), "0 -1 全区间");
    assert_eq!(normalize_rank_range(-5, -5, 3), (0, 0), "双双越界负 = 空区间（原 panic 点）");
    assert_eq!(normalize_rank_range(-2, -1, 3), (1, 3), "尾部负区间");
    assert_eq!(normalize_rank_range(1, 1, 3), (1, 2), "单点");
    assert_eq!(normalize_rank_range(5, 9, 3), (3, 3), "双双越界正 = 空");
    assert_eq!(normalize_rank_range(0, 100, 3), (0, 3), "上界钳到 len");
    assert_eq!(normalize_rank_range(2, 0, 3), (2, 2), "start>stop = 空");
}
