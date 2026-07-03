//! MCP registry.rs 结构完整性边界测试（铁律 29 阶段 2）
//!
//! 覆盖目标：
//! - `mcp_tools()`：工具定义结构契约（唯一性/必填字段/inputSchema 合法性/annotations）
//! - `mcp_resources()`：资源 URI 唯一性 + mimeType 格式
//! - `mcp_prompts()`：prompt name 唯一性 + arguments 结构
//!
//! 填补缺口：现有 mcp_registry_coverage_tests.rs（22 测试）偏弱，主要测单点取值，
//! 缺少跨工具的结构不变量验证（唯一性、字段齐全、JSON Schema 合法性）。
//! 本文件补充这些"全局契约"测试。

use pks_db::mcp::server::registry::{mcp_prompts, mcp_resources, mcp_tools};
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
        assert!(
            !name.is_empty(),
            "第 {} 个工具的 name 为空字符串",
            i
        );

        // description 必须是非空字符串
        let desc = tool
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("工具 {} 缺少 description 或非字符串", name));
        assert!(
            !desc.is_empty(),
            "工具 {} 的 description 为空字符串",
            name
        );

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
            .unwrap_or_else(|| {
                panic!("工具 {} 的 annotations 缺少 readOnlyHint 或非 bool", name)
            });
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
// mcp_resources() — 结构完整性
// ====================================================================

/// 每个资源必须有 uri、name、description、mimeType。
#[test]
fn resources_all_have_required_fields() {
    let resources = mcp_resources();
    assert!(!resources.is_empty(), "资源列表不应为空");

    for (i, res) in resources.iter().enumerate() {
        let uri = res
            .get("uri")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("第 {} 个资源缺少 uri", i));
        assert!(!uri.is_empty(), "第 {} 个资源 uri 为空", i);

        let name = res
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("资源 {} 缺少 name", uri));
        assert!(!name.is_empty(), "资源 {} 的 name 为空", uri);

        let desc = res
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("资源 {} 缺少 description", uri));
        assert!(!desc.is_empty(), "资源 {} 的 description 为空", uri);

        // mimeType 必须存在
        assert!(
            res.get("mimeType").and_then(|v| v.as_str()).is_some(),
            "资源 {} 缺少 mimeType",
            uri
        );
    }
}

/// 资源 URI 全局唯一。
#[test]
fn resources_uris_are_unique() {
    let resources = mcp_resources();
    let uris: Vec<&str> = resources
        .iter()
        .filter_map(|r| r.get("uri").and_then(|v| v.as_str()))
        .collect();
    let unique: HashSet<&str> = uris.iter().copied().collect();

    assert_eq!(
        unique.len(),
        uris.len(),
        "资源 URI 存在重复"
    );
}

/// 所有资源 URI 应以 pks:// 开头（项目约定）。
#[test]
fn resources_uri_use_pks_scheme() {
    let resources = mcp_resources();

    for res in &resources {
        let uri = res
            .get("uri")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            uri.starts_with("pks://"),
            "资源 URI 应以 pks:// 开头，实际: {}",
            uri
        );
    }
}

/// 资源 mimeType 应为 application/json（项目统一 JSON 响应）。
#[test]
fn resources_mimetype_is_application_json() {
    let resources = mcp_resources();

    for res in &resources {
        let mt = res
            .get("mimeType")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert_eq!(
            mt, "application/json",
            "资源 mimeType 应为 application/json"
        );
    }
}

// ====================================================================
// mcp_prompts() — 结构完整性
// ====================================================================

/// 每个 prompt 必须有 name、description、arguments。
#[test]
fn prompts_all_have_required_fields() {
    let prompts = mcp_prompts();
    assert!(!prompts.is_empty(), "prompt 列表不应为空");

    for (i, prompt) in prompts.iter().enumerate() {
        let name = prompt
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("第 {} 个 prompt 缺少 name", i));
        assert!(!name.is_empty(), "第 {} 个 prompt name 为空", i);

        let desc = prompt
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("prompt {} 缺少 description", name));
        assert!(!desc.is_empty(), "prompt {} description 为空", name);

        // arguments 必须是数组
        assert!(
            prompt.get("arguments").and_then(|v| v.as_array()).is_some(),
            "prompt {} 缺少 arguments 或非数组",
            name
        );
    }
}

/// prompt name 全局唯一。
#[test]
fn prompts_names_are_unique() {
    let prompts = mcp_prompts();
    let names: Vec<&str> = prompts
        .iter()
        .filter_map(|p| p.get("name").and_then(|v| v.as_str()))
        .collect();
    let unique: HashSet<&str> = names.iter().copied().collect();

    assert_eq!(unique.len(), names.len(), "prompt name 存在重复");
}

/// 每个 prompt argument 必须有 name 字段和 required 布尔字段。
#[test]
fn prompts_arguments_have_name_and_required() {
    let prompts = mcp_prompts();

    for prompt in &prompts {
        let pname = prompt
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let args = prompt
            .get("arguments")
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| panic!("prompt {} 缺少 arguments 数组", pname));

        for (j, arg) in args.iter().enumerate() {
            let aname = arg
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| {
                    panic!("prompt {} 的第 {} 个 argument 缺少 name", pname, j)
                });
            assert!(!aname.is_empty(), "prompt {} arg[{}] name 为空", pname, j);

            // required 必须是 bool
            assert!(
                arg.get("required").and_then(|v| v.as_bool()).is_some(),
                "prompt {} 的 argument {} 缺少 required 或非 bool",
                pname,
                aname
            );
        }
    }
}

/// 每个 prompt 至少有一个 required=true 的参数（避免无约束 prompt）。
#[test]
fn prompts_have_at_least_one_required_argument() {
    let prompts = mcp_prompts();

    for prompt in &prompts {
        let pname = prompt
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let args = prompt
            .get("arguments")
            .and_then(|v| v.as_array());
        let args = args.map(|a| a.as_slice()).unwrap_or(&[]);

        let has_required = args
            .iter()
            .any(|a| a.get("required").and_then(|v| v.as_bool()).unwrap_or(false));

        assert!(
            has_required,
            "prompt {} 应至少有一个 required=true 的参数",
            pname
        );
    }
}

// ====================================================================
// 跨函数一致性 / 并发安全
// ====================================================================

/// mcp_tools() + mcp_resources() + mcp_prompts() 不应交叉同名（不同类目内唯一）。
#[test]
fn no_name_collision_across_tools_and_prompts() {
    let tools = mcp_tools();
    let prompts = mcp_prompts();

    let tool_names: HashSet<String> = extract_tool_names(&tools).into_iter().collect();
    let prompt_names: HashSet<String> = prompts
        .iter()
        .filter_map(|p| p.get("name").and_then(|v| v.as_str()).map(String::from))
        .collect();

    let intersection: Vec<&String> = tool_names.intersection(&prompt_names).collect();
    assert!(
        intersection.is_empty(),
        "工具名与 prompt 名存在交叉冲突: {:?}",
        intersection
    );
}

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
        "insert",
        "query",
        "update",
        "delete",
        "transact",
        "memory",
        "watch",
        "graph",
        "actuate",
    ] {
        assert!(
            desc.contains(op),
            "dsqp_execute 描述应包含操作 '{}'（DSQP v1.5）",
            op
        );
    }
}
