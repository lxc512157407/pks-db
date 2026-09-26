# -*- coding: utf-8 -*-
"""migration_tasks.rs (1889) → migration_tasks/ 目录。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-datafusion\src\migration_tasks.rs")
OUT = SRC.parent / "migration_tasks"
lines = SRC.read_text(encoding="utf-8").split("\n")

def top_doc_start(anchor):
    pat = re.compile(r"^(pub(\(\w+\))?\s+)?(async\s+)?(fn|struct|enum|const|static|type|trait|impl)\s+%s\b" % re.escape(anchor))
    idx = next(i for i, l in enumerate(lines) if pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s  # 0-based

def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    t = re.sub(r"^async fn ", r"pub(crate) async fn ", t, flags=re.M)
    return t

def seg0(a, b):
    return "\n".join(lines[a:b])

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_VER = top_doc_start("SYS_MIGRATION_VERSIONS")
B_RB = top_doc_start("RollbackResult")
B_TASK = top_doc_start("MigrationTask")
B_ENTITY = top_doc_start("migration_tasks_entity_def")
B_CRUD = top_doc_start("create_task")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
print("bounds:", B_VER, B_RB, B_TASK, B_ENTITY, B_CRUD, B_TESTS)

DECL = """
// ===== 模块拆分（2026-09-26，自原 1889 行单文件按层拆出）=====
// 任务状态与锁（TaskStatus/TaskLockGuard）
// 版本模型：MigrationVersion/VersionStatus + versions CRUD
mod version_model;
// 回滚：RollbackResult/rollback_version
mod rollback;
// 任务模型：MigrationTask/TaskPerfConfig
mod task_model;
// 任务表实体与序列化
mod task_store;
// 任务 CRUD（create/get/list/update/fail/delete/recover）
mod task_crud;

pub use rollback::*;
pub use task_crud::*;
pub use task_model::*;
pub use task_store::*;
pub use version_model::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod migration_tasks_deep_tests;
#[cfg(test)]
mod migration_versions_deep_tests;
"""

(OUT / "mod.rs").write_text(seg0(0, B_VER) + DECL, encoding="utf-8")
(OUT / "version_model.rs").write_text(HDR + pub_crate(seg0(B_VER, B_RB)) + chr(10), encoding="utf-8")
(OUT / "rollback.rs").write_text(HDR + pub_crate(seg0(B_RB, B_TASK)) + chr(10), encoding="utf-8")
(OUT / "task_model.rs").write_text(HDR + pub_crate(seg0(B_TASK, B_ENTITY)) + chr(10), encoding="utf-8")
(OUT / "task_store.rs").write_text(HDR + pub_crate(seg0(B_ENTITY, B_CRUD)) + chr(10), encoding="utf-8")
(OUT / "task_crud.rs").write_text(HDR + pub_crate(seg0(B_CRUD, B_TESTS)) + chr(10), encoding="utf-8")

# 测试提取（按原文件行号直切）
TESTS = [("tests", 1306, 1583), ("migration_tasks_deep_tests", 1584, 1721), ("migration_versions_deep_tests", 1722, 1889)]
for name, a, b in TESTS:
    ls = lines[a - 1 : b]
    body = [l for l in ls if not (l.startswith("#[cfg(test)]") or l.startswith("mod %s {" % name))]
    while body and body[-1].strip() == "":
        body.pop()
    if body and body[-1].strip() == "}":
        body.pop()
    ded = []
    for l in body:
        st = l.lstrip(" ")
        ind = len(l) - len(st)
        ded.append(" " * max(ind - 4, 0) + st + chr(10))
    (OUT / ("%s.rs" % name)).write_text("".join(ded), encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
