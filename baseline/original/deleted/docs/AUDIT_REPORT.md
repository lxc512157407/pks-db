# 婧愮爜瀹¤鎶ュ憡 鈥?鏈畬鍏ㄤ慨澶嶉棶棰?
> 鍒涘缓鏃ユ湡: 2026-06-14
> 鏈€鍚庢洿鏂? 2026-06-15
> 鏂规硶: 鐩存帴婧愮爜浜ゅ弶楠岃瘉锛堣鍒ら€愯纭锛?
## 淇鐘舵€佹€昏

| 鑼冨洿 | 鎬绘暟 | 宸茬‘璁や慨澶?| 閮ㄥ垎淇 | 鏈慨澶?鍋囦慨澶?|
|------|------|-----------|---------|--------------|
| A1-A92 鍏ㄩ噺 | 92 | **79** | **9** | **4** |

> 楠岃瘉鏃ユ湡: 2026-06-15
> 楠岃瘉鏂规硶: 6 涓瓙浠ｇ悊 + 涓讳唬鐞嗛€愯璇诲彇婧愮爜浜ゅ弶楠岃瘉
> 鏈€缁堢姸鎬? 79 椤圭湡瀹炰慨澶嶅凡浠庢湰鏂囨。绉婚櫎锛涗互涓嬩粎淇濈暀 13 椤瑰瓨鍦ㄩ棶棰橈紙閮ㄥ垎淇/鏈慨澶?鍋囦慨澶嶏級

---

## 鏈慨澶?/ 鍋囦慨澶嶏紙4 椤癸級

### A52. FFX 鍚戦噺鍖栨墽琛屽紩鎿庡畬鍏ㄦ湭琚敓浜т唬鐮佷娇鐢紙姝绘ā鍧楋級 鉂?鏈慨澶?
**涓ラ噸搴?*: 楂?
**浣嶇疆**: `src/execution/ffx_engine.rs`

**瑁佸垽楠岃瘉**:
- `select.rs:170` 鈥?`let _ffx_ready = ffx_engine::Bitmap::new(0);` 鈥?鍙橀噺鍚嶅甫涓嬪垝绾垮墠缂€锛堟湭浣跨敤锛夛紝浠呮墦鏃ュ織 `"FFX 鍚戦噺鍖栨墽琛屽紩鎿庡凡灏辩华"`
- 瀹為檯杩囨护浠嶈蛋 `self.storage.scan_filtered()`锛坰elect.rs:181锛?- `batch_evaluate` / `Predicate` 鍦ㄦ暣涓」鐩腑闆剁敓浜ц皟鐢紙浠呭嚭鐜板湪 ffx_engine.rs 娉ㄩ噴涓級
- `execution/mod.rs:9` 鈥?`pub use ffx_engine::{Bitmap, Predicate};` re-export 浣嗘棤娑堣垂鏂?
**缁撹**: 浠呭垱寤轰簡鏈娇鐢ㄧ殑鍙橀噺鍗犱綅锛孎FX 鍚戦噺鍖栨墽琛屼粠鏈帴鍏ユ煡璇㈣矾寰勩€?
---

### A59. GlobalSecondaryIndex 瀹屽叏鏈鐢熶骇浠ｇ爜浣跨敤锛堟妯″潡锛?鉂?鍋囦慨澶?
**涓ラ噸搴?*: 涓?
**浣嶇疆**: `src/storage/secondary_index/global.rs`

**瑁佸垽楠岃瘉**:
- `select.rs:29-33` 鈥?鍏ㄥ眬闈欐€?`GSI` 澹版槑
- `select.rs:62-73` 鈥?鏌ヨ鏃惰皟鐢?`gsi.equality.lookup(field, val_str)`锛?*浣嗙粨鏋滀粎鐢ㄤ簬鏃ュ織**锛?  ```rust
  let keys = gsi.equality.lookup(field, val_str);
  if !keys.is_empty() {
      tracing::debug!(hits = keys.len(), field = %field, "GSI 鍛戒腑");
  }
  ```
  `keys` 鍙橀噺琚涪寮冿紝涓嶅奖鍝嶅疄闄呮煡璇㈣矾寰?- **GSI 浠庢湭琚～鍏?*锛氭悳绱?`build_from_records` / `create_index` 鍦?executor 灞傞浂璋冪敤锛屼粎鍦?`secondary_index_tests.rs` 涓皟鐢?- 绱㈠紩姘歌繙涓虹┖锛宭ookup 姘歌繙杩斿洖绌虹粨鏋?
