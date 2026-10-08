# 存储引擎深度解析

> 面向核心开发者，深入 PKS-DB 存储引擎的源码级实现细节。
> 涵盖 Bitcask、PAX 列存、Bloom Filter 三大子系统。

---

## 目录

- [Bitcask 引擎](#bitcask-引擎)
  - [PksEngine 结构体](#pksengine-结构体)
  - [二进制帧格式](#二进制帧格式)
  - [零拷贝读取](#零拷贝读取)
  - [Group Commit 写入](#group-commit-写入)
  - [Region 轮转机制](#region-轮转机制)
  - [WiscKey KV 分离](#wisckey-kv-分离)
  - [字段索引与倒排](#字段索引与倒排)
  - [分片哈希索引](#分片哈希索引)
  - [三层过滤](#三层过滤)
- [PAX 列存引擎](#pax-列存引擎)
  - [PaxTable 结构](#paxtable-结构)
  - [写入缓冲与旋转](#写入缓冲与旋转)
  - [列扫描与延迟物化](#列扫描与延迟物化)
- [Bloom Filter](#bloom-filter)

---

## Bitcask 引擎

PKS-DB 的 Bitcask 引擎基于 **Append-Only Log + 内存哈希索引 + mmap 零拷贝读** 架构，借鉴 emdb 的设计思想并做了四项关键改进。

> 源码目录：[`bitcask/`](../../crates/pks-bitcask/src/bitcask/)

### PksEngine 结构体

引擎核心定义在 [`engine/mod.rs`](../../crates/pks-bitcask/src/bitcask/engine/mod.rs)：

```rust
pub struct PksEngine {
    pub(crate) regions: RegionManager,           // Region 分配器 + Zone Map
    pub(crate) vlog: VLogManager,                // 大值分离
    pub(crate) namespaces: Arc<RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    pub(crate) namespace_names: RwLock<HashMap<String, u16>>,
    pub(crate) next_ns_id: AtomicU64,
    pub(crate) sync_policy: SyncPolicy,          // GroupCommit vs OnEachFlush
    pub(crate) fidx_sender: SyncSender<(u16, FidxMsg)>, // 字段索引工作线程通道
    pub(crate) _fidx_worker: Option<std::thread::JoinHandle<()>>,
}
```

!!! info "关键设计决策"
    `namespaces` 使用 `Arc<RwLock<HashMap>>` 实现读多写少的并发模型。每个 Namespace 持有独立的哈希索引、字段索引和活跃键集合。`fidx_sender` 是一个同步通道，将字段索引更新异步推送到后台工作线程，避免阻塞写入路径。

### 二进制帧格式

帧格式定义在 [`format/constants.rs`](../../crates/pks-bitcask/src/bitcask/format/constants.rs) 和 [`format/encode.rs`](../../crates/pks-bitcask/src/bitcask/format/encode.rs)：

```
┌──────────┬──────────────┬─────────────┬──────────┐
│  magic   │ payload_len  │   payload   │  crc32   │
│  4 bytes │   4 bytes    │   N bytes   │ 4 bytes  │
└──────────┴──────────────┴─────────────┴──────────┘
     0x504B5301 ("PKS\x01")
```

**每帧固定开销 = 12 字节**（magic 4 + payload_len 4 + crc32 4）。

| Tag 常量 | 值 | 说明 |
|---|---|---|
| `TAG_INSERT` | `0x00` | 普通插入 |
| `TAG_REMOVE` | `0x01` | 删除（墓碑标记） |
| `TAG_NAMESPACE` | `0x02` | 命名空间创建 |
| `TAG_VLOG_INSERT` | `0x03` | 大值分离到 vLog |
| `TAG_ENCRYPTED_BIT` | `0x80` | 加密标志（OR 到 tag 上） |

**Insert payload 布局**：

```
[tag:1][ns_id:2][key_len:2][key:N][value_len:4][value:M][expires_at:8]
```

编码实现（[`encode.rs`](../../crates/pks-bitcask/src/bitcask/format/encode.rs)）：

```rust
pub fn encode_insert_payload(
    ns_id: u16, key: &[u8], value: &[u8],
    expires_at: u64, encrypted: bool,
) -> Vec<u8> {
    let tag = if encrypted { TAG_INSERT | TAG_ENCRYPTED_BIT } else { TAG_INSERT };
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 4 + value.len() + 8);
    buf.push(tag);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
    buf.extend_from_slice(value);
    buf.extend_from_slice(&expires_at.to_le_bytes());
    buf
}
```

!!! tip "相比 emdb 的优化"
    `ns_id` 从 `u32` 缩减到 `u16`，`key_len` 从 `u32` 缩减到 `u16`，每条 Insert 记录节省 4 字节。

### 零拷贝读取

读取路径定义在 [`engine/get.rs`](../../crates/pks-bitcask/src/bitcask/engine/get.rs)，核心是通过 mmap 直接操作映射的内存区域，无需分配额外缓冲：

```rust
pub fn get(&self, ns_name: &str, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
    let ns = self.get_ns_runtime(ns_name)?;
    let offset = match ns.index.get(key) {
        Some(off) => off,
        None => return Ok(None),
    };
    let header_size = 1 + 2 + 2; // tag + ns_id + key_len
    let initial_read = header_size + 256 + 4 + 4096;

    let result = self.regions
        .read_zero_copy(offset, initial_read, |slice| {
            // 直接从 mmap 映射的 &[u8] 中解析，零拷贝
            let record_type = slice[0] & !format::TAG_ENCRYPTED_BIT;
            if record_type != format::TAG_INSERT && record_type != format::TAG_VLOG_INSERT {
                return None;
            }
            let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
            let key_end = header_size + key_len;
            if slice[header_size..key_end] != *key { return None; }
            // ... 解析 value
        })
        .ok()
        .flatten();
    // 零拷贝失败时回退到普通 I/O
    if let Some(value) = result { return Ok(value); }
    self.read_value_at(offset, ns.id)
}
```

```
         内存哈希索引                mmap 映射区
    ┌──────────────┐         ┌─────────────────────┐
    │ key → offset │────────▶│ [magic][len][payload]│
    └──────────────┘         │ [magic][len][payload]│  零拷贝读取
                             │ [magic][len][payload]│  无需 read() 系统调用
                             └─────────────────────┘
```

!!! warning "回退路径"
    当 value 超出 `initial_read`（默认 4356 字节）覆盖范围时，零拷贝返回 `None`，触发 `read_value_fallback()` 回退到普通 `read_at` I/O。这在正常负载下极少发生。

### Group Commit 写入

Journal 核心定义在 [`journal/`](../../crates/pks-bitcask/src/bitcask/journal/) 和 [`journal/types.rs`](../../crates/pks-bitcask/src/bitcask/journal/types.rs)。

三种同步策略：

```rust
pub enum SyncPolicy {
    OnFlush,                              // 每次 flush() 才 fsync（默认）
    GroupCommit { max_batch: usize },     // 攒一批后单次 fsync
    WriteThrough,                         // 每次写入后立即 fsync
}
```

Group commit 的写入缓冲器：

```rust
pub(crate) struct JournalWriter {
    pub file: File,
    pub write_pos: u64,
    pub batch_buf: Vec<u8>,           // group commit 缓冲
    pub batch_max_bytes: usize,       // 默认 256KB
    pub batch_max_count: usize,       // 默认 1024 条
    pub flush_interval_ms: u64,       // 默认 10ms
}
```

`append()` 方法首先编码到 `batch_buf`，满足以下任一条件后自动 flush：

```rust
pub fn append(&self, payload: &[u8]) -> std::io::Result<u64> {
    let mut writer = self.writer.lock().unwrap();
    if matches!(self.sync_policy, SyncPolicy::WriteThrough) {
        return self.append_writethrough(&mut writer, payload);
    }
    let payload_offset = writer.write_pos + writer.batch_buf.len() as u64
        + format::FRAME_HEADER_SIZE as u64;
    format::encode_frame(&mut writer.batch_buf, payload);
    writer.batch_count += 1;
    // 自动 flush 条件
    if writer.batch_buf.len() >= writer.batch_max_bytes
        || writer.batch_count >= writer.batch_max_count
        || writer.last_flush.elapsed().as_millis() >= writer.flush_interval_ms as u128
    {
        writer.flush_batch()?;
    }
    Ok(payload_offset)
}
```

| 条件 | 阈值 | 说明 |
|---|---|---|
| 缓冲字节数 | `≥ 256KB` | 防止单批过大 |
| 缓冲记录数 | `≥ 1024` | 防止单批过多 |
| 时间间隔 | `≥ 10ms` | 保证低延迟 |

### Region 轮转机制

Region 管理器定义在 [`region/manager/`](../../crates/pks-bitcask/src/bitcask/region/manager/) 目录。当 Region 文件达到 `DEFAULT_MAX_REGION_BYTES`（默认 **64MB**）时触发轮转：

```rust
pub(crate) fn rotate_if_needed(&self, region_id: u16, journal: &Journal) -> std::io::Result<()> {
    if self.memory || journal.file_size() < self.max_region_bytes {
        return Ok(());
    }
    let next_region = region_id.saturating_add(1);
    self.do_rotate(region_id, next_region, journal)
}
```

`do_rotate` 的关键步骤：

1. 为旧 Region 构建 **排序索引** 和 **Field Zone Map**
2. 将旧 Region 状态设为 `Sealed`
3. 创建新 Region（`Open` 状态）用于后续写入
4. 切换 `active_region` 原子变量

```
  Region 0 (Sealed)        Region 1 (Sealed)       Region 2 (Open)
 ┌──────────────────┐    ┌──────────────────┐    ┌──────────────────┐
 │ 带排序索引+ZoneMap│    │ 带排序索引+ZoneMap│    │   ← 新写入追加到此  │
 │ 仅读，不可写      │    │ 仅读，不可写      │    │  正在构建索引       │
 └──────────────────┘    └──────────────────┘    └──────────────────┘
```

`RegionMeta` 包含丰富的元数据用于查询优化：

```rust
pub struct RegionMeta {
    pub id: u16,
    pub state: RegionState,             // Open | Sealed
    pub key_zone: KeyZoneMap,           // key 范围
    pub field_zone: FieldZoneMap,       // 每个数值字段的 min/max
    pub record_count: u64,
    pub file_size: u64,
    pub sorted_indexes: HashMap<String, SortedFieldIndex>,
}
```

### WiscKey KV 分离

Value Log 管理器定义在 [`vlog/manager.rs`](../../crates/pks-bitcask/src/bitcask/vlog/manager.rs) 和 [`vlog/types.rs`](../../crates/pks-bitcask/src/bitcask/vlog/types.rs)。

当 value 大小 **≥ 4096 字节**（`SEPARATION_THRESHOLD`）时，将 value 写入独立的 vLog segment，主日志只存储 10 字节的引用：

```rust
pub const SEPARATION_THRESHOLD: usize = 4096;

pub struct VLogRef {
    pub segment_id: u16,
    pub offset: u32,
    pub value_len: u32,
} // 编码后恰好 10 字节
```

VLog 读取路径采用三级缓存策略：先查 **moka LRU 热值缓存**（容量 1024），再查活跃 segment 直接读取，最后查非活跃 segment 的 **mmap 缓存**（避免重复 `File::open`）。每个 vLog segment 最大 **256MB**，超过后自动轮转。

### 字段索引与倒排

字段索引管理器定义在 [`field_index/manager.rs`](../../crates/pks-bitcask/src/bitcask/field_index/manager.rs)：

```rust
pub struct FieldIndexManager {
    indexes: HashMap<String, FieldPostingIndex>,
    indexed_fields: HashSet<String>,
    /// 反向索引：record_ptr → Vec<(field_name, value)>
    /// 用于 remove_by_ptr O(1) 直接定位
    reverse_index: HashMap<u64, Vec<(String, String)>>,
}
```

!!! tip "反向索引优化"
    `reverse_index` 是 M-08 优化的关键。删除记录时，通过 `record_ptr`（即 offset）直接定位到该记录涉及的所有字段和值，无需遍历所有 posting list，将删除操作从 O(N×M) 降到 O(1)。

插入时根据 value 首字节自动选择解析路径：
- `0x01` → bincode 流式扫描（跳过非索引字段）
- 其他 → JSON 直接查找 indexed 字段

### 分片哈希索引

内存哈希索引定义在 [`index/shard.rs`](../../crates/pks-bitcask/src/bitcask/index/shard.rs)，采用 64 分片设计：

```rust
pub(crate) const NUM_SHARDS: usize = 64;
pub(crate) const INITIAL_CAPACITY: usize = 1024;

pub(crate) struct Shard {
    pub(crate) inner: RwLock<ShardInner>,
}

pub(crate) struct ShardInner {
    pub(crate) slots: Box<[Slot]>,             // 线性探测槽位
    pub(crate) capacity: usize,
    pub(crate) tombstones: usize,
    pub(crate) overflow: Mutex<HashMap<u64, Vec<(Vec<u8>, u64)>>>,
}
```

负载因子超过 **3/4**（含 tombstone）时触发扩容（持写锁）。64 分片将锁竞争分散到不同分片，大幅提升并发吞吐。

### 三层过滤

PKS-DB 采用级联过滤架构加速查询：**Bloom Filter**（快速负向查找，false → 跳过整个 Region）→ **Zone Map**（范围剪枝，false → 跳过）→ **Full Scan**（逐记录检查）。Zone Map 的 `FieldRange` 记录每个数值字段的 min/max，通过 `may_match(low, high)` 判断查询范围是否与 Region 有交集。

---

## PAX 列存引擎

PAX（Partition Attributes Across）是混合行列存储格式，将数据组织为列式块。源码在 [`crates/pks-storage/src/pax_backend`](../../crates/pks-storage/src/pax_backend/)。

### PaxTable 结构

定义在 [`pax_table/`](../../crates/pks-storage/src/pax_backend/pax_table/)：

```rust
pub struct PaxTable {
    pub field_names: Vec<String>,
    pub field_index: HashMap<String, usize>,
    pub blocks: Vec<PaxBlock>,                          // 已旋转的列式块
    pub buffer: Vec<(i64, HashMap<String, Value>)>,     // 行式写缓冲
    pub buffer_compact: Vec<(i64, Vec<ColumnValue>)>,   // 二进制写缓冲
    pub key_index: HashMap<i64, (usize, usize)>,        // key → (block_idx, offset)
    pub aeris: AerisFilter,                             // 自适应范围过滤器
    pub dirty: DirtyBitmap,                             // 列级脏标记
    pub block_dirty: BlockDirtyMap,                     // 块级脏标记
    pub tiered: TieredStore,                            // 三层内存管理
}
```

每个 PaxBlock 存储固定 1024 行的列式数据（定义在 [`pax_blocks/`](../../crates/pks-storage/src/pax_backend/pax_blocks/)）：

```rust
pub struct PaxBlock {
    pub keys: Vec<i64>,                   // 主键数组
    pub columns: Vec<ColumnBlock>,        // 每列一个 ColumnBlock
    pub deleted: Vec<bool>,               // 删除标记
    pub row_count: usize,
    pub bloom: Option<FieldBloomFilters>, // 块级 Bloom Filter
    pub evicted: bool,                    // 是否已被 TieredStore 淘汰
}
```

### 写入缓冲与旋转

写入采用行格式缓冲，满后旋转为列式块（[`pax_table_write/`](../../crates/pks-storage/src/pax_backend/pax_table_write/)）：

```rust
pub fn insert_row(&mut self, key: i64, values: HashMap<String, Value>) {
    self.buffer.push((key, values));       // O(1) push
    self.dirty.mark_all_dirty();
    if self.buffer.len() >= BLOCK_SIZE {   // BLOCK_SIZE = 1024
        self.flush_buffer();               // 旋转为列式块
    }
}
```

旋转过程 `flush_buffer()` 的核心步骤：

1. 将行数据按列拆分到 `ColumnBlock`
2. 为每列计算 `zone_map`（min/max）
3. 构建块级 `FieldBloomFilters`
4. 建立 `key_index` 映射
5. 更新 `AerisFilter` 范围
6. 注册到 `TieredStore` 热层

```
行式缓冲区 (1024 行)               列式块
┌───┬───┬───┐         ┌──────────┬──────────┬──────────┐
│K₁ │ A │ B │         │ Column A │ Column B │ Column C │  旋转
│K₂ │ A │ B │ ──────▶ │ [v1,v2…] │ [v1,v2…] │ [v1,v2…] │ ~20µs
│K₃ │ A │ B │         │ zone_map │ zone_map │ zone_map │
│ ⋮ │ ⋮ │ ⋮ │         │ bloom    │ bloom    │ bloom    │
└───┴───┴───┘         └──────────┴──────────┴──────────┘
```

### 列扫描与延迟物化

PAX 引擎支持列裁剪扫描（[`pax_table_scan/`](../../crates/pks-storage/src/pax_backend/pax_table_scan/)），只反序列化查询涉及的列：

!!! info "延迟物化（Late Materialization）"
    传统行存需要组装完整行才能过滤。PAX 引擎先在列级别执行过滤条件，利用 Zone Map 快速跳过不匹配的块，只有满足条件的行才组装为完整记录。这大幅减少了不必要的数据读取和反序列化开销。

---

## Bloom Filter

Bloom Filter 实现在 [`crates/pks-bitcask/src/bloom.rs`](../../crates/pks-bitcask/src/bloom.rs)，是三层过滤的第一层。

```rust
pub struct BloomFilter {
    bits: Vec<u64>,       // 位数组（每 u64 存 64 位）
    num_bits: u32,        // 位数组总位数
    num_hashes: u8,       // 哈希函数数量
    count: u32,           // 已插入元素数量
}
```

**最优参数计算**：

```rust
pub fn new(expected_items: u32, fp_rate: f64) -> Self {
    let n = expected_items.max(1) as f64;
    let p = fp_rate.clamp(0.0001, 0.5);
    // 最优位数: m = -n * ln(p) / (ln2)^2
    let num_bits = ((-n * p.ln()) / (ln2 * ln2)).ceil() as u32;
    // 最优哈希函数数: k = (m/n) * ln2
    let num_hashes = ((num_bits as f64 / n) * ln2).round() as u8;
    // ...
}
```

**双哈希策略**（Kirsch-Mitzenmacker 优化）：使用两个独立哈希函数 $h_1, h_2$ 组合出 $k$ 个哈希值：$g_i(x) = h_1(x) + i \times h_2(x)$

```rust
fn hash_pair(&self, key: &[u8]) -> (u64, u64) {
    let h1 = murmur3_64(key, 0);
    let h2 = murmur3_64(key, h1.wrapping_add(1));
    (h1, h2)
}

fn bit_index(&self, h1: u64, h2: u64, i: u8) -> u32 {
    let combined = h1.wrapping_add(i as u64).wrapping_mul(h2);
    (combined >> 33) as u32 % self.num_bits
}
```

| 参数 | 默认值 | 说明 |
|---|---|---|
| 误判率 (FPR) | 1% | `fp_rate = 0.01` |
| 每键位数 | 9.6 bits | $m/n = -\ln(p)/(\ln2)^2$ |
| 哈希函数数 | ~7 | $k = (m/n) \times \ln2$ |
| 10K 记录内存 | ~12 KB | $10000 \times 9.6 / 8$ |

`FieldBloomFilters` 为 Region 级别的多字段 Bloom Filter 集合，用于快速判断某字段值是否可能存在于当前 Region 中。序列化通过 serde 实现，可持久化到磁盘。

```rust
pub struct FieldBloomFilters {
    filters: HashMap<String, BloomFilter>,  // field_name → BloomFilter
}
```

!!! warning "无 filter 时的行为"
    `FieldBloomFilters::might_contain` 在没有对应字段的 filter 时返回 `true`（保守策略），避免误删合法候选。

---

## 架构总结

PKS-DB 存储引擎的核心设计哲学：

- **写入路径**：append-only log + group commit，追求极致吞吐
- **读取路径**：mmap 零拷贝 + 分片哈希索引，追求零开销
- **查询路径**：Bloom → Zone Map → Full Scan 三层级联过滤，追求高效剪枝
- **大值处理**：WiscKey 分离，主日志只存 10 字节 vLog 引用
- **Region 管理**：64MB 自动轮转，Sealed Region 构建排序索引和 Zone Map
