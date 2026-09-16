//! CRDT 数据合并与墓碑管理逻辑
//!
//! 从 crdt.rs 拆出的实现细节：
//!   - `merge_data` / `merge_data_inner`：JSON 数据递归合并（带深度限制）
//!   - `OrSet` 墓碑 GC 与计数（`gc_tombstones`、`tombstone_count`、`now_secs`）
//!
//! `merge_data` 通过 `crate::crdt::merge_data` 重新导出，
//! 保持外部调用路径不变。
//!
//! 实现成熟度: [Partial]

use serde_json::Value;

use crate::crdt::OrSet;

/// CRDT 数据合并
///
/// 根据 data 中的 CRDT 元数据自动选择合并策略
/// H66 修复：添加递归深度限制，防止恶意嵌套 JSON 导致栈溢出
pub fn merge_data(local: &mut Value, remote: &Value, replica_id: &str) -> Value {
    merge_data_inner(local, remote, replica_id, 0, 32)
}

fn merge_data_inner(
    local: &mut Value,
    remote: &Value,
    _replica_id: &str,
    depth: usize,
    max_depth: usize,
) -> Value {
    match (local, remote) {
        (Value::Object(local_map), Value::Object(remote_map)) => {
            let mut merged = local_map.clone();
            for (key, remote_val) in remote_map {
                let entry = merged.entry(key.clone()).or_insert(Value::Null);
                match entry {
                    Value::Number(n) => {
                        // B90: 数字类型取较大值（G-Counter 语义）
                        // 优先用 u64 比较避免大整数经 f64 转换丢失精度
                        let local_u = n.as_u64();
                        let remote_u = remote_val.as_u64();
                        match (local_u, remote_u) {
                            (Some(l), Some(r)) => {
                                if r > l {
                                    *entry = remote_val.clone();
                                }
                            }
                            _ => {
                                // 非整数回退到 f64 比较
                                if let Some(rn) = remote_val.as_f64()
                                    && rn > n.as_f64().unwrap_or(0.0)
                                {
                                    *entry = remote_val.clone();
                                }
                            }
                        }
                    }
                    Value::String(_) => {
                        // 字符串类型：LWW 语义（remote 覆盖，假设 timestamp 递增）
                        *entry = remote_val.clone();
                    }
                    Value::Object(_) | Value::Array(_) => {
                        // 嵌套结构：递归合并（带深度限制）
                        if depth >= max_depth {
                            *entry = remote_val.clone();
                        } else {
                            *entry = merge_data_inner(
                                entry,
                                remote_val,
                                _replica_id,
                                depth + 1,
                                max_depth,
                            );
                        }
                    }
                    _ => {
                        *entry = remote_val.clone();
                    }
                }
            }
            Value::Object(merged)
        }
        _ => remote.clone(),
    }
}

