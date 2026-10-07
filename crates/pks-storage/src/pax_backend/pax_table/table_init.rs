use super::*;
impl PaxTable {
    /// 创建新的 PAX 表
    pub fn new(entity: &EntityDef) -> Self {
        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_names_arc = Arc::new(field_names.clone());
        let field_types: Vec<FieldType> =
            entity.fields.iter().map(|f| f.field_type.clone()).collect();
        let field_index: FxHashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        PaxTable {
            table_name: entity.table_name.clone(),
            field_names,
            field_names_arc,
            field_types,
            field_index,
            blocks: Vec::new(),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: ShardedKeyIndex::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(entity.fields.len()),
            block_dirty: BlockDirtyMap::new(),
            cell_overlay: FxHashMap::default(),
            tiered: TieredStore::with_default(),
            persistence: None,
            cluster_by: None,
            sort_flush_by_pk: false,
            seq: 0,
            system_values: FxHashMap::default(),
        }
    }

    /// 注入冷分层持久化后端
    pub fn with_persistence(
        mut self,
        persistence: Arc<dyn BlockPersistence + Send + Sync>,
    ) -> Self {
        self.persistence = Some(persistence);
        self
    }
}
