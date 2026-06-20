/// PKS-DB 寮曟搸 v0.5 - 鑷爺 Bitcask 瀛樺偍寮曟搸
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::DsqpRequest;
use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pax_backend::PaxBackend;
use crate::storage::pks_backend::StorageBackend;
use parking_lot::Mutex as PLMutex;
use std::sync::Arc;
use tokio::task::JoinSet;

/// PKS-DB 鏁版嵁搴撳紩鎿?pub struct PksDb {
    storage: Arc<dyn StorageBackend>,
    /// 鍚戦噺绱㈠紩鎸佷箙鍖栫洰褰曪紙open_path 鏃惰缃級
    persist_dir: Option<std::path::PathBuf>,
}

impl PksDb {
    /// 鍒涘缓鍐呭瓨鏁版嵁搴擄紙鑷爺 Bitcask 寮曟搸锛?    pub fn open_memory() -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory()?);
        Ok(Self {
            storage,
            persist_dir: None,
        })
    }

    /// 鍒涘缓鎸佷箙鍖栨暟鎹簱锛堣嚜鍔ㄥ姞杞藉悜閲忕储寮曪級
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_path(path)?);
        let db = Self {
            storage,
            persist_dir: Some(path.to_path_buf()),
        };
        // 鑷姩鍔犺浇宸叉寔涔呭寲鐨勫悜閲忕储寮?        db.load_vector_stores();
        Ok(db)
    }

    /// 鍒涘缓 PAX 鍐呭瓨鏁版嵁搴擄紙PAX 瀛樺偍寮曟搸锛岃鍐欓兘蹇級
    pub fn open_pax_memory() -> PksResult<Self> {
        let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
        Ok(Self {
            storage,
            persist_dir: None,
        })
    }

    /// 鍒涘缓琛紙娉ㄥ唽瀹炰綋锛?    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        self.storage.create_table(&entity)
    }

    /// 鎵ц DSQP 璇锋眰
    pub fn execute(&self, request: &DsqpRequest) -> PksResult<crate::protocol::DsqpResponse> {
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute(request)
    }

    /// 鎵归噺鎵ц DSQP 璇锋眰
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<crate::protocol::DsqpResponse> {
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute_batch(requests)
    }

    /// 鑾峰彇缂撳瓨缁熻
    pub fn cache_stats(&self) -> crate::cache::CacheStats {
        crate::cache::stats()
    }

    /// 娓呯┖缂撳瓨
    pub fn clear_cache(&self) {
        crate::cache::clear();
    }

    /// 鍒楀嚭鎵€鏈夊凡娉ㄥ唽瀹炰綋
    pub fn list_tables(&self) -> Vec<String> {
        crate::entity::list_entities()
    }

    /// 鑾峰彇搴曞眰瀛樺偍鍚庣寮曠敤锛堜緵鍩哄噯娴嬭瘯鐩存帴娴嬭瘯瀛樺偍灞傦級
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
    }

    /// 鎵嬪姩鍒风洏锛圞V 鍒风洏 + 鍚戦噺绱㈠紩鎸佷箙鍖栵級
    pub fn flush(&self) -> PksResult<()> {
        self.storage.flush()?;
        self.save_vector_stores();
        Ok(())
    }

    /// 淇濆瓨鎵€鏈夊悜閲忕储寮曞埌鎸佷箙鍖栫洰褰?    fn save_vector_stores(&self) {
        let dir = match &self.persist_dir {
            Some(d) => d,
            None => return,
        };
        let vec_dir = dir.join("vectors");
        let _ = std::fs::create_dir_all(&vec_dir);

        let stores = match crate::executor::VECTOR_STORES.read() {
            Ok(s) => s,
            Err(_) => return,
        };
        for (key, store) in stores.iter() {
            let store = store.lock();
            let file_name = format!("{}.pksv", key.replace("::", "__"));
            let path = vec_dir.join(&file_name);
            if let Err(e) = crate::storage::vector::save_store(&store, &path) {
                tracing::warn!("鍚戦噺绱㈠紩 {} 鎸佷箙鍖栧け璐? {}", key, e);
            }
        }
    }

    /// 浠庢寔涔呭寲鐩綍鍔犺浇鍚戦噺绱㈠紩
    fn load_vector_stores(&self) {
        let dir = match &self.persist_dir {
            Some(d) => d,
            None => return,
        };
        let vec_dir = dir.join("vectors");
        if !vec_dir.exists() {
            return;
        }

        let mut stores = match crate::executor::VECTOR_STORES.write() {
            Ok(s) => s,
            Err(_) => return,
        };

        let entries = match std::fs::read_dir(&vec_dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "pksv") {
                if let Ok(store) = crate::storage::vector::load_store(&path) {
                    let key = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .replace("__", "::");
                    let store = Arc::new(PLMutex::new(store));
                    stores.insert(key, store);
                }
            }
        }
    }

    /// 澶囦唤鏁版嵁搴擄紙KV 鍒风洏 + 鍚戦噺绱㈠紩蹇収瀵煎嚭锛?    pub fn backup(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Backup,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute(&request)
    }

    /// 浠庡浠芥仮澶嶆暟鎹簱锛堝悜閲忕储寮曢噸寤猴級
    pub fn restore(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Restore,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage));
        executor.execute(&request)
    }

    /// 寮傛鎵ц DSQP 璇锋眰锛堥€氳繃 spawn_blocking 閬垮厤闃诲 tokio 杩愯鏃讹級
    ///
    /// 瀛樺偍灞傛槸鍚屾鐨勶紙mmap + 鍘熷瓙鎿嶄綔锛夛紝閫氳繃 spawn_blocking 鍗歌浇鍒伴樆濉炵嚎绋嬫睜锛?    /// 纭繚楂樺苟鍙戝満鏅笅涓嶄細闃诲 async runtime銆?    pub async fn execute_async(
        &self,
        request: DsqpRequest,
    ) -> PksResult<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage);
            executor.execute(&request)
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::error::PksError::DatabaseError(format!(
                "寮傛鎵ц澶辫触: {}",
                e
            )))
        })
    }

    /// 寮傛鎵归噺鎵ц锛堟瘡涓姹傜嫭绔?spawn_blocking锛岀湡姝ｅ苟琛岋級
    ///
    /// 閫傜敤浜庢壒閲忔煡璇㈠満鏅細澶氫釜鐙珛鏌ヨ鍙互鍚屾椂鍦ㄤ笉鍚岀嚎绋嬫墽琛屻€?    /// 缁撴灉椤哄簭涓庤緭鍏ヨ姹傞『搴忎竴鑷达紙閫氳繃绱㈠紩鏄犲皠淇濊瘉锛夈€?    pub async fn execute_batch_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        let mut join_set = JoinSet::new();
        let total = requests.len();

        // 浣跨敤绱㈠紩鏍囪姣忎釜浠诲姟锛屼繚璇佺粨鏋滈『搴忎笌杈撳叆涓€鑷?        for (idx, req) in requests.into_iter().enumerate() {
            let storage = Arc::clone(&storage);
            join_set.spawn_blocking(move || {
                let executor = DsqpExecutor::new(storage);
                let resp = executor
                    .execute(&req)
                    .unwrap_or_else(|e| Self::error_response(&req, e));
                (idx, resp)
            });
        }

        Self::collect_batch_results(&mut join_set, total).await
    }

    /// 鏋勫缓閿欒鍝嶅簲
    fn error_response(
        req: &DsqpRequest,
        e: crate::error::PksError,
    ) -> crate::protocol::DsqpResponse {
        crate::protocol::DsqpResponse {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: req.operation.to_string(),
            table: req.table.clone(),
            error: Some(e.to_string()),
            error_code: None,
            ..Default::default()
        }
    }

    /// 鏀堕泦鎵归噺鎵ц缁撴灉锛堟寜鍘熷绱㈠紩鎺掑簭锛岃褰?JoinError 鑰岄潪闈欓粯涓㈠純锛?    ///
    /// JoinSet 鎸夊畬鎴愰『搴忚繑鍥炵粨鏋滐紝閫氳繃绱㈠紩鏄犲皠閲嶆帓涓烘彁浜ら『搴忋€?    async fn collect_batch_results(
        join_set: &mut JoinSet<(usize, crate::protocol::DsqpResponse)>,
        expected: usize,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut indexed: Vec<(usize, crate::protocol::DsqpResponse)> = Vec::with_capacity(expected);

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(r) => indexed.push(r),
                Err(e) => {
                    // JoinError 琛ㄧず浠诲姟 panic 鎴栬鍙栨秷锛岃褰曟棩蹇楀苟鐢熸垚閿欒鍝嶅簲
                    tracing::error!("鎵归噺鎵ц浠诲姟澶辫触: {}", e);
                    indexed.push((
                        expected,
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: "unknown".into(),
                            table: String::new(),
                            error: Some(format!("浠诲姟鎵ц寮傚父: {}", e)),
                            error_code: None,
                            ..Default::default()
                        },
                    ));
                }
            }
        }

        // 鎸夊師濮嬬储寮曟帓搴忥紝鎭㈠鎻愪氦椤哄簭
        indexed.sort_by_key(|(idx, _)| *idx);
        indexed.into_iter().map(|(_, resp)| resp).collect()
    }

    /// 寮傛鎵归噺浜嬪姟锛堝師瀛愭€т繚璇侊紝鍏ㄦ垚鍔熷垯鎻愪氦锛屼换涓€澶辫触鍒欏洖婊氾級
    pub async fn execute_batch_transaction_async(
        &self,
        batch: crate::protocol::DsqpBatchTransaction,
    ) -> PksResult<Vec<crate::protocol::DsqpResponse>> {
        let storage = Arc::clone(&self.storage);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage);
            executor.execute_batch_transaction(&batch)
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::error::PksError::DatabaseError(format!(
                "寮傛浜嬪姟鎵ц澶辫触: {}",
                e
            )))
        })
    }
}

impl Drop for PksDb {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}
