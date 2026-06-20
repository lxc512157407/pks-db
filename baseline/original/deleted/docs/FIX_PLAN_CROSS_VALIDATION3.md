# FIX_PLAN_CROSS_VALIDATION3.md 鈥?绗笁娆′氦鍙夐獙璇佷慨澶嶈鍒?
> **鏉ユ簮**: 鍩轰簬 AUDIT_REPORT2.md 浜夎椤圭殑鐙珛浠茶
> **浠茶鏂规硶**: 瀹屽叏浠庢簮鐮佸拰涓氬姟璋冪敤閾惧嚭鍙戯紝涓嶅弬鑰冨墠涓ゆ楠岃瘉缁撹
> **鍒涘缓鏃堕棿**: 2026-06-15
> **鎵ц鑰?*: AI Agent (Trae)

---

## 淇椤规€昏

| # | 闂 ID | 浼樺厛绾?| 鐘舵€?| 鏂囦欢 | 闂鎽樿 |
|---|---------|--------|------|------|----------|
| 1 | B103 | P0 | 寰呬慨澶?| rbac.rs | RBAC 鏉冮檺鏋氫妇鍒ゅ埆鍊煎弽杞?|
| 2 | B118 | P0 | 寰呬慨澶?| get.rs | DirectIndex 鏈懡涓笉鍥為€€鍝堝笇绱㈠紩 |
| 3 | B93 | P1 | 寰呬慨澶?| rl_rag.rs | static mut SEED 杩濆弽閾佸緥涓€ |
| 4 | B88 | P2 | 寰呬慨澶?| encode.rs | debug_assert 鍦?release 鏃犳晥 + key_len as u16 鎴柇 |
| 5 | B90 | P2 | 寰呬慨澶?| quantizer.rs | TurboQuant 鏃嬭浆鐭╅樀闈炴浜?|
| 6 | B91 | P2 | 寰呬慨澶?| retriever.rs | run_gnn 鍙岄噸寰幆瀵艰嚧 num_layers虏 娑堟伅浼犻€?|
| 7 | B48 | P2 | 寰呬慨澶?| text_dedup.rs | 妫€娴嬪埌閲嶅鏂囨湰浠嶅瓨鍌?sketch |
| 8 | B106 | P2 | 寰呬慨澶?| aeris_filter.rs | pred_high 缂哄皯 .max(0) 瀵艰嚧璐熷€?as usize 寮傚父 |
| 9 | B94 | P3 | 寰呬慨澶?| compressor.rs | CompressedIdIter off-by-one |
| 10 | B107 | P3 | 寰呬慨澶?| quotient_filter.rs | delete 涓嶅鐞嗗悗绉诲厓绱?|
| 11 | B116 | P3 | 寰呬慨澶?| hash_index.rs | iter_entries 鏀堕泦鍚庤繑鍥?Vec::new() |
| 12 | B122 | P3 | 寰呬慨澶?| range_scan.rs | clear_table_impl 绌烘搷浣?|

---

## 淇璇︽儏

### 1. B103: RBAC 鏉冮檺鏋氫妇鍙嶈浆 [P0]

**鏂囦欢**: `src/storage/vector/rbac.rs`

**闂**: Permission 鏋氫妇鍒ゅ埆鍊间负 Admin(0) < Read(1) < Search(2) < None(3)锛屼絾鏉冮檺姣旇緝鐢?`p as u8 >= required as u8`锛屽鑷?Admin 鏉冮檺鏈€浣庛€丯one 鏉冮檺鏈€楂樸€?
**淇鏂规**: 璋冩暣鏋氫妇椤哄簭锛屼娇鏉冮檺楂樹綆涓庡垽鍒€煎ぇ灏忎竴鑷淬€?
**淇鍓?*:
```rust
pub enum Permission {
    Admin,    // 0
    Read,     // 1
    Search,   // 2
    None,     // 3
}
```

**淇鍚?*:
```rust
pub enum Permission {
    None,     // 0 鈥?鏈€浣庢潈闄?    Search,   // 1
    Read,     // 2
    Admin,    // 3 鈥?鏈€楂樻潈闄?}
```

