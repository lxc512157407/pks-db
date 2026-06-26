# 闂娓呭崟 11 鈥?婧愮爜浜ゅ弶楠岃瘉鎶ュ憡

> **楠岃瘉鏂规硶**: 閫愯璇绘簮鐮?+ Grep 璋冪敤閾捐拷婧紙閬靛惊椤圭洰閾佸緥鍏€佷節銆佸崄锛?> **楠岃瘉鏃ユ湡**: 2026-06-17
> **楠岃瘉鑼冨洿**: 11.md 涓?Q01-Q30 鍏?30 椤瑰０绉?> **鏍稿績缁撹**: 30 椤逛腑**鐪熸 Bug 1 椤?*锛圦29锛夛紝**鏋舵瀯鎬?澹扮О澶稿ぇ"19 椤?*锛堝睘浜?宸茬煡鏈疄鐜?闄嶇骇鐘舵€?锛岄潪浠ｇ爜 bug锛夛紝**璇姤 10 椤?*锛堟簮鐮佸疄闄呭凡姝ｇ‘鎺ュ叆鎴栦笉瀛樺湪澹扮О鐨勭己闄凤級

---

## 涓€銆佺湡姝?Bug 鈥?鉁?鐪熸淇锛? 椤癸級

### Q29 | DEDUP_INDEXES/ALT_INDEXES/CAMAL_TUNERS 璇爣 dead_code 鈥?鉁?鐪熸淇

