# BATCH-126：RESP 淘汰 LRU/LFU 真实化（per-key 访问统计）

> 2026-10-23。清偿 HANDOFF-2026-10-23 §二-C 挂账（源头 = BATCH-108 §三「LRU/LFU 是
> 近似：引擎无 per-key 访问统计」）。动手前按五点门交叉验证，全部留证于 §一。

## 一、交叉验证（动手前）

| 面 | 检索 | 结果 |
|---|---|---|
| 挂账原文 | `docs/audit/BATCH-108.md:60-62` + HANDOFF §二-C | 属实：`allkeys-lru`/`allkeys-lfu`/`volatile-lru`/`volatile-lfu` 与 random 同实现（`swap_remove(0)` 任意顺序） |
| 工作区 WIP | `git status --short crates/pks-resp/`（29 条 M） | **全部为行尾伪差异**：`git diff -w` 零内容差异（numstat 301/301 对称、`-w` 无输出）。全仓抽样 200 条 M 中 198 条同性质 ⇒ 交接 §五「大规模 WIP」把 CRLF↔LF 差异计入了（真实内容 WIP = 少数 + untracked 2369） |
| 基线 | `cargo test -p pks-resp --lib` | 196/196 绿（改前归因基线） |
| 命令面 | `dispatch.rs` match 分支 | 120 命令 + handlers 原生分支（set/get/exists/select/command/ping/echo/quit） |
| 架构 | `serve.rs:127` `clone_shallow` | `mem: Arc<MemoryState>` 跨连接共享（CONFIG SET 全局生效）⇒ 统计天然挂得上去，无需全局 static |

## 二、实现

### 2.1 统计结构（`commands_ext/memory.rs`）

- `AccessStats`（挂 `MemoryState`，随其 Arc 跨连接共享 = Redis 语义：LRU/LFU
  元数据属于键本身，任一连接访问对全局淘汰可见）：
  - 按 db 分桶 `HashMap<u8, HashMap<Vec<u8>, AccessStat>>`——`get(&[u8])` 走
    `Borrow<[u8]>` 零分配查询；
  - `AccessStat { last_ms, freq }`：`touch` 更新时钟 + 频率饱和 +1（u32）。
- 公开面：`access_touch`/`access_get`/`access_remove`/`access_clear(_db)`/
  `retain_live`（剪幽灵）/`len`（观测）。

### 2.2 埋点（`handlers.rs::dispatch`，memory_gate 放行之后）

- 记 `touched_keys(name, rest)` 返回的 key（当前连接 db）。
- 时序即语义：**入队（QUEUED）/认证拒绝/订阅态拒绝/OOM 都不构成访问**；
  淘汰在上一行已完成（选择器读的是本命令之前的统计，正确）。
- `EXEC` 递归 `h.dispatch`（multi.rs:32）⇒ 队列命令在真正执行时记账。

### 2.3 key 提取表（`touched_keys`）

- `NO_KEY`：认证/服务器/扫描/事务/PubSub 类（PING/INFO/CONFIG/KEYS/SCAN/
  RANDOMKEY/MULTI/EXEC/SUBSCRIBE/FLUSH*…）——不刷新任何 key 的时钟
  （Redis 同语义）；`WATCH` 在本实现中显式拒绝，不记账。
- `ALL_ARGS`：DEL/UNLINK/TOUCH/EXISTS/MGET + 集合聚合/STORE 族（全部参数是 key）。
- `TWO_KEYS`：RENAME/RENAMENX/COPY/LMOVE/RPOPLPUSH/SMOVE（源+目标都记）。
- `KEY_VALUE_PAIRS`：MSET/MSETNX（偶数下标是 key）。
- 默认：首参数即 key（GET/SET/EXPIRE/H*/L*/S*/Z*/INCR 族/MOVE…）。

### 2.4 选择器（`select_victim`）

| 策略 | 规则 |
|---|---|
| `allkeys-lru` | `last_ms` 最小（最久未访问） |
| `allkeys-lfu` | `freq` 最小（平局取 `last_ms` 更旧） |
| `volatile-lru`/`volatile-lfu` | 先过滤 `has_ttl`，规则同上；无 TTL 候选 ⇒ None（OOM） |
| `volatile-ttl` | deadline 最近（不变） |
| `*-random` | 任意（HashMap 迭代序） |
| `noeviction` | 永远 None（OOM 语义不变） |

