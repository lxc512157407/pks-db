//! MCP registry 覆盖率测试 — mcp_tools / mcp_resources / mcp_prompts
//!
//! 测试 3 个 pub fn 返回的 JSON 结构合法性、字段完整性、无重复 name 等。

use pks_db::mcp::server::registry::{mcp_prompts, mcp_resources, mcp_tools};

// ─── mcp_tools ────────────────────────────────────────────────────────

/// 至少返回 5 个工具定义
#[test]
fn mcp_tools_returns_expected_count() {
    let tools = mcp_tools();
    assert!(tools.len() >= 5, "预期至少 5 个工具，实际 {}", tools.len());
}

/// 每个工具必须有 name / inputSchema 字段
#[test]
fn mcp_tools_each_has_required_fields() {
    let tools = mcp_tools();
    for tool in &tools {
        let name = tool.get("name").and_then(|v| v.as_str());
        assert!(name.is_some(), "工具缺少 name 字段: {:?}", tool);
        let schema = tool.get("inputSchema");
        assert!(
            schema.is_some(),
            "工具 '{}' 缺少 inputSchema",
            name.unwrap()
        );
    }
}

/// 工具 name 不重复
#[test]
fn mcp_tools_no_duplicate_names() {
    let tools = mcp_tools();
    let mut names: Vec<&str> = Vec::new();
    for tool in &tools {
        if let Some(n) = tool.get("name").and_then(|v| v.as_str()) {
            names.push(n);
        }
    }
    let dedup: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(names.len(), dedup.len(), "工具 name 有重复: {:?}", names);
}

/// dsqp_execute 工具：dsqp v1.5 统一操作入口，oneOf 9 种操作
#[test]
fn mcp_tools_dsqp_execute_structure() {
    let tools = mcp_tools();
    let dsqp = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("dsqp_execute"))
        .expect("缺少 dsqp_execute 工具");

    // description 非空
    let desc = dsqp
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(!desc.is_empty(), "dsqp_execute description 为空");

    // inputSchema.oneOf 至少 9 个操作变体
    let one_of = dsqp
        .pointer("/inputSchema/oneOf")
        .and_then(|v| v.as_array());
    assert!(one_of.is_some(), "dsqp_execute 缺少 oneOf");
    assert!(
        one_of.unwrap().len() >= 9,
        "dsqp_execute oneOf 应 ≥9 个操作变体"
    );

    // 每个 oneOf 条目有 title 和 required
    for entry in one_of.unwrap() {
        let title = entry.get("title").and_then(|v| v.as_str());
        assert!(title.is_some(), "oneOf 条目缺少 title");

        let required = entry.get("required").and_then(|v| v.as_array());
        assert!(
            required.is_some(),
            "oneOf 条目 '{}' 缺少 required",
            title.unwrap_or("?")
        );
        assert!(
            !required.unwrap().is_empty(),
            "oneOf 条目 '{}' required 为空",
            title.unwrap_or("?")
        );
    }

    // outputSchema 存在
    assert!(
        dsqp.pointer("/outputSchema/properties/data/type").is_some(),
        "dsqp_execute 缺少 outputSchema"
    );

    // _meta.annotations 存在
    assert!(
        dsqp.pointer("/_meta/annotations/readOnlyHint").is_some(),
        "dsqp_execute 缺少 _meta.annotations"
    );
}

/// create_table 工具结构
#[test]
fn mcp_tools_create_table_structure() {
    let tools = mcp_tools();
    let ct = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("create_table"))
        .expect("缺少 create_table 工具");

    assert!(ct.get("description").and_then(|v| v.as_str()).is_some());

    let props = ct.pointer("/inputSchema/properties");
    assert!(props.is_some(), "create_table 缺少 inputSchema.properties");

    let required = ct
        .pointer("/inputSchema/required")
        .and_then(|v| v.as_array());
    assert!(required.is_some(), "create_table 缺少 required");
    let req: Vec<&str> = required
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        req.contains(&"table_name"),
        "create_table required 缺 table_name"
    );
    assert!(req.contains(&"fields"), "create_table required 缺 fields");

    // fields 子项结构
    let field_type_enum =
        ct.pointer("/inputSchema/properties/fields/items/properties/field_type/enum");
    assert!(field_type_enum.is_some(), "create_table field_type 缺 enum");
}