// OrSet 墓碑管理与时间戳辅助方法
impl OrSet {
    /// 获取当前时间戳（Unix 秒）
    ///
    /// --- BATCH11-🟡-12 审计备注（TTL 系统时间回拨） ---
    /// 使用 `SystemTime::now()` 作为墓碑过期判定的时钟源。系统时间可被 NTP 回拨、手动调整、
    /// 或虚拟机快照回滚，导致：
    ///   - 时间回拨 → 墓碑 age 计算失真 → 本应过期的墓碑被判定为未过期（存活超期）；
    ///   - 时间前跳 → 本应未过期的墓碑被判定为已过期（过早回收，滞后副本可能复活元素）。
    ///
    /// 修复方向：改用单调时钟 `std::time::Instant` 或逻辑时钟（LSN/向量时钟）作为 TTL 基准。
    /// 当前状态：注释记录风险，接受系统时间在单机部署下的不确定性。
    pub(crate) fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// 墓碑 GC：
    ///   1. 过期清理（TTL>0 时）：移除 age >= ttl 的墓碑；
    ///   2. 一致性清理：移除「误标墓碑但 tag 仍存活」的条目（防御性，正常态不发生）；
    ///   3. 上限保护：墓碑数超过 max_tombstones 时丢最旧的，防止内存无限增长。
    ///
    /// 注意：上限保护会丢墓碑，极滞后副本可能复活对应元素——这是无因果稳定性追踪下的
    /// 有界权衡（调大 max_tombstones 或设 TTL 可缓解）。
    pub fn gc_tombstones(&mut self, max_tombstones: usize) {
        // H65 新增：先清除过期墓碑（TTL > 0 时）
        if self.tombstone_ttl_secs > 0 {
            let now = Self::now_secs();
            let ttl = self.tombstone_ttl_secs;
            self.tombstones
                .retain(|(_, ts)| now.saturating_sub(*ts) < ttl);
        }
        // 收集所有当前元素中引用的 tag
        let active_tags: std::collections::HashSet<&str> = self
            .elements
            .values()
            .flat_map(|tags| tags.iter().map(|t| t.as_str()))
            .collect();
        // 保留真正的墓碑（tag 未存活）；清理「误标墓碑但 tag 仍存活」的不一致条目（防御性）
        // 历史教训：此处曾因条件写反（缺 !）而清空全部墓碑，使已删除元素可被滞后副本
        // 复活，破坏 CRDT 收敛——见 tests/crdt_edge_branch_tests.rs 的回归守护。
        self.tombstones
            .retain(|(t, _)| !active_tags.contains(t.as_str()));
        // 如果仍然超限，移除最旧的墓碑（按时间戳排序）
        if self.tombstones.len() > max_tombstones {
            self.tombstones.sort_by_key(|(_, ts)| *ts);
            let excess = self.tombstones.len() - max_tombstones;
            self.tombstones.drain(0..excess);
        }
    }

    /// 返回当前墓碑数量
    pub fn tombstone_count(&self) -> usize {
        self.tombstones.len()
    }
}

#[cfg(test)]
mod merge_data_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_take_max_gcounter_semantics() {
        // B90: 数字取大（u64 精度路径）
        let mut local = json!({"cnt": 5});
        let remote = json!({"cnt": 9});
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out["cnt"], json!(9));

        // local 更大 → 保留 local
        let mut local = json!({"cnt": 100});
        let remote = json!({"cnt": 3});
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out["cnt"], json!(100));
    }

    #[test]
    fn float_numbers_fallback_compare() {
        // 非整数走 f64 回退比较
        let mut local = json!({"x": 1.5});
        let remote = json!({"x": 2.7});
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out["x"], json!(2.7));
    }

    #[test]
    fn strings_lww_remote_wins() {
        let mut local = json!({"name": "old"});
        let remote = json!({"name": "new"});
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out["name"], json!("new"));
    }

    #[test]
    fn nested_objects_merge_recursively() {
        let mut local = json!({"a": {"x": 1, "y": "old"}});
        let remote = json!({"a": {"x": 5, "z": true}});
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out["a"]["x"], json!(5), "嵌套数字取大");
        assert_eq!(out["a"]["y"], json!("old"), "local 独有键保留");
        assert_eq!(out["a"]["z"], json!(true), "remote 独有键合入");
    }

    #[test]
    fn remote_only_keys_added() {
        let mut local = json!({"a": 1});
        let remote = json!({"a": 1, "b": 2});
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out["b"], json!(2));
    }

    #[test]
    fn non_object_returns_remote() {
        // 两侧非 Object（标量/数组）→ remote 整体覆盖
        let mut local = json!([1, 2]);
        let remote = json!([3]);
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out, json!([3]));

        let mut local = json!(1);
        let remote = json!("s");
        let out = merge_data(&mut local, &remote, "A");
        assert_eq!(out, json!("s"));
    }

    #[test]
    fn deep_nesting_hits_depth_limit() {
        // 33 层嵌套触发 max_depth=32 上限 → remote 整体覆盖
        let mut deep_local = serde_json::Value::Null;
        let mut deep_remote = serde_json::Value::Null;
        for _ in 0..40 {
            deep_local = json!({ "k": deep_local });
            deep_remote = json!({ "k": deep_remote });
        }
        let out = merge_data(&mut deep_local, &deep_remote, "A");
        assert_eq!(out, deep_remote, "超深直接 remote 覆盖");
    }
}