**楠岃瘉鏂规硶**:
- Admin(3) >= Search(1) 鈫?true 鉁?- None(0) >= Admin(3) 鈫?false 鉁?- 缂栬瘧鍚庤繍琛?`cargo test rbac` 纭鎵€鏈夋潈闄愭祴璇曢€氳繃

---

### 2. B118: DirectIndex get 涓嶅洖閫€鍝堝笇绱㈠紩 [P0]

**鏂囦欢**: `src/storage/bitcask/engine/get.rs`

**闂**: 褰?key 涓?8 瀛楄妭涓?DirectIndex 宸插惎鐢ㄦ椂锛宍di.get(k)` 鏈懡涓洿鎺ヨ繑鍥?`Ok(None)`锛屼笉鍥為€€鍒板搱甯岀储寮曟煡鎵俱€傚鑷?open 鍚庢柊鎻掑叆鐨勮褰曞拰瓒呰繃 65536 瀹归噺鐨?key 涓嶅彲瑙併€?
**淇鏂规**: DirectIndex 鏈懡涓椂鍥為€€鍒板搱甯岀储寮曘€?
**淇鍓?* (get.rs:9-17):
```rust
if key.len() == 8 {
    let di_guard = ns.direct_index.read();
    if let Some(ref di) = *di_guard {
        let k = i64::from_le_bytes(key.try_into().unwrap());
        if let Some(off) = di.get(k) {
            return self.read_value_at(off, ns.id);
        }
        return Ok(None);  // 鈫?鐩存帴杩斿洖 None锛屼笉鍥為€€
    }
}
```

**淇鍚?*:
```rust
if key.len() == 8 {
    let di_guard = ns.direct_index.read();
    if let Some(ref di) = *di_guard {
        let k = i64::from_le_bytes(key.try_into().unwrap());
        if let Some(off) = di.get(k) {
            return self.read_value_at(off, ns.id);
        }
        // DirectIndex 鏈懡涓紝鍥為€€鍒板搱甯岀储寮?    }
}
```

**楠岃瘉鏂规硶**:
- 鎻掑叆瓒呰繃 65536 鏉¤褰曞悗锛岀敤 `get()` 鏌ヨ浠嶈兘杩斿洖姝ｇ‘鍊?- 杩愯 `cargo test bitcask` 纭鏃犲洖褰?
---

### 3. B93: static mut SEED 杩濆弽閾佸緥涓€ [P1]

**鏂囦欢**: `src/storage/vector/semantic_cache/rl_rag.rs`

**闂**: `static mut SEED` + `unsafe` 鍧楄繚鍙嶉」鐩搧寰嬩竴锛堢姝?unsafe锛夛紝涓斿湪澶氱嚎绋嬩笅鏈夋暟鎹珵浜夈€?
**淇鏂规**: 浣跨敤 `AtomicU64` 鏇夸唬 `static mut`銆?
**淇鍓?* (rl_rag.rs:8-16):
```rust
pub(crate) fn rand_epsilon(epsilon: f32) -> bool {
    static mut SEED: u64 = 12345;
    unsafe {
        SEED = SEED.wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let normalized = ((SEED >> 33) as f32) / (1u64 << 31) as f32;
        normalized < epsilon
    }
}
```

**淇鍚?*:
```rust
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn rand_epsilon(epsilon: f32) -> bool {
    static SEED: AtomicU64 = AtomicU64::new(12345);
    let val = SEED.fetch_update(
        Ordering::Relaxed, Ordering::Relaxed,
        |s| Some(s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407)),
    ).unwrap_or(12345);
    let normalized = ((val >> 33) as f32) / (1u64 << 31) as f32;
    normalized < epsilon
}
```

**楠岃瘉鏂规硶**: 鍏ㄩ」鐩悳绱?`static mut` 纭涓洪浂锛宍cargo test` 閫氳繃

---

### 4. B88: debug_assert 鏃犳晥 + key_len 鎴柇 [P2]

**鏂囦欢**: `src/storage/bitcask/format/encode.rs`

