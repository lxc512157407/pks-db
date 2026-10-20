# BATCH-108：RESP maxmemory + 淘汰策略（CONFIG SET 从"拒绝"到"真实生效"）

> 2026-10-21。BATCH-107 wire 三修之后，按用户拍板"真正动手前先交叉验证是否属实"，
> 对"RESP 缺 maxmemory/淘汰"做五点交叉验证，确认是真缺口后实现。

## 一、五点交叉验证（动手前，全部留证）

| 面 | 检索 | 结果 |
|---|---|---|
| 提交历史 | `git log --all -i --grep="maxmemory\|evict\|淘汰\|LRU"` | 命中均为**存储/近似索引缓存**的 LRU/LFU（pks-storage/adaptive_cache、pks-approx/cache），与 RESP 协议面无一条 |
| 工作区 WIP | `git status --short crates/pks-resp/` | 空（无同事在改） |
| 计划文档 | `grep -rn "maxmemory\|淘汰策略\|eviction" docs/plans/ docs/audit/ docs/roadmap.md` | 仅 plan33 tiered eviction（存储分层）与 roadmap TinyLFU（缓存）——无 RESP 项 |
| 测试语料 | `grep -rn "maxmemory" crates/pks-resp/src/` | `commands_ext_tests.rs:1747` **断言 CONFIG SET maxmemory 必须报未知选项**（旧契约把"不做"固化为测试）；`scan_info.rs` 的 CONFIG GET 硬编码 `"maxmemory"→"0"`、`"maxmemory-policy"→"noeviction"` |
| 源码 | 同上 | 无任何淘汰/上限代码路径 |

结论：**确属真缺口**——不是"实现了没接"，而是 CONFIG SET 主动拒绝、
INFO/GET 报静态假值。旧测试断言是"v1 边界"而非产品语义，本批随契约变更同步更新。

## 二、实现

### 2.1 配置面（`commands_ext/memory.rs`，新模块）

- `MemoryState`（Arc 共享 → `clone_shallow` 第六个共享 Arc；CONFIG SET 对
  所有连接即时生效）：`maxmemory`（0=不限制）、`maxmemory-policy`（八种
  Redis 取值全接受：noeviction / allkeys-random·lru·lfu / volatile-random·
  lru·lfu·ttl）、`baseline`/`since_write`（增量化估算）、`evicted_keys`。
- `parse_memory_arg`：`1024` / `100kb` / `100mb` / `1gb`（1024 进制，Redis
  `memtoll` 口径）；lib 导出 `parse_maxmemory` 供启动配置复用。
- `CONFIG SET maxmemory` / `maxmemory-policy` → `+OK` 且**真实生效**；
  非法值回 Redis 原文错误（`argument couldn't be parsed into an integer` /
  `Invalid argument 'x' for CONFIG SET 'maxmemory-policy'`）。其余参数维持
  "未知选项"错误（不做 no-op 假装可配的旧纪律不变）。
- `CONFIG GET` 返回动态真值；`INFO memory` 新段：`used_memory(_human)` /
  `maxmemory(_human)` / `maxmemory_policy` / `evicted_keys`。

### 2.2 闸门（`handlers.rs::dispatch`，MULTI 拦截之后）

- 只拦**内存增长类**命令（SET/SETNX/SETEX/PSETEX/MSET/MSETNX/APPEND/
  SETRANGE/GETSET/INCR 族/HSET 族/LPUSH 族/LSET·LINSERT·RPOPLPUSH·LMOVE/
  SADD·SMOVE·*STORE/ZADD·ZINCRBY/RENAME·RENAMENX·COPY·MOVE）。
  DEL/EXPIRE/读取不拦——Redis 语义：超限只拒增长。
- `maxmemory == 0` 时闸门只做一次原子读 + 命令名匹配，零扫描（默认路径零回退）。
- 超限 → 全量精算（16 库 `engine.iter`）→ 按策略淘汰整 key
  （`expire_delete`：主键+结构键+chunk 尾片+member 键+计数器+TTL 索引全清）
  → 仍超限或 noeviction/无候选 → `-OOM command not allowed when used
  memory > 'maxmemory'.`（Redis 原文，错误类为 OOM 而非 ERR）。
- **流水线攒批绕过修复**：连续裸 SET 走 `cmd_set_batch`（insert_many）
  跳过 dispatch 闸门——`maxmemory != 0` 时强制退回逐条 dispatch。

### 2.3 内存口径（估算，明示）

