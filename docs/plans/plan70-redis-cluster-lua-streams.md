# plan70 — Redis 企业面三件立项：Cluster / Lua 脚本 / Streams

> 状态：**Phase A done（BATCH-138）+ Phase A+ 消费者组 done（BATCH-139，
> 2026-10-24，差分对拍 ALL PASS 176/0）**；Phase B/C 立项未开工。
> 交叉验证基线（2026-10-23，BATCH-129~132 同窗口）：全仓零基础——无 CRC16/
> hash-slot/MOVED-ASK 协议、无 lua/mlua 依赖、无 XADD/XREAD 结构；三者各是
> 独立工程，非会话级补丁，故立项分批而非一次性落地。

## 范围与里程碑（按依赖排序）

### Phase A — Streams（最小，无新架构）
- 数据结构：`XADD`/`XLEN`/`XRANGE`/`XREVRANGE`/`XREAD`/`XDEL`/`XTRIM`，
  底层复用 list/zipper 存储面（entry-id = ms-seq 持久生成器）。
- 消费者组（`XGROUP`/`XACK`/`XPENDING`/`XCLAIM`）二期——一期先做无组读写。
- 锚点：RESP `structures/` 新 stream_io.rs；语料 `resp/streams.slt`。
- 预估：3~4 天（含语料与差分对拍真 Redis 8.x）。

### Phase B — Lua 脚本（EVAL/EVALSHA/FUNCTION）
- 依赖选型：mlua（Lua 5.4，vendored）vs rlua——开工前 spike 定型；
- 沙箱边界：禁 io/os 库、指令数上限（防死循环占 worker）、脚本只读集群
  键声明（`KEYS[]`）；
- 与 BATCH-131 阻塞面互斥：脚本内禁 BLPOP（Redis 同款语义）。
- 锚点：pks-resp 新 `lua_cmds.rs` + `Cargo.toml` 新依赖（独立 PR，feature
  `resp-lua` 门控——不用不打包）。
- 预估：5~7 天（含沙箱 fuzz）。

### Phase C — Cluster（最大，依赖分布式面）
- 前置：Multi-Raft 路由面（pks-distributed）与 RESP hash-slot 映射；
- `CLUSTER MEET/NODES/SHARDS`、`MOVED/ASK` 重定向、`ASKING`；
- 客户端兼容面优先（redis-rs cluster 模式实测）。
- 锚点：pks-distributed 新 cluster 模块 + pks-resp 路由钩子。
- 预估：2~3 周（含跨节点故障注入）。

## 非目标（诚实边界）
- 不做 Redis Cluster 的 gossip 全量协议兼容（只做客户端可用的最小路由面）；
- 不做 Lua 调试器/长驻 FUNCTION 库管理面（一期只 EVAL/EVALSHA）；
- Streams 不做 RADIX 树内存优化（list 近似，语义一致、内存形态不同——
  差分对拍按语义口径）。

## 解锁依赖
- Phase A 无前置，可立即开工；
- Phase B 依赖 Cargo 新依赖评审（vendored lua 体积影响镜像）；
- Phase C 依赖 pks-distributed 当前 Multi-Raft 稳定（同事域，需对齐窗口）。
