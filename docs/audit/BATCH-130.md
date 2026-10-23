# BATCH-130：RESP HyperLogLog 解锁（PFADD/PFCOUNT/PFMERGE）

> 2026-10-23。用户拍板解锁 Redis 定性不做清单（HANDOFF §三-5）。

## 实现（`commands_ext/hll_cmds.rs`，新文件）

- 标准 HLL：p=14（16384 寄存器 × 6bit = 12288B 稠密编码）；哈希 =
  **MurmurHash64A + 种子 0xadc83b19（与 Redis HLL 同算法同种子，零新依赖）**；
  估计 = 调和平均 + 线性计数小范围修正（Redis `hllCount` 同式），标准误差 ≈0.81%。
- 值形态：`[magic "HYLL"][12288B 稠密]` 随普通 string 存引擎。
- `PFADD key [elem...]`：返回是否新增（无元素恒 0）；非 HLL 值 → WRONGTYPE
  （Redis 原文 "Key is not a valid HyperLogLog string value."）。
- `PFCOUNT key...`：单 key 直估；多 key = 寄存器逐 max 合并后估计（不落盘）。
- `PFMERGE dest src...`：dest 自身也是输入（Redis 语义），落合并结果。
- maxmemory：`pfadd`/`pfmerge` 已登记增长面；WATCH CAS：同登记写面。

## 验证

| 测试 | 覆盖 |
|---|---|
| `hll_cmds::tests::register_get_set_roundtrip_all_positions` | 6bit 跨字节读写 |
| `hash_element_is_deterministic_and_bounded` | 哈希确定性与散布 |
| `estimate_error_within_bounds` | 10 万元素误差 <5%（放宽容忍样本偏差） |
| `merge_is_registerwise_max` | 并集为寄存器 max |
| `commands_ext_tests::a30_hll_pfadd_pfcount_pfmerge` | 端到端 + 幂等 + WRONGTYPE |

## 边界（诚实登记）

- **无稀疏编码**（Redis 有小基数稀疏表示省内存；本实现恒稠密 12292B/key）——
  小基数场景内存高于 Redis，计数语义一致。README 边界注明。
- 无 `PFDEBUG`/`PFSELFTEST`（Redis 内部调试面）。
