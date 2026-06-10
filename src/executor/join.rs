/// JOIN 模块 - 占位文件
///
/// 负责处理跨表关联查询（Hash Join, Sort Merge Join）
/// 此功能尚未实现，暂时占位

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};

impl DsqpExecutor {
    /// 执行 JOIN 查询（尚未实现）
    pub fn execute_select_joined(
        &self,
        req: &DsqpRequest,
        _join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        Ok(DsqpResponse {
            data: vec![],
            total: Some(0),
            operation: "join".into(),
            table: req.table.clone(),
            error: Some("JOIN 查询尚未实现".into()),
            error_code: None,
        })
    }
}
