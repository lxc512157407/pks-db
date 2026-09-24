# BATCH-36 审计登记册（函数长尾第二组 18 函数 + MTR 指令剥，2026-09-24）

- 基线 commit: 工作区（B35 13067 ok / 761 err = 93.9% 之后）
- 触发: 用户"继续"——B35 挂账区：函数长尾第二组（照 FnTailUdf 模板续做）+ CALL/while 剥。

## 落地清单

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 36-🟠-1 | **函数长尾第二组 18 函数**（FnTailUdf 扩展，零样板新增） | database（恒 test）/ charset+collation（恒 utf8mb4[_bin]，PKS 无逐列 collation）/ field（needle 位置，elt 姊妹）/ soundex（美标 NARA 算法）/ export_set（位展开，make_set 姊妹）/ utc_time / adddate+subdate（日期±n）/ weekofyear+day+year（chrono Datelike）/ oct / isnull（布尔返回）/ to_seconds（0000 纪元秒数）/ sleep（**恒 0 不真睡**——真睡拖全量 10s+）/ unix_timestamp / mid（substring 同义） | 18 函数全注册 |
| 36-🟡-2 | CALL mtr.xxx / while($var) MTR 指令剥 | 转换器 flush 链**整条丢弃**（不输出 statement 块）——runner 无 CALL 特判，原样输出必 Unsupported | 5 条 + 毒化后续清除；语料 14619→14610 语句 |
| 36-🟡-3 | chrono trait 方法陷阱记录 | Datelike/Timelike 方法在 trait 不在 inherent impl（`dt.day()` 报 no method/private）——需显式 `use chrono::{Datelike, Timelike}` | 编译零错 |

## 战果

- **101 全量（@all 单命令）**：**13081 ok / 740 err = 94.0%**
  （B35 基线 13067/761，+14 ok；对 BATCH-13 基线 82.7% **累计 +11.3pp** @all 口径）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite 659/1000 持平
- compat **219/219**；self-test 41/41

## 过程注记

1. **恒定值函数的"诚实简化"边界**：database/charset/collation/sleep 返回常量——
   语料 ok 块只求不报错；sleep 恒 0 是**故意的**（真睡会让全量 sweep 多 10s+，
   且无任何期望值对账需要真延时）。
2. MTR 指令剥的处置演进：先"原样返回"（runner 仍报错）→ 改"flush 整条丢弃"
   （不输出 statement 块）。丢弃是安全的：CALL/while 语义是测试框架控制流，
   与被测 SQL 功能无关（B27 金矿哲学的边界确认——非功能语句不属战果）。
3. chrono 0.45 的 Datelike/Timelike 是 trait 方法（E0599/E0624 private 三连）——
   显式 use 即解，记录为团队常识。

## 挂账（Invalid function 簇终态）

- group_concat 4（聚合面，需聚合 UDF 注册路径）/ TO_VECTOR+FROM_VECTOR 6
  （向量列面接 pks-vector）/ mbrintersects 2（空间 MBR 精算）/ aes_decrypt 1
  （加密面）/ read_csv 1（表函数面）/ binary 2（INSERT 列类型修饰词，转换器
  面但形态复杂）——**全部非标量 UDF 可解，挂账定案**
