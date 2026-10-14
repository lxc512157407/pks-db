# BATCH-69 登记册（B63：hex→encode 旧映射翻车回改直通，2026-10-14）

- 编号说明：语料批次内部代号 B63，`docs/audit/` 顺延 **BATCH-69**。
- 基线：v16 主线台账（85.75%，encode "expects 2 arguments" 109 + "requires Binary" 72 采样主宗）。
- 改动面：`scripts/mysql_dialect_normalizer.py`（v1.13，单条规则）；语料单层重生成。

## 一、根因（转换器自产 bug 的考古定案）

v1.4 起 `HEX(x)` → `encode(x, 'hex')`（注释自认"临时方案——DF hex 未注册时尝试"），两宗实锚翻车：
1. **嵌套错位**：`HEX(unhex("1"))` 的捕获组 `[^,)]+` 停在内层逗号 → 产物 `encode(unhex("1", 'hex'))` 内层括号被吞（语料静态 428 处错位嵌套，"expects 2 arguments" 报错主宗）；
2. **类型面**：`encode` 要 Binary 首参，数值列全炸（"requires Binary but received Int64"）。

探针实证 DF `hex()` 已可用（`hex('abc')`/`hex(255)` 双过）——DF hex 与 MySQL HEX 语义同（参数转十六进制文本）。**教训**：临时方案注释当时就该挂账清除期限；"文档/注释撒谎"反向案例——这次是注释诚实但被遗忘三年（v1.4 2026-08 写下）。

## 二、修复与验证

- v1.13：`HEX(` → `hex(` 直通（字面正则，无捕获组即无错位面）；原生 `encode(x,'hex')` 语料不受影响（探针验证）。
- 自测 14/14；嵌套错位残留 0（重生成后全库静态普查）。
- 6 hex 大户对拍 +74 ok 零下跌（ctype_ucs +28、utf16/utf32/unicode900/gb18030 各 +11~12）。
- **v17 主线全量**（一轮直通零挂死，1,310 文件）：同集 85.75% → **86.05%（+0.30pp，+209 ok）**；encode 双指纹 109/72 → 0/0；十二波累计 **v6 76.40% → 86.05%（+9.65pp）**。
- 2 文件 -8 ok 定性：`t_part partition (p0)` → `t_partPARTITION` 粘连发生在 runner/DF 层（norm 语料产物正确，hex 零接触），同事在 v16→v17 间有引擎侧提交（git log 实锚），归属其活跃域不深挖，此册留痕。

## 三、下一批候选（v17 主线指纹重排后）

type_coercion 190 / Physical plan 110 / already-exists 89 / Inconsistent data length 89 / GROUP BY 80 / regex 编译失败 75 / non-boolean filter 90（采样×10 外推）。innodb 线：MemberAccess 291 / UPDATE 面 196 / pkey non-null 244。
