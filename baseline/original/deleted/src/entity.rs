/// Entity definitions, relation graph (adjacency list + BFS), and schema self-storage.
///
/// v0.5 changes:
/// - FieldDef gains `indexed`, `zone_map` attributes for DSQP field index / zone map pruning
/// - EntityDef gains `mode` (region / legacy) for Region partition strategy
/// - RelationGraph: adjacency list + on-demand BFS (replaces Floyd-Warshall)
/// - Schema self-storage: entity defs persist in `__schema` namespace
use dashmap::DashMap;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ========================================================================
// Field & Type definitions
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    I64,
    F64,
    String,
    Bool,
    Bytes,
    Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    pub primary_key: bool,
    pub nullable: bool,
    pub sensitive: bool,
    pub default: Option<serde_json::Value>,
    /// Build Roaring Bitmap field index for this field (sealed regions only).
    /// Only meaningful for high-selectivity fields (status, type, category).
    #[serde(default)]
    pub indexed: bool,
    /// Build Stripe-level Zone Map (min/max) for this field.
    /// Only meaningful for ordered fields (timestamps, auto-increment IDs, enums).
    #[serde(default)]
    pub zone_map: bool,
}

impl Default for FieldDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            sensitive: false,
            default: None,
            indexed: false,
            zone_map: false,
        }
    }
}

// ========================================================================
// Relation & Access
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationDef {
    pub target_table: String,
    pub key: String,
    pub target_key: String,
    pub access: AccessLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel {
    Auto,
    Explicit,
    Private,
}

// ========================================================================
// Namespace mode
// ========================================================================

/// Controls how a table's data is managed internally.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum NamespaceMode {
    /// Region partitioning + seal-time optimization (Zone Map, Field Index, Dead Map).
    /// Best for AI Agent query patterns (point filters, multi-condition).
    #[default]
    Region,
    /// Plain emdb Bitcask + SkipMap. Best for range-scan-heavy tables (event logs, time series).
    Legacy,
}

// ========================================================================
// EntityDef
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityDef {
    pub table_name: String,
    pub fields: Vec<FieldDef>,
    pub relations: HashMap<String, RelationDef>,
    /// Storage mode: Region (default) or Legacy.
    #[serde(default)]
    pub mode: NamespaceMode,
}

impl Default for EntityDef {
    fn default() -> Self {
        Self {
            table_name: String::new(),
            fields: Vec::new(),
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
        }
    }
}

impl EntityDef {
    pub fn primary_key(&self) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.primary_key)
    }

    pub fn find_field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Fields that should have Roaring Bitmap index (sealed regions).
    pub fn indexed_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.indexed).collect()
    }

    /// Fields that should have Stripe-level Zone Map.
    pub fn zone_map_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.zone_map).collect()
    }

    pub fn validate_fields(&self, fields: &[String]) -> crate::error::PksResult<()> {
        for f in fields {
            if self.find_field(f).is_none() {
                return Err(crate::error::PksError::FieldNotFound(f.clone()));
            }
        }
        Ok(())
    }
}

// ========================================================================
// Global Entity Registry
// ========================================================================

pub static ENTITY_GRAPH: Lazy<DashMap<String, EntityDef>> = Lazy::new(DashMap::new);

pub fn register_entity(def: EntityDef) {
    // Also register edges in the relation graph
    RELATION_GRAPH.register_entity(&def);
    ENTITY_GRAPH.insert(def.table_name.clone(), def);
}

pub fn get_entity(table: &str) -> Option<dashmap::mapref::one::Ref<'_, String, EntityDef>> {
    ENTITY_GRAPH.get(table)
}

pub fn remove_entity(table: &str) {
    ENTITY_GRAPH.remove(table);
    RELATION_GRAPH.remove_table(table);
}

/// 娓呯┖鎵€鏈夊疄浣撳畾涔夛紙娴嬭瘯鐢級
pub fn clear_entities() {
    ENTITY_GRAPH.clear();
    RELATION_GRAPH.clear();
}

