//! 数据导入/联邦查询/映射模板/迁移任务四域 HTTP handler（原单文件 import.rs 2291 行拆分）。

use http_body_util::Full;
use hyper::Response;
use hyper::body::Bytes;

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

#[cfg(feature = "sql-compat")]
pub(crate) use foreign::{handle_foreign_localize, handle_foreign_query, handle_foreign_stats};
#[cfg(feature = "datafusion-integration")]
pub use foreign_mgmt::{handle_foreign_register, handle_foreign_unregister};
pub use foreign_mgmt::{handle_foreign_test, handle_foreign_update};
pub(crate) use task::{
    handle_task_create, handle_task_delete, handle_task_detail, handle_task_list,
    handle_task_progress_sse, handle_task_status,
};
#[cfg(feature = "datafusion-integration")]
pub use template::handle_template_save;
pub use template::{
    handle_template_delete, handle_template_list, handle_template_load, handle_template_use,
};
pub(crate) use upload::{
    handle_foreign_copy, handle_import_execute, handle_import_preview, handle_import_upload,
};

mod foreign;
mod foreign_mgmt;
mod helpers;
mod task;
mod template;
mod upload;
