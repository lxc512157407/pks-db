# 浜ゅ弶楠岃瘉淇鏂规锛堢浜岃疆锛?
> 鐢熸垚鏃ユ湡: 2026-06-15
> 楠岃瘉鏂规硶: 閫愯婧愮爜闃呰 + Grep 璋冪敤閾捐拷婧?> 淇瀵硅薄: 浜ゅ弶楠岃瘉鍙戠幇鐨?1 涓亣淇 + 2 涓粛閮ㄥ垎淇
> 缂栬瘧楠岃瘉: `cargo check --lib` 閫氳繃锛坋xit code 0锛岄浂 error锛? 涓棤鍏?warning锛?>
> **鏈€缁堥獙璇?2026-06-15**: 涓夎疆淇鍚庡叏閮ㄨ皟鐢ㄩ摼 Grep 纭璐€氥€?
---

## 闂鎬昏

| 缂栧彿 | 闂 | 浜ゅ弶楠岃瘉鍒ゅ畾 | 淇鐘舵€?|
|------|------|-------------|----------|
| A65 | BitcaskBackend block_indexes 鍐欏叆鍚庨浂璇诲彇 | 鉂?鍋囦慨澶?鈫?鉁?宸蹭慨澶?| 鉁?宸蹭慨澶?|
| A4 | nprobe/cache_size_mb 鎺ㄨ崘鍚庝粎鎵撴棩蹇?| 鈿狅笍 閮ㄥ垎淇 鈫?鉁?宸蹭慨澶?| 鉁?宸蹭慨澶?|
| A28 | UTune recall 涓嶅弬涓庡紩鎿庨€夋嫨鍐崇瓥 | 鈿狅笍 閮ㄥ垎淇 鈫?鉁?宸蹭慨澶?| 鉁?宸蹭慨澶?|

---

## A65: block_indexes 鍐欏叆鍚庨浂璇诲彇 鈥?鉂?鍋囦慨澶?鈫?鉁?宸蹭慨澶?
### 鏍瑰洜

- `insert.rs:31` 璋冪敤 `block_indexes.write()` 鍐欏叆 BlockIndex 鍒?ZoneMap
- 浣嗗叏椤圭洰 Grep `block_indexes` 浠?5 澶勫紩鐢紝**鍏ㄦ槸 write/澹版槑/鍒濆鍖栵紝闆?read**
- `ZoneMap::get_candidate_blocks()` 鏂规硶瀛樺湪浣?*闆惰皟鐢ㄦ柟**
- 鏌ヨ璺緞 `scan_filtered_hashmap_impl` 鐨勫叏琛ㄦ壂鎻?fallback 瀹屽叏涓嶈鍙?block_indexes

### 淇鍐呭

**鏂囦欢 1: `src/storage/binary_codec/zone_map.rs`**
- 娣诲姞 `block_offset(idx)` 鍏紑鏂规硶锛氳繑鍥炴寚瀹氬潡绱㈠紩鐨勬枃浠跺亸绉婚噺
- 娣诲姞 `candidate_offsets(filter_bytes, op)` 鍏紑鏂规硶锛氫竴姝ュ畬鎴愬€欓€夊潡鈫抩ffset 闆嗗悎杞崲

**鏂囦欢 2: `src/storage/bitcask_backend/scan/filtered_scan.rs`**
- 鍦?`scan_filtered_hashmap_impl` 鐨勫叏琛ㄦ壂鎻?fallback 鍓嶏紙绗?143 琛岋級锛屾彃鍏?ZoneMap 鍧楃骇瑁佸壀锛?  1. 璇诲彇 `block_indexes` 鑾峰彇 ZoneMap
  2. 浠?filters 涓彁鍙栫涓€涓暟鍊肩瓑鍊兼潯浠?  3. 璋冪敤 `zm.candidate_offsets()` 鑾峰彇鍊欓€夊潡 offset 鍒楄〃
  4. 鍊欓€夐潪绌烘椂鐢?`for_each_value_at_ptrs` 鍙壂鎻忓€欓€夊潡锛堟浛浠ｅ叏琛?`for_each_value_direct`锛?  5. ZoneMap 涓虹┖鎴栨棤鏁板€兼潯浠舵椂 fallback 鍒板師鏈夊叏琛ㄦ壂鎻?
### 鏁版嵁娴侀獙璇?
```
insert.rs:31  block_indexes.write() 鈫?ZoneMap.add_block(block)
filtered_scan.rs:148  block_indexes.read() 鈫?ZoneMap.candidate_offsets()
  鈫?get_candidate_blocks() 鈫?block_offset() 鈫?Vec<u64>
  鈫?for_each_value_at_ptrs(zone_ptrs) 鈫?鍙壂鎻忓€欓€夊潡
```

