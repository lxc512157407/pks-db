# BATCH-129：RESP BITMAP 命令族解锁（SETBIT/GETBIT/BITCOUNT/BITPOS/BITOP）

> 2026-10-23。用户拍板解锁 Redis 定性不做清单（HANDOFF §三-5）。BITMAP 是
> **string 的位视图**（与 Redis 同构）——零新结构，复用 engine `Vec<u8>` 值面。

## 实现（`commands_ext/bitmap_cmds.rs`，新文件）

- `SETBIT key offset value`：MSB-first（offset 0 = 首字节最高位），返回旧位；
  offset 上限 2^32-1（Redis 同）；非法 value 回 "The bit argument must be 1 or 0."。
- `GETBIT key offset`：越界/不存在 = 0。
- `BITCOUNT key [start end [BYTE|BIT]]`：全量/字节区间/位区间（Redis 7 的 BIT
  单位）、负索引；只给 start 不给 end = syntax error（Redis 同）。
- `BITPOS key bit [start [end [BYTE|BIT]]]`：空 key 求 0 → 0、求 1 → -1
  （Redis 契约）；无 end 且查 0 → 尾部隐含 0 返回总位数。
- `BITOP AND|OR|XOR|NOT dest key...`：结果长度 = 最长输入（AND 短输入补 0）；
  结果空串 ⇒ 删 dest；NOT 只允许单源；返回结果字节长。
- maxmemory：`setbit`/`bitop` 已登记 `is_memory_growth_cmd`（闸门覆盖）。
- WATCH CAS：`setbit`/`bitop` 已登记 `is_key_write_cmd`（BATCH-132 版本戳）。

## 验证

| 测试 | 覆盖 |
|---|---|
| `bitmap_cmds::tests::bit_get_set_msb_first` | 位序/扩展/清位 |
| `bitmap_cmds::tests::range_bits_byte_and_bit_units` | 区间换算（含负索引/空区间） |
| `commands_ext_tests::a29_bitmap_setbit_getbit_and_mixed_with_string` | 端到端 + 与 STRLEN 同域 |
| `a29_bitcount_ranges` / `a29_bitpos_semantics` / `a29_bitop_matrix` | 全命令语义 |

resp lib 233/233 绿（含本批与 BATCH-130/131/132 全部新增）。

## 边界

- 位操作逐位循环（非字级 popcount/SIMD）——正确性优先，性能可后补；
  `BITCOUNT` 大 key 的 O(位数) 成本已由语料量级（KB 级 bitmap）覆盖。