`used_memory = Σ 引擎记录 (key.len + value.len + 32B 记录开销)`，覆盖 16 库
含内部 TTL 键/分片键/member 键（它们真占内存）。不是 RSS/分配器口径；
Redis 的 used_memory 同为分配器视角估算。
增量化：`baseline + since_write` 恒为保守上界（删除不扣减，只让估计偏高），
未越线免全扫；越线立刻精算并按需淘汰，淘汰后回写 baseline。

## 三、能力边界（诚实登记）

- **LRU/LFU 是近似**：引擎无 per-key 访问统计，`allkeys-lru`/`allkeys-lfu`/
  `volatile-lru`/`volatile-lfu` 与 random 同实现（任意顺序选牺牲者）。
  `volatile-ttl` 真实取 deadline 最近者。README 边界列已写明。
- 超限写被拒后**不补偿**：已写入的部分（多 key 命令如 MSET 是整体命令，
  闸门在命令前判定）不受影响；闸门估算偏保守，可能比 Redis 略早触发淘汰。
- 持久化形态下 `used_memory` 只算引擎索引内记录，不含磁盘文件。

## 四、验证

| 面 | 测试 | 结果 |
|---|---|---|
| 单位/策略解析 | memory.rs 内联 3 条（后缀/溢出/策略往返/命令分类） | **3/3** |
| CONFIG 真值 | a21_config_maxmemory_set_get（1mb 回读/策略回读/非法值原文） | **1/1** |
| noeviction | a21_noeviction_rejects_writes_but_allows_del_and_read | **1/1** |
| allkeys 淘汰 | a21_allkeys_eviction_keeps_writes_succeeding（200 写全 OK，键数被压住） | **1/1** |
| volatile 淘汰 | a21_volatile_eviction_spares_persistent_keys（无 TTL 键存活 + 键数被压住） | **1/1** |
| 结构整键淘汰 | a21_eviction_removes_whole_structure（zset 无半结构残留） | **1/1** |
| INFO memory | a21_info_memory_section（真实精算 > 0 + 配置回显） | **1/1** |
| 全量回归 | `cargo test -p pks-resp --lib -- --test-threads=2` | **195/195** |
| 编译门 | `cargo check -p pks-resp --all-targets` / `-p pks-db --bin pks-resp-server` | 0 error |

## 五、改动清单

- `crates/pks-resp/src/commands_ext/memory.rs`（新）：MemoryState/策略/大小
  解析/闸门/快照/淘汰/INFO memory 行 + 3 单测。
- `crates/pks-resp/src/commands_ext/mod.rs`：模块注册 + 攒批绕过修复。
- `crates/pks-resp/src/handlers.rs`：`mem` 字段 + dispatch 闸门。
- `crates/pks-resp/src/serve.rs`：`RespConfig.maxmemory/maxmemory_policy` +
  启动装配 + clone_shallow 共享。
- `crates/pks-resp/src/commands_ext/scan_info.rs`：CONFIG GET/SET 动态化 +
  INFO memory 段。
- `crates/pks-resp/src/lib.rs`：边界文档更新（RESP3/maxmemory 从 ❌ 移出）+
  `parse_maxmemory` 导出。
- `src/bin/resp-server.rs`：`PKS_RESP_MAXMEMORY` / `PKS_RESP_MAXMEMORY_POLICY`
  启动配置；ephemeral 分支改走带配置的 `serve`。
- `crates/pks-resp/src/commands_ext_tests.rs`：旧契约断言更新 + a21_* 6 条。
- `README.md`：Redis 行同步实况。

## 六、教训

1. **"拒绝即契约"会被测试固化**：旧测试断言 CONFIG SET maxmemory 报错，
   检索时会误读成"已有测试覆盖"——覆盖的是"不做"，不是能力。判定缺口要
   看**测试断言的方向**，不是测试是否存在。
2. **旁路入口要逐个数**：dispatch 闸门之外还有流水线攒批（insert_many）、
   MULTI 队列（EXEC 递归 dispatch 天然覆盖）、Pub/Sub 拦截。攒批旁路是本批
   唯一需要显式关闭的路径——上限生效时吞吐让位于正确性。
3. **淘汰必须整 key**：RESP 结构的物理布局是主键+TAG 头+chunk 尾片+member
   键+计数器，按单条引擎记录淘汰会留下半结构（member 复活/计数陈旧）。
   复用 `expire_delete` 的级联删除面，与 TTL 过期同一条清除权威。
