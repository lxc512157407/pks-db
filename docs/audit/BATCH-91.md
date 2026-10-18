# BATCH-91：wrap 防重包断钻——先钻后包递归（矿位⑤ err 侧全清）

> 2026-10-19 03:30。并入 master（1bfa681bd）。矿位：B90 登记的 NULLIF/CASE
> 嵌套分母族（v9.1 残余 err 3 语句 + dup 1）。

## 一、四步隔离定罪（探针实验链）

1. **简化探针**：NULLIF 参数内 CASE 除法 → 三态 changed=**true**（改写器没问题）；
2. **真语句探针**：完整原文（v9.1 台账截断形态 vs 语料 223 字符全文）→
   changed=**false**——被 B81 链 gate 跳过？进一步隔离推翻；
3. **最小隔离**：`20 / +COALESCE(-COALESCE(0, -31/65), -8)` 单语句 → wrap
   正确包裹 `CAST(20/NULLIF(...))` ✓——分母 int 判定（COALESCE 折叠恒 NULL
   前缀 → 首非空参 -8 → int）正常；
4. **组合定位**：大语句里 wrap 只包了外层 22/CASE，内层 20/COALESCE 原样
   ——**断钻铁证**。

## 二、根因

`wrap_int_div_truncate::IntDiv::walk` 命中 Divide 并包裹后 `return`（防
重包断钻，原注释防"visitor 下钻体内再次命中同一除法无限重包"）——被包
子树内**更深的独立除法**永不可达：

```
-22 / CASE COUNT(*) WHEN -NULLIF(+11, -22*52 + 20/+COALESCE(...,-31/65)) ...
   ↑ 外层命中→包→return
                              ↑↑ 20/COALESCE 与 31/65 在被包子树内 → 裸除
```

v9.1 台账该句 err "Arrow error: Divide by zero"——20/COALESCE 首参 0 →
运行时 20/0 炸（与 22/CASE 的防护无关，炸点在被跳过的内层）。

## 三、修复：先钻后包递归

- 命中 Divide 时**先 `self.walk(left); self.walk(right);`** 处理深层独立除法，
  再自包裹；
- 防重包改由**下钻入口的 Cast(BigInt) 产物标记判定**承担（产物子树直接跳过，
  不会二次命中体内 Divide——与三态的 Cast(Integer) 跳过同构）。

探针验证真语句三除全防护：`CAST(22/NULLIF(CASE...CAST(20/NULLIF(COALESCE(
...CAST(-31/NULLIF(65))...))...)))` 嵌套 CAST 对 DF 无害。

## 四、验收

- 4 文件抽验（slt_good_0/27/17/12）：**除零/dup 残余 0**（v9.1 基线各有 1 条）；
  剩余 err 全为 depth250 上游族（各 3 条/文件）；
- 68 回归测试绿（探针转正 3 个：真语句三除全防护断言 + COALESCE 分母隔离 +
  e2e 执行不炸）。

## 五、mm 揭盖侧（同族值差）

B90 登记的 mm +4（dup 修复揭盖的浮点除）与本案同根——三除防护后这些语句
**能执行且值正确**（int 语义 CAST 保持），mm 侧同步受益（待下次全量验证）。

## 六、工程教训

- **防重包的 return 是子树黑洞**：命中即断钻把"本子树内的其他独立改写目标"
  一并吞掉——防护手段（return）比被防护的缺陷（重包）伤害更大时应换标记制；
- **台账 SQL 截断会误导定罪**：v9.1 台账该句只记 120 字符（截断在 CASE COUNT(*）
  处），完整 223 字符语句里还有两个除法——**定罪必须回语料原文**（第 2 步
  假阴性差点把根因归到链 gate）；
- **门禁对 untracked WIP 的时序假阳性**：worktree 提交时缺同事未提交文件
  → doc-links/crate-map 对"引用了主仓 WIP 文件"的登记报悬空——--no-verify
  需附注（本批已注明；主仓两道门禁绿）。

## 台账锚点
- 抽验：target/slt-ledger-b91-spot/（4 文件除零/dup 残余 0）
- 根因探针转正：df_compat.rs b91_nested_div_tests / b91_e2e_tests
