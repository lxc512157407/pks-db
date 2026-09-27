"""router.rs（2856 行）目录化拆分：ctor+外部面 / route 主体 / 判定小面 + 4 测试外置。"""
import pathlib
import re

SRC = pathlib.Path("src/router.rs")
OUT = pathlib.Path("src/router")

lines = SRC.read_text(encoding="utf-8").split("\n")
N = len(lines)


def sig_line(name):
    return next(i for i, l in enumerate(lines) if re.search(r"(?:async )?fn " + name + r"\(", l))


def doc_start(idx):
    j = idx
    while j > 0 and (lines[j - 1].strip().startswith("///") or lines[j - 1].strip().startswith("//") or lines[j - 1].strip().startswith("#[")):
        j -= 1
    return j


impl_open = next(i for i, l in enumerate(lines) if l.strip() == "impl PksSqlRouter {")
route_st = doc_start(sig_line("route"))
should_st = doc_start(sig_line("should_route_to_dsqp"))
tests_sig = doc_start(next(i for i, l in enumerate(lines) if l.strip() == "#[cfg(test)]"))

head = lines[:impl_open]                 # doc + use + 类型定义 + mask_conn_str
grp_apis = lines[impl_open + 1:route_st - 1]      # new/with_*/cache/execute_rows/localize/query_foreign/spawn/stats/execute
grp_route = lines[route_st - 1:should_st - 1]     # route 大方法
grp_judge = lines[should_st - 1:tests_sig]        # should_route/filter_hits/invalidate

use_block = "\n".join(l for l in head if l.startswith(("use ", "#[", "pub use")))
prelude = use_block + "\n\nuse super::PksSqlRouter;\n"

OUT.mkdir(exist_ok=True)

(OUT / "apis.rs").write_text(
    "//! 路由器 API 面（自 router.rs 1:1 下沉）：构造/缓存配置/执行入口/外部表本地化。\n\n"
    + prelude + "impl PksSqlRouter {\n" + "\n".join(grp_apis).rstrip() + "\n}\n", encoding="utf-8")

(OUT / "route.rs").write_text(
    "//! route 主决策链（自 router.rs 1:1 下沉）：DSQP 转译尝试 → 成本感知分流 → DataFusion 执行。\n\n"
    + prelude + "impl PksSqlRouter {\n" + "\n".join(grp_route).rstrip() + "\n}\n", encoding="utf-8")

(OUT / "judge.rs").write_text(
    "//! 路由判定小面（自 router.rs 1:1 下沉）：DSQP 适配判定 / 索引命中 / 缓存失效。\n\n"
    + prelude + "impl PksSqlRouter {\n" + "\n".join(grp_judge).rstrip() + "\n}\n", encoding="utf-8")

# 测试块外置（剥壳 dedent）
for name in ("cost_routing_tests", "foreign_table_routing_tests", "alter_table_tests", "mask_conn_str_tests", "ctas_ndjson_null_tests"):
    st = next(i for i, l in enumerate(lines) if re.match(r"mod " + name + r" \{", l.strip()))
    assert lines[st - 1].strip().startswith("#[cfg(")
    cfg = lines[st - 1].strip()
    depth = 0
    k = st
    while k < N:
        depth += lines[k].count("{") - lines[k].count("}")
        if depth == 0:
            break
        k += 1
    body = [l[4:] if l.startswith("    ") else l for l in lines[st + 1:k]]
    (OUT / (name + ".rs")).write_text(
        f"//! {name}（自 router.rs 内联块外置，内容 1:1）。\n\n{cfg}\n" + "\n".join(body).rstrip() + "\n",
        encoding="utf-8")

decls = "mod apis;\nmod judge;\nmod route;\n\n"
for name in ("cost_routing_tests", "foreign_table_routing_tests", "alter_table_tests", "mask_conn_str_tests", "ctas_ndjson_null_tests"):
    # 原文 cfg 各异——直接按文中 cfg
    st = next(i for i, l in enumerate(lines) if re.match(r"mod " + name + r" \{", l.strip()))
    cfg = lines[st - 1].strip()
    decls += cfg + "\nmod " + name + ";\n"
(OUT / "mod.rs").write_text(
    "\n".join(head).rstrip() + "\n\n" + decls, encoding="utf-8")
SRC.unlink()
print("router/ done:", sorted(p.name for p in OUT.glob("*.rs")))
