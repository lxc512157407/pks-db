//! 外部表元数据（自 external.rs 1:1 下沉）：list/get_meta/get_provider/is_foreign。

//! 外部数据源全链（自 context.rs 1:1 下沉）：file/db 注册、meta 管理、schema 推断、连接测试。

use crate::datafusion::foreign_provider::{
    ExternalSourceKind, ForeignTableMeta, ForeignTableProvider,
};
use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::SessionContext;
use std::sync::{Arc, RwLock};
#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

use super::PksSessionContext;

impl PksSessionContext {
    /// 列出所有已注册的外部表元数据。
    pub fn list_foreign_tables(&self) -> Vec<(String, ForeignTableMeta)> {
        self.foreign_tables
            .iter()
            .filter_map(|entry| {
                let meta = entry.value().read().ok()?.clone();
                Some((entry.key().clone(), meta))
            })
            .collect()
    }

    /// 获取指定外部表的元数据句柄（供 QueryRouter / CopyEngine 读写本地化进度）。
    pub fn get_foreign_table_meta(&self, name: &str) -> Option<Arc<RwLock<ForeignTableMeta>>> {
        self.foreign_tables.get(name).map(|e| Arc::clone(e.value()))
    }

    /// 获取指定外部表的 `ForeignTableProvider` 包装器句柄（供本地化完成后 `swap_to_local`）。
    ///
    /// 仅当外部表经 [`register_external_file`] / [`register_external_db`] 注册（已包成
    /// `ForeignTableProvider`）时返回 `Some`。PKS 原生表或未注册的外部名返回 `None`。
    pub fn get_foreign_provider(&self, name: &str) -> Option<Arc<ForeignTableProvider>> {
        self.foreign_providers
            .get(name)
            .map(|e| Arc::clone(e.value()))
    }

    /// 判断指定表名是否为外部表（QueryRouter 路由决策用）。
    pub fn is_foreign_table(&self, name: &str) -> bool {
        self.foreign_tables.contains_key(name)
    }
}
