//! pks-protocol 安全校验层属性测试
//!
//! Plan41 §11.18 第二轮：协议校验深水区——表名/路径校验的**安全不变式**。
//!
//! 属性清单：
//! 1. 良性表名放行：合法标识符字符集（字母数字下划线连字符）必通过
//! 2. 恶意表名拒绝：路径分隔符/`..`/null 字节/系统前缀仿冒/危险起始符必拒
//! 3. 长度边界：空名拒绝、256 上限、255 通过
//! 4. 校验确定性：同一输入两次结果一致
//! 5. 系统表白名单精确性：SYSTEM_TABLES 内名字经 system 版放行，
//!    白名单名加后缀（仿冒）仍拒
//! 6. 拒绝闭包（fail-closed）：恶意模式叠加合法后缀仍拒

use pks_protocol::validate::{validate_table_name, validate_table_name_system};
use proptest::prelude::*;

/// 合法表名字符集：字母/数字/下划线/连字符（任意组合，长度 1..30）
fn any_benign_name() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9_-]{1,30}"
}

proptest! {
    /// 属性 1：良性表名放行（合法字符集内任意组合都该过）
    #[test]
    fn prop_benign_names_accepted(name in any_benign_name()) {
        // 字符集内起始符特例：`__`/`_pks_` 撞系统前缀、`-` 开头按设计被拒
        proptest::prop_assume!(!name.starts_with("__"));
        proptest::prop_assume!(!name.starts_with("_pks_"));
        proptest::prop_assume!(!name.starts_with('-'));
        prop_assert!(
            validate_table_name(&name).is_ok(),
            "benign name must be accepted: {name}"
        );
    }

    /// 属性 2a：路径分隔符拒绝（任意位置注入 / 或 \）
    #[test]
    fn prop_path_separator_rejected(
        name in any_benign_name(),
        pos in 0usize..32,
    ) {
        let mut evil = name.clone();
        let pos = pos % (evil.len() + 1);
        evil.insert_str(pos, "/");
        prop_assert!(validate_table_name(&evil).is_err(), "slash injection: {evil}");
        let mut evil2 = name;
        evil2.insert(pos.min(evil2.len()), '\\');
        prop_assert!(validate_table_name(&evil2).is_err(), "backslash injection");
    }

    /// 属性 2b：`..` 遍历拒绝 + 系统前缀仿冒拒绝 + null 字节拒绝
    #[test]
    fn prop_traversal_and_prefix_attacks_rejected(
        name in any_benign_name(),
        which in 0u8..4,
    ) {
        let evil = match which {
            0 => format!("../{name}"),
            1 => format!("__{name}"),          // 系统命名空间仿冒
            2 => format!("_pks_{name}"),       // 系统列前缀仿冒
            _ => format!("{name}\0evil"),      // null 字节注入
        };
        prop_assert!(
            validate_table_name(&evil).is_err(),
            "attack pattern {which} must be rejected: {evil:?}"
        );
    }

    /// 属性 2c：危险起始符拒绝（`.` 开头隐藏文件 / `-` 开头命令行注入）
    #[test]
    fn prop_dangerous_leading_chars_rejected(
        name in any_benign_name(),
        which in 0u8..2,
    ) {
        let first = if which == 0 { '.' } else { '-' };
        let evil = format!("{first}{name}");
        prop_assert!(validate_table_name(&evil).is_err(), "dangerous leading char must be rejected");
    }

    /// 属性 3：长度边界
    #[test]
    fn prop_length_boundaries(
        filler in "[a-z]{0,60}",
    ) {
        prop_assert!(validate_table_name("").is_err(), "empty must be rejected");
        // 构造精确 256/257 长度
        let base = "t";
        let pad255 = format!("{base}{}", "a".repeat(254)); // len 255
        prop_assert!(validate_table_name(&pad255).is_ok(), "255 chars must pass");
        let pad256 = format!("{base}{}", "a".repeat(255)); // len 256
        prop_assert!(validate_table_name(&pad256).is_ok(), "256 chars must pass (limit inclusive)");
        let pad257 = format!("{base}{}", "a".repeat(256)); // len 257
        prop_assert!(validate_table_name(&pad257).is_err(), "257 chars must be rejected");
        let _ = filler;
    }

    /// 属性 4：校验确定性
    #[test]
    fn prop_validation_deterministic(name in any_benign_name()) {
        let r1 = validate_table_name(&name);
        let r2 = validate_table_name(&name);
        prop_assert_eq!(r1.is_ok(), r2.is_ok());
    }

    /// 属性 6：拒绝闭包——恶意名叠加合法后缀/前缀变体仍拒
    #[test]
    fn prop_fail_closed_under_extension(
        name in any_benign_name(),
        suffix in "[a-zA-Z0-9]{1,10}",
    ) {
        // `__xxx` 仿冒 + 任意后缀 = 仍拒
        let evil = format!("__{name}{suffix}");
        prop_assert!(validate_table_name(&evil).is_err());
        // `..` 中嵌任意内容 = 仍拒
        let evil2 = format!("{name}..{suffix}");
        prop_assert!(validate_table_name(&evil2).is_err());
    }
}

/// 确定性枚举：系统表白名单精确性
#[cfg(test)]
mod system_table_tests {
    use super::*;
    use pks_protocol::system_tables::SYSTEM_TABLES;

    #[test]
    fn whitelist_names_pass_system_gate() {
        // 白名单非空且全部经 system 版放行
        assert!(!SYSTEM_TABLES.is_empty());
        for name in SYSTEM_TABLES {
            assert!(
                validate_table_name_system(name).is_ok(),
                "whitelist name {name} must pass system gate"
            );
        }
    }

    #[test]
    fn whitelist_names_rejected_by_user_gate() {
        // 同名经用户版校验必拒（`__` 前缀）——两门语义分工
        for name in SYSTEM_TABLES {
            assert!(
                validate_table_name(name).is_err(),
                "system name {name} must be rejected by user gate"
            );
        }
    }

    #[test]
    fn whitelist_spoofing_rejected() {
        // 白名单名 + 后缀 = 仿冒，system 门也必须拒
        for name in SYSTEM_TABLES.iter().take(3) {
            let spoof = format!("{name}_x");
            assert!(
                validate_table_name_system(&spoof).is_err(),
                "spoof of {name} must be rejected"
            );
            // 前置变体 `x__audit_log` 不以 __ 开头，是合法用户表名（非仿冒），
            // 经 system 门 = 经 user 门，应放行
            let prefixed = format!("x{name}");
            assert!(validate_table_name_system(&prefixed).is_ok());
        }
    }

    #[test]
    fn benign_user_name_passes_both_gates() {
        assert!(validate_table_name("orders_2024").is_ok());
        assert!(validate_table_name_system("orders_2024").is_ok());
    }
}