/// list_tables 工具：无参数只读
#[test]
fn mcp_tools_list_tables_structure() {
    let tools = mcp_tools();
    let lt = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("list_tables"))
        .expect("缺少 list_tables 工具");

    let schema = lt
        .get("inputSchema")
        .and_then(|v| v.get("type"))
        .and_then(|v| v.as_str());
    assert_eq!(
        schema,
        Some("object"),
        "list_tables inputSchema.type 应为 object"
    );

    // _meta 标注只读
    let read_only = lt
        .pointer("/_meta/annotations/readOnlyHint")
        .and_then(|v| v.as_bool());
    assert_eq!(read_only, Some(true), "list_tables 应为 readOnlyHint=true");
}

/// get_stats 工具：无参数只读
#[test]
fn mcp_tools_get_stats_structure() {
    let tools = mcp_tools();
    let gs = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("get_stats"))
        .expect("缺少 get_stats 工具");

    let read_only = gs
        .pointer("/_meta/annotations/readOnlyHint")
        .and_then(|v| v.as_bool());
    assert_eq!(read_only, Some(true), "get_stats 应为 readOnlyHint=true");
}

/// admin 工具：backup/restore
#[test]
fn mcp_tools_admin_structure() {
    let tools = mcp_tools();
    let admin = tools
        .iter()
        .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("admin"))
        .expect("缺少 admin 工具");

    let action_enum = admin.pointer("/inputSchema/properties/action/enum");
    assert!(action_enum.is_some(), "admin 缺少 action enum");

    let required = admin
        .pointer("/inputSchema/required")
        .and_then(|v| v.as_array());
    assert!(required.is_some());
    let req: Vec<&str> = required
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(req.contains(&"action"), "admin required 缺 action");

    let destructive = admin
        .pointer("/_meta/annotations/destructiveHint")
        .and_then(|v| v.as_bool());
    assert_eq!(destructive, Some(true), "admin 应为 destructiveHint=true");
}

/// 所有工具 _meta.annotations 有 4 个标准字段
#[test]
fn mcp_tools_all_have_standard_annotations() {
    let tools = mcp_tools();
    let annotation_keys = [
        "readOnlyHint",
        "destructiveHint",
        "idempotentHint",
        "openWorldHint",
    ];
    for tool in &tools {
        let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        for key in &annotation_keys {
            let val = tool.pointer(&format!("/_meta/annotations/{}", key));
            assert!(
                val.is_some(),
                "工具 '{}' 缺少 _meta.annotations.{}",
                name,
                key
            );
        }
    }
}

// ─── mcp_resources ────────────────────────────────────────────────────

/// 至少返回 3 个资源定义
#[test]
fn mcp_resources_returns_expected_count() {
    let resources = mcp_resources();
    assert!(
        resources.len() >= 3,
        "预期至少 3 个资源，实际 {}",
        resources.len()
    );
}

/// 每个资源必须有 uri / name / description / mimeType
#[test]
fn mcp_resources_each_has_required_fields() {
    let resources = mcp_resources();
    for res in &resources {
        let uri = res.get("uri").and_then(|v| v.as_str());
        assert!(uri.is_some(), "资源缺少 uri: {:?}", res);

        assert!(
            res.get("name").and_then(|v| v.as_str()).is_some(),
            "资源 '{}' 缺少 name",
            uri.unwrap()
        );
        assert!(
            res.get("description").and_then(|v| v.as_str()).is_some(),
            "资源 '{}' 缺少 description",
            uri.unwrap()
        );
        assert!(
            res.get("mimeType").and_then(|v| v.as_str()).is_some(),
            "资源 '{}' 缺少 mimeType",
            uri.unwrap()
        );
    }
}

/// 资源 uri 不重复
#[test]
fn mcp_resources_no_duplicate_uris() {
    let resources = mcp_resources();
    let mut uris: Vec<&str> = Vec::new();
    for res in &resources {
        if let Some(u) = res.get("uri").and_then(|v| v.as_str()) {
            uris.push(u);
        }
    }
    let dedup: std::collections::HashSet<_> = uris.iter().collect();
    assert_eq!(uris.len(), dedup.len(), "资源 uri 有重复: {:?}", uris);
}

