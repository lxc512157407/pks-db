# BATCH-123：plan66 S10 —— Ne 谓词 NULL fail-open（双链修复）＋ bitcask DECIMAL 列写读布局错位

> 2026-10-23。plan66 S10（text 范围类恢复 + decimal/timestamp 新族）端到端
> sweep 实锤。§一 双链修复已落地；§二 根因定位完毕，修复涉同事 bitcask
> serialize 活跃域，按纪律登记挂账。

## 一、Ne 谓词对 NULL 行 fail-open（🟠 → 双链已修）

**现象**（diff_decimal ne 类 16 条全红）：`SELECT id, f1 FROM DIFF_DEC WHERE
f1 <> 0.25` 返回全表 7 行（含 NULL 行）；期望 6 行（NULL 排除）。ne 之外
的 eq/lt/gt/between 全绿——唯独 ne 族全军覆没。

**根因（两条独立链，均 fail-open）**：
1. **行级 eval 链**（`pks-common backend_utils filter` ×2 +
   `pks-executor compound helpers`）：`Ne(ev) => !v.eq_json(ev)` 对 NULL 行
   取反 false 成 true——NULL 行被 `<>` 静默放行。SQL 三值逻辑 `NULL <> x =
   UNKNOWN` → 行排除。其余比较算子（Gt/Gte/Lt/Lte/Str*）走
   `as_f64()/as_str().is_some_and` 链对 NULL 自然 fail-closed，仅 Ne 需显式
   守卫。
2. **PAX SIMD 快路径**（`pks-storage scan_kernels::simd_scan_block_op`）：
   `simd_filter_i64` 读 typed buffer **不看 null_bitmap**——NULL 行是占位值
   （如 0）。Eq 对占位值天然 false 天然排除；**Ne 对任意占位值恒真** → NULL
   行放行。修：收尾组装统一按 `null_bitmap` 剔除 NULL 行。

**为什么此前没暴露**：旧语料（int/text/date/bool 族）的 ne 谓词在生成器
行域求值里都有 `is not None` 守卫（match 与 SQL 期望一致），而真实引擎的
NULL 行从未被 ne 类 query 单独验证过——decimal 族首次把 NULL 行夹具与
ne 谓词组合送进双通道。

**修复**：四处 eval Ne 臂加 `!is_null() &&` 守卫；SIMD 收尾 null_bitmap
剔除。旧测试 `eval_filter_op_ne_with_null_semantics` 的 Mongo 风格断言
（`Null Ne 1 = true`）按 SQL 三值契约更新（`= false`）。

**回归锚**：
- 单元：`eval_filter_op_ne_with_null_semantics`（更新后）；`and_branches_
  intersection`/`str_range_operators_lexicographic` 回归绿；
- 语料：diff_decimal ne 类（§二 修复后 16/16 转绿）。

## 二、bitcask DECIMAL 列写读布局错位 → 值变空串（🟠 → 挂账，同事域）

**现象**（filter_rows 探针铁证）：`INSERT 0.25` 后 f1 列读回
`SmallStr(len=0, buf 全 0)`——**空字符串**。所有 f1 谓词（含 eq）在热区
行上恒不命中；`SELECT f1` 渲染空串。

**根因链**（V3 schema 驱动编解码布局错位）：
1. INSERT 值 Number(0.25) 经 `from_json_value` → `CompactValue::F64(0.25)`
   （from_json_value 无 Decimal 感知——JSON Number 无 scale 语义）；
2. bitcask V3 写入按值类型编码：F64 → 8B LE；
3. 读取按 schema `FieldType::Decimal` → `decode_v3_string`（4B len + bytes
   变长字符串）——把 F64 的 8 字节当 len+payload 解析：0.25 的 LE 前 4 字节
   = 0x00000000 → len=0 → `SmallStr("")`。
4. `v3_layout_compatible(F64, ft=Decimal)` 明明判 false（应降级原路径），
   但写侧存在未过该判断的按值类型直编路径——写入/读取编解码的类型依据
   不对称。

**处置**：修复涉 `pks-bitcask/serialize`（同事活跃 WIP 域，knn-fastpath
分支同文件在途改动）。按"不碰同事 WIP"纪律挂账：
- retire_when：bitcask V3 编解码按 FieldType 统一（写侧 Decimal 列把
  F64/I64 归一 Decimal128 或 canonical 字符串再编码，与 decode_v3_string
  对称）；
- 语料处置：diff_decimal / diff_timestamp 保留入库（期望值即行域真值，
  红即精确暴露本缺陷，修复合入后转绿）——夜巡 `slt_pks_native_diff`
  的 SLT_FILES 暂收窄为五族（int/text/date/bool/float），恢复七族时机 =
  §二 修复合入（见 benches/tasks.json 注记）；
- timestamp 族不受 §二 影响（Timestamp 列 ft=Timestamp → read_8_le 写读
  对称），本轮验证绿。

## 三、验证（2026-10-23，本机）

- text 族范围类：diff_text 150/150 = 100%（S10 范围类 32 处双通道全绿）；
- timestamp 族：diff_timestamp 61/61 = 100%（过滤域全类对拍）；
- `pks-common --lib backend_utils::utils::filter` **93/93**（含 Ne 新契约）；
- 探针留档：`filter_rows` 临时日志实锚（SmallStr(len=0) 三行逐行 HIT/MISS
  与根因推演一致；探针件已撤，结论固化本册）。
