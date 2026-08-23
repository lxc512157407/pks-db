//! i18n 消息目录（方案 A，docs/i18n-design.md §4.3）
//!
//! 纯 Rust 自研目录：`zh_CN.tsv` 编译期 `include_str!` 读入，msgid → msgstr
//! 静态表。不引 gettext（FFI/C 依赖，违背纯 Rust 路线）。
//!
//! - msgid = 源码英文串（含 `{}`/`{name}` 占位符的模板形态），即显示键；
//! - 运行时占位符替换仍由调用方 `format!` 完成，目录只做整串映射；
//! - 选择链（客户端 locale > 连接配置 > 默认 zh_CN）在接入层实现，
//!   本模块只提供目录查询原语。
//!
//! S2 迁移策略：源码串英文化后，原中文串进 `zh_CN.tsv`（msgid=新英文串，
//! msgstr=原中文串），zh_CN 显示与迁移前一致。

use std::collections::HashMap;
use std::sync::OnceLock;

/// zh_CN 目录（TSV：msgid \t msgstr，`#` 开头为注释行）
const ZH_CN_TSV: &str = include_str!("zh_CN.tsv");

static ZH_CN: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

fn zh_cn_table() -> &'static HashMap<&'static str, &'static str> {
    ZH_CN.get_or_init(|| {
        let mut m = HashMap::new();
        for line in ZH_CN_TSV.lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((msgid, msgstr)) = line.split_once('\t') {
                m.insert(msgid, msgstr);
            }
        }
        m
    })
}

/// 查 msgid 的 zh_CN 译串；无条目时返回 msgid 原文（英文直显，不 panic）。
///
/// 目录完整性由 CI 门禁保证（i18n S4：src 模板必须有对应条目），
/// 此处 miss 只可能出现在门禁未覆盖的新串上，降级为英文显示。
pub fn translate(msgid: &str) -> &str {
    zh_cn_table().get(msgid).copied().unwrap_or(msgid)
}

/// 目录条目数（测试/CI 门禁用）
pub fn zh_cn_entry_count() -> usize {
    zh_cn_table().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S2 首批（embedding/auto_embed）条目抽查：翻译回填保持中文显示
    #[test]
    fn zh_cn_catalog_first_batch_entries() {
        assert_eq!(
            translate("failed to create HTTP client: {}"),
            "创建HTTP客户端失败: {}"
        );
        assert_eq!(
            translate("Tongyi does not support embedding of {:?} content type"),
            "阿里通义不支持 {:?} 类型的向量化"
        );
        // 占位符形态必须完整保留（msgid 与 msgstr 的 {} 个数一致）
        assert_eq!(
            translate("provider {} requires api_key").matches("{}").count(),
            1
        );
    }

    /// 未收录串降级为英文原文（不 panic）
    #[test]
    fn zh_cn_catalog_miss_falls_back() {
        assert_eq!(translate("no such catalog entry"), "no such catalog entry");
        assert!(zh_cn_entry_count() >= 26);
    }
}
