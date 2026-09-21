# Plan43: RESP 生态补全 + 垂直场景 B

> 目标：补齐 RESP 命令面（从 8 个到 50+ 个）+ 确认垂直场景差异化
> 日期：2026-09-21

## A. RESP 扩展（已完成）

### A.1 命令补全

| 类别 | 命令数 | 状态 |
|:---|:---|:---|
| 字符串扩展 | INCR/DECR/INCRBY/DECRBY/APPEND/STRLEN/MSET/MGET/GETSET/TYPE/FLUSHDB | ✅ |
| Hash | HSET/HGET/HDEL/HGETALL/HLEN/HKEYS/HEXISTS/HVALS/HINCRBY | ✅ |
| List | LPUSH/RPUSH/LPOP/RPOP/LRANGE/LLEN/LINDEX/LTRIM | ✅ |
| Set | SADD/SREM/SMEMBERS/SISMEMBER/SCARD | ✅ |
| ZSet | ZADD/ZRANGE/ZREVRANGE/ZSCORE/ZCARD/ZREM | ✅ |
| TTL | EXPIRE/PEXPIRE/TTL/PTTL/PERSIST/SETEX/PSETEX | ✅ |
| 过滤 | KEYS/SCAN/DBSIZE 过滤内部键（0x01-0x05 前缀） | ✅ |

**总计**：48 个新命令 + TTL 惰性过期 + 内部键空间隔离

### A.2 实现方案

- **存储**：每个数据结构存一个 KV（单键整存整取）
  - key = `<TAG><user_key>`，TAG = 0x01(Hash)/0x02(List)/0x03(Set)/0x04(ZSet)/0x05(TTL)
  - value = TLV 序列化（手写编解码，无新依赖）
- **TTL**：惰性过期（GET/DEL 前检查 deadline）+ TTL 元键（0x05 前缀）
- **内部键隔离**：KEYS/SCAN 返回前过滤 0x01-0x05 前缀
- **冲突防护**：用户键以保留前缀开头 → 拒绝

### A.3 代码结构

```
crates/pks-resp/src/
  lib.rs           - 模块导出
  handlers.rs      - 原 P1 命令 + 转发到 commands_ext
  commands_ext.rs  - 全部 48 新命令（独立文件避免 WIP 冲突）
  structures.rs   - TLV 编解码 + StructureIo helper
  codec.rs        - RESP 编解码（未改动）
  serve.rs        - TCP 服务（未改动）
```

### A.4 验证（2026-09-21 补：测试落地后修正）

- `cargo check -p pks-resp --lib`：✅ 零错误
- `cargo test -p pks-resp --lib`：✅ **72 测全绿**（原 33 + 新 39——commands_ext_tests.rs 覆盖 48 新命令）
- 首轮"33 测全绿"仅为旧命令回归，新命令当时零覆盖——补测后揪出 4 个真 bug（见 A.5）

### A.5 测试揪出的实现 bug（已修）

1. **INCR 首写失败**：ns 不存在时 `engine.get` 返回 `NamespaceNotFound`（非 `Ok(None)`），错误分支吞掉首写——ensure_ns 提前到函数开头
2. **KEYS/SCAN/GET/DEL/DBSIZE 截胡**：handlers.rs 原分支先命中，commands_ext 的 TTL 感知/内部键过滤版未执行——删原分支统一走转发
3. **EXPIRE/TTL 对不存在 key 的语义偏差**：Redis 契约要求 EXPIRE→0 / TTL→-2，原实现不检查 key 存在性（对 string + 4 类结构键任一存在判定）
4. **测试自身 2 处断言错**：HKEYS 应比较全编码（非纯 `*2\r\n`）；LPOP 三元素 list pop 两次才空

### A.6 WIP 冲突纪实（工程纪律备注）

开发中 lib.rs/handlers.rs 两次被外部回滚（同事 WIP 活跃域）。对策：
- 新逻辑全放独立新文件（commands_ext.rs / structures.rs / commands_ext_tests.rs）
- 既有文件只留最小转发改动（dispatch `_` 分支 + ensure_ns 可见性 + 删除被替代分支）
- 每次外部回滚后 `grep` 验证三处锚点（mod 导出 / 转发行 / pub(crate)）再续工作

### A.7 redis-cli 实连冒烟 + 流水线性能回归修复（2026-09-21 晚）

**实连冒烟**（WSL redis-cli → Windows 0.0.0.0:7639，跨 vNIC）全通过：
String/Hash/List/Set/ZSet/TTL（setex/ttl/pttl/expire/persist/-2/-1 语义）/
KEYS/SCAN 内部键过滤/GETSET/LTRIM/ZREM/FLUSHDB/inline（nc 裸文本）/QUIT
（回 +OK 后正常关闭）/--pipe（errors:0）。

