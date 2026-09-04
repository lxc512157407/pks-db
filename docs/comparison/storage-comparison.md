# Rust 嵌入式存储后端对比

> ⚠️ **口径**：以下数字为**存储引擎裸微基准**（直接 KV API 调用），
> 不含 DSQP 解析/校验/钩子等 `PksDb::execute()` 完整链路开销。
> 各竞品测试条件（数据集/硬件/编译选项）可能不完全一致。
> 完整端到端吞吐见 `dsqp_e2e_bench`。

## 对象：PKS-DB 存储后端选型

PKS-DB 的 DSQP 场景特征：
- 写入：启动时初始化，运行时低频写入
- 读取：热路径，每秒万次级点查
- 过滤：按字段值过滤（非 key 范围查询）
- 容量：中小规模（万级到百万级行）
- 并发：多线程读

## 对比

| 维度 | PKS-DB 自研 Bitcask | redb v2.2 | sled | SQLite |
|---|---|---|---|---|
| 语言 | 纯 Rust | 纯 Rust | 纯 Rust | C |
| 架构 | Bitcask (mmap + hash) | B-tree (mmap) | B-tree (lock-free) | B-tree |
| 随机读 (1M次, 5M行) | **332ms** | 2814ms | 6201ms | ~800ms |
| 随机读 (8线程) | **511ms** | 12838ms | 22891ms | 不支持 |
| 批量写入 (5M行) | **2616ms** | 6656ms | 1370ms | ~3000ms |
| 单条写入 (fsync) | 25281ms | **644ms** | **452ms** | ~600ms |
| 磁盘占用 (5M行) | **498 MiB** | 1.64 GiB | 2.15 GiB | ~1 GiB |
| 读扩展性 | 8线程9.94M QPS | 1线程后停滞 | 差 | 不支持 |
| 范围查询 | 可选（BTreeMap 二级索引） | 原生支持 | 原生支持 | 原生支持 |
| 事务 | closure-based | ACID | lock-free | WAL ACID |
| TTL | 内置 | 无 | 无 | 无 |
| SQL | 无 | 无 | 无 | **有（包袱）** |
| 依赖 | 零 | 零 | 零 | C 编译链 |
| 成熟度 | v0.9.2 (较新) | v2.2 (稳定) | v0.34 (稳定) | 30年+ |

> 注：本表比较的是**存储引擎本身**。PKS-DB 产品层已可选 SQL 兼容（`sql-full` feature：SQL→DSQP 转译 + DataFusion 执行兜底，SQLancer 对打语句成功率 95%），而 Bitcask 引擎层保持纯 KV。

## PKS-DB 选择：自研 Bitcask 引擎

### 为什么自研 Bitcask

1. **读性能碾压**: DSQP 场景读多写少，Bitcask 8线程读是 redb 的 **25 倍**
2. **读写均衡**: DSQP 读/写比约 10:1，批量写也快 2.5x
3. **并发友好**: 无锁读路径 + 64 分片 hash index，高并发不争抢
4. **Bitcask 完美匹配 DSQP**:
   - DSQP 按 primary key 读写 → hash index O(1) 查找
   - DSQP 不需要范围查询（过滤在内存做） → Bitcask 的限制不是问题
   - DSQP 的 fields 投影在内存做 → 列投影无额外开销
5. **内置 TTL**: session/缓存数据自动过期
6. **Group Commit**: 多线程共享 fsync，8x 写吞吐提升
7. **KV 分离**: >=4KB 大 value 自动分离到 vLog，journal 只存引用
8. **字段索引**: PostingList + AND/OR/NOT 集合查询
9. **纯 Rust**: 信创审查友好

### Bitcask 的限制对 DSQP 不是问题

| Bitcask 限制 | 对 DSQP 的影响 |
|---|---|
| Key 必须全放内存 | DSQP 实体百万级，key 占用 < 100MB，完全可接受 |
| 不支持原生范围查询 | DSQP 的过滤/排序/投影在 Rust 内存层做，不依赖存储层 |
| 单写者 | DSQP 写入频率低（启动初始化 + 偶尔 insert），单写足够 |

### 什么情况下用回 redb

- 需要 **事务级 ACID**（金融场景）
- 需要 **原生范围扫描**（不需要在内存全表 scan）
- 需要 **更成熟的 API**（redb 版本更高）

### 什么情况下用 SQLite

- 需要 **完整 SQL 生态**（存量 SQL 资产庞大——PKS-DB 的 `sql-full` 兼容层覆盖常用子集，不等价完整 SQL）
- 需要 **WAL 多写者并发**
- 需要 **跨平台 C ABI 广泛支持**

## 性能数据来源

- emdb: https://crates.io/crates/emdb/0.8.5 (5M records, 24-byte keys, 150-byte values, Windows 11 NVMe)
- PKS-DB 自研引擎: 基于 emdb 设计思想，额外优化 Group Commit、Region 分区、KV 分离
- redb: redb 官方 benchmark
- sled: sled 官方 benchmark
- SQLite: SQLite 官方 benchmark
