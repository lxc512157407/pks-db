# Plan 36 落账：TPC-H 物化复用 + 全链路有界内存 + FSST——SF=3 稳、SF=5 冲

> 状态：S0/S1a/S2/S3/S4 代码全部落地并分段提交；S1b（FSST）按计划延后；夜间爬梯待窗口。
> 计划原文：`.zcode/plans/plan-sess_970ff85e-ad1c-4b07-b3e6-bea7c928021a.md`（三轮审计后定稿）。

## 1. 四条本质（定稿计划的核心论断）

1. **列存库不在链路上物化行式中间态**——旧路径 json! 树占 SF=3 峰值 ~90%（36GB 量级）。
2. **内存不变式 O(chunk) 四路成立**：load（流式物化）/ scan（lazy 块解压）/ 执行（FairSpillPool 溢写）/ diff（流式地板）。
3. **一次物化终身复用**：marker 指纹（gen_version + SF + codec + 8 表行数）命中即跳过生成。
4. **TPC-H 高冗余**：列存 + Zstd 后 SF=3 全集 ~1-2GB，page cache 可常驻。

## 2. 交付记录（分段提交）

| 段 | 内容 | 提交 |
|:---|:---|:---|
| S0 | 看门狗 `\Memory\Available Bytes` 口径（FreePhysicalMemory 不含 standby list，mmap 重负载误杀健康轮） | bb9d944f |
| S1a 前置 | `pax_stream.rs` 流式 writer（`PaxStreamTableWriter`：push_row → 1024 行块 Zstd 落盘 + 旁路 `.pax.idx`）；roundtrip 测试 4/4 | bb9d944f |
| S2 | 惰性块扫描 opt-in 全链路：`PaxBackend::open_path_lazy`（mmap + idx 按需解压单块即弃）+ `scan_columns_iter` + 流式 `PksScanExec`；eager-vs-lazy 差分测试为验收门 | 3add4ac5 |
| S1a/S3 接线 | `PksDbBuilder::with_pax_lazy_open` + `PksDb::open_path_lazy`（含 recover_from_disk）+ `PksSessionContext::new_with_runtime`（FairSpillPool + DiskManager） | 6dc9aae5 |
| S1a+S3+S4 bench 面 | `tpch_dataset.rs` 8 表流式物化 + 指纹复用；bench dataset/lazy/溢写环境默认开；diff 八表流式化 + 同源地板；**首物化 rename 句柄死锁终修（直写 final_dir）** | ab2571d8 |
| S1b FSST | **未做**（计划内可延后：不及字典+Zstd 基线则回退，需实测数据说话） | — |

## 3. 关键工程发现（排障证据链，防复踩）

### 3.1 builder.build() 不做恢复 → 必须 open_path_lazy

`PksDbBuilder::build()` 不调 `recover_from_disk`（entity_graph / AUTO_ID / 向量索引不恢复）；只有
`PksDb::open_path` / `open_with_config` 做。bench 若 builder 直连开库 → entity_graph 空 →
DataFusion catalog 表全 not found。`open_path_lazy` = builder lazy 分支 + recover，与 open_path 对偶。

### 3.2 create_table 系统列注入 → entity 回读

`PksDb::create_table` 自动尾追加 `_pks_uid`（String, nullable）+ `_pks_owner` 两列。物化 writer 若用
原始 8 列 entity 写 .pax，open 时 schema 10 列 vs 数据 8 列错位 → "PAX field name truncated"
（eager 读侧按 schema 列数跳字段名表）。修法：交接库 create_table 后 `db.get_entity()` 回读含系统列
的 entity 再写文件；`push_row` 对缺失字段补 Null 的语义顺带覆盖系统列。

### 3.3 首物化 rename Access Denied → 直写 final_dir（终修）

**现象**：SF=0.01 首次物化 8 表完成、marker 落盘后 `rename(0.tmp, 0)` 6 次重试全 PermissionDenied；
两跳 staging rename 第一跳同样失败。进程退出后手动 rename 必成功。
**排查**（句柄猎手脚本实测）：进程存活期间数据集**文件**句柄全部可独占（free），**目录**句柄锁定；
进程退出后全部 free。锁定者 = bench 进程自己——schemas 交接库（`PksDbBuilder::persistent` 开库
create_table ×8 后 drop）的 drop 链上有组件（audit writer / 冷分层后台等持 storage Arc）存活期
长于主流程，钉住目录句柄。修引擎 drop 链超出 plan36 范围（且涉及同事 WIP 域）。
**裁决**：放弃「tmp + 原子 rename」，直写 final_dir；**原子性改由 marker 承担**——marker 最后落盘，
崩溃中断 = 指纹不匹配 = 下轮自动重物化，正确性等价。代价仅崩溃后旧数据集不保（夜间单进程串行
作业，可接受）。旧方案残留（`{sf}.tmp` / `{sf}.staging*`）在物化头部 best-effort 清理。
**验证**：首物化 22/22 + 二跑指纹命中 0.2s 开库 22/22；目录无 tmp 残留。

### 3.4 TPCH_SF 桶名与行数倍率

`TPCH_SF` 是乘数语义（=1 → 真规范 SF=0.01，lineitem 60 万行；=0.01 → 6000 行功能口径）。
数据集桶名必须 `sf_scale() as u64`——早期 `parse::<u64>("0.01")` 失败落默认 1，桶名与行数错位，
marker 永不命中。

### 3.5 diff 有界化 + 同源地板

