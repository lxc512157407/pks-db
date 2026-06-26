/// PKS-DB 鍒犻櫎妯″潡
///
/// 浜岃繘鍒朵紭鍏堝垹闄ゅ疄鐜帮細
/// - delete_binary锛氬叏浜岃繘鍒跺垹闄?/// - delete锛欽SON 鍏煎鍒犻櫎
use crate::error::PksResult;

impl super::open::PksBackend {
    /// 鍏ㄤ簩杩涘埗鍒犻櫎锛堟牳蹇冩帴鍙ｏ級
    pub fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        let ns = self.ns(table)?;

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
        self.save_to_snapshot(table, key, &ns)?;

        ns.remove(key.to_le_bytes())?;
        Ok(())
    }

    /// JSON 鍏煎鍒犻櫎 鈥?榛樿璋冪敤浜岃繘鍒跺垹闄?    pub fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_binary(table, key)
    }
}
