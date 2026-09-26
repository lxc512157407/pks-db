# -*- coding: utf-8 -*-
"""mapping_engine.rs (2190) → mapping_engine/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\mapping_engine.rs")
OUT = SRC.parent / "mapping_engine"
lines = SRC.read_text(encoding="utf-8").split("\n")

def top_doc_start(anchor):
    pat = re.compile(r"^(pub(\(\w+\))?\s+)?(fn|struct|enum|const|static|type|trait|impl)\s+%s\b" % re.escape(anchor))
    idx = next(i for i, l in enumerate(lines) if pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s  # 0-based doc 起点

def pub_crate(t):
    return re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)

def seg0(a, b):
    return "\n".join(lines[a:b])

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_TYPES = top_doc_start("TransformRule")
B_ENGINE = top_doc_start("MappingEngine")
B_NAMES = top_doc_start("arrow_type_display")
B_TEMPLATE = top_doc_start("MappingTemplate")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]") and i > 1200)

DECL = """
// ===== 模块拆分（2026-09-26，自原 2190 行单文件按层拆出）=====
// 映射类型定义：TransformRule/RiskLevel/FieldMapping/MappingResult/SourceFieldInfo
mod types;
// 映射引擎主体
mod engine;
// Arrow 类型名工具 + 数组值转换族
mod transform;
// 模板存储（__mapping_templates 表 CRUD）
mod template;

pub use engine::*;
pub use template::*;
pub use transform::*;
pub use types::*;

#[cfg(test)]
mod tests;
"""

(OUT / "mod.rs").write_text(seg0(0, B_TYPES) + DECL, encoding="utf-8")
(OUT / "types.rs").write_text(HDR + pub_crate(seg0(B_TYPES, B_ENGINE)) + "\n", encoding="utf-8")
(OUT / "engine.rs").write_text(HDR + pub_crate(seg0(B_ENGINE, B_NAMES)) + "\n", encoding="utf-8")
(OUT / "transform.rs").write_text(HDR + pub_crate(seg0(B_NAMES, B_TEMPLATE)) + "\n", encoding="utf-8")
(OUT / "template.rs").write_text(HDR + "use crate::entity::FieldType as TemplateFieldType;
" + pub_crate(seg0(B_TEMPLATE, B_TESTS)) + "\n", encoding="utf-8")

# tests mod 提取
depth = 0
started = False
k = B_TESTS
while k < len(lines):
    depth += lines[k].count("{") - lines[k].count("}")
    if "{" in lines[k]:
        started = True
    if started and depth <= 0:
        break
    k += 1
ls = lines[B_TESTS : k + 1]
body = []
for l in ls:
    if l.startswith("#[cfg(test)]") or l.startswith("mod tests {"):
        continue
    body.append(l)
while body and body[-1].strip() == "":
    body.pop()
if body and body[-1].strip() == "}":
    body.pop()
ded = []
for l in body:
    st = l.lstrip(" ")
    ind = len(l) - len(st)
    ded.append(" " * max(ind - 4, 0) + st + "\n")
(OUT / "tests.rs").write_text("".join(ded), encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
