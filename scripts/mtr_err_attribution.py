# -*- coding: utf-8 -*-
"""MTR 存量 err 归因 Phase 2（BATCH-140 §三4）。

七缺口（BATCH-140 §二A + BATCH-142/§五 已修五件 + 另批列隐转）在五套件
ledger entries 的错误 SQL/detail 面上做签名命中统计，产出分类账：
- gap_N 命中数 / 占该套件 stmt_error 比
- 错误指纹 Top（未命中缺口的剩余大盘）
用法: python.cmd mtr_err_attribution.py > report.md
签名口径见 SIGMAS 注释（与修复实现的改写触发面一一对应）。
"""
import json, re, sys, io
sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8")

BASE = r"F:\datachain\pks-db\target\slt-ledger-global"
SUITES = ["mysql-innodb", "mysql-engines", "mysql-sysvars", "tidb-main", "tidb-sub"]

# 七缺口签名（错误面指纹，与修复触发面同源）：
# 1 MONTH 缺失（已修 BATCH-140）: Invalid function 'month'
# 2 LENGTH 字节口径（已修）: 不产 err（值错），不入 err 归因——记 "值面" 备注
# 3 相邻字面量拼接（已修 BATCH-142）: 静默丢段，不产 err——同上
# 4 串字面量/Utf8 列隐转（已修 BATCH-142/§五）: Cannot coerce Utf8 ... Int/Float
# 5 DIV 运算符（已修）: ParserError + "DIV" 出现在 SQL
# 6 比较链（已修）: Boolean < / > Int64 推断失败 / Expected: end of statement, found: <op>
# 7 EXTRACT（已修）: Invalid function 'read_csv' + extract 出现在 SQL
SIGMAS = [
    ("gap4-utf8-coerce",
     lambda sql, det: re.search(r"Cannot coerce Utf8", det) and re.search(r"[+\-*/%<>=]", sql)),
    ("gap5-div-op",
     lambda sql, det: "ParserError" in det and re.search(r"\bDIV\b", sql, re.I)),
    ("gap6-compare-chain",
     lambda sql, det: re.search(r"coerce Boolean|Boolean [<>=]|computing types", det)),
    ("gap7-extract",
     lambda sql, det: "read_csv" in det and re.search(r"\bextract\s*\(", sql, re.I)),
    ("gap1-month-fn",
     lambda sql, det: re.search(r"Invalid function 'month'", det)),
    # gap4' Utf8 列算术（§五列隐转的同族错误面；但 MTR 走 slt_corpus_runner
    # embedded 面不经 mywire 改写——命中数即 embedded 面的潜在收益上界）
    ("gap4b-utf8-col-arith",
     lambda sql, det: re.search(r"Cannot coerce arithmetic expression Utf8", det)),
]
# 值面缺口（2 LENGTH / 3 字面量拼接）不产 stmt_error，另在语料文本面统计
# 出现频次（=length( / 相邻 'xx' 'yy' 形态）供参考，不算 err 归因。
TEXT_FREQ_PATTERNS = [
    ("gap2-length-fn", re.compile(r"\blength\s*\(", re.I)),
    ("gap3-adjacent-lit", re.compile(r"'[^']*'\s+'[^']*'")),
]

def load(suite):
    with open(rf"{BASE}\{suite}\slt-ledger-latest.json", encoding="utf-8") as f:
        return json.load(f)

total_cls = {}
print("# MTR 存量 err 归因 Phase 2——七缺口命中率分类账（2026-10-25）\n")
print("> 数据源：target/slt-ledger-global/{suite}/slt-ledger-latest.json 的 entries\n"
      ">（2026-10-24 @all 全量跑批，口径警示见 corpus-global-waterline-20261024.md：\n"
      "> tidb-sub 等存在状态泄漏级联，数字是下界口径的静态归因，非复跑）。\n"
      "> 方法：七缺口错误面签名 × stmt_error entries 的 (sql, detail) 匹配。\n")

