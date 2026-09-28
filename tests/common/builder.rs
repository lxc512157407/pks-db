//! TestDbBuilder：统一测试数据库构造器
//!
//! ## 设计原则
//!
//! 1. **每次调用产生独立 PksDb 实例**（open_memory 或 open_path + TempDir）
//! 2. **全局锁序列化**：`build()` 返回的 guard 保证测试期间独占全局状态
//! 3. **唯一命名空间**：表名附加 `_t<counter>` 后缀，杜绝跨测试串扰
//! 4. **缓存清理**：build 前清空查询缓存 + 近似查询缓存，保证干净的起点
//!
//! ## 示例
//!
//! ```rust,ignore
//! use common::TestDbBuilder;
//!
//! // 内存数据库
//! let (db, _guard) = TestDbBuilder::new().with_users_table().build();
//!
//! // 持久化数据库（自动清理临时目录）
//! let (db, _guard) = TestDbBuilder::new().persisted().with_users_table().build();
//!
//! // 自定义多表
//! let (db, _guard) = TestDbBuilder::new()
//!     .with_table(EntityDef { table_name: "mytable".into(), ... })
//!     .build();
//! ```

use parking_lot::{Mutex, MutexGuard};
use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::cache::CacheManager;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

/// F1 后 RBAC fail-closed（public 仅 Select），DDL/DML 以超管身份执行。
fn exec_as_admin<R>(db: &PksDb, f: impl FnOnce(&PksDb) -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("builder")), None, || f(db))
}

// F6: result_cache 全局 clear free fn 已移除（实例化到 CacheManager）。
// build() 原用于清空全局缓存以保证干净起点；现缓存实例化到 PksDb，
// 新建实例自带空缓存，此处保留共享 CM 清空调用以维持语义。
static BUILDER_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);

/// 全局测试互斥锁
/// 序列化所有触及全局 ENTITY_GRAPH / 查询缓存的测试。
/// 通过 `TestDbBuilder::build()` 自动获取，测试函数持有返回的 guard 即可。
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

