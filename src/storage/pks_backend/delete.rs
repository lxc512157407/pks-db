/// PKS-DB 删除模块
///
/// 二进制优先删除实现：
/// - delete_binary：全二进制删除
/// - delete：JSON 兼容删除
use crate::error::PksResult;

impl super::open::PksBackend {
    /// 全二进制删除（核心接口）
    pub fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 保存旧值到事务快照
        self.save_to_snapshot(table, key, &ns)?;

        ns.remove(key.to_le_bytes())?;
        Ok(())
    }

    /// JSON 兼容删除 — 默认调用二进制删除
    pub fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_binary(table, key)
    }
}