grand = {"entries": 0, "stmt_err": 0}
cls_totals = {name: 0 for name, _ in SIGMAS}
for suite in SUITES:
    d = load(suite)
    entries = [e for e in d.get("entries", []) if e.get("kind") == "stmt_error"]
    n = len(entries)
    grand["entries"] += len(d.get("entries", []))
    grand["stmt_err"] += n
    hits = {name: [] for name, _ in SIGMAS}
    for e in entries:
        sql, det = e.get("sql", ""), e.get("detail", "")
        for name, pred in SIGMAS:
            try:
                if pred(sql, det):
                    hits[name].append(e)
            except re.error:
                pass
    matched = sum(len(v) for v in hits.values())
    total_cls[suite] = {k: len(v) for k, v in hits.items()}
    for k, v in hits.items():
        cls_totals[k] += len(v)
    print(f"## {suite}（stmt_error={n}，缺口签名命中={matched}，占 {matched*100//max(n,1)}%）\n")
    if matched == 0:
        print("- 全部七缺口签名零命中（err 大盘与方言缺口无关，见指纹表）\n")
    for name, _ in SIGMAS:
        lst = hits[name]
        if not lst:
            continue
        files = sorted({e["file"] for e in lst})
        print(f"- **{name}**：{len(lst)} 条，{len(files)} 文件")
        show = lst[:3]
        for e in show:
            s = e["sql"][:90].replace("\n", " ")
            print(f"  - {e['file']}:{e['line']} `{s}`")
        if len(lst) > 3:
            print(f"  - …等 {len(lst)-3} 条")
    print()

print("## 五套件汇总\n")
print("| 缺口 | innodb | engines | sysvars | tidb-main | tidb-sub | 合计 |")
print("|---|---|---|---|---|---|---|")
row = ["| " + name]
for suite in SUITES:
    row.append(str(total_cls.get(suite, {}).get(name, 0)))
row.append(str(cls_totals[name]))
print(" | ".join(row) + " |")
print(f"\nstmt_error 五套件合计 {grand['stmt_err']} 条；七缺口签名合计命中 "
      f"{sum(cls_totals.values())} 条（{sum(cls_totals.values())*100/max(grand['stmt_err'],1):.1f}%）。\n")

# ── 剩余大盘聚类（Phase 2 主体：七缺口无关的 err 到底是什么）──
def classify(det, sql):
    d = det
    if "ParserError" in d or "TokenizerError" in d:
        if "$" in sql and re.search(r"\$\w+", sql):
            return "P:MTR占位符$var（perllet/let模板变量未展开）"
        if re.search(r"\bstraight_join\b", sql, re.I):
            return "P:straight_join"
        if re.search(r"\b(div)\b", sql, re.I):
            return "P:DIV"
        if "found: ," in d or "found: (" in d:
            return "P:语法组合（多值/嵌套）"
        return "P:其他方言语法"
    if "No field named" in d:
        return "S:元数据列缺失（information_schema/系统表）"
    if "table 'datafusion.public" in d and "not found" in d:
        return "T:表不存在（级联毒化/前置失败）"
    if "duplicate primary key" in d.lower() or "UNIQUE constraint" in d:
        return "D:PK/UNIQUE 冲突（期望错误断言面）"
    if "CALL" in d and "not registered" in d:
        return "C:存储过程 CALL 未注册"
    if "PRIMARY KEY" in d and "cannot be NULL" in d:
        return "D:PK NULL 拒绝（期望错误面）"
    if "FOREIGN KEY" in d or "FOREIGN KEYS" in d:
        return "F:外键约束"
    return "O:其他"

CLS_ORDER = ["P:MTR占位符$var（perllet/let模板变量未展开）", "P:straight_join", "P:DIV",
             "P:语法组合（多值/嵌套）", "P:其他方言语法",
             "S:元数据列缺失（information_schema/系统表）",
             "T:表不存在（级联毒化/前置失败）",
             "D:PK/UNIQUE 冲突（期望错误断言面）", "D:PK NULL 拒绝（期望错误面）",
             "C:存储过程 CALL 未注册", "F:外键约束", "O:其他"]

print("## 剩余大盘聚类（缺口无关的 stmt_error 归因）\n")
print("| 类别 | innodb | engines | sysvars | tidb-main | tidb-sub | 合计 |")
print("|---|---|---|---|---|---|---|")
cls_suite = {c: {s: 0 for s in SUITES} for c in CLS_ORDER}
for suite in SUITES:
    d = load(suite)
    for e in d.get("entries", []):
        if e.get("kind") != "stmt_error":
            continue
        sql, det = e.get("sql", ""), e.get("detail", "")
        if any(pred(sql, det) for _, pred in SIGMAS):
            continue  # 缺口命中的不计入大盘
        cls_suite[classify(det, sql)][suite] += 1
for c in CLS_ORDER:
    row = [c] + [str(cls_suite[c][s]) for s in SUITES]
    tot = sum(cls_suite[c].values())
    if tot == 0:
        continue
    print("| " + " | ".join(row + [str(tot)]) + " |")
print("\n## 结论（预填占位——以实跑数字为准改写）\n")
print("- [按实跑结果填写：命中率量级 / 剩余大盘指纹聚类 / 是否值得按缺口复跑验证]\n")
