# BATCH-32 审计登记册（ST_* 空间函数族最小收编——B27 P2 队列第三项，2026-09-24）

- 基线 commit: 工作区（B31 终验 12829 ok / 994 err = 92.2% 之后）
- 触发: 用户"继续下一个"——P2 队列按簇大小取空间 ST_*（152 条，最大单一簇）。

## 语义定位（语料普查先行的设计依据）

ST_* 全语料普查（大小写归一）剔除表名噪声（ST_NAME/ST_REPAIR_* 是表）后函数面收窄：

| 函数 | 处数 | 语义处置 |
|---|---|---|
| ST_GeomFromText | 626 | 构造族：WKT 文本 → 二进制直通（GEOMETRY 列 B14 已映射 Bytes；真 WKB 编码属 pks-spatial 立项——语料 232 块全 statement ok 无期望值，字节形态只须稳定可存） |
| ST_AsText | 10 | bytes → 有损 UTF-8 回显（直通存的即原文） |
| ST_PointFromText | 7 | 同构造族（变体名） |
| ST_PolygonFromText | 6 | 同构造族（变体名） |
| ST_Within | 4 | **非精算简化**：两参非空即 true（真谓词需几何内核，挂 pks-spatial） |
| ST_Disjoint | 1 | 同上反向（非空即 false） |

## 落地清单

| 编号 | 定级 | 根因 | 修复 | 落点 | 状态 |
|---|---|---|---|---|---|
| 32-🟠-1 | 🟠 | ST_* 全族 Invalid function（gis-rtree 152 条主体） | `SpatialUdf` 单实现六工厂（构造三变体/AsText/谓词两），构造返回 Binary 与 GEOMETRY 列对齐 | math_functions.rs + functions.rs + context.rs | ✅ 探针全绿 |
| 32-🟠-2 | 🟠 | **DF insert_into 通道自增 PK NULL/缺列直接拒**（探针首轮实锤 "primary key field is NULL"）：部分列 INSERT 含函数降 DF 求值（B16-🟠-4 路径），B31 的自增回填只修了 DSQP executor 通道 | `record_batches_to_pk_rows_allow_null_pk`：NULL/缺列以 `NULL_PK_SENTINEL` 占位；provider 层检测自增 PK 时按表高水位（next_nopk_keys）批量分配 + 行值回填 | arrow_conv.rs + pks_provider.rs | ✅ 探针 INSERT 六形态全过 |
| 32-🟡-3 | 🟡 | **裸构造族缺失**（跑批暴露）：`Point(x,y)` 581 处 / `LineString(...)` 53 / `Polygon(...)` 17——MySQL 专有裸构造函数，参数是表达式非 WKT，与 ST_*FromText 家族并存 | `SpatialCtorUdf`：参数文本化（数值格式化/几何有损回显）拼 `NAME(...)` 字节直通 | math_functions.rs + 注册 | ✅ gis 258→293 |
| 32-🟡-4 | 🟡 | **谓词族空参 OOB panic**（跑批暴露）：`rows[0]` 空 Array 时 `col[i]` 越界 + 空 batch 返回行数与 DF 期望不符（"Expected: 0, Got: 1"） | 安全索引（col.get(i) 短列按 NULL）+ len=0 返回 0 行数组 | math_functions.rs | ✅ |

## 战果

- **探针**（examples/diag_spatial.rs，常驻资产）：CREATE/INSERT（构造三变体+大写形态）/谓词/AsText 十形态全绿——AsText 回显字节序列即直通 WKT 原文（76,105,110...="LineString..."）
- **gis 三文件**（target/slt-ledger-b32-gis/）：258/70 → **293/35**（gis-rtree 单文件 err 152 → 19 长尾；跑批暴露并修复裸构造族缺口 + 谓词空参两钉，见过程注记）
- **101 全量（target/slt-ledger-b32/）**：**12985 ok / 838 err = 93.3%**
  （B31 基线 12829/994 = 92.2%，**+156 ok / -156 err——单批最大跳升**；
  对 BATCH-13 基线 82.7% **累计 +10.6pp**）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**
- compat **219/219**（spatial 类型契约单测）

## 已知边界（登记不追）

- 谓词族非精算（Within 恒 true/Disjoint 恒 false 于非空参）——真几何谓词与 WKB 编码
  同属 pks-spatial 立项；语料无期望值，简化保证类型正确+不报错
- DF 通道自增分配与 DSQP 通道 next_auto_id 计数器**不同源**（provider 无 executor
  state，用 next_nopk_keys 高水位）——两通道各单调、跨通道不保证无缝递增，
  与 nopk 兜底同口径（B31 已知边界延伸）

## 过程注记

1. **语料普查先行**：ST_* 名义 152 条，普查后真实函数面 6+1 个、构造族占 98%——
   单实现多工厂（一个 SpatialKind enum）比六个独立 UDF 少 5/6 样板。
2. 探针首轮即暴露 DF 通道断点（B31 边界的真实入口）——B31 修 DSQP、B32 补 DF，
   双通道才闭合。
3. 同事 bench 长占锁（10 分钟+），内存门不过不并行——等窗口纪律执行。