diff 模式 8 表改走 `gen_X_stream` 流式生成器（RNG 调用序列逐位复刻旧 Vec 版，数值不变）；
地板 MemTable 从 db `scan_columns` 回读（`columnar_chunk_into_record_batch`）——同源自证：
存储 → Arrow 的偏差在两侧对称抵消，不引入第三套解码。旧 `json_col_to_arrow` 仅剩 DataFusion
地板臂使用。

## 4. 三轮审计修正记录（定稿过程）

- **第一轮（初稿）**：物化复用 + lazy 扫描 + out-of-core 主干。
- **第二轮（上帝视角审计）修正四点**：①看门狗 FreePhysicalMemory → Available Bytes（防 mmap
  误杀）；②lazy 改 opt-in（不动 `open_path` 默认语义，持久化/恢复路径 blast radius 归零）；
  ③补 schemas 交接步骤（open_path 对称读 schemas/*.json，缺这步 open 即炸——后实测又发现
  §3.2 系统列一层）；④SF=0.5 定性为**重定基线**（旧数字含引擎写入路径局部性，不直接可比，
  报告写明方法论断点）。
- **第三轮（否决清单复核）**：对否决项逐一查现成 crate 可用性 → ALP 等 crate 不成熟（记 Future），
  FSST 降级为 S1b 可延后（字典+Zstd 基线已够 SF=3），无翻案项。

## 5. 思想谱系（青出于蓝的出处）

| 本计划机制 | 经典对应 |
|:---|:---|
| stable 磁盘基线 + WAL delta 内存承接 | TiFlash DeltaTree（同构认知） |
| mmap + 旁路 `.pax.idx` 偏移/zone map | Parquet page index 同构 |
| marker 指纹跳过生成 | 构建系统增量编译（指纹 = hash 版 build cache） |
| FairSpillPool + DiskManager | DataFusion out-of-core 标准面（DF54） |
| 流式生成器逐位复刻 RNG 序列 | 差分测试的可复现性契约 |
| FSST 字符串编码（S1b） | Lance / DuckDB 字符串列压缩实践 |
| 解压避免微缓存（stretch，未做） | RocksDB 未压缩块缓存先例 |

## 6. 变异裁决（与经典方案的差异及理由）

1. **lazy 是 opt-in 而非默认**：经典系统（Parquet reader 等）天然 lazy；我们存量 `open_path`
   eager 语义被持久化/恢复/增量检查点多处依赖，改默认 = 大爆炸半径。opt-in 保零破坏。
2. **直写 final 放弃 rename 原子性**：经典物化（build 系统、Iceberg 等）用 tmp+rename；我们在
   Windows 目录句柄迟滞现实下改为 marker 收尾承担有效性（见 §3.3），语义等价、实现更稳。
3. **diff 地板同源回读**：经典对拍用独立参考实现；我们用同源 scan_columns 回读，牺牲"独立实现
   交叉验证"、换取"存储→Arrow 偏差对称抵消"——DataFusion 官方地板臂仍在（TPCH_DEBUG），独立
   交叉验证能力未丢。
4. **扫描侧分配不进 FairSpillPool 账**：诚实备注口径差（DF 池只管执行算子），报告分开记录。

## 7. 否决清单（存档）

- json!/HashMap 行式中间态全量物化（旧路径，峰值根因）——否决。
- DSQP Insert 行批加载进 bench 链路（plan25 所有权禁触清单内）——否决。
- recluster 默认开（按序生成天然聚类已够；recluster 是 O(全表) 人工通道）——否决。
- ALP 列压缩（alp crate 未成熟 / arrow-rs PR 未合）——Future。
- FSST 前置（S1b 延后：先拿字典+Zstd 基线，数据说话再上）——按计划延后。
- Parquet 控制组 / DuckDB 臂 / 微缓存——可选臂，实测成瓶颈才开。

## 8. 验证证据链

- `pax_lazy_tests`：7/7（lazy 全链 + eager-vs-lazy 差分验收门）。
- `pax_stream` 4 + `pax_incremental` 12 + `pax_parallel` 3（S1a 前置提交时点）。
- `pks-storage pax_backend::`（crypto-gm 口径）：60/60。
- tpch_bench SF=0.01（dataset+lazy 默认口径）：**首物化 22/22；指纹命中二跑 0.2s 开库 22/22**。
- `cargo check --lib` 绿门全程保持。

## 9. 未竟事项

- **S1b FSST**：fsst crate v10、`ColumnEncoding::Fsst`、两遍物化、marker 含 codec 版本；roundtrip +
  压缩比双单测，不及字典+Zstd 基线则回退。
- **夜间爬梯**（22:00 后，看门狗已换 Available 口径）：SF=1 冒烟（dataset+lazy 全链首次规模化）→
  SF=0.5 重定基线 → SF=3（验收线）→ SF=5（冲刺）。nightly_sf05.bat 仍指向 D:\pks-cache 旧二进制
  （plan34 前哈希 + 无 dataset 模式），跑前须更新 BIN_NAME/参数面。
- **方法论件**：每档预热首跑不计 + N 轮中位数；报告补峰值 RSS + 22 查询几何平均 + 非官方声明。
- **交接库 drop 链目录句柄迟滞**：根因组件未定位（audit writer / 冷分层嫌疑人未逐一排除），
  本计划用直写绕过；若后续有人在 Windows 上做目录 rename 语义（备份/快照类功能）会再撞，
  建议立项排查 drop 链 Arc 存活期。