pub fn list_entities() -> Vec<String> {
    ENTITY_GRAPH.iter().map(|r| r.key().clone()).collect()
}

// ========================================================================
// Relation Graph 鈥?Adjacency List + On-Demand BFS
// ========================================================================

/// A directed edge in the relation graph.
#[derive(Debug, Clone)]
pub struct RelationEdge {
    pub target_table: String,
    pub source_key: String,
    pub target_key: String,
}

/// Directed adjacency list. Each table maps to its outgoing relation edges.
///
/// Why adjacency list + BFS instead of Floyd-Warshall:
/// - Sparse graph: each table typically relates to 1-3 others 鈫?O(E) not O(V虏)
/// - Adding a table is O(1) (add edges), not O(V鲁) (rebuild matrix)
/// - BFS per query is O(V+E) with typical V=5-50, E=10-30 鈫?<1渭s
/// - BFS result cached in plan cache 鈫?O(1) on repeat queries
static RELATION_GRAPH: Lazy<RelationGraph> = Lazy::new(RelationGraph::new);

#[derive(Debug, Default)]
struct RelationGraph {
    /// table_name 鈫?outgoing edges
    adjacency: parking_lot::RwLock<HashMap<String, Vec<RelationEdge>>>,
}

impl RelationGraph {
    fn new() -> Self {
        Self {
            adjacency: parking_lot::RwLock::new(HashMap::new()),
        }
    }

    /// Register all outgoing edges for a table's relations.
    fn register_entity(&self, def: &EntityDef) {
        let mut adj = self.adjacency.write();
        let edges: Vec<RelationEdge> = def
            .relations
            .values()
            .map(|r| RelationEdge {
                target_table: r.target_table.clone(),
                source_key: r.key.clone(),
                target_key: r.target_key.clone(),
            })
            .collect();
        adj.insert(def.table_name.clone(), edges);
    }

    fn remove_table(&self, table: &str) {
        let mut adj = self.adjacency.write();
        adj.remove(table);
        // Also remove incoming edges from other tables pointing to this table
        for edges in adj.values_mut() {
            edges.retain(|e| e.target_table != table);
        }
    }

    fn clear(&self) {
        self.adjacency.write().clear();
    }

    /// BFS to find shortest join path from `source` to `target`.
    /// `via`: 鍙€夋秷姝ф槧灏?{ table_name 鈫?join_key }锛屽鏉¤竟鍙揪鏃朵紭鍏堝尮閰?via 鎸囧畾鐨?key銆?    /// Returns ordered list of (table, join_key, target_key) or None if unreachable.
    fn find_path(
        &self,
        source: &str,
        target: &str,
        via: Option<&HashMap<String, String>>,
    ) -> Option<Vec<JoinHop>> {
        if source == target {
            return Some(vec![]);
        }
        let adj = self.adjacency.read();
        let mut visited = std::collections::HashSet::new();
        visited.insert(source.to_string());

        let mut queue = std::collections::VecDeque::new();
        if let Some(edges) = adj.get(source) {
            let via_key = via.and_then(|v| v.get(source)).map(|s| s.as_str());
            let mut preferred = Vec::new();
            let mut others = Vec::new();
            for e in edges {
                let path = vec![JoinHop {
                    table: e.target_table.clone(),
                    source_key: e.source_key.clone(),
                    target_key: e.target_key.clone(),
                }];
                if e.target_table == target {
                    if let Some(vk) = via_key {
                        if e.source_key == vk {
                            return Some(path);
                        }
                        preferred.push(path);
                        continue;
                    }
                    return Some(path);
                }
                if let Some(vk) = via_key {
                    if e.source_key == vk {
                        preferred.push(path);
                    } else {
                        others.push(path);
                    }
                } else {
                    others.push(path);
                }
            }
            for p in preferred {
                visited.insert(p.last().unwrap().table.clone());
                queue.push_back(p);
            }
            for p in others {
                if !visited.contains(&p.last().unwrap().table) {
                    visited.insert(p.last().unwrap().table.clone());
                    queue.push_back(p);
                }
            }
        }

        while let Some(path) = queue.pop_front() {
            let last_table = &path.last().unwrap().table;
            if let Some(edges) = adj.get(last_table) {
                let via_key = via
                    .and_then(|v| v.get(last_table.as_str()))
                    .map(|s| s.as_str());
                let mut preferred = Vec::new();
                let mut others = Vec::new();
                for e in edges {
                    if visited.contains(&e.target_table) {
                        continue;
                    }
                    let mut new_path = path.clone();
                    new_path.push(JoinHop {
                        table: e.target_table.clone(),
                        source_key: e.source_key.clone(),
                        target_key: e.target_key.clone(),
                    });
                    if e.target_table == target {
                        if let Some(vk) = via_key {
                            if e.source_key == vk {
                                return Some(new_path);
                            }
                            preferred.push(new_path);
                            continue;
                        }
                        return Some(new_path);
                    }
                    if let Some(vk) = via_key {
                        if e.source_key == vk {
                            preferred.push(new_path);
                        } else {
                            others.push(new_path);
                        }
                    } else {
                        others.push(new_path);
                    }
                }
                for p in preferred {
                    visited.insert(p.last().unwrap().table.clone());
                    queue.push_back(p);
                }
                for p in others {
                    if !visited.contains(&p.last().unwrap().table) {
                        visited.insert(p.last().unwrap().table.clone());
                        queue.push_back(p);
                    }
                }
            }
        }

        None
    }

