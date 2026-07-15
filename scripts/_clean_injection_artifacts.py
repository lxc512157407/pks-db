"""清理根目录下命令注入安全测试残留的怪异文件/目录。

这些名字含 shell 元字符（$( ) ` ; 等），绝不能经 shell 删除——必须按字面值用
os.remove/shutil.rmtree 删除，避免命令注入。
仅删除已确认的测试产物，白名单保护所有正常文件。
"""
import os
import shutil

ROOT = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(ROOT)  # 项目根

# 已确认的命令注入测试产物（精确名单，避免误删正常文件）
TARGETS = [
    "$(touch",
    "$(whoami)",
    "${HOME}",
    "%PATH%",
    "; rm -rf ",
    "`id`",
    "test path with spaces",
]

removed = []
for name in TARGETS:
    p = os.path.join(ROOT, name)
    if os.path.isdir(p):
        shutil.rmtree(p)
        removed.append(name + "/")
    elif os.path.isfile(p):
        os.remove(p)
        removed.append(name)
    # 不存在的跳过

print("removed:", removed)
