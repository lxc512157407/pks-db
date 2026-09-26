# -*- coding: utf-8 -*-
"""http.rs (1990) → http/ 目录（路由/管理API/会话RPC 分族）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-mcp\src\http.rs")
OUT = SRC.parent / "http"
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
    return s

def pub_crate(t):
    t = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    t = re.sub(r"^async fn ", r"pub(crate) async fn ", t, flags=re.M)
    t = re.sub(r"^pub\(super\) (fn|async fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", t, flags=re.M)
    return t

def seg0(a, b):
    return "\n".join(lines[a:b])

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"

B_SERVER = top_doc_start("serve_http")
B_ROUTER = top_doc_start("is_spa_route")
B_ADMIN = top_doc_start("auth_check_or_unauthorized")
B_ADMIN2 = top_doc_start("route_admin_api_ext")
B_SESSION = top_doc_start("handle_dsqp_get_sse")
B_TESTS = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))

DECL = """
// ===== 模块拆分（2026-09-26，自原 1990 行单文件按层拆出）=====
// HTTP 服务器启动（serve_http：监听/信号/并发闸）
mod server;
// 主请求路由
mod router;
// 管理面 API（/api/* 路由族）
mod admin_api;
mod admin_api_ext;
// DSQP/会话/Leader 重定向/2PC RPC
mod session_rpc;

pub use session_rpc::*;
// 层级修正：拆分后子模块的 super 少一层，re-export crate 根符号
pub(crate) use super::http_security;
pub(crate) use super::sm9_auth_middleware;
pub(crate) use admin_api::*;
pub(crate) use admin_api_ext::*;
pub(crate) use router::*;
pub(crate) use server::*;

#[cfg(test)]
mod http_route_probe_tests;
"""

(OUT / "mod.rs").write_text(seg0(0, B_SERVER) + DECL, encoding="utf-8")
(OUT / "server.rs").write_text(HDR + pub_crate(seg0(B_SERVER, B_ROUTER)) + "\n", encoding="utf-8")
(OUT / "router.rs").write_text(HDR + pub_crate(seg0(B_ROUTER, B_ADMIN)) + "\n", encoding="utf-8")
(OUT / "admin_api.rs").write_text(HDR + pub_crate(seg0(B_ADMIN, B_ADMIN2)) + "\n", encoding="utf-8")
(OUT / "admin_api_ext.rs").write_text(HDR + pub_crate(seg0(B_ADMIN2, B_SESSION)) + "\n", encoding="utf-8")
(OUT / "session_rpc.rs").write_text(HDR + pub_crate(seg0(B_SESSION, B_TESTS)) + "\n", encoding="utf-8")

# tests 提取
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
body = [l for l in ls if not (l.startswith("#[cfg(test)]") or l.startswith("mod http_route_probe_tests {"))]
while body and body[-1].strip() == "":
    body.pop()
if body and body[-1].strip() == "}":
    body.pop()
ded = []
for l in body:
    st = l.lstrip(" ")
    ind = len(l) - len(st)
    ded.append(" " * max(ind - 4, 0) + st + "\n")
(OUT / "http_route_probe_tests.rs").write_text("".join(ded), encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