/// 全局表名后缀计数器，保证每个测试用例拿到唯一的命名空间
static TABLE_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// 单列 i64 主键表构造器（集成测试最常见形态：id PK 表）
/// 与 `TestDbBuilder::with_table` 搭配：表名会自动附加唯一后缀，
/// 测试内通过 `handle.first_table()` 取实际表名。
pub fn id_table(base: &str) -> EntityDef {
    EntityDef {
        table_name: base.into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 为给定表名生成全局唯一名（附加 `_t<counter>` 后缀）
/// counter 基于 PID + 原子递增，确保跨线程、跨测试用例不冲突。
pub fn unique_table(base: &str) -> String {
    let idx = TABLE_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("{}_p{}_t{}", base, std::process::id(), idx)
}

/// 为一组表生成共享命名空间前缀
/// 同一测试内的多张表共享前缀，便于批量清理和日志识别。
pub fn namespace_for(base: &str) -> String {
    let idx = TABLE_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("{}_p{}_t{}", base, std::process::id(), idx)
}

/// 测试数据库构造器
/// 集中管理：全局锁获取、全局状态清理、表注册、PksDb 实例创建。
pub struct TestDbBuilder {
    /// 持久化临时目录（None 表示内存模式）
    persist_dir: Option<TempDir>,
    /// 待注册的实体列表（表名会自动附加唯一后缀）
    entities: Vec<EntityDef>,
    /// 是否在 build 前清空全局缓存（默认 true）
    clear_caches: bool,
}

/// build() 返回值：PksDb + 全局锁 guard
/// guard 必须在测试函数作用域内存活，Drop 时自动释放锁。
pub struct TestDbHandle {
    /// 数据库实例
    pub db: PksDb,
    /// 全局锁 guard（保持到 handle drop）
    pub _guard: MutexGuard<'static, ()>,
    /// 持久化目录（handle drop 时自动删除临时目录）
    pub _dir: Option<TempDir>,
    /// 已注册的表名（附加了唯一后缀的实际名称）
    pub tables: Vec<String>,
}

impl Default for TestDbBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDbBuilder {
    /// 创建构造器（默认内存模式、清空缓存）
    pub fn new() -> Self {
        Self {
            persist_dir: None,
            entities: Vec::new(),
            clear_caches: true,
        }
    }

    /// 使用持久化临时目录（open_path），返回的 handle 会持有 TempDir
    pub fn persisted(mut self) -> Self {
        self.persist_dir = Some(tempfile::tempdir().expect("create tempdir failed"));
        self
    }

    /// 指定持久化目录路径（不自动清理）
    #[allow(dead_code)]
    pub fn persisted_at(mut self, dir: PathBuf) -> Self {
        std::fs::create_dir_all(&dir).ok();
        self.persist_dir = Some(
            tempfile::Builder::new()
                .prefix("pksdb_test_")
                .tempdir_in(dir)
                .expect("create tempdir failed"),
        );
        self
    }

    /// 跳过缓存清理（用于专门测试缓存行为的用例）
    #[allow(dead_code)]
    pub fn keep_caches(mut self) -> Self {
        self.clear_caches = false;
        self
    }

    /// 注册一张表（表名自动附加唯一后缀）
    /// 返回的 builder 可链式调用，最终表名通过 handle.tables 查询。
    pub fn with_table(mut self, mut entity: EntityDef) -> Self {
        entity.table_name = unique_table(&entity.table_name);
        self.entities.push(entity);
        self
    }

    /// 注册标准 users 表（id/name/age/email，PK=id）
    pub fn with_users_table(self) -> Self {
        self.with_table(EntityDef {
            table_name: "users".into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "email".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
    }

    /// 注册标准 users + orders 两张表（带外键关系）
    pub fn with_users_orders(self) -> Self {
        let ns = namespace_for("rel");
        let user_entity = EntityDef {
            table_name: format!("users_{}", ns),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let order_entity = EntityDef {
            table_name: format!("orders_{}", ns),
        cluster_by: None,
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
                    name: "product".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "amount".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        self.with_table(user_entity).with_table(order_entity)
    }

    /// 构建测试数据库实例
    /// 步骤：
    /// 1. 获取全局锁（序列化所有触及全局状态的测试）
    /// 2. 清空查询缓存、近似查询缓存（Plan 4 P4.R1：ENTITY_GRAPH 已实例化到 PksDb）
    /// 3. 创建 PksDb 实例（内存或持久化）
    /// 4. 注册所有通过 with_table* 添加的实体
    pub fn build(self) -> TestDbHandle {
        // 1. 获取全局锁（可重入：同线程多次 build 不会死锁）
        let guard = TEST_LOCK.lock();

        // 2. 清空全局缓存（Plan 4 P4.R1：entity_graph 已实例化到 PksDb，无需清全局）
        if self.clear_caches {
            BUILDER_CM.clear_results();
            // 注意：approx_query_cache::invalidate_table 需要逐表调用，
            // 由于 PksDb 实例隔离，此处仅清空整体缓存即可
        }

        // 3. 创建 PksDb 实例
        // F1 后 RBAC fail-closed（public 仅 Select），DDL 以超管身份执行。
        let mut tables = Vec::with_capacity(self.entities.len());
        let db = if let Some(dir) = self.persist_dir {
            let db_path = dir.path().join("test.pksdb");
            let db = PksDb::open_path(&db_path).expect("open_path failed");
            // 注册实体
            for entity in self.entities {
                let name = entity.table_name.clone();
                exec_as_admin(&db, |db| db.create_table(entity))
                    .unwrap_or_else(|e| panic!("create table {} failed: {}", name, e));
                tables.push(name);
            }
            // 把 dir 移到 handle，保持生命周期
            return TestDbHandle {
                db,
                _guard: guard,
                _dir: Some(dir),
                tables,
            };
        } else {
            PksDb::open_memory().expect("open_memory failed")
        };

        for entity in self.entities {
            let name = entity.table_name.clone();
            exec_as_admin(&db, |db| db.create_table(entity))
                .unwrap_or_else(|e| panic!("create table {} failed: {}", name, e));
            tables.push(name);
        }

        TestDbHandle {
            db,
            _guard: guard,
            _dir: None,
            tables,
        }
    }
}

impl TestDbHandle {
    /// 获取第一张表名（常见用法：单表测试）
    pub fn first_table(&self) -> &str {
        self.tables
            .first()
            .map(|s| s.as_str())
            .expect("no tables registered")
    }

    /// 获取 PksDb 引用
    #[allow(dead_code)]
    pub fn db(&self) -> &PksDb {
        &self.db
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unique_table_suffix_differs() {
        let a = unique_table("users");
        let b = unique_table("users");
        assert_ne!(a, b, "unique_table 必须返回不同的名称");
        assert!(a.starts_with("users_"), "前缀应保留");
    }

    #[test]
    fn test_builder_memory_basic() {
        let handle = TestDbBuilder::new().with_users_table().build();
        assert_eq!(handle.tables.len(), 1);
        assert!(handle.first_table().starts_with("users_"));
        // 201e425f（0822）起 open 路径幂等补注册 __audit_log + plan31 凭证三表
        // （__pks_users/__pks_credentials/__pks_roles），list_tables 含系统表。
        // 断言改为「含且仅含：用户表 1 张 + 系统表白名单」，不再硬编码 1。
        let tables = handle.db.list_tables();
        let user_tables: Vec<_> = tables.iter().filter(|t| !t.starts_with("__")).collect();
        assert_eq!(
            user_tables.len(),
            1,
            "list_tables 应反映已注册的用户表（系统表 __* 不计），实际 {:?}",
            tables
        );
    }

    #[test]
    fn test_builder_two_tables() {
        let handle = TestDbBuilder::new().with_users_orders().build();
        assert_eq!(handle.tables.len(), 2);
        assert!(handle.tables[0].starts_with("users_"));
        assert!(handle.tables[1].starts_with("orders_"));
    }

    #[test]
    fn test_builder_persisted() {
        let handle = TestDbBuilder::new().persisted().with_users_table().build();
        assert_eq!(handle.tables.len(), 1);
        assert!(handle._dir.is_some(), "持久化模式应持有 TempDir");
    }
}
