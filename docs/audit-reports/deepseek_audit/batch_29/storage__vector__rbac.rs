/// 向量库 RBAC 权限控制 (HONEYBEE — SIGMOD 2025)
///
/// 支持向量数据库的多租户权限管理:
/// - 基于角色的访问控制 (RBAC)
/// - 向量级别的权限隔离（每个向量可属于不同命名空间）
/// - 搜索时自动过滤无权限的向量
/// - 动态分区：权限变更时无需重建索引
use std::collections::{HashMap, HashSet};

use super::hnsw::VectorId;

/// 权限级别（判别值大小与权限高低一致：None < Search < Read < Admin）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    /// 无权限
    None,
    /// 仅搜索
    Search,
    /// 搜索 + 读取
    Read,
    /// 完全访问（读写搜索）
    Admin,
}

/// 角色
#[derive(Debug, Clone)]
pub struct Role {
    pub name: String,
    pub permissions: HashMap<String, Permission>, // namespace → permission
}

/// 用户
#[derive(Debug, Clone)]
pub struct User {
    pub id: u64,
    pub name: String,
    pub roles: Vec<String>,
}

/// 命名空间（租户）
#[derive(Debug, Clone)]
pub struct Namespace {
    pub name: String,
    /// 该命名空间下的向量 ID 集合
    pub vectors: HashSet<VectorId>,
}

/// RBAC 管理器
pub struct VectorRbac {
    /// 角色定义
    roles: HashMap<String, Role>,
    /// 用户定义
    users: HashMap<u64, User>,
    /// 命名空间
    namespaces: HashMap<String, Namespace>,
    /// 向量 → 命名空间映射
    vector_namespace: HashMap<VectorId, String>,
}

impl Default for VectorRbac {
    fn default() -> Self {
        Self::new()
    }
}

impl VectorRbac {
    pub fn new() -> Self {
        let mut rbac = Self {
            roles: HashMap::new(),
            users: HashMap::new(),
            namespaces: HashMap::new(),
            vector_namespace: HashMap::new(),
        };
        // 默认创建 admin 和 public 命名空间
        rbac.create_namespace("_admin".to_string());
        rbac.create_namespace("_public".to_string());
        rbac.create_role(Role {
            name: "admin".to_string(),
            permissions: [("*".to_string(), Permission::Admin)].into_iter().collect(),
        });
        rbac.create_role(Role {
            name: "viewer".to_string(),
            permissions: [("_public".to_string(), Permission::Search)]
                .into_iter()
                .collect(),
        });
        rbac
    }

    /// 创建命名空间
    pub fn create_namespace(&mut self, name: String) {
        self.namespaces.insert(
            name.clone(),
            Namespace {
                name,
                vectors: HashSet::new(),
            },
        );
    }

    /// 创建角色
    pub fn create_role(&mut self, role: Role) {
        self.roles.insert(role.name.clone(), role);
    }

    /// 创建用户
    pub fn create_user(&mut self, user: User) {
        self.users.insert(user.id, user);
    }

    /// 将向量分配到命名空间
    pub fn assign_vector(&mut self, vector_id: VectorId, namespace: &str) {
        // ROUND-26 修复：重分配时先从旧命名空间移除向量。原实现只往新 ns 插入、
        // 覆写 vector_namespace，但不清理旧 ns.vectors —— 旧 ns 残留该向量后，
        // get_searchable_vectors / make_search_filter 会把「已移入受限 ns 的向量」
        // 仍算进「仅有旧 ns 权限的用户」的可搜索集，造成权限泄漏。
        if let Some(old_ns_name) = self.vector_namespace.get(&vector_id).cloned()
            && old_ns_name != namespace
            && let Some(old_ns) = self.namespaces.get_mut(&old_ns_name)
        {
            old_ns.vectors.remove(&vector_id);
        }
        if let Some(ns) = self.namespaces.get_mut(namespace) {
            ns.vectors.insert(vector_id);
            self.vector_namespace
                .insert(vector_id, namespace.to_string());
        }
    }

    /// 批量分配向量到命名空间
    pub fn assign_vectors(&mut self, vector_ids: &[VectorId], namespace: &str) {
        for &id in vector_ids {
            self.assign_vector(id, namespace);
        }
    }

    /// 检查用户对特定向量的权限
    pub fn check_permission(
        &self,
        user_id: u64,
        vector_id: VectorId,
        required: Permission,
    ) -> bool {
        let user = match self.users.get(&user_id) {
            Some(u) => u,
            None => return false,
        };

        let ns_name = match self.vector_namespace.get(&vector_id) {
            Some(n) => n,
            None => "_public", // 无命名空间的向量视为公开
        };

        if let Some(ns) = self.namespaces.get(ns_name) {
            tracing::debug!(
                namespace = %ns.name,
                vector_id,
                user_id,
                ?required,
                "checking vector permission"
            );
        }

        for role_name in &user.roles {
            if let Some(role) = self.roles.get(role_name) {
                // 检查通配符权限
                if let Some(&p) = role.permissions.get("*")
                    && p as u8 >= required as u8
                {
                    return true;
                }
                // 检查命名空间权限
                if let Some(&p) = role.permissions.get(ns_name)
                    && p as u8 >= required as u8
                {
                    return true;
                }
            }
        }
        false
    }

    /// 获取用户可搜索的向量 ID 集合（用于搜索时过滤）
    ///
    /// HONEYBEE 核心思想: 动态分区，搜索时自动过滤无权限向量
    pub fn get_searchable_vectors(&self, user_id: u64) -> HashSet<VectorId> {
        let mut result = HashSet::new();
        let user = match self.users.get(&user_id) {
            Some(u) => u,
            None => return result,
        };

        for role_name in &user.roles {
            if let Some(role) = self.roles.get(role_name) {
                for (ns_name, &perm) in &role.permissions {
                    if perm as u8 >= Permission::Search as u8 {
                        // 通配符: 所有命名空间
                        if ns_name == "*" {
                            for ns in self.namespaces.values() {
                                result.extend(&ns.vectors);
                            }
                            return result;
                        }
                        // 特定命名空间
                        if let Some(ns) = self.namespaces.get(ns_name) {
                            result.extend(&ns.vectors);
                        }
                    }
                }
            }
        }
        result
    }

    /// 生成搜索过滤器闭包的用户 ID
    pub fn make_search_filter(&self, user_id: u64) -> Box<dyn Fn(VectorId) -> bool + Send + Sync> {
        let searchable = self.get_searchable_vectors(user_id);
        Box::new(move |id: VectorId| searchable.contains(&id))
    }

    /// RBAC 统计
    pub fn stats(&self) -> RbacStats {
        RbacStats {
            user_count: self.users.len(),
            role_count: self.roles.len(),
            namespace_count: self.namespaces.len(),
            total_vectors: self.vector_namespace.len(),
        }
    }
}

/// RBAC 统计
#[derive(Debug, Clone)]
pub struct RbacStats {
    pub user_count: usize,
    pub role_count: usize,
    pub namespace_count: usize,
    pub total_vectors: usize,
}
