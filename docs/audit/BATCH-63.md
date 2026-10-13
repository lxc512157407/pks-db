# BATCH-63 登记册（B57→顺延：时间函数带参/别名族 + rlike 收编，2026-10-13）

- 编号说明：语料批次内部代号 B57，`docs/audit/` 顺延 **BATCH-63**。
- 基线：v13 台账 `target/slt-ledger-v13-mysql-mtr-b56/`（同集 85.02%，expected-zero-arg 43 / utc 系 Invalid 15 / rlike+regexp 运算符全挂）。
- 改动面：仅 `scripts/mysql_dialect_normalizer.py`（v1.11）；语料双层重生成（1,321 文件 / 85,087 语句）。

## 一、归因与修复（normalizer v1.11）

| 形态 | v13 量 | 根因 | 修法 |
|------|--------|------|------|
| `current_time(6)`/`curtime(6)` 等带参精度 | 43（expected zero argu） | DF current_time/current_date nullary（B55 now(n) 同款） | 去参（精度降级定向简化） |
| `utc_timestamp()/utc_time()/utc_date()/localtime/localtimestamp()` | 15（Invalid function） | 引擎未注册 | 同义词映射 → current_timestamp/current_time/current_date（UTC 近似=语料无时区对账面；sysdate≈now 执行时刻，定向简化） |
| `x rlike p`/`x regexp p`（含 not） | 16 引用/6 文件 | DF sqltorel 对 RLike AST 硬 not_impl（探针实证）；regexp_like 函数可用 | `→ [NOT] regexp_like(x, p)`；双引号 pattern 转单引号 |

**中途自纠两处**：① 首版 rlike 左操作数贪婪回溯把语句头 `select` 吞进改写产物（`regexp_like(select 'abc', ...)` 实锚）→ 收紧为带前缀锚定的四形态枚举（限定名 a.b/@变量/字符串字面量/函数调用）；② `x not rlike p` 的 not 落在 x 后被 x 组吞掉 → 拆 neg/neg2 双捕获组。

## 二、验证（v14 台账 `target/slt-ledger-v14-mysql-mtr-b57/`）

- 单测 7/7（时间映射 + rlike 四形态 + 反例）；自测 14/14；引擎探针 5/5（current_time/current_date/regexp_like 正反/@变量引用全通）。
- 语料核验：rlike 残留 1 处（`rlike rpad('1', 10000, '(')`——右侧函数调用非字面量 pattern，超模式面诚实保留）；utc/local/sysdate/带参时间残留 0。
- 9 代表文件对拍 +23 ok 零下跌（type_temporal +9、func_regexp +6、information_schema_cs +4、time_zone2 +3）。
- **v14 全量：一轮跑完、零挂死**（加固接力器首例；v13 六轮 5 挂 → v14 一轮直通）。同集 1,305 文件 85.02% → **85.30%（+0.27pp，+190 ok）**；err 9,671 → 9,712（+41，与 +190 ok 并行的口径修正面）；utc_timestamp Invalid 8→0；expected-zero-arg 43→39（剩余为非时间函数）。
- 32 文件 -44 ok 定性：**B56 泄漏修复的伴生口径回收**——v13 轮语料含泄漏 bug（误镜像带来误 ok），v14 语料为修复版，rename_roles/roles-admin 等跌点文件零时间函数引用（改写面零接触实证），漂移来自语料内容纠偏。
- 八波累计：v6 76.40% → v8 80.29% → v9 80.77% → v10 82.94% → v11 83.91% → v12 84.22% → v13 85.02% → **v14 85.30%**。

## 三、剩余 err 结构（9,712 条）与下一步

Top：already exists 384 / exists 级联 not-found / type_coercion ~190 / Unsupported astnode（Pref/RLike 非 literal 面等）133 / Inconsistent data length 120 / Physical plan 110 / 函数面（weight_string 76/aes_encrypt 72/encode 77）/ regex 75。**语料侧映射法矿脉趋尽**（本轮 +0.28pp 已是长尾），下一批三选一需拍板：① 引擎侧函数注册；② type_coercion 面（引擎 planner）；③ runner 看门狗根修（16+ 例挂死，v14 零挂死不改变风险面）。
