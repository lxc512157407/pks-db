//! MCP registry.rs 结构完整性边界测试（铁律 29 阶段 2）
//!
//! 覆盖目标：
//! - `mcp_tools()`：工具定义结构契约（唯一性/必填字段/inputSchema 合法性/annotations）
//! （mcp_resources/mcp_prompts 已随旧 MCP 引擎收割删除）
//!
//! 填补缺口：现有 mcp_registry_coverage_tests.rs（22 测试）偏弱，主要测单点取值，
//! 缺少跨工具的结构不变量验证（唯一性、字段齐全、JSON Schema 合法性）。
//! 本文件补充这些"全局契约"测试。

use crate::mcp::server::registry::mcp_tools;
use serde_json::Value;
use std::collections::HashSet;

/// 提取所有工具的 name 字段（假设每个工具 JSON 都有顶层 "name"）。
fn extract_tool_names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(String::from))
        .collect()
}

// ====================================================================
// mcp_tools() — 结构完整性
// ====================================================================

/// 每个工具必须有 name、description、inputSchema 三字段且非空。
#[test]
fn tools_all_have_required_non_empty_fields() {
    let tools = mcp_tools();

    assert!(!tools.is_empty(), "工具列表不应为空");

    for (i, tool) in tools.iter().enumerate() {
        // name 必须是非空字符串
        let name = tool
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("第 {} 个工具缺少 name 或非字符串", i));
        assert!(!name.is_empty(), "第 {} 个工具的 name 为空字符串", i);

        // description 必须是非空字符串
        let desc = tool
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("工具 {} 缺少 description 或非字符串", name));
        assert!(!desc.is_empty(), "工具 {} 的 description 为空字符串", name);

        // inputSchema 必须存在且是对象
        let schema = tool
            .get("inputSchema")
            .unwrap_or_else(|| panic!("工具 {} 缺少 inputSchema", name));
        assert!(
            schema.is_object(),
            "工具 {} 的 inputSchema 应为 JSON 对象",
            name
        );
    }
}

/// 工具名全局唯一（HashSet 长度 = Vec 长度）。
#[test]
fn tools_names_are_globally_unique() {
    let tools = mcp_tools();
    let names = extract_tool_names(&tools);
    let total = names.len();
    let unique: HashSet<&str> = names.iter().map(|s| s.as_str()).collect();

    assert_eq!(
        unique.len(),
        total,
        "工具名存在重复！总数 {} 但唯一数 {}",
        total,
        unique.len()
    );
}

/// inputSchema 必须包含 type:"object" 顶层声明（JSON Schema 规范）。
#[test]
fn tools_input_schema_has_object_type_or_oneof() {
    let tools = mcp_tools();

    for tool in &tools {
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let schema = tool.get("inputSchema").unwrap();

        // 合法情况 1：type: "object"
        let has_object_type = schema
            .get("type")
            .and_then(|v| v.as_str())
            .map(|s| s == "object")
            .unwrap_or(false);

        // 合法情况 2：有 oneOf（dsqp_execute 用 oneOf 分发）
        let has_oneof = schema.get("oneOf").is_some();

        assert!(
            has_object_type || has_oneof,
            "工具 {} 的 inputSchema 应有 type:\"object\" 或 oneOf",
            name
        );
    }
}

/// 每个工具必须有 _meta.annotations 且包含 readOnlyHint（2025-11-25 协议）。
#[test]
fn tools_all_have_annotations_with_read_only_hint() {
    let tools = mcp_tools();

    for tool in &tools {
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let annotations = tool
            .get("_meta")
            .and_then(|m| m.get("annotations"))
            .unwrap_or_else(|| panic!("工具 {} 缺少 _meta.annotations", name));

        // readOnlyHint 必须存在且是 bool
        let ro = annotations
            .get("readOnlyHint")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| panic!("工具 {} 的 annotations 缺少 readOnlyHint 或非 bool", name));
        let _ = ro; // 值可以是 true 或 false，只验证存在+类型
    }
}

/// annotations 四字段齐全（readOnlyHint/destructiveHint/idempotentHint/openWorldHint）。
#[test]
fn tools_annotations_have_all_four_standard_hints() {
    let tools = mcp_tools();
    let required_hints = [
        "readOnlyHint",
        "destructiveHint",
        "idempotentHint",
        "openWorldHint",
    ];

    for tool in &tools {
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let annotations = tool
            .get("_meta")
            .and_then(|m| m.get("annotations"))
            .unwrap_or_else(|| panic!("工具 {} 缺少 annotations", name));

        for hint in &required_hints {
            assert!(
                annotations.get(*hint).and_then(|v| v.as_bool()).is_some(),
                "工具 {} 的 annotations 缺少 {} 或非 bool",
                name,
                hint
            );
        }
    }
}

/// 危险工具（destructiveHint=true）必须同时是 readOnlyHint=false（逻辑一致性）。
#[test]
fn tools_destructive_implies_not_readonly() {
    let tools = mcp_tools();

    for tool in &tools {
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let annotations = match tool.get("_meta").and_then(|m| m.get("annotations")) {
            Some(a) => a,
            None => continue,
        };

        let destructive = annotations
            .get("destructiveHint")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let read_only = annotations
            .get("readOnlyHint")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if destructive {
            assert!(
                !read_only,
                "工具 {} 标记为 destructive 但同时 readOnly=true（逻辑矛盾）",
                name
            );
        }
    }
}

/// 工具总数 >= 5（防止注册表意外被清空）。
#[test]
fn tools_count_is_at_least_five() {
    let tools = mcp_tools();
    assert!(
        tools.len() >= 5,
        "工具列表应至少有 5 个工具，实际: {}",
        tools.len()
    );
}

/// 重复调用 mcp_tools() 返回相同长度（幂等性）。
#[test]
fn tools_multiple_calls_return_consistent_count() {
    let c1 = mcp_tools().len();
    let c2 = mcp_tools().len();
    let c3 = mcp_tools().len();
    assert_eq!(c1, c2, "重复调用返回数量不一致");
    assert_eq!(c2, c3, "重复调用返回数量不一致");
}

// ====================================================================
// 跨函数一致性 / 并发安全
// ====================================================================

/// 并发调用 mcp_tools() 不 panic（线程安全不变量）。
#[test]
fn tools_concurrent_access_does_not_panic() {
    use std::thread;

    let handles: Vec<_> = (0..4)
        .map(|_| {
            thread::spawn(|| {
                let tools = mcp_tools();
                assert!(tools.len() >= 5, "并发场景下工具数应稳定");
                tools.len()
            })
        })
        .collect();

    let counts: Vec<usize> = handles
        .into_iter()
        .map(|h| h.join().expect("线程不应 panic"))
        .collect();

    // 所有线程看到的工具数应相同
    let first = counts[0];
    for (i, &c) in counts.iter().enumerate() {
        assert_eq!(c, first, "线程 {} 看到的工具数不一致", i);
    }
}

/// dsqp_execute 工具必须存在且描述包含 9 个操作（DSQP v1.5 契约）。
#[test]
fn dsqp_execute_tool_exists_and_documents_nine_operations() {
    let tools = mcp_tools();
    let dsqp = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("dsqp_execute"))
        .expect("dsqp_execute 工具应存在");

    let desc = dsqp
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // 9 个操作都应在描述中出现
    for op in &[
        "insert", "query", "update", "delete", "transact", "memory", "watch", "graph", "actuate",
    ] {
        assert!(
            desc.contains(op),
            "dsqp_execute 描述应包含操作 '{}'（DSQP v1.5）",
            op
        );
    }
}