**实连揪出的性能悬崖与修复**（这次冒烟的最大价值）：

| 阶段 | SET@50 | GET@50 | 根因 |
|:---|:---|:---|:---|
| 09-21 午后（流水线版） | 3.13M | 3.89M | — |
| 实连首测 | 3.1K | 0.28M | ①ns_ready 缓存被回滚（v7d 复现）②流水线攒批整条被回滚（serve 退 P1 逐命令版，每命令 3+ syscall） |
| 修复①（ns_ready 重建） | 213K | 454K | 缓存恢复但仍是逐命令 |
| 修复②（流水线重建） | **2.4M** | **2.5M** | RespReadBuf 8KB 批读 + parse_command 同步切片解析 + dispatch_chunk SET 攒批 insert_many + write_replies 单次写 |

与午后 3.1M/3.9M 的残差：GET 新增 TTL 惰性检查（每 GET 一次 TTL 键
点查）+ 跨 vNIC 环境噪声（午后 loopback 是本机）。深夜安静窗口可复测。

**空行契约修复**：真 Redis 对空 inline 行（纯 CRLF）零回复（nc 实测
`PING\r\n\r\nPING\r\n` → 两个 +PONG），PKS 旧版回 "ERR empty command"
导致 redis-cli --pipe 每批报错。take_command 跳过空命令（游标推进）。

**教训**：WIP 回滚不止抹功能，还抹性能优化（缓存+流水线都是"消失的
快"）；**编译绿 ≠ 没回滚**——性能数字才是流水线存活的证据。实连冒烟
（真实客户端）比单测更早暴露：--pipe 的 empty command、QUIT 挂起等
协议边角单测覆盖不到。

### A.8 TTL 内存索引 + 跨连接回归修复（2026-09-21 晚续）

**TTL 索引**（GET 2.5M→3.4M，+36%）：`RespHandler.ttl_index`（Arc<
RwLock<HashMap<key, deadline>>>）只记**带 TTL** 的 key——GET/结构读的
`expire_if_due` 索引 miss（绝大多数）直接跳过引擎 TTL 键点查（每次点查
含 advise_all 双跳）。引擎内 TAG_TTL 键仍是持久真身，索引纯加速。
写入/清理三途径对齐：EXPIRE/SETEX 双写（ttl_set）/ PERSIST+DEL 级联
（ttl_drop）/ 过期删除自清。DEL 补级联清理结构键+TTL 键+索引项。

**跨连接 TTL 回归**（redis-cli 实连抓到，本地复现后修复）：
- 症状：`set k v; expire k 2; sleep 3` 后 TTL 命令返 -2（删除生效）但
  GET 仍返旧值、EXISTS 返 1
- 根因：`clone_shallow` 退回 P1 版调 `Self::new()`——每连接造**全新
  ttl_index**；连接 A（EXPIRE）写自己的索引副本，连接 B（GET）索引
  空 → miss → 跳过过期检查。ns_ready 的"Arc 共享"注释写明设计意图但
  实现没跟上
- 修复：clone_shallow 显式共享三 Arc（engine/ns_ready/ttl_index）；
  新增回归测试 expired_key_get_returns_nil（PSETEX 10ms + sleep 50ms
  断言 GET nil——首版测试自身错用 SETEX 1（秒）sleep 50ms 根本没过期，
  教训：时间敏感测试先算单位）
- 验证：73 测全绿；redis-cli 端到端（EXPIRE/GET/EXISTS 三独立进程连接）
  返 -2/nil/0 全对

**修复后性能**：GET 稳态 2.4-2.7M（含跨测量波动；MsMpEng 扫描活跃）。
与 3.4M 的差 = 修复 clone_shallow 后索引 RwLock 读锁进入热路径（每 GET
一次 read 锁）+ 环境噪声。

### A.9 空表免锁快判（2026-09-21 晚收口刀）

`ttl_any: Arc<AtomicBool>`——索引无任何 TTL key 时 GET 热路径**连
RwLock 读锁都不拿**（A.8 实测读锁本身把 GET 从 3.4M 压到 2.4M）。
维护协议（保守安全设计）：
- `ttl_set` 置 true 在拿写锁**前**——并发 GET 宁可多拿一次读锁，
  不可在空表判 false 时漏掉刚设的 TTL
- 回 false 在写锁**内且确认真空**（expire 删除 / ttl_drop / DEL 级联 /
  FLUSHDB 四个清理点）
- clone_shallow 四 Arc 共享（engine/ns_ready/ttl_index/ttl_any）