    /// Find join paths from `source` to multiple `targets`.
    fn find_paths(
        &self,
        source: &str,
        targets: &[String],
        via: Option<&HashMap<String, String>>,
    ) -> HashMap<String, Vec<JoinHop>> {
        let mut result = HashMap::new();
        for target in targets {
            if target == source {
                continue;
            }
            if let Some(path) = self.find_path(source, target, via) {
                result.insert(target.clone(), path);
            }
        }
        result
    }
}

/// One hop in a JOIN path.
#[derive(Debug, Clone)]
pub struct JoinHop {
    pub table: String,
    pub source_key: String,
    pub target_key: String,
}

// ========================================================================
// Public API for Relation Graph
// ========================================================================

/// Find the shortest JOIN path from `source` table to `target` table.
/// `via`: 鍙€夋秷姝ф槧灏?{ table_name 鈫?join_key }銆?pub fn find_join_path(
    source: &str,
    target: &str,
    via: Option<&HashMap<String, String>>,
) -> Option<Vec<JoinHop>> {
    RELATION_GRAPH.find_path(source, target, via)
}

/// Find JOIN paths from `source` to multiple target tables.
/// `via`: 鍙€夋秷姝ф槧灏勩€?pub fn find_join_paths(
    source: &str,
    targets: &[String],
    via: Option<&HashMap<String, String>>,
) -> HashMap<String, Vec<JoinHop>> {
    RELATION_GRAPH.find_paths(source, targets, via)
}

// ========================================================================
// Schema Self-Storage 鈥?internal "__schema" namespace
// ========================================================================

/// Internal namespace name for persisting entity definitions.
pub const SCHEMA_NAMESPACE: &str = "__schema";

/// Serialize entity for storage in __schema namespace.
pub fn serialize_entity(def: &EntityDef) -> crate::error::PksResult<Vec<u8>> {
    Ok(serde_json::to_vec(def)?)
}

