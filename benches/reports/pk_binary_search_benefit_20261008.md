# P0.3-② 块内二分收益（PK 窗口 [3072,3327]，8192 行，20 轮中位）

| 布局 | 块内定位 | 墙钟 ns/scan | 命中行 |
|---|---|---|---|
| sorted（sorted_by_pk=true） | partition_point 二分 | **1100** | 256 |
| 乱序（sorted_by_pk=false） | 幸存块线性全扫 | 21800 | 256 |

块内二分提速 = 19.8x（墙钟口径，中位数 20 轮）。
乱序布局本轮实扫 8192 键（多扫 32x，消费侧 FilterExec 复滤回收）。
语义等价由硬断言锁死：两布局命中键集合与 PK 窗口逐值相等（纯物理优化）。

## 语义说明（读表前必读）

- **乱序组 8192 键的多扫是设计行为**：块 min/max 覆盖全域 ⇒ zone_map 剪不掉任何块；
  `scan_keys_pruned` 是纯键面（无 values 复滤——复滤权威在 DataFusion FilterExec）。
  「多扫不算错、漏扫才是错」——8192 键经消费侧过滤回收为 256。乱序组墙钟因此
  是全量扫描的真实价格，二分组的 19.8x 即「有序块 × PK hint」省下的重复功。
- **`sorted_by_pk` 是块自证标志**：`write_buffer.rs` 在 build/flush/批量落盘时用
  `keys.windows(2).all(非降)` 逐块自证，`pk_row_range_of` 只信该标志——无序块
  自动退全块扫描（保守降级正确）。
- 与 bulk-cluster-sort §3.5 的关系：该节的 282 vs 4096 是**逻辑行访问量**，本 bench 是
  **真实 scan 墙钟**（8192 行 / PK 窗口 3.125% / 20 轮中位），口径互补。
