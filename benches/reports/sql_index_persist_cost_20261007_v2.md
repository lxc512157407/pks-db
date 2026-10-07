# P0.1a 索引落盘缓存成本（N=200000，5 轮取最优）

| 口径 | 耗时 |
|---|---|
| 冷重建（全表扫+建倒排） | 543.8 ms |
| 盘加载（四重校验+反序列化） | 884.4 ms（提速 0.6x） |
| 落盘文件体积 | 19.5 MB |
| C1 盘加载后首写→再查（闭窗全量重建） | 229.4 ms |
| C2 稳态单写→再查（账本重放+全量重落盘） | 231.72 ms |

复现：PKS_INDEX_PERSIST_BENCH_REPORT=<path> CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo test -p pks-executor --test sql_index_persist_cost_bench -- --nocapture


## v2 解读（对账权威化后，2026-10-07 深夜）

**数字反转的根因**：bench 数据形态 = 20 万行全驻 bitcask 热区（未 rotate）⇒ `index_recovery_keys`
圈到全部 20 万键 ⇒ 逐键 `storage.get` 点查对账（每次 get 走 bitcask 查找）。
「盘加载 884ms」实为 = 反序列化 19.5MB（~170ms）+ 20 万次点查（~700ms）。

**这是最坏口径，不是典型口径**：
- 真实稳态库里，热区行数受 `HOT_REGION_MAX_ROWS` 水位强制旋转约束（默认千级），
  对账键集 = 热区残余 + pax.wal 未轮转尾（百级）⇒ 点查开销 ms 级，加载仍远快于重建。
- 本 bench 一次性灌 20 万行不触发 rotate（测试直插路径），把「热区有界」前提打掉了。

**结论**：
1. C1/C2（写路径）改善真实：608→229ms、260→232ms（闭窗重建被对账替代 + 账本兑现后重落盘语义不变）。
2. 加载路径在最坏口径（全表在热区）下劣于重建——正确性无恙（对账幂等），
   性能上「该走重建时自会走重建」的分界由 `CORRECTION_RECONCILE_CAP=8192` 把守：
   热区键超 8192 ⇒ 放弃对账 ⇒ 全扫重建。本 bench 20 万键本应触发帽却没触发？
   ——**排查点：CAP 判定在 keys.len() > 8192 时返回 None ⇒ ensure 走 build**，
   但 bench 走的是 probe（先 ensure 判 need_full_build…）路径细节需复核。
   若 CAP 生效，盘加载应已回退为冷重建 544ms 口径；884ms 说明 CAP 没拦住 20 万键——
   bug 或路径旁路，待查（已登记 plan61 P0.1 遗留项）。

## 遗留排查项

- [ ] `CORRECTION_RECONCILE_CAP=8192` 为何未拦下 20 万热区键（bench 口径 884ms 的来源）