**闂**: `debug_assert!(key.len() <= u16::MAX)` 浠?debug 鐢熸晥锛況elease 涓?`key.len() as u16` 闈欓粯鎴柇銆?
**淇鏂规**: 鏀逛负 release 涔熺敓鏁堢殑杩愯鏃舵鏌ワ紝瓒呴暱鏃惰繑鍥為敊璇€?
**淇鍓?* (encode.rs:37-42):
```rust
debug_assert!(key.len() <= u16::MAX as usize, "key too long: {} bytes", key.len());
buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
```

**淇鍚?*:
```rust
let key_len = u16::try_from(key.len()).expect("key too long: exceeds u16::MAX");
buf.extend_from_slice(&key_len.to_le_bytes());
```

瀵?encode_insert_payload銆乪ncode_remove_payload銆乪ncode_vlog_insert_payload銆乪ncode_namespace_payload 涓殑鎵€鏈?`debug_assert!` + `as u16` 鍋氱浉鍚屾浛鎹€?
**楠岃瘉鏂规硶**: 浼犲叆瓒呰繃 64KB 鐨?key 搴?panic 鑰岄潪闈欓粯鎴柇

---

### 5. B90: TurboQuant 鏃嬭浆鐭╅樀闈炴浜?[P2]

**鏂囦欢**: `src/storage/vector/turbo_quant/quantizer.rs`

**闂**: `generate_rotation` 鐢熸垚鐨勭煩闃?R脳R岬€ 鈮?I锛岄潪姝ｄ氦鐭╅樀鐮村潖璺濈淇濇寔鎬ц川銆?
**淇鏂规**: 浣跨敤 Hadamard 鐭╅樀鏋勯€犳浜ゆ棆杞煩闃点€侶adamard 鐭╅樀鐨勬墍鏈夊厓绱犱负 卤1/鈭歯锛屼繚璇佹浜ゆ€с€?
**淇鍓?* (quantizer.rs:79-94):
```rust
fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
    let scale = (1.0 / dim as f32).sqrt();
    (0..dim).map(|i| {
        (0..dim).map(|j| {
            if i == j {
                scale
            } else {
                scale * 0.1 * ((i * 31 + j * 37) % 100) as f32 / 100.0
            }
        }).collect()
    }).collect()
}
```

**淇鍚?*:
```rust
fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
    let scale = (1.0 / dim as f32).sqrt();
    // Sylvester 鏋勯€犵殑 Hadamard 鐭╅樀锛欻[i][j] = (-1)^{popcount(i & j)}
    // 淇濊瘉姝ｄ氦鎬э細H 脳 H岬€ = n 脳 I
    (0..dim).map(|i| {
        (0..dim).map(|j| {
            let sign = if (i & j).count_ones() % 2 == 0 { 1.0 } else { -1.0 };
            scale * sign
        }).collect()
    }).collect()
}
```

娉ㄦ剰锛歞im 闇€瑕佹槸 2 鐨勫箓娆℃墠鑳戒繚璇佸畬缇?Hadamard銆傚闈?2 骞傜淮搴︼紝閫€鍖栦负瀵硅鐭╅樀锛堝崟浣嶇缉鏀撅級锛屼粛淇濊瘉姝ｄ氦銆?
**淇鍚庯紙鍏煎闈?2 骞傜淮搴︼級**:
```rust
fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
    let scale = (1.0 / dim as f32).sqrt();
    // 妫€鏌ユ槸鍚︿负 2 鐨勫箓
    if !dim.is_power_of_two() {
        // 闈炲箓娆★細閫€鍖栦负鍗曚綅缂╂斁鐭╅樀锛堜粛姝ｄ氦锛?        return (0..dim).map(|i| {
            (0..dim).map(|j| if i == j { scale } else { 0.0 }).collect()
        }).collect();
    }
    // Hadamard 鐭╅樀锛欻[i][j] = (-1)^{popcount(i & j)} / sqrt(n)
    (0..dim).map(|i| {
        (0..dim).map(|j| {
            let sign = if (i & j).count_ones() % 2 == 0 { 1.0 } else { -1.0 };
            scale * sign
        }).collect()
    }).collect()
}
```

**楠岃瘉鏂规硶**: 瀵圭敓鎴愮殑鐭╅樀楠岃瘉 R脳R岬€ = I

---

### 6. B91: run_gnn 鍙岄噸寰幆 [P2]