/// Deserialize entity from __schema namespace.
pub fn deserialize_entity(bytes: &[u8]) -> crate::error::PksResult<EntityDef> {
    Ok(serde_json::from_slice(bytes)?)
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 鍏ㄥ眬娴嬭瘯浜掓枼閿侊紝闃叉骞惰娴嬭瘯鎿嶄綔 ENTITY_GRAPH 鏃朵簰鐩稿共鎵?    static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn setup_test_entities() -> parking_lot::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock();
        // Clear any previous state
        ENTITY_GRAPH.clear();
        RELATION_GRAPH.adjacency.write().clear();

        let users = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    indexed: true,
                    zone_map: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "created_at".into(),
                    field_type: FieldType::I64,
                    indexed: false,
                    zone_map: true,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([
                (
                    "orders".into(),
                    RelationDef {
                        target_table: "orders".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
                (
                    "roles".into(),
                    RelationDef {
                        target_table: "roles".into(),
                        key: "id".into(),
                        target_key: "user_id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
            ]),
            mode: NamespaceMode::Region,
        };

        let orders = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "product_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([
                (
                    "products".into(),
                    RelationDef {
                        target_table: "products".into(),
                        key: "product_id".into(),
                        target_key: "id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
                (
                    "users".into(),
                    RelationDef {
                        target_table: "users".into(),
                        key: "user_id".into(),
                        target_key: "id".into(),
                        access: AccessLevel::Auto,
                    },
                ),
            ]),
            ..Default::default()
        };

        let products = EntityDef {
            table_name: "products".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::new(),
            ..Default::default()
        };

        let roles = EntityDef {
            table_name: "roles".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            relations: HashMap::new(),
            ..Default::default()
        };

        register_entity(users);
        register_entity(orders);
        register_entity(products);
        register_entity(roles);

        guard
    }

    #[test]
    fn test_field_attributes() {
        let _guard = setup_test_entities();
        let users = get_entity("users").unwrap();
        let indexed: Vec<&str> = users
            .indexed_fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        let zone_map: Vec<&str> = users
            .zone_map_fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(indexed, vec!["status"]);
        assert_eq!(zone_map, vec!["created_at"]);
    }

    #[test]
    fn test_direct_join() {
        let _guard = setup_test_entities();
        let path = find_join_path("users", "orders", None).unwrap();
        assert_eq!(path.len(), 1);
        assert_eq!(path[0].table, "orders");
        assert_eq!(path[0].source_key, "id");
        assert_eq!(path[0].target_key, "user_id");
    }

    #[test]
    fn test_transitive_join() {
        let _guard = setup_test_entities();
        // users 鈫?orders 鈫?products (2 hops)
        let path = find_join_path("users", "products", None).unwrap();
        assert_eq!(path.len(), 2);
        assert_eq!(path[0].table, "orders");
        assert_eq!(path[1].table, "products");
    }

    #[test]
    fn test_no_path() {
        let _guard = setup_test_entities();
        // products has no outgoing edges to roles
        let path = find_join_path("products", "roles", None);
        assert!(path.is_none());
    }

    #[test]
    fn test_same_table() {
        let _guard = setup_test_entities();
        let path = find_join_path("users", "users", None).unwrap();
        assert!(path.is_empty());
    }

    #[test]
    fn test_multi_target_paths() {
        let _guard = setup_test_entities();
        let paths = find_join_paths(
            "users",
            &["orders".into(), "products".into(), "roles".into()],
            None,
        );
        assert_eq!(paths.len(), 3);
        assert_eq!(paths["orders"].len(), 1);
        assert_eq!(paths["products"].len(), 2);
        assert_eq!(paths["roles"].len(), 1);
    }

    #[test]
    fn test_add_remove_entity() {
        let _guard = setup_test_entities();
        // Remove orders 鈫?users鈫抪roducts path should break
        remove_entity("orders");
        assert!(find_join_path("users", "products", None).is_none());
        // Direct path to roles still works
        assert!(find_join_path("users", "roles", None).is_some());
    }

    #[test]
    fn test_schema_serialization_roundtrip() {
        let def = EntityDef {
            table_name: "test".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                indexed: true,
                zone_map: true,
                ..Default::default()
            }],
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
        };
        let bytes = serialize_entity(&def).unwrap();
        let restored = deserialize_entity(&bytes).unwrap();
        assert_eq!(restored.table_name, "test");
        assert!(restored.fields[0].indexed);
        assert!(restored.fields[0].zone_map);
        assert_eq!(restored.mode, NamespaceMode::Region);
    }

    #[test]
    fn test_namespace_mode_default() {
        let def = EntityDef::default();
        assert_eq!(def.mode, NamespaceMode::Region);
    }
}