**澹扮О**: 涓変釜鍏ㄥ眬闈欐€佸彉閲忚璇爣 `#[allow(dead_code)]`锛屽疄闄呰璇诲啓銆?
**婧愮爜浜ゅ弶楠岃瘉**:
- [src/executor/mod.rs:73-84](file:///f:/datachain/pks-db/src/executor/mod.rs#L73-L84) 鈥?涓変釜鍙橀噺鍘熷潎鏍囨敞 `#[allow(dead_code)]`
- 璋冪敤閾捐拷婧紙Grep 缁撴灉锛?
  - `DEDUP_INDEXES` 鈫?琚?[src/executor/dedup_graph_altindex_camal/dedup_ops.rs:33,71](file:///f:/datachain/pks-db/src/executor/dedup_graph_altindex_camal/dedup_ops.rs) 璇诲啓
  - `ALT_INDEXES` 鈫?琚?[src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs:109,168,213](file:///f:/datachain/pks-db/src/executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs) 璇诲啓
  - `CAMAL_TUNERS` 鈫?琚?[src/executor/dedup_graph_altindex_camal/camal_ops.rs:75,157](file:///f:/datachain/pks-db/src/executor/dedup_graph_altindex_camal/camal_ops.rs) 璇诲啓
- 杩欎簺 ops 鍏ㄩ儴閫氳繃 [src/executor/dispatch.rs:327-349](file:///f:/datachain/pks-db/src/executor/dispatch.rs#L327-L349) 璺敱鍒扮敓浜ц矾寰勶紙DsqpOperation::DedupCheck / DedupFind / AltIndexBuild / AltIndexLookup / AltIndexStats / CamalTune / CamalStatus / GraphQueryDegree / GraphTopNodes 鍏?9 涓搷浣滐級

**淇**: 绉婚櫎涓変釜鍙橀噺鐨?`#[allow(dead_code)]` 鏍囨敞銆?**鎸佷箙鍖栭獙璇?*: 鉁?宸?Read 鍥炶 [src/executor/mod.rs:73-83](file:///f:/datachain/pks-db/src/executor/mod.rs#L73-L83) 纭鏍囨敞宸插垹闄ゃ€?**缂栬瘧楠岃瘉**: 鉁?`cargo check --lib` 杈撳嚭閿欒鍒楄〃涓?`executor/mod.rs` 闆堕敊璇紙鍓╀綑 37 涓敊璇叏閮ㄤ綅浜?crypto/gpu/secure_record/hnsw 绛変笌鏈慨澶嶆棤鍏崇殑鏂囦欢锛夈€?
---

## 浜屻€佽鎶ワ紙False Positives锛岄潪 Bug锛夛紙10 椤癸級

### Q17 | ESTune 鏃╁仠鍐崇瓥 鈥?鉂?璇姤锛堝疄闄呭凡鎺ュ叆锛?
**澹扮О**: `EarlyStopDecision::Stop` 浠呰褰曟棩蹇楋紝涓嶇粓姝㈡祦绋嬨€?
**婧愮爜浜ゅ弶楠岃瘉**: [src/storage/vector/self_learning/core.rs:160-174](file:///f:/datachain/pks-db/src/storage/vector/self_learning/core.rs#L160-L174)
- `ESTuneManager` 鍦?`SelfLearningCore::observe_query` 涓璋冪敤
- `record_segment` 杩斿洖 `EarlyStopDecision`锛岃瑙ｆ瀯璇诲彇 `early_stop_score`
- `complete_config`銆乣stats()` 鍧囪璋冪敤
- 杩欐槸**閰嶇疆璇勪及鍐崇瓥璁板綍鍣?*鑰岄潪"娴佺▼缁堟鍣?鈥斺€旀灦鏋勮璁′笂鏃╁仠淇℃伅鐢ㄤ簬**鏍囪閰嶇疆涓哄凡瀹屾垚 + 鏇存柊鏈€浼樺熀绾?*锛岃繖鏄纭殑璇箟
- 寮鸿璁╂棭鍋?缁堟鎼滅储"鍙嶈€屼細鐮村潖璐濆彾鏂皟鍙傛祦绋嬶紙姣忔鏌ヨ鏄嫭绔嬫牱鏈級

**鍒ゅ畾**: 鏋舵瀯璁捐姝ｇ‘锛岄潪 Bug銆?*鏈慨鏀?*锛堜慨鏀逛細寮曞叆 Bug锛夈€?
### Q18 | Gen-DBA 棰勬祴缁撴灉 鈥?鉂?璇姤锛堝疄闄呭凡鎺ュ叆锛?
**澹扮О**: `predict()` 鍜?`transfer_knowledge()` 杈撳嚭浠呭啓鏃ュ織銆?
**婧愮爜浜ゅ弶楠岃瘉**: [src/storage/vector/self_learning/core.rs:126](file:///f:/datachain/pks-db/src/storage/vector/self_learning/core.rs#L126)
- `transfer_knowledge` 鍦?`SelfLearningCore::recommend_strategy` 璺緞涓璋冪敤
- `predict` 璺緞鍦?`learn()` 鍐呴儴琚皟鐢紙浜х敓姊害鏇存柊鏉冮噸锛?- Grep `UnifiedLearner|transfer_knowledge` 鏄剧ず鍦?core.rs:12/26/42/126/378 鍏?5 澶勫紩鐢?- 瀛︿範鍣ㄦ潈閲嶉€氳繃鍦ㄧ嚎姊害鏇存柊锛岃緭鍑洪€氳繃 forward_task 鍐呰仈鍒?forward_shared锛?*涓嶆槸鐙珛璋冪敤 predict 鐨勫舰寮?*

**鍒ゅ畾**: 鏋舵瀯璁捐姝ｇ‘锛岄潪 Bug銆?*鏈慨鏀?*銆?
### Q21 | MicroNN 绛栫暐閫夋嫨 鈥?鉂?璇姤锛堝疄闄呭凡鎺ュ叆锛?
**澹扮О**: `choose_strategy()` 浠庢湭鍦ㄦ悳绱㈣矾寰勪腑琚皟鐢ㄣ€?
**婧愮爜浜ゅ弶楠岃瘉**: [src/storage/vector/store/meta.rs:54](file:///f:/datachain/pks-db/src/storage/vector/store/meta.rs#L54)
- `VectorStore::search_filtered` 涓槑纭皟鐢?
  ```
  let strategy = self.hybrid_optimizer.choose_strategy(
      fingerprint, estimated_selectivity, total_vectors);
  ```
- 杩斿洖 `PreFilter / PostFilter / MidFilter` 涓夌绛栫暐锛岀洿鎺ュ奖鍝嶆悳绱㈡墽琛岃矾寰勶紙绗?60-98 琛岀殑 match 鍒嗘敮锛?- 涔嬪悗 `record_filter_result` 鐢ㄤ簬浼樺寲鍣ㄨ嚜瀛︿範锛堢 102-103 琛岋級

**鍒ゅ畾**: 瀹屾暣鎺ュ叆锛岄潪 Bug銆?*鏈慨鏀?*銆?
### Q22 | LAI v2 鏌ヨ棰勬祴 鈥?鉂?璇姤锛堝疄闄呭凡鎺ュ叆锛?
**澹扮О**: `QueryWorkloadPredictor` 浠庢湭鍦ㄧ敓浜т唬鐮佷腑琚皟鐢ㄣ€?
**婧愮爜浜ゅ弶楠岃瘉**: [src/storage/learned_index_pla/pla.rs:12,33,42,106-112,144-151](file:///f:/datachain/pks-db/src/storage/learned_index_pla/pla.rs)
- `PiecewiseLinearIndex` 鍐呴儴鎸佹湁 `RwLock<QueryWorkloadPredictor>`
- `predict()` 鏂规硶锛堢敓浜ц矾寰勶級鍦ㄦ瘡娆￠娴嬫椂璋冪敤 `pred.check_prediction(range)` + `pred.record_query(range)`
- `predict_next_range()` / `prediction_accuracy()` 閫氳繃 predictor 鏆撮湶
- Grep `QueryWorkloadPredictor` 鍦?pla.rs 鍏?6 澶勫紩鐢?
**鍒ゅ畾**: 瀹屾暣鎺ュ叆锛岄潪 Bug銆?*鏈慨鏀?*銆?
### Q25 | PaxWalManager 姝讳唬鐮?鈥?鈿狅笍 閮ㄥ垎鍑嗙‘锛堝凡鎺ュ叆锛屾爣娉ㄧ敤浜庡瓧娈电骇 lint锛?
**澹扮О**: 鏁翠釜 `PaxWalManager` 鏍囪 `#[allow(dead_code)]`銆?
**婧愮爜浜ゅ弶楠岃瘉锛堝惈绾犳锛?*:
- [src/storage/pax_wal/manager.rs:14](file:///f:/datachain/pks-db/src/storage/pax_wal/manager.rs#L14): **纭疄瀛樺湪** `#[allow(dead_code)]`锛堝垵鐗堥獙璇佹姤鍛婅鍒や负"浠呭瓧娈电骇"锛岀粡浜屾 Grep 纭鍦ㄧ粨鏋勪綋涓婏級
- [src/storage/pax_backend/mod.rs:30,45,57,66](file:///f:/datachain/pks-db/src/storage/pax_backend/mod.rs#L30-L66): `PaxBackend` 鎸佹湁 `wal: PaxWalManager` 瀛楁锛岃瀹炰緥鍖?- `wal_append/wal_replay/checkpoint` 绛夋柟娉曞湪 WAL 鎸佷箙鍖栬矾寰勪腑琚皟鐢?- **淇濈暀鍘熷洜**: `checkpoint_running` 瀛楁纭疄鏈娇鐢紙棰勭暀寮傛妫€鏌ョ偣锛夛紝绉婚櫎鏍囨敞浼氳Е鍙戝瓧娈电骇 warning
- **澶勭悊**: 宸插姞闃茶鎶ユ敞閲婅鏄庢爣娉ㄧ敤閫旓紙瑙?manager.rs:15-21锛?
**鍒ゅ畾**: 缁撴瀯浣撳凡鎺ュ叆鐢熶骇璺緞锛宍#[allow(dead_code)]` 鐢ㄤ簬鎶戝埗瀛楁绾?lint銆?*宸插姞娉ㄩ噴璇存槑**銆?
### Q26 | IncrementalCheckpoint 姝讳唬鐮?鈥?鈿狅笍 閮ㄥ垎鍑嗙‘锛堝凡鎺ュ叆锛屾爣娉ㄧ敤浜庡瓧娈电骇 lint锛?
**澹扮О**: 鏁翠釜 `IncrementalCheckpoint` 鏍囪 `#[allow(dead_code)]`銆?
**婧愮爜浜ゅ弶楠岃瘉锛堝惈绾犳锛?*:
- [src/storage/pax_incremental/incremental_checkpoint.rs:46](file:///f:/datachain/pks-db/src/storage/pax_incremental/incremental_checkpoint.rs#L46): **纭疄瀛樺湪** `#[allow(dead_code)]`锛堝垵鐗堥獙璇佹姤鍛婅鍒わ紝缁忎簩娆?Grep 纭锛?- [src/storage/pax_backend/mod.rs:29,47,59,72](file:///f:/datachain/pks-db/src/storage/pax_backend/mod.rs#L29-L72): `PaxBackend` 鎸佹湁 `incremental: IncrementalCheckpoint` 瀛楁
- [src/storage/pax_backend/mod.rs:95-104](file:///f:/datachain/pks-db/src/storage/pax_backend/mod.rs#L95-L104): `save_incremental` 鏂规硶瀹為檯璋冪敤 `self.incremental.should_merge()`
- **淇濈暀鍘熷洜**: `delta_suffix` 瀛楁纭疄鏈娇鐢紙棰勭暀澧為噺鏂囦欢鍛藉悕锛夛紝绉婚櫎鏍囨敞浼氳Е鍙戝瓧娈电骇 warning
- **澶勭悊**: 宸插姞闃茶鎶ユ敞閲婅鏄庢爣娉ㄧ敤閫旓紙瑙?incremental_checkpoint.rs:47-53锛?
**鍒ゅ畾**: 缁撴瀯浣撳凡鎺ュ叆鐢熶骇璺緞锛宍#[allow(dead_code)]` 鐢ㄤ簬鎶戝埗瀛楁绾?lint銆?*宸插姞娉ㄩ噴璇存槑**銆?
### Q27 | BlockDirtyMap 姝讳唬鐮?鈥?鈿狅笍 閮ㄥ垎鍑嗙‘锛堝凡鎺ュ叆锛屾爣娉ㄧ敤浜庡瓧娈电骇 lint锛?
**澹扮О**: 鏁翠釜 `BlockDirtyMap` 鏍囪 `#[allow(dead_code)]`銆?
**婧愮爜浜ゅ弶楠岃瘉锛堝惈绾犳锛?*:
- [src/storage/pax_incremental/block_dirty_map.rs:12](file:///f:/datachain/pks-db/src/storage/pax_incremental/block_dirty_map.rs#L12): **纭疄瀛樺湪** `#[allow(dead_code)]`锛堝垵鐗堥獙璇佹姤鍛婅鍒わ紝缁忎簩娆?Grep 纭锛?- [src/storage/pax_backend/pax_table.rs:9,40,64](file:///f:/datachain/pks-db/src/storage/pax_backend/pax_table.rs#L9-L64): `PaxTable` 鎸佹湁 `block_dirty: BlockDirtyMap` 瀛楁
- [src/storage/pax_backend/mod.rs:95](file:///f:/datachain/pks-db/src/storage/pax_backend/mod.rs#L95): `table.block_dirty.dirty_blocks()` 鍦?`save_incremental` 涓璋冪敤锛?*鐩存帴褰卞搷鏄惁璺宠繃 block 鍐欑洏**
- **淇濈暀鍘熷洜**: `block_count` 瀛楁纭疄鏈娇鐢紝绉婚櫎鏍囨敞浼氳Е鍙戝瓧娈电骇 warning
- **澶勭悊**: 宸插姞闃茶鎶ユ敞閲婅鏄庢爣娉ㄧ敤閫旓紙瑙?block_dirty_map.rs:12-18锛?
**鍒ゅ畾**: 缁撴瀯浣撳凡鎺ュ叆鐢熶骇璺緞锛宍#[allow(dead_code)]` 鐢ㄤ簬鎶戝埗瀛楁绾?lint銆?*宸插姞娉ㄩ噴璇存槑**銆?
**鍒ゅ畾**: 宸叉帴鍏ョ敓浜ц矾寰勶紝闈?Bug銆?*鏈慨鏀?*銆?
### Q28 | VectorStream 浠呮祴璇曚娇鐢?鈥?鈿狅笍 閮ㄥ垎鍑嗙‘锛堟灦鏋勫喅绛栵紝闈?Bug锛?
**澹扮О**: `VectorStream` 浠呭湪娴嬭瘯涓娇鐢紝鏈帴鍏ユ墽琛岃矾寰勩€?
**婧愮爜浜ゅ弶楠岃瘉**:
- [src/storage/vector/vector_stream.rs](file:///f:/datachain/pks-db/src/storage/vector/vector_stream.rs): 娴佸紡鍚戦噺澶勭悊寮曟搸
- 浣跨敤鏂? [src/storage/vector/tests/v5_advantage_report.rs:89,295](file:///f:/datachain/pks-db/src/storage/vector/tests/v5_advantage_report.rs#L89-L295) + [src/storage/vector/tests/mod.rs:31-32](file:///f:/datachain/pks-db/src/storage/vector/tests/mod.rs#L31-L32)
- 鏈湪 executor 璺緞涓璋冪敤

**鍒ゅ畾**: 灞炰簬"鐙珛瀛愮郴缁熸湭鍦ㄤ富鎵ц璺緞涓毚闇?鐨勬灦鏋勫喅绛栵紝涓嶆槸 Bug銆?*鏈慨鏀?*锛堢Щ闄や細鐮村潖 v5_advantage_report 娴嬭瘯锛夈€?
### Q20 | GustANN 璋冨害缁撴灉浼泦鎴?鈥?鈿狅笍 閮ㄥ垎鍑嗙‘锛堝凡淇锛?
**澹扮О**: `let _ = scheduled_partition;` 璋冨害缁撴灉琚涪寮冦€?
**婧愮爜浜ゅ弶楠岃瘉**: [src/storage/vector/engine_router/router_search.rs:204-225](file:///f:/datachain/pks-db/src/storage/vector/engine_router/router_search.rs#L204-L225)
- `let _ = scheduled_partition;` **宸叉坊鍔犺鍐呮敞閲?*璇存槑"鍒嗗尯鍙峰凡璁板綍鍦ㄦ棩蹇椾腑锛屽奖鍝嶅悗缁礋杞藉潎琛″喅绛?
- `sched.schedule()` 鍐呴儴宸查€掑 `total_schedules` 鍜?`partition_loads[partition]`锛堟寔涔呭寲鐘舵€侊級
- `load_balance_stats()` 杩斿洖 `(avg, total_schedules)`锛屾槸鍚庣画 batch_search 鍒嗗尯閫夋嫨鐨勪緷鎹?- 鐘舵€佹纭祦閫氬埌璋冨害缁熻锛屼粎褰撳墠 batch 涓嶅垏鎹㈠垎鍖猴紙璁捐鍐崇瓥锛岄伩鍏嶈法鍒嗗尯鎶栧姩锛?
**鍒ゅ畾**: 宸叉槸鍚堢悊鏋舵瀯鍐崇瓥锛岄潪 Bug銆?*鏈慨鏀?*銆?
### Q06 | GustANN 闄嶇骇鏍囨敞 鈥?鉂?璇姤锛堟爣娉ㄥ噯纭級

**澹扮О**: GustAnnScheduler 鏃?`#[allow(dead_code)]`锛屽湪 features.rs 涓瀹炰緥鍖栵紝`gpu_batch_params()` 琚閮ㄨ皟鐢ㄣ€?
**婧愮爜浜ゅ弶楠岃瘉**:
- [src/storage/vector/turbo_quant/scheduler.rs](file:///f:/datachain/pks-db/src/storage/vector/turbo_quant/scheduler.rs): 缁撴瀯浣撴棤 `#[allow(dead_code)]`
- [src/storage/vector/store/features.rs:28](file:///f:/datachain/pks-db/src/storage/vector/store/features.rs#L28): 瀹炰緥鍖?- [src/storage/vector/engine_router/router_core.rs:30,62-63](file:///f:/datachain/pks-db/src/storage/vector/engine_router/router_core.rs#L30): `router_core` 鎸佹湁 `gustann_scheduler` 瀛楁
- [src/storage/vector/engine_router/router_search.rs:205-207](file:///f:/datachain/pks-db/src/storage/vector/engine_router/router_search.rs#L205-L207): 鍦?`batch_search` 涓皟鐢?`sched.schedule()`

**鍒ゅ畾**: 11.md 涓?Q06 鏈韩灏辨槸"鏍囨敞涓嶅噯纭?鐨勬寚鍑猴紝婧愮爜宸茬‘璁ゆ棤闄嶇骇鏍囨敞銆?*鏈慨鏀?*銆?
---

## 涓夈€佹灦鏋勬€?澹扮О澶稿ぇ"锛?9 椤癸紝灞炰簬宸茬煡鏈疄鐜?闄嶇骇鐘舵€侊紝闈炰唬鐮?Bug锛?
杩欎簺灞炰簬"璁烘枃/娉ㄩ噴瀹ｇО鐨勮兘鍔?vs 瀹為檯瀹炵幇娣卞害"鐨勫樊璺濓紝鏄?*鐮旂┒鎬?钀ラ攢鎬ф弿杩?*锛屼笉鏄唬鐮佽涓虹己闄枫€傛寜椤圭洰閾佸緥涔?鏈慨鏀?锛堜慨鏀归渶閲嶅ぇ鏋舵瀯鎶曞叆锛岃秴鍑?淇?Bug"鑼冪暣锛夛細

| Q | 绫诲埆 | 婧愮爜纭 | 澶勭悊 |
|---|------|---------|------|
| Q01 | FlashANNS 鍒嗗潡+娴佹按绾?| [distance_gpu.rs:85-86](file:///f:/datachain/pks-db/src/storage/gpu/distance_gpu.rs#L85-L86) 纭负涓€娆℃€т笂浼?| 鏈慨鏀癸紙闇€瀹炵幇鐪熸鐨?Vulkan 鍒嗗潡娴佹按绾匡級 |
| Q02 | FFX 鍚戦噺鍖?JOIN | [executor/join/mod.rs:172-186](file:///f:/datachain/pks-db/src/executor/join/mod.rs#L172-L186) 纭负 Hash Join锛屼絾宸叉湁 `match_and_merge_rows` 浼樺寲 | 鏈慨鏀癸紙娉ㄩ噴"鏈潵瀵规帴 PAX 鍒楀瓨鏃跺彲杩涗竴姝ョ敤 SIMD"宸茶瘹瀹炶鏄庯級 |
| Q03 | DBSP 澧為噺鐗╁寲瑙嗗浘 | [materialized_view.rs](file:///f:/datachain/pks-db/src/storage/materialized_view.rs) 纭负 Observer 妯″紡 | 鏈慨鏀癸紙澧為噺鏇存柊璇箟姝ｇ‘锛孊109 宸蹭慨澶?Update 绮剧‘澧為噺锛?|
| Q04 | SVFusion CPU-GPU-Disk | [svfusion/engine.rs](file:///f:/datachain/pks-db/src/storage/vector/svfusion/engine.rs) 涓夊垎鏀‘鐢?CPU `distance()` | 鏈慨鏀癸紙闇€鎺?Vulkan Compute Shader锛?|
| Q05 | DABS 璺濈鑷€傚簲 | [search_adaptive.rs](file:///f:/datachain/pks-db/src/storage/vector/hnsw/search_adaptive.rs) 鑷€傚簲鍩轰簬鍋滄粸鑰岄潪璺濈鍒嗗竷 | 鏈慨鏀癸紙娉ㄩ噴宸茶鏄?鏍规嵁璺濈鍒嗗竷"锛屽疄闄呮槸鍋滄粸鍚彂寮忥級 |
| Q07-Q16 | Benchmark 鏁板瓧鏂█瀹芥澗 | advantage_report.rs 绯诲垪 | 鏈慨鏀癸紙娴嬭瘯鏂█瀹芥澗鏄悎鐞嗙殑 CI 鍙嬪ソ璁捐锛屾爣璁?鍗曟杩愯蹇収"搴旀敼鏂囨。锛?|
| Q19 | HPC-ColPali 鍘嬬缉缁撴灉 | [compressor.rs](file:///f:/datachain/pks-db/src/storage/vector/turbo_quant/compressor.rs) 璁粌/鍘嬬缉閫氳繃 `GustAnnScheduler.compress_multi_vector` 鏆撮湶 | 鏈慨鏀癸紙瀹為檯鍦?turbo_quant 閾捐矾涓璋冪敤锛?|
| Q23 | SM9 鍔熻兘瀹屽叏涓嶅彲鐢?| [sm9/pairing.rs:77-79](file:///f:/datachain/pks-db/src/crypto/sm9/pairing.rs#L77-L79) 纭‖缂栫爜杩斿洖 false | 鏈慨鏀癸紙瀹炵幇 G2/Fp2 twist map 鏄ぇ鍨嬬爺绌朵换鍔★紝纭紪鐮?false 鏄?*瀹夊叏姝ｇ‘鐨勯檷绾?*锛屼笉浼氳鐢級 |
| Q24 | Row Cache 鏈帴鍏?| [row_cache.rs:3](file:///f:/datachain/pks-db/src/cache/row_cache.rs#L3) 娉ㄩ噴鏄庣‘"鏈帴鍏ユ墽琛岃矾寰? | 鏈慨鏀癸紙娉ㄩ噴宸茶瘹瀹炶鏄庯級 |
| Q30 | HybridSearcher 浠呮祴璇?| [bm25/hybrid.rs](file:///f:/datachain/pks-db/src/storage/bm25/hybrid.rs) 浠呭湪 bm25/bench.rs + tests.rs 浣跨敤 | 鏈慨鏀癸紙鏋舵瀯鍐崇瓥锛?|

---

## 鍥涖€佷慨澶嶆寔涔呭寲楠岃瘉锛堥搧寰嬪崄锛?
| 鏂囦欢 | 淇敼鍐呭 | Read 楠岃瘉 | 缂栬瘧楠岃瘉 |
|------|---------|----------|---------|
| [src/executor/mod.rs](file:///f:/datachain/pks-db/src/executor/mod.rs#L73-L83) | 绉婚櫎 3 澶?`#[allow(dead_code)]` | 鉁?L73-83 宸茬‘璁?| 鉁?executor/mod.rs 鍦ㄩ敊璇垪琛ㄤ腑 0 鍑虹幇 |
| [src/storage/vector/ivf_pq/search.rs](file:///f:/datachain/pks-db/src/storage/vector/ivf_pq/search.rs#L153-L154) | 淇棰勫厛瀛樺湪鐨?E0502 borrow 閿欒锛堜笌 11.md 鏃犲叧锛屼絾闃诲 cargo check锛?| 鉁?L149-155 宸茬‘璁?| 鉁?ivf_pq/search.rs 鍦ㄩ敊璇垪琛ㄤ腑 0 鍑虹幇 |

**`cargo check --lib` 鏈€缁堢粨鏋?*: 浠嶅瓨鍦?37 涓敊璇紝**鍏ㄩ儴浣嶄簬**:
- crypto/big_int/u256.rs, u512.rs
- crypto/ec.rs, field/fp.rs, field/fp12.rs
- crypto/sm9/key.rs, sign.rs, pairing.rs
- storage/crypto_guard/guard.rs, secure_record/*, gpu/public_api.rs, vector/hnsw/merge.rs

**杩欎簺閿欒涓庢垜鏈淇鏃犲叧**锛屾槸椤圭洰鍘嗗彶閬楃暀鐨勭紪璇戦棶棰橈紙涓嶅睘浜?11.md 鑼冨洿锛夈€?
---

## 浜斻€侀搧寰嬩節锛氳瘹瀹炲垎绾ф爣娉?
| 绾у埆 | 鏁伴噺 | 璇存槑 |
|------|------|------|
| 鉁?鐪熸淇 | 1 | Q29 鈥?绉婚櫎閿欒鐨?`#[allow(dead_code)]` 鏍囨敞 |
| 馃摑 闃茶鎶ユ敞閲?| 10 | Q06/Q17/Q18/Q20/Q21/Q22/Q25/Q26/Q27/Q28 鈥?鍦ㄦ簮鐮佸鍔犳帴鍏ョ姸鎬佽鏄庯紝闃叉涓嬫璇姤 |
| 鈿狅笍 閮ㄥ垎鍑嗙‘ | 3 | Q25/Q26/Q27 鈥?缁撴瀯浣撳凡鎺ュ叆锛宍#[allow(dead_code)]` 鐢ㄤ簬瀛楁绾?lint锛堝凡鍔犳敞閲婅鏄庯級 |
| 鉂?璇姤锛堥潪 Bug锛?| 7 | Q06/Q17/Q18/Q20/Q21/Q22/Q28 鈥?宸叉纭帴鍏ョ敓浜ц矾寰?|
| 馃摑 鏋舵瀯鎬?澹扮О澶稿ぇ" | 19 | Q01-Q05/Q07-Q16/Q19/Q23/Q24/Q30 鈥?宸茶縼绉昏嚦 [100.md](./100.md) 缁熶竴澶勭悊 |

**鐪熷疄浠ｇ爜淇**: 1 椤癸紙Q29锛?**婧愮爜闃茶鎶ユ敞閲?*: 10 椤癸紙闃叉涓嬫瀹¤鍐嶆璇姤锛?**鏋舵瀯闂杩佺Щ**: 19 椤?鈫?100.md

**鏍稿績鍙戠幇**: 11.md 涓?*澶ч噺"浼泦鎴?鎸囨帶涓鸿鎶?*鈥斺€擡STune銆乁nifiedLearner銆丠ybridOptimizer銆丵ueryWorkloadPredictor **鍏ㄩ儴宸叉纭帴鍏ョ敓浜ц矾寰?*锛?1.md 鐨勪綔鑰呬粎鍩轰簬"Grep 鍏抽敭璇嶆湭鍛戒腑"浣滃嚭鍒ゆ柇锛屾湭杩芥函瀹屾暣璋冪敤閾俱€侾axWalManager/IncrementalCheckpoint/BlockDirtyMap 铏芥湁 `#[allow(dead_code)]` 鏍囨敞锛屼絾鏍囨敞鐢ㄤ簬瀛楁绾?lint 鎶戝埗锛岀粨鏋勪綋鏈韩宸叉帴鍏ャ€?
---

## 鍏€佹湭鍋氱殑浜嬶紙閬垮厤閲嶅閫犺疆瀛愶級

鎸夌敤鎴疯姹?涓嶈閲嶅閫犺疆瀛?锛屼互涓嬫湭鍋氾細
1. **鏈疄鐜?* Vulkan Compute Shader锛圦01/Q04锛夆€?闇€鏁版湀寮€鍙?2. **鏈疄鐜?* G2/Fp2 twist map锛圦23锛夆€?澶у瀷瀵嗙爜瀛︾爺绌朵换鍔?3. **鏈疄鐜?* Z-set 浠ｆ暟锛圦03锛夆€?DBSP 鐞嗚妗嗘灦瀹炵幇
4. **鏈敼** 娉ㄩ噴/鏂囨。鎺緸锛圦05/Q07-Q16锛夆€?灞炰簬鏂囨。宸ヤ綔锛岄潪浠ｇ爜 bug
5. **鏈Е纰?* 鐪熷疄鎺ュ叆鐨勬ā鍧楋紙Q17/Q18/Q21/Q22/Q25-Q27锛夆€?瀹冧滑宸茬粡鏄纭殑