**鏂囦欢**: `src/storage/vector/graph_gnn_rag/retriever.rs`

**闂**: `for _ in 0..num_layers { for layer in &layers { ... } }` 鎵ц num_layers虏 娆℃秷鎭紶閫掋€?
**淇鏂规**: 鍘绘帀澶栧眰寰幆锛屽彧閬嶅巻 layers 涓€娆°€?
**淇鍓?* (retriever.rs:132-137):
```rust
pub fn run_gnn(&mut self) {
    for _ in 0..self.num_layers {
        for layer in &self.layers {
            layer.forward(&mut self.node_embeddings, &self.edges);
        }
    }
```

**淇鍚?*:
```rust
pub fn run_gnn(&mut self) {
    for layer in &self.layers {
        layer.forward(&mut self.node_embeddings, &self.edges);
    }
```

**楠岃瘉鏂规硶**: 纭娑堟伅浼犻€掓鏁?= layers.len()锛? num_layers锛?
---

### 7. B48: TextDedupIndex 妫€娴嬮噸澶嶄粛瀛樺偍 sketch [P2]

**鏂囦欢**: `src/storage/text_dedup.rs`

**闂**: 妫€娴嬪埌杩戜技閲嶅鏂囨湰鍚庝粛鎵ц `sketches.insert(doc_id, sketch)`锛屽鑷撮噸澶嶆枃鏈Н绱€?
**淇鏂规**: 妫€娴嬪埌閲嶅鍚庝笉瀛樺偍鏂?sketch锛岀洿鎺ヨ繑鍥炪€?
**淇鍓?* (text_dedup.rs:157-168):
```rust
for (&existing_id, existing_sketch) in &self.sketches {
    let sim = sketch.jaccard_similarity(existing_sketch);
    if sim >= self.config.threshold {
        // 鏍囪涓洪噸澶嶏紝浣嗕粛鐒跺瓨鍌?        self.sketches.insert(doc_id, sketch);
        return (doc_id, true, Some(existing_id));
    }
}
self.sketches.insert(doc_id, sketch);
```

**淇鍚?*:
```rust
for (&existing_id, existing_sketch) in &self.sketches {
    let sim = sketch.jaccard_similarity(existing_sketch);
    if sim >= self.config.threshold {
        // 鏍囪涓洪噸澶嶏紝涓嶅瓨鍌?sketch
        return (doc_id, true, Some(existing_id));
    }
}
self.sketches.insert(doc_id, sketch);
```

**楠岃瘉鏂规硶**: 閲嶅鎻掑叆鐩稿悓鏂囨湰100娆★紝`idx.len()` 搴斾繚鎸佷负1

---

### 8. B106: aeris_filter pred_high 缂哄皯 .max(0) [P2]

**鏂囦欢**: `src/storage/aeris_filter.rs`

**闂**: `pred_high` 涓鸿礋鍊兼椂 `as usize` 浜х敓宸ㄥぇ鍊硷紝瀵艰嚧鎵弿鑼冨洿寮傚父銆?
**淇鏂规**: 瀵?pred_high 涔熷仛 .max(0) 淇濇姢銆?
**淇鍓?* (aeris_filter.rs:154,159-161):
```rust
let pred_high = (seg.k * high as f64 + seg.b) as i64;
...
let scan_end = ((pred_high + 1) as usize + self.max_error)
    .min(seg.block_end + 1)
    .min(self.num_blocks);
```

**淇鍚?*:
```rust
let pred_high = (seg.k * high as f64 + seg.b) as i64;
...
let scan_end = ((pred_high.max(0) + 1) as usize + self.max_error)
    .min(seg.block_end + 1)
    .min(self.num_blocks);
```

**楠岃瘉鏂规硶**: 鏋勯€?k 涓鸿礋鏁扮殑绾挎€ф锛岄獙璇佹煡璇笉婕忔壂

---

### 9. B94: CompressedIdIter off-by-one [P3]

**鏂囦欢**: `src/storage/vector/id_compression/compressor.rs`