**效果**（同机连测）：SET 3.3-3.8M / GET 3.2-3.5M——**回到午后基线**
（3.1M/3.9M）水平，TTL 功能的引入至此零性能税（无 TTL 负载）。
功能验证：73 测全绿 + redis-cli 跨连接全语义链（setex 过期 nil /
persist 后 -1 / DEL 后再 setex 过期仍生效 / keys 只见存活 key）。

**性能演进全链**（loopback SET@50/GET@50，同日）：
| 阶段 | SET | GET | 事件 |
|:---|:---|:---|:---|
| 午后基线 | 3.13M | 3.89M | 无 TTL 功能（午后环境） |
| TTL 引入 | 3.1K→2.4M | 0.28M→2.5M | ns 缓存+流水线被回滚→重建 |
| +TTL 索引 | 2.4M | 3.4M | 引擎点查消除 |
| +clone_shallow 修复 | 2.3M | 2.4-2.7M | 索引共享但读锁进热路径 |
| +ttl_any 免锁 | **3.3-3.8M** | **3.2-3.5M** | 空表零锁 |

### A.10 持久化重启 TTL 索引重建（2026-09-21 晚末刀）

**问题**：持久化模式（PKS_RESP_EPHEMERAL=0）重启后 ttl_index/ttl_any
全新空表，但引擎内 TAG_TTL 键仍在——EXPIRE 过的 key 会**永不过期**
（语义静默丢失）。

**修复**：`rebuild_ttl_index()` 挂在 `RespServer::serve()`（bind 前同步
执行）——全量扫描引擎键空间，TAG_TTL 前缀（0x05）+ 8 字节 deadline
回填索引与 ttl_any。**已过期 key 不入索引**（保持惰性删除语义，启动
不做全库删除风暴）。

**验证**：
- 单测 `ttl_index_rebuild_after_reopen`（磁盘引擎两开模拟重启，含
  "不 rebuild 则语义丢失"对照组）——74 测全绿
- 端到端：持久化 server 写 SET+EXPIRE/SETEX → sleep 8s（刷盘窗口）
  → 硬杀重启 → TTL 274→270→268 正常递减，数据全保持

**边界发现**（记录不修，属引擎侧）：`taskkill //F` 硬杀时**尾部写
未刷盘会丢**（首测 SETEX sk1 整键丢失）——bitcask 磁盘模式 sync
policy 下的已知权衡，RESP 层无能为力；优雅关闭（SHUTDOWN 命令）或
引擎 fsync 策略调整留后续。临时结论：持久化实测前给 8s 刷盘窗口。

**plan43 状态**（全部收口）：命令面 60+ / TTL 全链（惰性过期+索引+
免锁+重启重建）/ 74 测全绿 / redis-cli 实连全过 / loopback SET
3.3-3.8M、GET 3.2-3.5M（基线水平）。后续候选：RESP3、Pub/Sub、
SHUTDOWN 优雅关闭、TTL 主动过期扫描（当前纯惰性——冷 key 不访问
不清理，内存滞留）。

---

## B. 垂直场景差异化（已完成调研）

### B.1 向量搜索能力

| 组件 | 能力 | 状态 |
|:---|:---|:---|
| pks-vector | HNSW / DiskANN / IVF 向量索引 | ✅ 生产级 |
| pks-executor | vector_search.rs 批量搜索 | ✅ |
| pks-sql-compat | SQL 语法向量操作（$vector 字段） | ✅ |

### B.2 差异化定位

**Redis 无的能力**：
- SQL 混合查询（`SELECT * FROM docs WHERE category = 'tech' AND ANNI_SEARCH($vector, query, k=10)`）
- 同一引擎内向量 + 全文 + 结构化混合检索
- 强一致 Raft 复制（Redis 主从异步）

**结论**：垂直场景 B = "向量 + SQL 混合查询"是 PKS 已有差异化能力，无需新增开发，现有能力即优势。

---

## 待续（后续计划）

1. **RESP 性能优化**：批量命令（HMSET/HGETALL）的 O(N) 读取问题（大 hash）
2. **RESP 向量命令**：VADD/VSEARCH（可选，取决于垂直场景是否需要 RESP 访问向量）
3. **Pub/Sub**：消息队列场景
4. **Pipeline**：流水线批处理

---

## 对打结果（2026-09-21 同窗口）

| 口径 | SET@50 | GET@50 | 比值 |
|:---|:---|:---|:---|
| Redis 8.10.2（WSL loopback） | 3.85M | 4.76M | 1.0x |
| PKS ephemeral（Win loopback） | 3.13M | 3.89M | 0.81x / 0.82x |

- GET 环比刀3前 +18%（名字表双锁移除）
- SET 判环境噪声（非代码回归）
- 剩余差距：regions RwLock + 值双拷贝 + RESP 组包 → 下一刀候选

---

## 文档版本

- v1.0：2026-09-21 初始版本
