# -*- coding: utf-8 -*-
"""commands_ext.rs (3701) → commands_ext/ 目录（按命令族拆分）。

统一可见性策略：拆出的项一律 pub(crate)（命令族函数被 dispatch 与测试跨文件调用），
原 pub 项保持 pub，外部路径经 mod.rs re-export 保持不变。
"""
import pathlib, re

SRC = pathlib.Path(r"F:\datachain\pks-db\crates\pks-resp\src\commands_ext.rs")
OUT = SRC.parent / "commands_ext"
lines = SRC.read_text(encoding="utf-8").split("\n")

def find_item(anchor):
    if anchor.startswith("impl:"):
        # 全名匹配：impl:PubSubState → "impl PubSubState {"；impl:Default for X → "impl Default for X {"
        pat = re.compile(r"^impl\s+%s\s*\{" % re.escape(anchor[5:]))
    else:
        pat = re.compile(r"^(pub(\(\w+\))?\s+)?(fn|struct|enum|const|static|type|trait)\s+%s\b" % re.escape(anchor))
    idx = None
    for i, l in enumerate(lines):
        if pat.match(l):
            idx = i
            break
    if idx is None:
        raise RuntimeError("anchor not found: %r" % anchor)
    start = idx
    if not anchor.startswith("impl:"):
        while start > 0:
            prev = lines[start - 1].strip()
            if prev.startswith("///") or prev.startswith("#[") or prev.startswith("//"):
                start -= 1
            else:
                break
    depth = 0
    started = False
    end = idx
    while end < len(lines):
        depth += lines[end].count("{") - lines[end].count("}")
        if "{" in lines[end]:
            started = True
        if not started and lines[end].rstrip().endswith(";"):
            break  # 单行/无花括号项（static/const 声明）
        if started and depth <= 0:
            break
        end += 1
    return start, end

def span_text(s, e):
    return "\n".join(lines[s : e + 1])

def slice_items(anchors):
    spans = sorted(find_item(a) for a in anchors)
    for (s1, e1), (s2, e2) in zip(spans, spans[1:]):
        if e1 >= s2:
            raise RuntimeError("overlap %d-%d vs %d-%d" % (s1, e1, s2, e2))
    return "\n\n".join(span_text(s, e) for s, e in spans) + "\n"

def pub_crate(text):
    text = re.sub(r"^(fn|struct|enum|const|static|type) ", r"pub(crate) \1 ", text, flags=re.M)
    return text

OUT.mkdir(exist_ok=True)

GROUPS = {
    "dispatch.rs": ["dispatch", "io", "expire_if_due_indexed", "expire_delete", "MAX_PER_SWEEP", "sweep_expired",
                     "ttl_set", "ttl_drop", "ttl_remaining", "ensure_ns", "check_not_reserved"],
    "string_cmds.rs": ["cmd_incr", "cmd_incrby", "cmd_decrby", "cmd_append", "cmd_strlen", "cmd_mset",
                       "cmd_mget", "cmd_getset", "cmd_setnx", "cmd_getrange", "cmd_setrange",
                       "cmd_rename", "cmd_renamenx", "parse_signed", "cmd_incrbyfloat", "cmd_msetnx"],
    "multi.rs": ["cmd_multi", "cmd_exec", "cmd_discard"],
    "pubsub.rs": ["PUBSUB_CONN_SEQ", "PubSubState", "SubToken", "PUBSUB_MODE_OK", "pubsub_intercept",
                  "PubSubManager", "impl:Default for PubSubState", "impl:PubSubState",
                  "impl:Default for PubSubManager", "impl:PubSubManager",
                  "cmd_subscribe", "cmd_unsubscribe", "finish_sub_replies"],
    "pubsub_cmds.rs": ["cmd_psubscribe", "cmd_punsubscribe", "cmd_publish", "cmd_pubsub"],
    "key_cmds.rs": ["cmd_type", "cmd_flushdb", "cmd_get_ttl_aware", "cmd_del_ttl_aware", "glob_match",
                    "user_visible_keys", "cmd_keys_filtered", "cmd_scan_filtered", "cmd_dbsize_filtered"],
    "hash_cmds.rs": ["cmd_hset", "cmd_hget", "cmd_hdel", "cmd_hgetall", "cmd_hlen", "cmd_hmget",
                     "cmd_hsetnx", "cmd_hincrbyfloat", "cmd_hkeys", "cmd_hvals", "cmd_hexists",
                     "cmd_hincrby", "cmd_hstrlen", "cmd_hmset", "cmd_hscan"],
    "list_cmds.rs": ["cmd_lpush", "cmd_rpush", "cmd_lpop", "cmd_lrange", "cmd_llen", "cmd_lindex",
                     "cmd_ltrim", "cmd_lset", "cmd_linsert", "cmd_lrem", "cmd_rpoplpush",
                     "cmd_lpushx", "cmd_lmove"],
    "set_cmds.rs": ["cmd_sadd", "cmd_srem", "cmd_smembers", "cmd_sismember", "cmd_scard", "set_op",
                    "cmd_sinter", "cmd_sunion", "cmd_sdiff", "set_op_compute", "sorted_set_items",
                    "cmd_set_op_store", "cmd_smove", "cmd_smismember", "cmd_srandmember", "cmd_spop",
                    "cmd_sscan"],
    "zset_cmds.rs": ["cmd_zadd", "cmd_zrange", "cmd_zrevrange", "cmd_zscore", "cmd_zcard", "cmd_zrem",
                     "parse_score_bound", "score_in_range", "cmd_zincrby", "cmd_zrank",
                     "cmd_zrangebyscore", "cmd_zcount"],
    "zset_cmds2.rs": ["cmd_zpopminmax", "cmd_zmscore", "cmd_zremrangebyrank", "cmd_zremrangebyscore",
                      "cmd_zscan"],
    "expire_cmds.rs": ["key_exists", "cmd_expire", "cmd_ttl", "cmd_persist", "cmd_setex", "cmd_unlink", "cmd_touch",
                       "cmd_getdel", "cmd_randomkey", "cmd_flushall", "cmd_expiretime", "cmd_copy",
                       "cmd_move"],
    "scan_info.rs": ["StructScanKind", "struct_scan_cmd", "PROCESS_START", "process_start",
                     "user_key_count", "cmd_auth", "cmd_info", "cmd_config", "cmd_time", "cmd_client",
                     "TOTAL_COMMANDS", "cmd_command_count", "command_dispatch"],
}