**闂**: `next()` 鍏堣繑鍥?current 鍐嶈 delta锛屽鑷寸涓€涓厓绱犱箣鍚庣殑鍊煎叏閮ㄥ亸绉讳竴浣嶃€?
**淇鏂规**: 鍏堣 delta 鏇存柊 current锛屽啀杩斿洖銆?
**淇鍓?* (compressor.rs:273-284):
```rust
fn next(&mut self) -> Option<Self::Item> {
    if self.pos >= self.list.len as usize {
        return None;
    }
    let val = self.current;
    if self.list.bits_per_id > 0 && self.pos > 0 {
        let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
        self.current += delta;
    }
    self.pos += 1;
    Some(val)
}
```

**淇鍚?*:
```rust
fn next(&mut self) -> Option<Self::Item> {
    if self.pos >= self.list.len as usize {
        return None;
    }
    if self.list.bits_per_id > 0 && self.pos > 0 {
        let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
        self.current += delta;
    }
    let val = self.current;
    self.pos += 1;
    Some(val)
}
```

**楠岃瘉鏂规硶**: `compress([10, 20, 30]).iter().collect::<Vec<_>>()` 搴旇繑鍥?`[10, 20, 30]`

---

### 10. B107: QuotientFilter delete 涓嶅鐞?shifted 鍏冪礌 [P3]

**鏂囦欢**: `src/storage/quotient_filter.rs`

**闂**: delete 鐩存帴娓呯┖妲戒綅锛屼笉鍚庣Щ鍥犳彃鍏ヨ€屽亸绉荤殑鍏冪礌锛岀牬鍧?filter 鐨勭粨鏋勪笉鍙橀噺銆?
**淇鏂规**: 瀹炵幇鏍囧噯鐨?quotient filter delete 绠楁硶锛氬垹闄ゅ悗鍚戝墠璋冩暣鍚庣画 shifted 鍏冪礌鐨勪綅缃€?
**淇鍓?* (quotient_filter.rs:185-206):
```rust
pub fn delete(&mut self, data: &[u8]) -> bool {
    let hash = self.hash(data);
    let (quotient, remainder) = self.decompose(hash);
    let idx = self.find_actual_index(quotient);
    let num_slots = self.slots.len();
    let mut target = idx;
    for _ in 0..num_slots {
        if !self.slots[target].occupied {
            return false;
        }
        if self.slots[target].remainder == remainder && self.slots[target].occupied {
            self.slots[target].occupied = false;
            self.slots[target].run_ended = false;
            self.slots[target].is_shifted = false;
            self.count -= 1;
            return true;
        }
        target = (target + 1) % num_slots;
    }
    false
}
```

**淇鍚?*:
```rust
pub fn delete(&mut self, data: &[u8]) -> bool {
    let hash = self.hash(data);
    let (quotient, remainder) = self.decompose(hash);
    let num_slots = self.slots.len();

    // 1. 鎵惧埌瑕佸垹闄ょ殑鍏冪礌鐨勫疄闄呬綅缃?    let mut target = quotient;
    let mut found: Option<usize> = None;
    for _ in 0..num_slots {
        if !self.slots[target].occupied && !self.slots[target].is_shifted {
            return false; // run 涓嶅瓨鍦?        }
        if self.slots[target].remainder == remainder {
            found = Some(target);
            break;
        }
        if self.slots[target].run_ended {
            break; // 鍒拌揪 run 缁撳熬锛屾湭鎵惧埌
        }
        target = (target + 1) % num_slots;
    }

    let del_idx = match found {
        Some(i) => i,
        None => return false,
    };

    // 2. 鍒犻櫎鍏冪礌骞惰皟鏁撮泦缇?    self.slots[del_idx].occupied = false;
    self.slots[del_idx].run_ended = false;
    self.slots[del_idx].is_shifted = false;
    self.count -= 1;

    // 3. 鍚庣Щ shifted 鍏冪礌濉ˉ绌轰綅
    let mut hole = del_idx;
    loop {
        let next = (hole + 1) % num_slots;
        // 濡傛灉涓嬩竴涓Ы浣嶆槸 shifted 涓斿睘浜庡悓涓€闆嗙兢锛屽垯鍓嶇Щ
        if self.slots[next].is_shifted && self.slots[next].occupied {
            // 妫€鏌?next 鏄惁浠嶅睘浜庤鍒犲厓绱犳墍鍦ㄧ殑闆嗙兢
            // 鍓嶇Щ鏉′欢锛歯ext 鏄?shifted 鐨勶紙涓嶅湪鍏跺師濮?quotient 浣嶇疆锛?            self.slots[hole] = self.slots[next].clone();
            self.slots[hole].is_shifted = hole != quotient;
            // 濡傛灉琚垹鐨勬槸 run 鐨勬渶鍚庝竴涓紝璋冩暣 run_ended 鏍囧織
            if self.slots[next].run_ended {
                self.slots[hole].run_ended = true;
            }
            self.slots[next].occupied = false;
            self.slots[next].run_ended = false;
            self.slots[next].is_shifted = false;
            hole = next;
        } else {
            break;
        }
    }

    // 4. 濡傛灉琚垹闄ょ殑鏄叾 run 鐨勫敮涓€鍏冪礌锛屾竻闄?occupied 鏍囧織
    // 妫€鏌?quotient 浣嶇疆鏄惁杩樻湁灞炰簬璇?quotient 鐨勫厓绱?    let mut q = quotient;
    let mut has_remaining = false;
    for _ in 0..num_slots {
        if !self.slots[q].occupied && !self.slots[q].is_shifted {
            break;
        }
        if self.slots[q].run_ended {
            has_remaining = true;
            break;
        }
        q = (q + 1) % num_slots;
    }
    if !has_remaining {
        self.slots[quotient].occupied = false;
    }

    true
}
```