**缁撹**: 鍋囦慨澶嶃€傚嚱鏁拌璋冪敤浣嗙粨鏋滆涓㈠純锛岀储寮曚粠鏈～鍏呮暟鎹紝瀹為檯鏌ヨ涓嶅彈褰卞搷銆?
---

### A60. approximate_query 瀹屽叏鏈鐢熶骇浠ｇ爜浣跨敤锛堟妯″潡锛?鉂?鍋囦慨澶?
**涓ラ噸搴?*: 浣?
**浣嶇疆**: `src/storage/approximate_query/`

**瑁佸垽楠岃瘉**:
- `aggregate.rs:234` 鈥?璋冪敤 `calculate_sample_size(0.95, 0.95, total_rows)`锛?*浣嗙粨鏋滀粎鐢ㄤ簬鏃ュ織**锛?  ```rust
  let sample_size = crate::storage::approximate_query::calculate_sample_size(0.95, 0.95, total_rows);
  tracing::debug!(total = total_rows, sample_size, "A60: 鏁版嵁閲忚秴闃堝€硷紝杩戜技鑱氬悎寮曟搸宸插氨缁?);
  ```
  `sample_size` 鍙橀噺琚涪寮冿紝涓嶇敤浜庡疄闄呴噰鏍?- `approx_count` / `approx_sum` / `approx_avg` 鍦ㄧ敓浜т唬鐮佷腑闆惰皟鐢紙浠呭湪 `approximate_query_tests.rs` 涓娇鐢級
- 瀹為檯鑱氬悎浠嶄娇鐢ㄥ叏閲忔暟鎹?`build_grouped_results(&groups, agg_spec)`锛坅ggregate.rs:257锛?
**缁撹**: 鍋囦慨澶嶃€傚嚱鏁拌璋冪敤浣嗙粨鏋滆涓㈠純锛屽疄闄呰繎浼艰仛鍚堝嚱鏁颁粠鏈墽琛屻€?
---

### A75. 浜嬪姟 save_to_snapshot 淇濆瓨鍒版墍鏈夋椿璺冧簨鍔★紙鑴忚 + 閿欒鍥炴粴锛?鉂?鍋囦慨澶?
**涓ラ噸搴?*: 楂?
**浣嶇疆**: `src/storage/bitcask_backend/update.rs:18-72`

**瑁佸垽楠岃瘉**:
`save_to_snapshot` 鏂板浜?`txn_id: Option<&str>` 鍙傛暟锛屽綋 `Some(id)` 鏃跺彧淇濆瓨鍒版寚瀹氫簨鍔°€?*浣嗘墍鏈変笁涓皟鐢ㄦ柟閮戒紶 `None`**锛?
```rust
// update.rs:146-147
// A75: trait 鏂规硶涓嶆惡甯?txn_id锛屾棤 thread-local 浜嬪姟涓婁笅鏂囷紝浼?None 淇濆瓨鍒版墍鏈夋椿璺冧簨鍔?self.save_to_snapshot(table, key, &old_bytes, None)?;

// update.rs:202-203 (update_binary_impl)
self.save_to_snapshot(table, key, &old_bytes, None)?;

// update.rs:260-261 (update_atomic_impl)
self.save_to_snapshot(table, key, &old_bytes, None)?;
```

褰撲紶 `None` 鏃讹紝浠ｇ爜閬嶅巻**鎵€鏈夋椿璺冧簨鍔?*骞朵繚瀛樺揩鐓э細
```rust
for (_, txn) in txns.iter_mut() {
    if txn.status == TransactionStatus::Active {
        txn.snapshot.insert(snapshot_key.clone(), old_bytes.to_vec());
    }
}
```

