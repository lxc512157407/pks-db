# PKS-DB 更新日志

## v0.3.2 (2026-06-05) — 自研 Bitcask 存储引擎 + KV 分离

### 重大变更
- **emdb → 自研 Bitcask 引擎**：基于 emdb 设计思想自研底层存储引擎，不直接使用 emdb
- emdb 源码（`crates/emdb/`）保留供参考，后续移除

### 新增功能

#### Phase 1: Schema 注册层
- `src/entity.rs` — EntityDef / FieldDef / RelationGraph / BFS JOIN 路径推导

#### Phase 2: Region 管理层
- `src/storage/bitcask/region.rs` — RegionManager / RegionMeta / RegionState
- 记录指针打包：高 16 bit region_id + 低 48 bit offset

#### Phase 3: 字段索引 + Zone Map
- `src/storage/bitcask/field_index.rs` — FieldIndexManager / PostingList + AND/OR/NOT 集合查询
- Zone Map 集成在 region.rs — key 级 + 字段级 min/max 统计剪枝
- 命名空间持久化 indexed_fields（JSON 编码存入 Namespace payload）

#### Phase 4: DSQP 执行引擎
- `src/executor.rs` — 事务 / 批量 / CRUD 执行
- `src/protocol.rs` — DSQP v0.5 协议完整解析（多表 filters、$or/$and/$not/$nin/$exists/$regex）

#### Phase 5: KV 分离（WiscKey 风格）
- `src/storage/bitcask/vlog.rs` — VLogManager / VLogSegment / VLogRef
- >= 4KB 大 value 自动分离到独立 vLog segment，journal 只存 10 字节 VLogRef
- 读取路径透明：上层无需感知分离

#### 基础设施
- `src/storage/bitcask/engine.rs` — PksEngine 核心引擎（CRUD / iter / compact / recovery / 多命名空间）
- `src/storage/bitcask/format.rs` — 紧凑帧格式（PKS 魔数、ns_id u16、key_len u16、4 种 tag）
- `src/storage/bitcask/index.rs` — 64 shard seqlock 开放寻址哈希索引
- `src/storage/bitcask/journal.rs` — WAL + Group Commit（append_batch + 定时 flush）
- `src/storage/bitcask_backend.rs` — StorageBackend trait 统一接口

### 性能对比（vs emdb）

| 测试项 | pksdb | emdb | 倍率 |
|--------|-------|------|------|
| 小 value 插入 | 1,704K ops/s | 277K ops/s | **pksdb 6.1x** |
| 1 万条连续插入 | 1,655K ops/s | 228K ops/s | **pksdb 7.2x** |
| 批量插入 100 条 | 604 ops/s | 51 ops/s | **pksdb 11.8x** |
| 点查读取 | 2,129K ops/s | 6,255K ops/s | emdb 2.9x |
| 大 value 读取 | 1,813K ops/s | 4,859K ops/s | emdb 2.7x |
| 大 value 插入 | 48K ops/s | 111K ops/s | emdb 2.3x |

### 相对 emdb 的改进
- ns_id u32 → **u16**（每条记录节省 2 字节）
- key_len u32 → **u16**（每条记录节省 2 字节）
- Group Commit 退化为 OnEachFlush → **真正 group commit**
- 单 journal 文件 → **多 Region 文件**（旋转/封印/独立管理）
- 全部内联 → **>= 4KB 自动 KV 分离**（WiscKey）
- 无 → **字段索引 PostingList + AND/OR/NOT**
- 无 → **Zone Map min/max 剪枝**
- 无 → **加密 tag bit 7 预留**

### 测试覆盖
- 11 个集成测试文件（basic_crud / batch_insert / compact / field_index / kv_separation / namespaces / persistence / region / scan_range / transaction / zone_map）
- 64 集成测试 + 66 单元测试 = **130 tests, 全部通过**

### 待优化（v0.3.3）
- **Opt-1**: zerocopy get（消除 read_value_at 的 memcpy）→ get ~3x 提升
- **Opt-2**: VLog 读取缓存（mmap 映射 vLog segment）→ 大 value get 优化
- **Opt-3**: VLog 批量写入（append buffer 攒批）→ 大 value insert ~2x
- **Opt-4**: inline cache（moka 热点 value 缓存）→ 高频读取零拷贝
