# plan61 P0.1 稳态索引加载收益（N=200000 直列 + 100 热区，5 轮取最优）

| 口径 | 耗时 |
|---|---|
| 恢复键集规模（形态证明） | 0 行（CAP=8192） |
| 冷重建（全表扫+建倒排） | 501.7 ms |
| 盘加载（四重校验+反序列化+点查对账） | 181.9 ms（提速 2.76x） |
| 缓存快照体积 | 19.54 MB |
| 双探针命中（重建/加载，ts=100 与 ts=N+50） | [1, 1]/[1, 1] |
| 加载路径证据（快照 mtime） | 首探未重写快照（真走加载） |

形态：10 批×20,000 行走 `insert_many_binary`（≥8192 ⇒ bulk 直列写，不经热区不写 WAL）；
追加 100 行小写落热区；`save()` 两次收缩 `.wal.old`。冷重建口径删 `.idxcache`+`.idxdelta`。

判读：恢复键集 0 ⇒ 对账不动键（corrected=false）⇒ 加载分支不重写快照；重建分支必 persist
重写快照。故快照 mtime 不变即证明口径 B 真走加载（回退重建会在首探时重写快照）。
delta 追加层（c42eef455）已生效，盘加载口径含 delta 重放。

复现：PKS_INDEX_PERSIST_BENCH_REPORT=<path> CARGO_TARGET_DIR=D:/pks-cache/pks-db/target CARGO_BUILD_JOBS=4 cargo test -p pks-executor --test sql_index_load_steady_state_bench -- --nocapture