**鍦烘櫙**:
1. 浜嬪姟 A begin
2. 浜嬪姟 B begin
3. 浜嬪姟 A update row X 鈫?鏃у€间繚瀛樺埌 A 鍜?B 鐨?snapshot
4. 浜嬪姟 B rollback 鈫?鎭㈠ X 鐨勬棫鍊硷紙鍥炴粴浜?A 鐨勬洿鏂帮紒锛?
**缁撹**: 鍋囦慨澶嶃€傛坊鍔犱簡鍙傛暟浣嗕粠鏈紶鍏ョ湡瀹?txn_id锛屼唬鐮佹敞閲婅嚜璁?浼?None 淇濆瓨鍒版墍鏈夋椿璺冧簨鍔?鈥斺€斾笌淇鍓嶈涓哄畬鍏ㄤ竴鑷淬€?
---

## 閮ㄥ垎淇锛? 椤癸級

### A5. batch_search 璺宠繃 recommend_params锛堜笉涓€鑷达級 鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 涓?
**浣嶇疆**: `src/storage/vector/store/search.rs:124-125`

**瑁佸垽楠岃瘉**:
`search.rs:124-125` 鐜板湪纭疄璋冪敤浜?`recommend_params`锛?```rust
let _tuning = self.self_learning.recommend_params(&WorkloadProfile {
    avg_dim: ..., avg_k: k, filter_ratio: 0.5, qps: 100.0, ...
});
```