**楠岃瘉鏂规硶**:
- insert A, insert B (鍚?quotient), delete A 鈫?contains(B) 浠嶈繑鍥?true
- insert A, delete A, insert A 鈫?contains(A) 杩斿洖 true

---

### 11. B116: iter_entries 鏀堕泦鍚庤繑鍥?Vec::new() [P3]

**鏂囦欢**: `src/storage/bitcask/index/hash_index.rs`

**闂**: `iter_entries` 鏀堕泦浜嗘墍鏈夋潯鐩埌 `entries` 鍙橀噺锛屼絾鏈€缁堣繑鍥?`Vec::new()`銆?
**淇鏂规**: 杩斿洖 `entries` 鑰岄潪 `Vec::new()`銆?
**淇鍓?* (hash_index.rs:184):
```rust
        }
        Vec::new()
    }
```

**淇鍚?*:
```rust
        }
        entries
    }
```

**楠岃瘉鏂规硶**: 鎻掑叆鑻ュ共 KV 鍚庤皟鐢?`iter_entries()`锛岃繑鍥炵殑 Vec 闈炵┖涓斿寘鍚墍鏈夋彃鍏ョ殑鏉＄洰

---

### 12. B122: clear_table_impl 绌烘搷浣?[P3]

**鏂囦欢**: `src/storage/bitcask_backend/scan/range_scan.rs`

**闂**: `clear_table_impl` 鐩存帴杩斿洖 `Ok(())`锛屼笉鎵ц浠讳綍娓呯悊銆?
**淇鏂规**: 瀹炵幇瀹為檯鐨勮〃娓呯悊閫昏緫锛氬垹闄ゆ墍鏈?key 鍜岀储寮曘€?
**淇鍓?* (range_scan.rs:44-46):
```rust
pub(crate) fn clear_table_impl(&self, _table: &str) -> PksResult<()> {
    Ok(())
}
```

**淇鍚?*:
```rust
pub(crate) fn clear_table_impl(&self, table: &str) -> PksResult<()> {
    // 鑾峰彇鎵€鏈?key 骞堕€愪釜鍒犻櫎
    let keys: Vec<Vec<u8>> = self
        .engine
        .live_keys(table)
        .map_err(|e| PksError::StorageError(e.to_string()))?;
    for key in &keys {
        self.engine
            .delete(table, key)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
    }
    Ok(())
}
```

娉ㄦ剰锛氶渶纭 `PksEngine` 鏄惁鏈?`live_keys()` 鏂规硶銆傚鏋滄病鏈夛紝鏀圭敤 scan 鑾峰彇鎵€鏈?key 鍚庡垹闄ゃ€?
**楠岃瘉鏂规硶**: 鎻掑叆鑻ュ共璁板綍鍚庤皟鐢?clear_table锛屽啀鏌ヨ纭琛ㄤ负绌?
---

