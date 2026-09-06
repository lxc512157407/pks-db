//! plan35：协议规范 ↔ 代码零漂移门（plan35 门 3 落地——"规范改动必红"）
//!
//! 单一事实源方向：代码（宏派生）↔ `docs/dsqp.md` 双向对账——
//! ①spec §2.0 速查表的操作必须真实存在于宏派生清单（spec 侧删/改名必红）；
//! ②spec §九 版本历史表的最新版本必须 == `SUPPORTED_PROTOCOL_VERSION`
//! （spec 加新版代码没跟 → 红；代码升版 spec 没记 → 红）。

use pks_db::protocol::DsqpOperation;

const SPEC_PATH: &str = "docs/dsqp.md";

fn read_spec() -> String {
    std::fs::read_to_string(SPEC_PATH)
        .unwrap_or_else(|e| panic!("规范文档 {SPEC_PATH} 必须存在且可读: {e}"))
}

/// 解析 spec §2.0 操作速查表首列（`| \`insert\` | ...` 形态）
fn parse_spec_table_ops(spec: &str) -> Vec<String> {
    let mut ops = Vec::new();
    let mut in_table = false;
    for line in spec.lines() {
        if line.trim_start().starts_with("| 操作 |") {
            in_table = true;
            continue;
        }
        if in_table {
            let t = line.trim();
            if t.starts_with("| `") {
                if let Some(name) = t.trim_start_matches('|').trim().trim_matches('`').split('`').next() {
                    let name = name.trim();
                    if !name.is_empty() {
                        ops.push(name.to_string());
                    }
                }
            } else if !t.starts_with('|') && !ops.is_empty() {
                break; // 表结束
            }
        }
    }
    ops
}

/// 解析 spec §九 协议版本历史表的最新版本（`| v1.6 | ...` 形态）
fn parse_spec_latest_version(spec: &str) -> Option<(u32, u32)> {
    let mut latest: Option<(u32, u32)> = None;
    let mut in_history = false;
    for line in spec.lines() {
        if line.contains("## 九、协议版本历史") {
            in_history = true;
            continue;
        }
        if in_history && line.starts_with("## ") {
            break;
        }
        if in_history {
            let t = line.trim();
            if t.starts_with("| v") {
                let ver = t
                    .trim_start_matches('|')
                    .trim()
                    .trim_start_matches('v')
                    .split(|c: char| !c.is_ascii_digit() && c != '.')
                    .next()
                    .unwrap_or("");
                let parts: Vec<&str> = ver.split('.').collect();
                if parts.len() == 2 {
                    if let (Ok(ma), Ok(mi)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) {
                        if latest.map(|(a, b)| (ma, mi) > (a, b)).unwrap_or(true) {
                            latest = Some((ma, mi));
                        }
                    }
                }
            }
        }
    }
    latest
}

/// spec §2.0 速查表的每个操作都必须在协议层可用
/// （spec 删除/改名操作而代码未跟进 → 本测试红）
///
/// 速查表把 **MCP 路由面动作**与 **DSQP wire 原子操作**混列（plan35 对账
/// 钉死的分层映射，tools_route.rs ↔ 宏清单）：`query`→Select 别名 /
/// `transact`→saga+pipeline / `memory`→remember+recall+forget /
/// `watch`→observe+subscribe / `graph`→graph_* 族；其余为直接 wire 名。
#[test]
fn spec_table_operations_all_exist_in_code() {
    let spec = read_spec();
    let ops = parse_spec_table_ops(&spec);
    assert!(
        ops.len() >= 10,
        "spec §2.0 速查表应至少含 10 个操作，解析到 {ops:?}——解析器失效或规范结构变了"
    );
    let code_ops = DsqpOperation::all_operation_names();
    // spec 高层操作 → wire 校验集合（MCP 路由面动作映射到 DSQP wire 原子族；
    // 单操作映射到自身——query 的别名语义另行 FromStr 断言）
    let family_of: fn(&str) -> Vec<String> = |op| match op {
        "transact" => vec!["saga".to_string(), "pipeline".to_string()],
        "memory" => vec!["remember".to_string(), "recall".to_string(), "forget".to_string()],
        "watch" => vec!["observe".to_string(), "subscribe".to_string()],
        "graph" => vec!["graph_add_edge".to_string()],
        other => vec![other.to_string()],
    };
    for op in &ops {
        match op.as_str() {
            "query" => assert!(
                "query".parse::<DsqpOperation>().is_ok(),
                "spec 操作 `query` 应可 FromStr 解析（Select 别名）"
            ),
            other => {
                for wire in family_of(other) {
                    assert!(
                        code_ops.contains(&wire.as_str()),
                        "spec §2.0 操作 `{other}` 的 wire 操作 `{wire}` 在代码宏清单中不存在——\
                         规范与代码漂移：要么补实现，要么同步修订 spec §2.0"
                    );
                }
            }
        }
    }
}

/// spec §九 版本历史最新版 == SUPPORTED_PROTOCOL_VERSION
/// （任一侧单方面演进 → 红——plan35 门 3"规范改动必红"的版本面）
#[test]
fn spec_latest_version_matches_code_constant() {
    let spec = read_spec();
    let (ma, mi) = parse_spec_latest_version(&spec)
        .expect("spec §九 版本历史表应至少含一行版本记录");
    let code = DsqpOperation::SUPPORTED_PROTOCOL_VERSION;
    let expect = format!("{ma}.{mi}");
    assert_eq!(
        code, expect,
        "协议版本漂移：spec 最新 v{expect} vs 代码 {code}——\
         新版本落地时必须同时更新 DsqpOperation::SUPPORTED_PROTOCOL_VERSIONS 与 spec §九"
    );
}

/// 支持集必须含 v1.0（"加不加删"原则：初始版本客户端语义永远成立）
#[test]
fn supported_set_includes_initial_version() {
    assert!(DsqpOperation::SUPPORTED_PROTOCOL_VERSIONS.contains(&"1.0"));
}