/// 资源 uri 格式以 pks:// 开头
#[test]
fn mcp_resources_uri_prefix() {
    let resources = mcp_resources();
    for res in &resources {
        let uri = res.get("uri").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            uri.starts_with("pks://"),
            "资源 uri '{}' 不以 pks:// 开头",
            uri
        );
    }
}

/// mimeType 为 application/json
#[test]
fn mcp_resources_mime_type() {
    let resources = mcp_resources();
    for res in &resources {
        let mime = res.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
        assert_eq!(
            mime,
            "application/json",
            "资源 '{}' mimeType 应为 application/json，实际 '{}'",
            res.get("uri").and_then(|v| v.as_str()).unwrap_or("?"),
            mime
        );
    }
}

// ─── mcp_prompts ──────────────────────────────────────────────────────

/// 至少返回 2 个 prompt 模板
#[test]
fn mcp_prompts_returns_expected_count() {
    let prompts = mcp_prompts();
    assert!(
        prompts.len() >= 2,
        "预期至少 2 个 prompt，实际 {}",
        prompts.len()
    );
}

/// 每个 prompt 必须有 name / description / arguments
#[test]
fn mcp_prompts_each_has_required_fields() {
    let prompts = mcp_prompts();
    for p in &prompts {
        let name = p.get("name").and_then(|v| v.as_str());
        assert!(name.is_some(), "prompt 缺少 name: {:?}", p);

        assert!(
            p.get("description").and_then(|v| v.as_str()).is_some(),
            "prompt '{}' 缺少 description",
            name.unwrap()
        );
        assert!(
            p.get("arguments").and_then(|v| v.as_array()).is_some(),
            "prompt '{}' 缺少 arguments",
            name.unwrap()
        );
    }
}

/// prompt name 不重复
#[test]
fn mcp_prompts_no_duplicate_names() {
    let prompts = mcp_prompts();
    let mut names: Vec<&str> = Vec::new();
    for p in &prompts {
        if let Some(n) = p.get("name").and_then(|v| v.as_str()) {
            names.push(n);
        }
    }
    let dedup: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(names.len(), dedup.len(), "prompt name 有重复: {:?}", names);
}

/// 每个 argument 有 name / description / required 字段
#[test]
fn mcp_prompts_arguments_have_required_fields() {
    let prompts = mcp_prompts();
    for p in &prompts {
        let pname = p.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        if let Some(args) = p.get("arguments").and_then(|v| v.as_array()) {
            for arg in args {
                assert!(
                    arg.get("name").and_then(|v| v.as_str()).is_some(),
                    "prompt '{}' argument 缺少 name",
                    pname
                );
                assert!(
                    arg.get("description").and_then(|v| v.as_str()).is_some(),
                    "prompt '{}' argument 缺少 description",
                    pname
                );
                assert!(
                    arg.get("required").and_then(|v| v.as_bool()).is_some(),
                    "prompt '{}' argument 缺少 required",
                    pname
                );
            }
        }
    }
}

/// search_similar 和 insert_and_remember 都存在
#[test]
fn mcp_prompts_has_expected_names() {
    let prompts = mcp_prompts();
    let names: Vec<&str> = prompts
        .iter()
        .filter_map(|p| p.get("name").and_then(|v| v.as_str()))
        .collect();
    assert!(
        names.contains(&"search_similar"),
        "缺少 search_similar prompt，现有: {:?}",
        names
    );
    assert!(
        names.contains(&"insert_and_remember"),
        "缺少 insert_and_remember prompt，现有: {:?}",
        names
    );
}

// ─── 幂等性 / 确定性 ────────────────────────────────────────────────

/// 多次调用 mcp_tools 返回相同数量
#[test]
fn mcp_tools_idempotent() {
    let a = mcp_tools();
    let b = mcp_tools();
    assert_eq!(a.len(), b.len(), "mcp_tools 多次调用长度不一致");
}

/// 多次调用 mcp_resources 返回相同数量
#[test]
fn mcp_resources_idempotent() {
    let a = mcp_resources();
    let b = mcp_resources();
    assert_eq!(a.len(), b.len(), "mcp_resources 多次调用长度不一致");
}

/// 多次调用 mcp_prompts 返回相同数量
#[test]
fn mcp_prompts_idempotent() {
    let a = mcp_prompts();
    let b = mcp_prompts();
    assert_eq!(a.len(), b.len(), "mcp_prompts 多次调用长度不一致");
}
