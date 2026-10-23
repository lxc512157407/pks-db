# BATCH-131：RESP 阻塞弹出解锁（BLPOP/BRPOP）

> 2026-10-23。用户拍板解锁 Redis 定性不做清单（HANDOFF §三-5）。

## 实现

- **等待注册表**（新模块 `src/blocking.rs`）：每 `(db,key)` 一个 `Notify`；
  写侧 `notify_one()`（无等待者时留 permit——「先写后等」竞态不丢唤醒）；
  等待侧多 key 并发等（短命监听任务 + mpsc 汇合，零新依赖）。
- **serve 层异步拦截**（`serve.rs::connection_loop`）：BLPOP/BRPOP 不进同步
  dispatch（会占死 tokio worker）——批内其余命令先 `dispatch_chunk` 冲刷保序，
  阻塞命令 await `blpop_wait`；MULTI 态/订阅态/未认证回退非阻塞 fallback。
- **dispatch 非阻塞 fallback**（`cmd_blpop_nb`）：MULTI/EXEC 内立即尝试、
  空列表回 `NullArray`（Redis：事务内不阻塞）。
- **通知点**：lpush/rpush/lpushx/rpushx/linsert 成功 + lmove/rpoplpush 目标写入。
- **新应答帧** `Reply::NullArray`：超时回 RESP2 `*-1` / RESP3 `_`（Redis 契约；
  与 `Reply::Nil` 的 bulk nil 区分）。
- `touched_keys`：blpop/brpop 末参是 timeout（`LAST_ARG_TIMEOUT` 特判），
  访问统计/版本戳只记 key 部分。
- 错误面：超时非数字 "timeout is not a float or out of range"、负数
  "timeout is negative"（Redis 原文）。

## 验证

| 测试 | 覆盖 |
|---|---|
| `blocking::tests::notify_before_wait_is_not_lost` | permit 语义（先写后等） |
| `blocking::tests::wake_on_any_key` / `no_notify_times_out` | 多 key 唤醒/不误唤醒 |
| `commands_ext_tests::a31_blpop_brpop_nonblocking_dispatch` | dispatch 非阻塞 + 多 key 顺序 + 参数错误 |
| `a31_blpop_inside_multi_is_nonblocking` | 事务内不阻塞 |
| `serve::blocking_e2e_tests::blpop_wakes_on_cross_connection_push` | 真实 TCP 双连接跨连接唤醒 |
| `blpop_timeout_returns_null_array` | 真实阻塞到超时 + `*-1` |
| `brpop_pops_from_tail` | 尾弹方向 |

## 边界（诚实登记）

- `Notify` 不保证 FIFO：多等待者时唤醒顺序不严格等于阻塞先后（Redis 是 FIFO
  队列）；单等待者/单写者场景语义一致。
- 阻塞期间本连接不处理其他命令（Redis 同：阻塞客户端不下发新命令）；
  Pub/Sub 消息在阻塞期不投递于本连接（订阅态直接回退非阻塞路径）。