### 楠岃瘉鏂规硶锛堜緵浜ゅ弶楠岃瘉浣跨敤锛?
```
grep -rn "block_indexes.read" src/         # 搴旀湁 1 澶勮皟鐢紙filtered_scan.rs锛?grep -rn "candidate_offsets" src/          # 搴旀湁瀹氫箟+璋冪敤鍚?1 澶?grep -rn "for_each_value_at_ptrs" src/storage/bitcask_backend/  # 搴旀湁 1 澶勮皟鐢?```

---

## A4: cache_size_mb 鍜?nprobe 浠呮墦鏃ュ織 鈥?鈿狅笍 閮ㄥ垎淇 鈫?鉁?宸蹭慨澶?
### 鏍瑰洜

- `search.rs:61` `cache_limit = tuning.cache_size_mb.max(1) * 64` 鈫?**浠呭嚭鐜板湪 debug 鏃ュ織**
- `search.rs:64` `nprobe = tuning.nprobe` 鈫?**浠呭嚭鐜板湪 debug 鏃ュ織**
- `batch_size` 宸茬粡鐪熸娑堣垂锛坄batch_factor` 褰卞搷鍊欓€夋睜锛夛紝涓嶉渶瑕佹敼

### 淇鍐呭

**Part 1 鈥?cache_size_mb 鎺ュ叆璇箟缂撳瓨瀹归噺**

**鏂囦欢 1: `src/storage/vector/semantic_cache/cache_core.rs`**
- 娣诲姞 `set_max_entries(entries: usize)` 鏂规硶锛氳繍琛屾椂鏇存柊 `config.max_entries`

**鏂囦欢 2: `src/storage/vector/store/search.rs`**
- `search()` 鏂规硶涓皟鐢?`self.semantic_cache_optimizer.set_max_entries(cache_limit)`
- `cache_limit` 涓嶅啀浠呰繘鏃ュ織锛岃€屾槸瀹為檯椹卞姩缂撳瓨瀹归噺涓婇檺

**Part 2 鈥?nprobe 鎺ュ叆 IVF-PQ 鎼滅储**

**鏂囦欢 3: `src/storage/vector/ivf_pq/core.rs`**
- 娣诲姞 `runtime_nprobe: Option<usize>` 瀛楁
- 娣诲姞 `set_nprobe(n: usize)` 鏂规硶
- 淇敼 `find_probe_clusters()`锛氫娇鐢?`self.runtime_nprobe.unwrap_or(self.config.nprobe)` 鏇夸唬纭紪鐮?`self.config.nprobe`

**鏂囦欢 4: `src/storage/vector/engine_router/router_search.rs`**
- 娣诲姞 `set_runtime_nprobe(nprobe: usize)` 鏂规硶锛氫唬鐞嗗埌 `ivf_pq.set_nprobe()`

**鏂囦欢 5: `src/storage/vector/store/search.rs`**
- `compute_search_params()` 杩斿洖鍊间粠 `(ef_search, batch_factor)` 鏀逛负 `(ef_search, batch_factor, nprobe, cache_limit)`
- `execute_search()` 鎺ユ敹 `nprobe` 鍙傛暟锛屽湪鎼滅储鍓嶈皟鐢?`self.router.set_runtime_nprobe(np)`

### 鏁版嵁娴侀獙璇?
```
search.rs compute_search_params() 鈫?tuning.nprobe + tuning.cache_size_mb 鎻愬彇
  鈫?search.rs search() 鈫?set_max_entries(cache_limit) 鈫?SemanticCacheOptimizer.config.max_entries
  鈫?execute_search(nprobe) 鈫?router.set_runtime_nprobe(np) 鈫?ivf_pq.set_nprobe(np)
  鈫?ivf_pq find_probe_clusters() 鈫?runtime_nprobe.unwrap_or(config.nprobe) 鈫?瀹為檯鎵弿鑱氱被鏁?```

### 楠岃瘉鏂规硶锛堜緵浜ゅ弶楠岃瘉浣跨敤锛?
```
grep -rn "set_max_entries" src/            # 瀹氫箟(cache_core.rs)+璋冪敤(search.rs) 鍚?1 澶?grep -rn "runtime_nprobe" src/             # 瀛楁瀹氫箟+璧嬪€?璇诲彇 鍏?4 澶?grep -rn "set_runtime_nprobe" src/         # 瀹氫箟(router_search.rs)+璋冪敤(search.rs) 鍚?1 澶?grep -rn "set_nprobe" src/                 # 瀹氫箟(ivf_pq/core.rs)+璋冪敤(router_search.rs) 鍚?1 澶?```

---

## A28: recall 涓嶅弬涓?UTune 寮曟搸閫夋嫨 鈥?鈿狅笍 閮ㄥ垎淇 鈫?鉁?宸蹭慨澶?
### 鏍瑰洜

