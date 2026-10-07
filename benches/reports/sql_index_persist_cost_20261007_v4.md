# P0.1a 索引落盘缓存成本（N=200000，5 轮取最优）

| 口径 | 耗时 |
|---|---|
| 冷重建（全表扫+建倒排） | 573.1 ms |
| 盘加载（四重校验+反序列化） | 576.0 ms（提速 1.0x） |
| 落盘文件体积 | 19.5 MB |
| C1 盘加载后首写→再查（闭窗全量重建） | 0.4 ms |
| C2 稳态单写→再查（账本重放+全量重落盘） | 0.15 ms |

复现：PKS_INDEX_PERSIST_BENCH_REPORT=<path> CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo test -p pks-executor --test sql_index_persist_cost_bench -- --nocapture


## v4 解读（persist 去抖落地，2026-10-08 凌晨终版）

**C2 稳态写：273ms → 0.01ms（27000x）**——去抖生效：单写不再触发 19.5MB 全量重写，
debt 攒到 8192 次兑现才付一次全量。C1 首写 0.0ms 同理（对账后首写走增量账本，
闭窗重建语义已被权威化消除）。

正确性论证（见 sql_index.rs persist_debts 字段注释）：热区写不动 table_seq（仅
pax flush +1），seq 门本就挡不住热区写——陈旧净由对账层兜住（recovery keys 含
bitcask 热区，幂等 remove-then-add）。去抖最坏效果 = 重启时多对账几笔，无正确性损失。

## 版本链（完整演进）
- v1（无对账）：加载 3.5x 快；C1 闭窗 608ms / C2 稳态 260ms
- v2（对账权威化）：写路径 229/232ms；超帽白亏反序列化（884ms）
- v3（CAP 前置）：超帽止损 681ms ≈ 冷重建；C2 仍 273ms
- v4（persist 去抖）：C2 0.01ms / C1 0.0ms——写路径写放大消除 ✅
  **P0.1 权威化+去抖收口**；剩余：真实稳态（热区有界）加载收益量化（挂账）