**淇浜嗕粈涔?*: 鍘烞UG"涓嶈皟鐢?recommend_params"宸蹭慨澶嶏紙鐜板湪鏈夎皟鐢紝Lethe/FewShot 绛夊涔犲壇浣滅敤浼氬彂鐢燂級銆?
**浠嶆湭淇**:
1. 杩斿洖鍊艰祴缁?`_tuning`锛堜笅鍒掔嚎鍓嶇紑=鏈娇鐢級锛屾帹鑽愬弬鏁拌涓㈠純銆俙batch_search` 浠嶇洿鎺ヨ皟 `self.router.batch_search(queries, k)`锛屼笉搴旂敤鎺ㄨ崘鐨?ef_search/nprobe銆?2. `filter_ratio: 0.5` 鍜?`qps: 100.0` 浠嶆槸纭紪鐮佸€硷紝鑰岄潪鍍?`search()` 閭ｆ牱浣跨敤 `recent_filter_ratio()` 鍜?`estimated_qps()`銆?
**缁撹**: 鎶ュ憡鎵€杩板悗鏋?鎵归噺鎼滅储鍙涔犱笉鍙楃泭"浠嶇劧鎴愮珛鈥斺€旀帹鑽愬弬鏁版湭琚簲鐢ㄣ€?
---

### A15. GPTuner DatasetProfile 浼犲叏闆跺亣鍊硷紙璋冨弬澶辩湡锛?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 楂?
**浣嶇疆**: `src/storage/vector/store/search.rs:61-75`

**瑁佸垽楠岃瘉**:
閮ㄥ垎瀛楁宸叉敼鐢ㄧ湡瀹炲€硷細
```rust
let filt_ratio = self.recent_filter_ratio();        // 鉁?鐪熷疄鍊?let mem_mb = self.estimated_memory_mb() as usize;   // 鉁?鐪熷疄鍊?(core.rs:367-369)
let avg_lat = self.avg_query_latency_us();          // 鈿狅笍 瑙佷笅
DatasetProfile {
    avg_query_latency_us: avg_lat,       // 鈿狅笍 濮嬬粓杩斿洖 500.0
    filter_selectivity: filt_ratio,      // 鉁?宸蹭慨澶?    growth_rate: 0,                      // 鉂?浠嶄负纭紪鐮?0
    memory_mb: mem_mb,                   // 鉁?宸蹭慨澶?}
```

**鍏抽敭缂洪櫡**: `avg_query_latency_us()`锛坈ore.rs:358-364锛夎鍙?`recent_latencies_us` 瀛楁锛屼絾璇ュ瓧娈?*浠庢湭琚啓鍏?*銆侴rep 鍏ㄩ」鐩‘璁わ細`recent_latencies_us` 鍙湪澹版槑銆佸垵濮嬪寲涓虹┖ Vec 鍜岃鍙栧鍑虹幇锛屾病鏈変换浣?`.push()` 璋冪敤銆俙post_search_feedback()` 娴嬮噺浜?`latency_us` 浣嗗彧浼犵粰 `feedback_query()` 鍜?`gptuner.feedback()`锛屼粠鏈瓨鍏?`recent_latencies_us`銆?
**缁撹**: `avg_query_latency_us()` 濮嬬粓杩斿洖榛樿鍊?500.0锛孏PTuner 鐨?`expected_latency_us` 棰勪及鍜?latency_spike 妫€娴嬩粛鍩轰簬鍥哄畾鍊笺€俙growth_rate` 涔熶粛涓虹‖缂栫爜 0銆傝繖鏄竴涓殣钘忕殑鏁版嵁绠￠亾鏂锛屼慨澶嶇湅璧锋潵鏈夋晥浣嗗疄闄呮棤鏁堛€?
---

### A27. SVFusion GPU/CPU/Disk 涓夊垎鏀唬鐮佸畬鍏ㄧ浉鍚岋紙鍋囨祦姘寸嚎锛?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 楂?
**浣嶇疆**: `src/storage/vector/svfusion/engine.rs:62-122` (batch_distance) + `engine.rs:254-288` (batch_search)

**瑁佸垽楠岃瘉**:

**batch_distance锛堢62-122琛岋級鈥?宸蹭慨澶?*锛屼笁涓垎鏀幇鍦ㄦ湁涓嶅悓瀹炵幇锛?```rust
Device::Gpu => {
    // GPU: 棰勮绠?q_norm_sq锛岀敤鐐圭Н鍏紡绠?L2 璺濈锛宐atch=64
    let q_norm_sq: f32 = query.iter().map(|x| x * x).sum();
    let dist = (q_norm_sq + v_norm_sq - 2.0 * dot).max(0.0).sqrt();
}
Device::Cpu => {
    // CPU: 璋冪敤閫氱敤 distance() 鍑芥暟锛堟敮鎸佷笉鍚屽害閲忥級锛宐atch=16
    results.push((id, distance(query, v, metric)));
}
Device::Disk => {
    // Disk: 鎵嬪姩閫愬厓绱?L2锛屾ā鎷熺鐩?I/O 妯″紡锛宐atch=4
    let mut dist = 0.0f32;
    for (q, vv) in query.iter().zip(v.iter()) { let d = *q - *vv; dist += d * d; }
    results.push((id, dist.sqrt()));
}
```

**batch_search锛堢254-288琛岋級鈥?鏈慨澶?*锛孋PU鍜孌isk鍒嗘敮浠ｇ爜浠嶇劧瀹屽叏鐩稿悓锛?```rust
Device::Gpu => {
    // ... distance(query, v, self.data.config.metric) ...
}
Device::Cpu | Device::Disk => {  // 鈫?涓や釜鍒嗘敮鍚堝苟锛屼唬鐮佸畬鍏ㄤ竴鑷?    // ... distance(query, v, self.data.config.metric) ...  // 涓?GPU 鍒嗘敮涔熷嚑涔庣浉鍚?}
```

**缁撹**: `batch_distance` 宸插尯鍒嗕笁鍒嗘敮锛屼絾 `batch_search` 鐨?`Cpu | Disk` 浠嶅悎骞跺湪涓€璧凤紝涓斾笌 `Gpu` 鍒嗘敮璺濈璁＄畻瀹屽叏鐩稿悓鈥斺€旀姤鍛婂師鏂囨槑纭寚鍑虹殑绗簩涓棶棰樼偣銆?
---

### A47. AdaptivePatternCache 瀹屽叏鏈鐢熶骇浠ｇ爜浣跨敤锛堟妯″潡锛?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 涓?
**浣嶇疆**: `src/storage/adaptive_cache.rs`

**瑁佸垽楠岃瘉**:
- `AdaptivePatternCache` 缁撴瀯浣撳凡涓嶅瓨鍦紝妯″潡琚噸鏋勪负 `QueryTracker` / `CacheRecommendation`
- `QueryTracker.track()` **宸茶璋冪敤**锛歚result_cache.rs:41-43`锛坈ache get 鍛戒腑鏃讹級鍜?`result_cache.rs:54-56`锛坈ache put 鏈懡涓椂锛?- 浣?`cache_recommendations()` 鍑芥暟锛坄result_cache.rs:98`锛?*浠庢湭琚换浣曚唬鐮佽皟鐢?* 鈥?绛栫暐鎺ㄨ崘缁撴灉鏃犱汉娑堣垂

**缁撹**: 鏌ヨ妯″紡杩借釜宸叉帴鍏ワ紝浣嗚嚜閫傚簲绛栫暐鍒囨崲浠嶆湭鐢熸晥銆?
---

### A51. 鍙岄噸 Sm4Cipher 瀹炵幇锛堜唬鐮侀噸澶嶏級 鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 浣?
**浣嶇疆**:
- `src/crypto/sm4.rs:84` 鈥?`pub struct Sm4Cipher { rk: [u32; 32] }` 浠嶅瓨鍦紙绾?Rust 瀹炵幇锛?- `src/storage/sm4_encrypt.rs:51` 鈥?`pub struct Sm4Cipher { key: Sm4Key }` 浠嶅瓨鍦紙澶栭儴 crate 瀹炵幇锛?
**瑁佸垽楠岃瘉**:
- `sm4_encrypt.rs:16-35` 鈥?娣诲姞浜嗚缁嗘敞閲婅В閲婁负浣曚繚鐣欏弻瀹炵幇锛圓PI 绛惧悕/瀛楁涓嶅悓锛屼笉鍙洿鎺ュ悎骞讹級
- 浠ｇ爜閲嶅浠嶇劧瀛樺湪锛屽彧鏄坊鍔犱簡鏂囨。璇存槑

**缁撹**: 浠呮坊鍔犳枃妗ｆ敞閲婏紝鏍规湰闂锛堜唬鐮侀噸澶嶏級鏈В鍐炽€?
---

### A57. SM9 鏁板瓧绛惧悕瀹屽叏鏈鐢熶骇浠ｇ爜浣跨敤锛堟妯″潡锛?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 浣?
**浣嶇疆**: `src/crypto/sm9/sign.rs`

**瑁佸垽楠岃瘉**:
- `guard.rs:169-178` 鈥?鏆撮湶 `sm9_sign()` 鏂规硶锛岃皟鐢?`Sm9Signature::sign()`
- `guard.rs:181-208` 鈥?鏆撮湶 `sm9_verify()` 鏂规硶锛岃皟鐢?`Sm9Signature::verify()`
- **浣?*: 鎼滅储 `.sm9_sign(` 鍜?`.sm9_verify(` 鍦ㄦ暣涓」鐩腑**闆剁敓浜ц皟鐢?*
- SM9 瀵嗛挜灏佽 (wrap/unwrap) 閫氳繃 `gmcrypto_provider.rs` 鏄浣跨敤鐨?
**缁撹**: SM9 绛惧悕鎺ュ彛宸叉毚闇插湪 CryptoGuard 涓婏紙涓嶅啀鏄畬鍏ㄥ绔嬬殑姝讳唬鐮侊級锛屼絾绛惧悕/楠岀鎿嶄綔鍦ㄧ敓浜т腑浠嶄粠鏈璋冪敤銆?
---

### A63. 浜嬪姟鏃犻殧绂绘€р€斺€擝egin 鍙敞鍐?ID锛屽啓鎿嶄綔涓嶇紦鍐?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 楂?
**浣嶇疆**: `src/executor/transaction.rs:40` + `src/storage/bitcask_backend/backend_impl.rs:165-262`

**瑁佸垽楠岃瘉**:
瀛樺偍鍚庣 `begin/commit/rollback` 宸插疄鐜帮紝rollback 閫氳繃 snapshot 鎭㈠鏃у€硷細
```rust
// backend_impl.rs:229-258
for (key, bytes) in &txn.snapshot {
    // 鎭㈠鏃у€兼垨鍒犻櫎鎻掑叆琛?    self.engine.insert(table, &key_val.to_le_bytes(), bytes)?;
}
```

**浠嶆湭瑙ｅ喅鐨勯棶棰?*:
1. `transaction.rs:109-114` 鐨勮鍛婃槸**铏氬亣鐨?*锛氬０绉?褰撳墠鐗堟湰涓嶆敮鎸佽嚜鍔ㄥ洖婊氬凡鍐欏叆鐨勬暟鎹?锛屼絾瀹為檯 `backend_impl.rs` 鐨?rollback **纭疄**鎭㈠浜嗘棫鍊?2. 鎵ц鍣ㄥ眰鐨勫啓鎿嶄綔锛坄execute_update` 绛夛級閫氳繃 `StorageBackend` trait 璋冪敤 `update()`锛岃 trait 鏂规硶**涓嶆惡甯?`txn_id`**锛屽鑷存棤娉曞皢鍐欐搷浣滃叧鑱斿埌鐗瑰畾浜嬪姟

**缁撹**: 瀛樺偍灞?rollback 鏈哄埗宸插疄鐜帮紙鍗曚簨鍔″満鏅彲鐢級锛屼絾鎵ц鍣ㄥ眰闆嗘垚涓嶅畬鏁达紝涓旇鍛婃秷鎭笌瀹為檯琛屼负鐭涚浘銆?
---

### A64. Backup/Restore 鍙浠藉悜閲忔暟鎹紝涓嶅浠?entity 瀹氫箟鍜?KV 琛屾暟鎹?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 涓?
**浣嶇疆**: `src/executor/backup_ops.rs:79-89` (entity 澶囦唤) + `56` (KV flush)

**瑁佸垽楠岃瘉**:
Entity 瀹氫箟宸插浠藉埌 sidecar JSON锛?```rust
let entity_defs: Vec<crate::entity::EntityDef> = ...;
let entity_path = format!("{}.entities.json", path_str);
std::fs::write(&entity_path, json);
```

**鏈慨澶嶉儴鍒?*: KV 琛屾暟鎹?*浠嶄笉鍦ㄥ浠芥枃浠朵腑**銆備唬鐮佷粎璋冪敤 `self.storage.flush()` 灏?KV 鏁版嵁鍒风洏鍒?Bitcask 寮曟搸鑷韩鐨勬暟鎹枃浠讹紝澶囦唤鏂囦欢 `.pksb` 鍙惈鍚戦噺鏁版嵁銆傝法鏈哄櫒鎭㈠鏃?KV 鏁版嵁浼氫涪澶便€?
**缁撹**: Entity 瀹氫箟宸蹭慨澶嶏紱KV 琛屾暟鎹湭鐪熸鍖呭惈鍦ㄥ浠芥枃浠朵腑锛堜緷璧栧悓鏈哄紩鎿庢寔涔呭寲锛夈€?
---

### A68. LAI selectivity 浼扮畻鍏紡閿欒锛坄total / 1000`锛?鈿狅笍 閮ㄥ垎淇

**涓ラ噸搴?*: 涓?
**浣嶇疆**: `src/executor/dispatch_post.rs:40-45`

**瑁佸垽楠岃瘉**:
```rust
// A68: total 鏄繑鍥炶鏁拌€岄潪鍏ㄨ〃琛屾暟锛岀敤瀵规暟缂╂斁鏇夸唬鍥哄畾闄ゆ暟 1000
((t.max(1) as f32).ln() / 10.0).min(1.0)
```

鍘?BUG 鏄?`鍖归厤琛屾暟/1000`锛堝簲涓?`鍖归厤琛屾暟/鎬昏鏁癭锛夈€備慨澶嶅皢 `/1000` 鏇挎崲涓?`ln(t)/10.0`锛岃繖**浠嶇劧涓嶆槸姝ｇ‘鐨勯€夋嫨鎬у叕寮?*锛坄鍖归厤琛屾暟/鎬昏鏁癭锛夈€傚彧鏄竴涓笉鍚岀殑鍚彂寮忎及绠楋紝涓斿綋 `total` 鏄繑鍥炶鏁拌€岄潪鍏ㄨ〃琛屾暟鏃讹紝`ln` 缂╂斁娌℃湁鏄庣‘鐨勭粺璁″渚濇嵁銆?
**缁撹**: 鍘?`/1000` 鍏紡宸茬Щ闄わ紝浣嗘浛浠ｅ叕寮忎粛闈炴纭殑 selectivity 璁＄畻銆?
---
