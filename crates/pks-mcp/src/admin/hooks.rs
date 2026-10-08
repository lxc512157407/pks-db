/// Admin API - hook 挂载只读视图（plan26 3.8）
///
/// 端点：
///  - GET /api/hooks — 已注册钩子列表（按注册顺序）+ 14 挂载点静态说明
///
/// 与项目核心范式对齐：横切能力 = PksHook 插件挂到挂载点。本视图让
/// "哪些插件在挂"从 builder 代码变成运行时可观测——插件范式自查入口。
///
/// 挂载点覆盖探测的诚实边界：PksHook trait 方法默认 noop，运行时无法
/// 探测某个钩子 override 了哪些挂载点（无 RTTI）。因此 hooks 字段只回
/// name + 挂载点静态表（mount_points），前端按已知插件先例展示。
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::ok;

/// 14 挂载点静态表（对应 PksHook trait 挂载点方法；写路径 11 + 读路径 3，
/// 读路径三项为 plan40 P0 新增）。short_circuit 标注该挂载点是否可短路主流程。
const MOUNT_POINTS: &[(&str, &str, bool)] = &[
    ("on_access", "②认证前，凡到即记（含失败/拒绝）", false),
    ("before_gate", "③闸门前（权限/新鲜度/限流）", true),
    ("before_gate_many", "③闸门批量入口变体（Authz/Rls/OwnershipGate 双实现）", true),
    ("after_gate", "③闸门后、WAL 前", false),
    ("before_wal", "④WAL 落盘前", false),
    ("after_wal", "④WAL 落盘后（审计取值：Old+New）", false),
    ("before_batch", "⑤攒批前（计时起点）", false),
    ("on_batch", "⑤攒批执行 + Raft flow（可失败）", false),
    ("after_batch", "⑤攒批后（计时终点）", false),
    ("before_node", "节点 apply 前（Leader+Follower）", false),
    ("after_node", "节点 apply 后（缓存失效/ACL 变更）", false),
    ("on_query", "读路径：查询解析后（可 Deny 短路）", true),
    ("before_scan", "读路径：扫描前（可 Deny 短路）", true),
    ("on_result", "读路径：结果返回前（可改写，如脱敏）", false),
];

/// GET /api/hooks — 钩子挂载只读视图
pub fn handle_hooks(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let names: Vec<&str> = match server.db.executor.hook_registry.as_ref() {
        Some(reg) => reg.names(),
        None => Vec::new(),
    };

    let data = json!({
        "count": names.len(),
        // 按注册顺序执行（run_* 按链序遍历）
        "hooks": names,
        "mount_points": MOUNT_POINTS
            .iter()
            .map(|(name, desc, sc)| {
                json!({
                    "name": name,
                    "desc": desc,
                    "short_circuit": sc,
                })
            })
            .collect::<Vec<_>>(),
        "notes": "挂载点覆盖是编译期语义（trait 默认 noop，运行时不可探测）；\
                  未注册任何钩子 = 插件全关，主流程直通",
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}
