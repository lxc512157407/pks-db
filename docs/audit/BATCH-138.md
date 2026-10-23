# BATCH-138：RESP Streams 命令面（plan70 Phase A）

> 2026-10-24。用户拍板"cluster/Lua/Streams 都可以做"后按建议优先级先做
> Streams（意义最明确：兑现 RESP 面生态兼容投入；成本最低：复用 list 存储
> 面 + BATCH-131 Notify）。plan70 Phase B（Lua feature flag）/ Phase C
> （Cluster）不在本批。

## 一、轮子盘点（不重复造轮子）

- **存储面**：`structures/io_core.rs` 的 shard 分片读写（`shard_load/shard_
  store/shard_remove`，>CHUNK_SIZE 自动分片）+ 计数器（`counter_set/get/
  clear`，XLEN O(1)）全套现成——stream 照 list 模式接 `TAG_STREAM=0x06`。
- **阻塞面**：`blocking.rs` 的 (db,key)→Notify 注册表 + `wait_any`（BATCH-131）
  现成；新增 `key_notify_waiters`（`notify_waiters` 全员唤醒变体，与 list 的
  `notify_one` permit 链式语义区分——流数据读后仍在，多个 BLOCK 读者都应见
  新 entry；虚假唤醒由等待方 re-check 兜底）。
- **serve 拦截**：BLPOP/BRPOP 的 serve 层异步拦截形态（BATCH-131）原样扩一臂。
- **接线点**：`touched_keys`（XREAD 特例：STREAMS 后前半段是 key 列表）、
  `is_memory_growth_cmd`（xadd/xdel/xtrim 收录，估算偏保守早触发淘汰）。

## 二、实现

- `structures/stream_io.rs`（新）：`StreamEntry{ms,seq,fields}` + 编解码
  （count + u64 BE id 头 + len-prefixed 字段体，codec.rs 同风格）+
  `xadd_resolve_id`（ID 生成纯函数：`*` 全自动同 ms 取 seq+1/新 ms 取 0/
  时钟回拨兜底不低于 last；`ms-*` 半自动；显式须严格递增，首条 0-0 拒绝）
  + `parse_bound`（`-`/`+`/`ms`/`ms-seq`，start 缺省 seq=0、end 缺省 seq=MAX）
  + `stream_load/store/len`（空流删键清计数器，与 list 同口径）。
- `commands_ext/stream_cmds.rs`（新）：XADD（NOMKSTREAM/MAXLEN/MINID；
  `~` 恒精确——全量重写修剪无近似，LIMIT 显式拒绝）/ XLEN / XRANGE /
  XREVRANGE（二分定位）/ XREAD（COUNT；BLOCK 走 serve 拦截）/ XDEL /
  XTRIM（返回删除数）。XDEL/XTRIM/XADD 修剪 = 全量重写（list 同款策略，
  诚实边界：非 radix-tree 节点级删除；消费者组 XGROUP/XREADGROUP/XACK 留
  Phase A+）。
- 接线五处：`structures/mod.rs`（tag+模块）、`blocking.rs`（waiters 变体）、
  `commands_ext/mod.rs`、`dispatch.rs`（7 臂）、`serve.rs`（BLOCK 拦截臂）、
  `memory.rs`（增长命令 + touched_keys）。

## 三、e2e 抓出的真回归与根因（本批核心价值）

XREAD BLOCK 跨连接唤醒测试首轮**超时失败**。逐层探针定位（accept/读批/
dispatch 出口/单元级 notify 闭环全正常，最终打印 B 回执 `$5\r\n100-1` 齐
全）：**`$` 边界在 BLOCK 循环里每圈惰性重解析**——XADD 落库唤醒读者后，
读者重读 top 得到新 entry 自身 id，`id > $` 恒假，新 entry 被自己的语义滤
掉。Redis 语义：`$` = **命令受理时**的 top，冻结不随写入移动。

修复：`resolve_bounds` 循环外一次解析并冻结，`xread_once` 改收外部边界
（stream_cmds.rs）。教训归档：**"惰性求值"用在游标/边界语义上 = 默认把
'未来' 当作 '现在'**——任何 BLOCK 类命令的快照参数（XREAD `$`、 future
XREADGROUP `>`）都必须受理时冻结。**已固化为回归测试**（`xread_block_
wakes_on_cross_connection_xadd` 真实 TCP 跨连接，非 mock）。

## 四、测试（243/243 绿，pks-resp lib 全量）

- 单测 6：`xadd_resolve_id`（全自动/半自动/显式冲突/首条 0-0）、`parse_bound`
  （四形态 + start/end 缺省 seq 不对称）、MAXLEN/MINID 复合修剪、XREAD 参数
  解析（COUNT/BLOCK/$/不平衡报错）。
- e2e 4（真 TCP）：`stream_basic_roundtrip`（XADD/XLEN/XRANGE/XREVRANGE/
  XREAD/XDEL/XTRIM/冲突 ID 报错全链）、`xread_block_wakes_on_cross_connection_
  xadd`（BATCH-138 根因回归锚）、`xread_block_timeout_returns_null_array`
  （150ms 真阻塞计时断言）、`stream_xadd_maxlen_and_nomkstream`。
- 回归：blpop 组 4/4、blocking 组 12/12、memory 组 15/15 全绿（notify/
  touched_keys/memory_gate 接线无扰动）。

## 五、文档同步

- `lib.rs` 47 行"明确不做"清单更新：Streams 移出（→ ⚠️ 部分支持，见
  plan70 Phase A）；cluster/Lua 维持不做。
- `docs/plans/plan70-redis-cluster-lua-streams.md` 状态行：Phase A done。
- pks-resp 命令数 130 → 137（+7）。
