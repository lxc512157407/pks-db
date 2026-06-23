//! CRDT 数据合并与墓碑管理逻辑
//!
//! 从 crdt.rs 拆出的实现细节：
//!   - `merge_data` / `merge_data_inner`：JSON 数据递归合并（带深度限制）
//!   - `OrSet` 墓碑 GC 与计数（`gc_tombstones`、`tombstone_count`、`now_secs`）
//!
//! `merge_data` 通过 `crate::storage::crdt::merge_data` 重新导出，
//! 保持外部调用路径不变。
//!
//! 实现成熟度: [Partial]

use serde_json::Value;

use crate::storage::crdt::OrSet;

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
                                if let Some(rn) = remote_val.as_f64() {
                                    if rn > n.as_f64().unwrap_or(0.0) {
                                        *entry = remote_val.clone();
                                    }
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
    pub(crate) fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// H65 修复：墓碑 GC — 清除已不再被任何元素引用的墓碑 + 过期墓碑，
    /// 并限制墓碑总数上限防止内存无限增长。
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
        // 移除不再被引用的墓碑
        self.tombstones
            .retain(|(t, _)| active_tags.contains(t.as_str()));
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