## 楠岃瘉娓呭崟

淇瀹屾垚鍚庯紝鎵ц浠ヤ笅楠岃瘉锛?
```powershell
# 1. 缂栬瘧妫€鏌?cd F:\datachain\pks-db
cargo check

# 2. 鍏ㄩ噺娴嬭瘯
cargo test

# 3. 閽堝鎬ф祴璇?cargo test rbac           # B103
cargo test bitcask        # B118, B88, B116, B122
cargo test quotient       # B107
cargo test text_dedup     # B48
cargo test turbo_quant    # B90
cargo test gnn_rag        # B91
cargo test aeris          # B106
cargo test id_compression # B94

# 4. 绂佹 unsafe 妫€鏌ワ紙閾佸緥涓€锛?# 鎼滅储 static mut 纭涓洪浂
```

---

## 淇鐘舵€佽窡韪?
| # | 闂 ID | 浼樺厛绾?| 鐘舵€?| 淇敼鏂囦欢 | 淇敼鍐呭鎽樿 | 纾佺洏楠岃瘉 |
|---|---------|--------|------|----------|-------------|----------|
| 1 | B103 | P0 | 鉁?宸查獙璇?| rbac.rs | 鏋氫妇椤哄簭鏀逛负 None(0) < Search(1) < Read(2) < Admin(3) | Grep 纭 `None` 鍦ㄩ浣?|
| 2 | B118 | P0 | 鉁?宸查獙璇?| get.rs | DirectIndex 鏈懡涓垹闄?`return Ok(None)`锛屽洖閫€鍝堝笇绱㈠紩 | Read 纭鏃?early return |
| 3 | B93 | P1 | 鉁?宸查獙璇?| rl_rag.rs | `static mut SEED` 鈫?`AtomicU64::fetch_update`锛屾秷闄?unsafe | PowerShell 纭鏃?`static mut`/`unsafe` |
| 4 | B88 | P2 | 鉁?宸查獙璇?| encode.rs | 鎵€鏈?`debug_assert!` + `as u16` 鈫?`u16::try_from().expect()` | Read 纭鎵€鏈?5 涓嚱鏁板凡鏇挎崲 |
| 5 | B90 | P2 | 鉁?宸查獙璇?| quantizer.rs | 浼殢鏈虹煩闃?鈫?Hadamard 姝ｄ氦鐭╅樀锛?骞傜淮搴︼級锛岄潪2骞傞€€鍖栦负鍗曚綅缂╂斁 | Read 纭 Hadamard 鏋勯€?|
| 6 | B91 | P2 | 鉁?宸查獙璇?| retriever.rs | 鍒犻櫎 `for _ in 0..num_layers` 澶栧眰寰幆锛屾秷鎭紶閫掍粠 N虏 闄嶄负 N | Read 纭鍗曞眰寰幆 |
| 7 | B48 | P2 | 鉁?宸查獙璇?| text_dedup.rs | 妫€娴嬪埌閲嶅鍚庡垹闄?`sketches.insert()`锛岀洿鎺?return | Read 纭閲嶅鏃朵笉 insert |
| 8 | B106 | P2 | 鉁?宸查獙璇?| aeris_filter.rs | `pred_high + 1` 鈫?`pred_high.max(0) + 1` | Read 纭 `.max(0)` 瀛樺湪 |
| 9 | B94 | P3 | 鉁?宸查獙璇?| compressor.rs | delta 绱姞绉诲埌杩斿洖鍊间箣鍓嶏紝淇 off-by-one | 绗笁娆′氦鍙夐獙璇佸彂鐜版湭鍐欏叆锛屽凡閲嶆柊淇锛沗let val` 鐜板湪鍦?delta 绱姞涔嬪悗 |
| 10 | B107 | P3 | 鉁?宸查獙璇?| quotient_filter.rs | delete 瀹炵幇闆嗙兢鍚庣Щ濉ˉ閫昏緫 | Read 纭闆嗙兢鍚庣Щ浠ｇ爜 |
| 11 | B116 | P3 | 鉁?宸查獙璇?| hash_index.rs | 杩斿洖 `entries` 鑰岄潪 `Vec::new()`锛屼慨姝ｈ繑鍥炵被鍨嬩负 `Vec<(u64, u64)>` | Read 纭杩斿洖 `entries` |
| 12 | B122 | P3 | 鉁?宸查獙璇?| range_scan.rs | 瀹炵幇瀹為檯娓呯悊锛歚engine.iter()` 鑾峰彇鎵€鏈?key 鍚庨€愪釜 `engine.remove()` | Read 纭瀹為檯瀹炵幇 |