# 全量对账：193 行之后的顶层项必须全部被组覆盖
def audit_coverage():
    covered_spans = sorted(find_item(a) for anchors in GROUPS.values() for a in anchors)
    uncovered = []
    for i in range(193, len(lines)):
        m = re.match(r"^(?:pub(?:\(\w+\))?\s+)?(?:fn|struct|enum|const|static|type|trait|impl)\b", lines[i])
        if not m:
            continue
        if not any(s <= i <= e for s, e in covered_spans):
            uncovered.append((i, lines[i][:60]))
    if uncovered:
        raise RuntimeError("未覆盖顶层项: %s" % uncovered[:15])
    print("对账通过：193 行后全部顶层项均已覆盖")

# 覆盖校验：全部 fn/项锚点排序后不能重叠（间隙允许——被 mod.rs 头部 1-193 与组间注释占据）
all_spans = []
for anchors in GROUPS.values():
    for a in anchors:
        all_spans.append(find_item(a))
all_spans.sort()
for (s1, e1), (s2, e2) in zip(all_spans, all_spans[1:]):
    if e1 >= s2:
        raise RuntimeError("overlap %d-%d vs %d-%d" % (s1, e1, s2, e2))
print("锚点 %d 项，span %d..%d" % (len(all_spans), all_spans[0][0], all_spans[-1][1]))
audit_coverage()

HDR = "use super::*;\n"
for name, anchors in GROUPS.items():
    (OUT / name).write_text(HDR + pub_crate(slice_items(anchors)), encoding="utf-8")

# mod.rs = 1-193（含 imports/MultiState/impl RespHandler/multi_intercept）+ 声明
DECL = """
// ===== 模块拆分（2026-09-26，自原 3701 行单文件按命令族拆出）=====
// 分发与 TTL/NS 公共工具
mod dispatch;
// STRING 命令族
mod string_cmds;
// MULTI/EXEC/DISCARD 事务族
mod multi;
// Pub/Sub：状态与管理器 + 订阅族命令
mod pubsub;
mod pubsub_cmds;
// KEY 族（type/flushdb/keys/scan/dbsize）
mod key_cmds;
// HASH 命令族
mod hash_cmds;
// LIST 命令族
mod list_cmds;
// SET 命令族
mod set_cmds;
// ZSET 命令族
mod zset_cmds;
mod zset_cmds2;
// 过期/持久化/迁移命令族（expire/ttl/setex/copy/move...）
mod expire_cmds;
// SCAN 通用 + INFO/CONFIG/CLIENT 服务器族
mod scan_info;

pub(crate) use dispatch::*;
pub(crate) use expire_cmds::*;
pub(crate) use hash_cmds::*;
pub(crate) use key_cmds::*;
pub(crate) use list_cmds::*;
pub(crate) use multi::*;
pub(crate) use pubsub::*;
pub(crate) use pubsub_cmds::*;
pub(crate) use scan_info::*;
pub(crate) use set_cmds::*;
pub(crate) use string_cmds::*;
pub(crate) use zset_cmds::*;
pub(crate) use zset_cmds2::*;
"""
(OUT / "mod.rs").write_text("\n".join(lines[0:193]) + "\n" + DECL, encoding="utf-8")

total = 0
for f in sorted(OUT.iterdir()):
    n = f.read_text(encoding="utf-8").count("\n")
    total += n
    print("%5d  %s" % (n, f.name))
print("total:", total, "(orig", len(lines), ")")
