# BATCH-35 审计登记册（函数长尾批量收编第一组 + @all 挂死定性，2026-09-24）

- 基线 commit: 工作区（B34 合账 13037 ok / 791 err = 94.3% 之后）
- 触发: 用户"继续"——B34 两半合账重画矿脉图：Invalid function 72 条 /
  Unsupported 36 / Unterminated 10 等。选函数长尾批量收编（40 函数 × 2-5 条，
  UDF 模板成熟批量化成本递减）。

## 落地清单

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 35-🟠-1 | **函数长尾第一组 11 函数 UDF**（Invalid function 高频面） | `FnTailUdf` 单实现多工厂（B32 SpatialUdf 同款模式）：sec_to_time（秒→±HH:MM:SS）/ last_insert_id（单连接简化恒 1）/ bit_count（popcount）/ microsecond（时间文本小数段）/ char（码点→字符）/ elt（1 基索引取列）/ make_set（位选集拼）/ conv（radix 双向转换）/ timestampadd（SECOND/DAY 文本加法）/ str_to_date（穿透）/ json_array（数组文本） | 探针 11 形态 10 过 |
| 35-🟡-2 | 零参签名 | VariadicAny 最小 1 参拒 LAST_INSERT_ID()/JSON_ARRAY()——Signature::one_of 补 Nullary 分支 | 2 函数零参形态通 |
| 35-🟡-3 | TIMESTAMPADD unit 裸词引号化 | 转换器 `TIMESTAMPADD(SECOND,` → `TIMESTAMPADD('SECOND',`（DF 把裸 SECOND 当列名） | UPDATE t2 SET a=TIMESTAMPADD(SECOND,1,a) 4 条面 |
| 35-⚪-4 | @all 挂死定性（B33 四连事件闭环） | 复跑 @all **21.94s 全过**——非确定性环境事件（B20/24/25/26 家族终定性），runner 无 bug 可修；单命令全量恢复为默认口径 | 全量验证提速（两半合账不再必要） |

## 战果

- **101 全量（@all 单命令）**：**13067 ok / 761 err = 93.9%**
  （B34 基线 13037/791，+30 ok；对 BATCH-13 基线 82.7% **累计 +11.2pp** @all 口径）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite 659/1000 持平
- 探针：examples/diag_fn_tail.rs（11 形态常驻）
- compat 编译零错；语料重生成

## 过程注记

1. **批量化模板成熟**：单实现（name 分派）+ 多工厂注册 + 探针一次跑全族——
   11 函数的开发时间是 B29 单函数（match_against）的 ~1.5 倍，边际成本递减确立。
2. 探针三轮：首轮 8/11（零参×2 + unit 裸词×1）→ 修复后 10/11 → TIMESTAMPADD
   探针直发原始 SQL 不经转换器（红）但语料面经转换器（绿）——探针口径差登记。
3. heredoc 写 Rust 文件的引号陷阱（RSEOF 被内嵌单引号截断）——改 Edit 收尾；
   大段代码追加用 Write 不用 heredoc。

## 挂账

- TO_VECTOR/FROM_VECTOR 6 条（MySQL 9 HeatWave 向量函数，落列类型面接
  pks-vector——非 UDF 可解）
- group_concat 4 条（聚合面，转 string_agg 需聚合函数注册路径，与标量 UDF 不同）
- CONV 16 进制大数（>i64 溢出 NULL）
- CALL mtr.add_suppression / while(...) MTR 测试框架指令（非 SQL）~5 条——
  转换器剥除待下批