- `selector.rs:105` `select()` 鍒╃敤璺緞 `min_by_key(|(_, lat)| *lat)` **鍙寜 latency 閫夊紩鎿?*
- recall 琚瓨鍏?`IndexObservation` 浣?`select()` 涓ゆ潯璺緞閮戒笉璇?recall
- recall 鍞竴璇诲彇澶勬槸 `get_stats()` 鐨?debug 鏃ュ織

### 淇鍐呭

**鏂囦欢: `src/storage/vector/quake_adaptive/selector.rs`**

`select()` 鍒╃敤璺緞锛堢 94-107 琛岋級鏀逛负缁煎悎 latency 鍜?recall 鐨勮瘎鍒嗭細

```rust
// 鏃э細min_by_key latency
let avg_latency = obs.iter().map(|o| o.latency_us).sum::<u64>() / obs.len();
Some((c, avg_latency))
.min_by_key(|(_, lat)| *lat)

// 鏂帮細min_by (latency / max(recall, 0.1))
let avg_latency = obs.iter().map(|o| o.latency_us).sum::<u64>() / obs.len();
let avg_recall = obs.iter().map(|o| o.recall).sum::<f32>() / obs.len();
let score = avg_latency as f64 / avg_recall.max(0.1) as f64;
Some((c, score))
.min_by(|(_, s1), (_, s2)| s1.partial_cmp(s2).unwrap_or(Equal))
```

recall 浣庣殑寮曟搸鍗充娇寤惰繜浣庝篃浼氳鎯╃綒銆備緥濡傚欢杩?100渭s recall=0.5 鐨勫紩鎿庯紙score=200锛変細杈撶粰寤惰繜 200渭s recall=0.95 鐨勫紩鎿庯紙score=210锛夈€?
### 鏁版嵁娴侀獙璇?
```
router_search.rs:99  record_result(utune_choice, latency_us, recall_est)
  鈫?selector.rs:113  obs.push(IndexObservation { recall })
  鈫?selector.rs:103  avg_recall = obs.iter().map(|o| o.recall)
  鈫?selector.rs:106  score = latency / max(recall, 0.1)
  鈫?selector.rs:108  min_by(score) 鈫?褰卞搷寮曟搸閫夋嫨
```

### 楠岃瘉鏂规硶锛堜緵浜ゅ弶楠岃瘉浣跨敤锛?
```
grep -n "avg_recall" src/storage/vector/quake_adaptive/selector.rs
# 搴斿湪绗?103-106 琛?select() 鍒╃敤璺緞鍐呭嚭鐜帮紝鍙備笌 score 璁＄畻

# 璐熼潰娴嬭瘯锛氬皢 score = avg_latency as f64 / avg_recall.max(0.1) as f64
# 鏀瑰洖 score = avg_latency as f64
# 寮曟搸閫夋嫨缁撴灉搴斿彂鐢熷彉鍖栵紙璇佹槑 recall 纭疄鍙備笌鍐崇瓥锛?```

---

## 缂栬瘧楠岃瘉

```
cargo check --lib
鈫?Finished `dev` profile [optimized + debuginfo] target(s)
鈫?exit code 0
鈫?浠?2 涓棤鍏?warning锛坒idx_worker dead_code + graph_gnn_rag 鏈瀛楁锛?```

---

## 淇瀹屾垚鎬荤粨

| 缂栧彿 | 鏀瑰姩鏂囦欢鏁?| 鏍稿績鏀瑰姩 | 缂栬瘧閫氳繃 |
|------|-----------|---------|---------|
| A65 | 2 | filtered_scan.rs 鎺ュ叆 block_indexes.read() + zone_map.rs 娣诲姞 candidate_offsets() | 鉁?|
| A4 | 5 | cache_limit鈫抯et_max_entries + nprobe鈫抮untime_nprobe鈫抐ind_probe_clusters | 鉁?|
| A28 | 1 | select() 鍒╃敤璺緞浠庣函 latency 鏀逛负 latency/recall 璇勫垎 | 鉁?|

鎵€鏈変慨澶嶅潎婊¤冻閾佸緥鍏殑鍥涙潯鏍囧噯锛?1. **琛屼负鍙樻洿** 鉁?鈥?鏌ヨ璺緞/缂撳瓨瀹归噺/寮曟搸閫夋嫨閫昏緫瀹炶川鏀瑰彉
2. **鏁版嵁娴侀€?* 鉁?鈥?杈撳嚭琚笅娓镐唬鐮佹秷璐癸紙闈炰粎鎵撴棩蹇楋級
3. **姝讳唬鐮佸娲?* 鉁?鈥?block_indexes/read/nprobe/recall 鎺ュ叆鍐崇瓥
4. **鍓綔鐢ㄨ惤瀹?* 鉁?鈥?ZoneMap 瑁佸壀鍑忓皯鎵弿閲忋€佺紦瀛樺閲忓疄闄呭彉鍖栥€佸紩鎿庨€夋嫨缁撴灉鍙樺寲
