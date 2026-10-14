# BATCH-70 登记册（B64：LIKE 语境 hex literal → unhex 语义修复，2026-10-15）

- 编号说明：语料批次内部代号 B64，`docs/audit/` 顺延 **BATCH-70**。
- 基线：v17 主线台账（85.91% 全量口径，type_coercion 采样 199/外推 ~1,990 第一大宗）。
- 改动面：`scripts/mysql_dialect_normalizer.py`（v1.14 两条规则）；语料单层重生成。

## 一、根因与实现（MySQL hex literal 双语义的语境切分）

MySQL `0x..` 常量是**二进制串**（与 Utf8 列 LIKE 合法）；DF 把 hex literal 解析为 Int64 →
`There isn't a common type to coerce Utf8 and Int64 in LIKE expression`（v17 台账 46 采样主宗，语料 36 处直改 + 衍生）。

v1.14 规则（语境限定，只动 LIKE）：
- `like 0x..` / `0x.. like` → `unhex('..')`（DF unhex 探针已过，返回二进制串与 MySQL 同语义）
- **算术/等值语境不动**：`0xff+1` DF 数值算术合法（探针实证），`b=0xff` 等值 1,069 处大部分已通过——盲目全量改 unhex 会破坏数值语义（语境切分是本批核心决策）。

## 二、验证

- 单测 5/5（LIKE 右值/左值/not like/算术不动/等值不动）+ 自测 14/14；`like 0x` 残留 0（重生成后全库普查）。
- unhex 大户对拍 +15 ok 零下跌（func_like +9、ctype_uca +6）。
- **v18 主线全量**：同集 85.91% → **85.96%（+34 ok 零下跌）**；type_coercion 采样 199→165；LIKE-in-LIKE 残余 6 条为 `1 like (subquery)` 数值边缘形态（非 hex 面，不追）。
- 十三波累计：v6 76.40% → **85.96%**。

## 三、跑批环境事故（同事构建挤压期的接力全景）

- r0 前 10 轮全部 watchdog_halt @290（同事 5 个 cargo/rustc 构建期 free 9GB，熔断正确防黑屏）。
- 内存窗口版接力器（free<20GB 每分钟等待）四轮完成：290→400（gis-rtree 挂死 skip）→830（partition_debug_sync 挂死 skip，次轮再挂确认后 skip 生效）→1,310 rc=0。
- **实现事故一枚（已修）**：v1.14 初版经 bash heredoc 落盘时 `` 被解释为退格符（0x08）、`/` 成 0x01/0x02 控制字符——单测即抓（正则失配），改 Edit 工具直接落盘修复。教训：**含反斜杠的代码一律不经 heredoc 写盘**。

## 四、下一批候选

v18 指纹重排：type_coercion 残余（Cannot-infer 跨类型比较族，采样 165/外推 1,650）、already-exists 89、GROUP BY 80、regex 编译失败 75、non-boolean filter 90。innodb 线：MemberAccess 291、UPDATE 面 196。
