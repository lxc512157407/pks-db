/// 聚合模块 - 占位文件
///
/// 负责处理 COUNT, SUM, AVG, MIN, MAX 等聚合操作
/// 此功能尚未实现，暂时占位

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};

impl DsqpExecutor {
    /// 执行聚合查询（尚未实现）
    pub fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(DsqpResponse {
            data: vec![],
            total: Some(0),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: Some("聚合查询尚未实现".into()),
            error_code: None,
        })
    }
}