**无统计的 key（历史键/非 RESP 入口写入）按 `(last_ms=0, freq=0)` 最冷处理**。

### 2.5 清理

- 淘汰命中后 `access_remove(victim)`；
- 淘汰循环后 `retain_live(cands)` 剪除幽灵（历史 DEL/过期残留）——淘汰路径
  本就是全量精算，O(keys) 边际成本可忽略；
- `FLUSHDB` 只清当前库桶、`FLUSHALL` 全清（与 TTL 索引同款多库纪律）。

## 三、能力边界（诚实登记）

- **LFU 计数为单调 u32**（无 Redis 的 8-bit 饱和 + 概率衰减）；**LRU 时钟为毫秒
  时间戳**（非 24-bit 相对时钟）。排序语义等价，刻度不同。
- **统计在 RESP 层**：绕过 RESP 直接写引擎的入口（DSQP/SQL/复制流）不记账，
  其 key 在淘汰时按最冷处理——对"RESP 为主的实例"正确，混跑实例略偏保守。
- `touched_keys` 默认「首参数即 key」：未来新增**无 key** 命令须补进 `NO_KEY`，
  否则会把首参数误记为访问（只影响淘汰选择，不影响数据正确性）。
- 热路径成本：每执行命令一次 `parking_lot::Mutex` 短锁 + 一次 HashMap 写入
  （Redis 单线程模型同类成本）；`maxmemory == 0` 时闸门早退但**埋点仍执行**
  （统计与淘汰策略解耦，CONFIG SET 切策略后立即有历史可依据）。

## 四、验证

| 测试 | 覆盖 | 结果 |
|---|---|---|
| `commands_ext::memory::tests::lru_picks_least_recently_touched` | LRU 选最旧（freq 高不救） | 绿 |
| `...::lfu_picks_least_frequent` | LFU 选最低频（最近访问不救） | 绿 |
| `...::untouched_key_is_coldest_for_both` | 无统计 = 最冷 | 绿 |
| `...::volatile_lru_only_considers_ttl_keys` | volatile 过滤 TTL | 绿 |
| `...::volatile_lfu_without_ttl_candidates_returns_none` | 无 TTL 候选 ⇒ None（OOM） | 绿 |
| `...::volatile_ttl_still_prefers_nearest_deadline` | ttl 策略回归 | 绿 |
| `...::random_policies_still_work` | random/noeviction 回归 | 绿 |
| `...::touched_keys_classification` | 5 类 key 提取 + 空参数不 panic | 绿 |
| `...::access_stats_touch_get_remove_and_clear` | 统计 CRUD + db 隔离 | 绿 |
| `...::access_stats_retain_live_prunes_ghosts` | 幽灵剪除 | 绿 |
| `commands_ext_tests::a26_lru_evicts_least_recently_accessed` | 端到端：GET 刷新后淘汰最旧 | 绿 |
| `commands_ext_tests::a26_lfu_evicts_least_frequent` | 端到端：淘汰最新写入但最低频的 key（LFU 不得退化为 LRU） | 绿 |
| `commands_ext_tests::a26_dispatch_records_key_access` | 埋点面：SET/GET 记账、PING/KEYS 不记、MULTI 入队不记、EXEC 记 | 绿 |
| resp lib 全量 | `cargo test -p pks-resp --lib` | **209/209 绿**（基线 196 + 新增 13） |

回归锚：`a26_*` 三个端到端测试 + memory.rs 单测组（选择器方向性由 LRU/LFU
互逆场景双向锁定）。

## 五、文档同步

- `README.md:138` 边界列：近似 → 真实 per-key 统计（含 LFU 无衰减/毫秒戳注明）。
- `docs/USER_GUIDE.md:269`（`PKS_RESP_MAXMEMORY_POLICY` 行）、
  `docs/architecture.md:904`（RESP 入口段）同步。
- HANDOFF §二-C 标记已清偿。

> **提交注意（共享文件）**：`docs/architecture.md:904` 是超长段落行，本批的
> 「LRU/LFU 真实化」一词改动与**同事同行的内容 WIP**（ephemeral/持久化/PAX
> 快照描述更新）落在同一行，hunk 级无法拆分——提交时需人工决定：待同事
> 落定后 rebase，或整行接受其 WIP + 本批一词一并入库。`README.md` 的 hunk
> 独立（仅 Redis 行），可安全 `git apply --cached` 单摘。