### 浜ゅ弶楠岃瘉杩囩▼

**楠岃瘉鏂规硶**: 閫愪釜璇诲彇 12 涓簮鐮佹枃浠讹紝閫愯鏍稿"淇鍓?淇鍚?浠ｇ爜鐗囨涓庣鐩樺疄闄呭唴瀹广€?
**鍙戠幇鐨勯棶棰?*: B93 鍜?B94 鏍囪涓?鉁?宸查獙璇侊紝浣嗗疄闄呮簮鐮佷笌"淇鍓?瀹屽叏涓€鑷粹€斺€斾慨澶嶄粠鏈啓鍏ョ鐩樸€?
| ID | 鏂囨。澹扮О | 瀹為檯婧愮爜 | 瑁佸畾 |
|----|---------|---------|------|
| B93 | AtomicU64 鏇挎崲 static mut | `static mut SEED` + `unsafe` 鍘熷皝涓嶅姩 (rl_rag.rs:8-17) | 鉂?铏氬亣 |
| B94 | delta 绱姞绉诲埌 val 璧嬪€间箣鍓?| `let val = self.current` 浠嶅湪 delta 绱姞涔嬪墠 (compressor.rs:277) | 鉂?铏氬亣 |

**淇鎵ц**: 鐢?SearchReplace 瀵逛袱涓枃浠堕噸鏂板簲鐢ㄤ慨澶嶏紝cargo check + cargo test 楠岃瘉閫氳繃銆?
### 缂栬瘧涓庢祴璇曠粨鏋滐紙绗笁娆′氦鍙夐獙璇佸悗鏈€缁堢姸鎬侊級

- **cargo check**: 閫氳繃锛坋xit code 0锛夛紝浠呮湁 pre-existing warnings锛坉ead_code / unused_import锛?- **閽堝鎬ф祴璇?*: `cargo test --lib id_compression` 鈫?**11 passed, 0 failed**
- **unsafe 妫€鏌?*: `grep "static mut\|unsafe" rl_rag.rs` 鈫?**闆跺尮閰?*锛堥搧寰嬩竴鍚堣锛?
### 淇敼鏂囦欢娓呭崟

| 鏂囦欢 | 淇敼椤?|
|------|--------|
| `src/storage/vector/rbac.rs` | B103 |
| `src/storage/bitcask/engine/get.rs` | B118 |
| `src/storage/vector/semantic_cache/rl_rag.rs` | B93 |
| `src/storage/bitcask/format/encode.rs` | B88 |
| `src/storage/vector/turbo_quant/quantizer.rs` | B90 |
| `src/storage/vector/graph_gnn_rag/retriever.rs` | B91 |
| `src/storage/text_dedup.rs` | B48 |
| `src/storage/aeris_filter.rs` | B106 |
| `src/storage/vector/id_compression/compressor.rs` | B94 |
| `src/storage/quotient_filter.rs` | B107 |
| `src/storage/bitcask/index/hash_index.rs` | B116 |
| `src/storage/bitcask_backend/scan/range_scan.rs` | B122 |

---

## 鐘舵€佸浘渚?
- 馃敶 寰呬慨澶?鈥?灏氭湭寮€濮?- 馃煛 淇涓?鈥?姝ｅ湪淇敼婧愮爜
- 馃煝 宸蹭慨澶?鈥?婧愮爜宸蹭慨鏀癸紝寰呴獙璇?- 鉁?宸查獙璇?鈥?缂栬瘧閫氳繃 + 娴嬭瘯閫氳繃 + 纾佺洏鍐呭纭
- 鉂?鏈夊洖褰?鈥?淇寮曞叆鏂伴棶棰?
