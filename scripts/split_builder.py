# -*- coding: utf-8 -*-
"""builder.rs (1691) → builder/ 目录（按构建阶段分组）。"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-engine\src\builder.rs")
OUT = SRC.parent / "builder"
lines = SRC.read_text(encoding="utf-8").split("\n")

def doc_start(pat_str, from_=0):
    pat = re.compile(pat_str)
    idx = next(i for i, l in enumerate(lines) if i >= from_ and pat.match(l))
    s = idx
    while s > 0:
        prev = lines[s - 1].strip()
        if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
            s -= 1
        else:
            break
    return s

def method_span(anchor):
    s = doc_start(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s+%s\b" % re.escape(anchor))
    depth = 0
    started = False
    e = s
    while e < len(lines):
        if lines[e].strip().startswith("//"):
            e += 1
            continue
        depth += lines[e].count("{") - lines[e].count("}")
        if "{" in lines[e]:
            started = True
        if started and depth <= 0:
            break
        e += 1
    return s, e

GROUPS = {
    "builder_entry.rs": ["memory", "persistent", "with_cluster_config", "with_rls_mode", "with_admin_enabled",
                         "with_pks_config", "with_audit_config", "with_transport", "enable_unified_hooks",
                         "with_rpc_client", "with_shared_wal", "cluster_mode", "with_stateless_compute",
                         "with_compute_cache_capacity", "with_compute_cache_ttl", "with_compute_local_cache",
                         "with_cluster_scaler", "with_cxl_pool", "with_block_persistence", "with_cdc_manager",
                         "with_node_auth", "with_engine", "with_pax_lazy_open", "with_registry",
                         "with_plugin_config"],
    "builder_build.rs": ["build"],
    "builder_init.rs": ["init_user_registry_at", "init_user_registry", "reload_identity_links",
                        "inject_persistence_into_pax", "wire_distributed_post_build", "build_compute_node"],
    "builder_config.rs": ["load_pks_toml_if_needed", "apply_cluster_section", "setup_block_persistence"],
    "builder_distributed.rs": ["build_distributed_runtime", "build_transport", "build_rt_builder",
                               "inject_default_shard_router", "build_rpc_client", "build_cluster_scaler",
                               "build_remote_backend", "create_storage"],
}
covered = sorted(sp for g in GROUPS.values() for sp in (method_span(a) for a in g))
impl_start = next(i for i, l in enumerate(lines) if l.startswith("impl PksDbBuilder {"))
impl_end = next(i for i, l in enumerate(lines) if l.startswith("#[cfg(test)]"))
uncovered = []
for i in range(impl_start, impl_end):
    if re.match(r"^    (pub(\(\w+\))?\s+)?(async )?fn\s", lines[i]):
        if not any(s <= i <= e for s, e in covered):
            uncovered.append((i, lines[i].strip()[:50]))
if uncovered:
    raise RuntimeError("漏方法: %s" % uncovered[:10])
print("对账通过：%d 方法全覆盖" % len(covered))

def span(a, b):
    return "\n".join(lines[a:b])

def pub_crate_methods(t):
    return re.sub(r"^    fn ", r"    pub(crate) fn ", t, flags=re.M)

OUT.mkdir(exist_ok=True)
HDR = "use super::*;\n"
B_TESTS = impl_end

DECL = """
// ===== 模块拆分（2026-09-26，自原 1691 行单文件按构建阶段拆出）=====
// 配置链（with_* builder 方法）
mod builder_entry;
// build() 主构建流程
mod builder_build;
// 用户/角色/持久化初始化与分布式后置接线
mod builder_init;
// PKS toml 配置加载
mod builder_config;
// 分布式运行时/传输/分片路由构建
mod builder_distributed;

pub(crate) use builder_build::*;
pub(crate) use builder_config::*;
pub(crate) use builder_distributed::*;
pub(crate) use builder_entry::*;
pub(crate) use builder_init::*;

#[cfg(test)]
mod builder_tests;
#[cfg(test)]
mod builder_distributed_tests;
"""
(OUT / "mod.rs").write_text(span(0, impl_start) + DECL, encoding="utf-8")

for name, anchors in GROUPS.items():
    spans = sorted(method_span(a) for a in anchors)
    body = pub_crate_methods("\n\n".join(span(s, e + 1) for s, e in spans))
    (OUT / name).write_text(HDR + "impl PksDbBuilder {\n" + body + "\n}\n", encoding="utf-8")

# tests（2 mod 按行号区间直切 1451-1560, 1561-1691 → 0-based 1450..）
TESTS = [("builder_tests", 1451, 1560), ("builder_distributed_tests", 1561, len(lines))]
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
        ded.append(" " * max(ind - 4, 0) + st + "\n")
    (OUT / ("%s.rs" % name)).write_text("".join(ded), encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
