use super::*;
/// 字段映射推断引擎。
///
/// 给定源 Schema（DataFusion 推断的 Arrow Schema）+ 目标 EntityDef（PKS-DB 表定义），
/// 自动生成 FieldMapping 列表并检测风险。
pub struct MappingEngine {
    /// 列名相似度匹配阈值（0.0~1.0）。
    pub name_similarity_threshold: f64,
}

impl Default for MappingEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MappingEngine {
    /// 创建默认引擎。
    pub fn new() -> Self {
        Self {
            name_similarity_threshold: 0.8,
        }
    }

    /// 给定源 Arrow Schema + 目标 PKS EntityDef，自动推断字段映射。
    ///
    /// 匹配策略：
    /// 1. 精确匹配：源和目标列名相同（大小写不敏感，去下划线/连字符）。
    /// 2. 模糊匹配：列名相似度 > 阈值（编辑距离 / 包含关系）。
    /// 3. 不匹配：目标列无对应源字段 → 生成 MissingRequired 风险（若 NOT NULL）。
    pub fn infer(&self, source_schema: &SchemaRef, target_entity: &EntityDef) -> MappingResult {
        let source_fields = self.extract_source_fields(source_schema);
        let mut result = MappingResult::default();
        let mut source_matched = vec![false; source_fields.len()];

        // 为每个目标字段查找最佳匹配
        for target_field in &target_entity.fields {
            let best = self.find_best_match(target_field, &source_fields);
            match best.and_then(|(src_idx, score)| {
                source_fields
                    .get(src_idx)
                    .map(|src| (src_idx, src, score))
            }) {
                Some((src_idx, src, _score)) => {
                    if let Some(flag) = source_matched.get_mut(src_idx) {
                        *flag = true;
                    }
                    let (transform, risk) = self.determine_transform_and_risk(src, target_field);
                    // 风险同时记录到字段映射和结果风险列表
                    if let Some(r) = &risk {
                        result.risks.push(r.clone());
                    }
                    result.mappings.push(FieldMapping {
                        source_field: src.name.clone(),
                        target_field: target_field.name.clone(),
                        source_type: src.arrow_type.clone(),
                        target_type: target_field.field_type.clone(),
                        transform,
                        risk,
                    });
                }
                None => {
                    // 目标字段无匹配源字段
                    if target_field.primary_key || !target_field.nullable {
                        result.risks.push(RiskLevel::MissingRequired {
                            target_field: target_field.name.clone(),
                        });
                    }
                }
            }
        }

        result
    }

    /// 带源数据采样的推断版本：除 schema 推断外，还采样预览行计算字符串列实际最大长度，
    /// 用于检测 `LengthTruncation` 风险（源字符串实际长度 > 目标 `max_length`）。
    ///
    /// 仅在目标字段设置了 `max_length` 且源列存在超长值时触发风险。
    pub fn infer_with_samples(
        &self,
        source_schema: &SchemaRef,
        target_entity: &EntityDef,
        sample_batches: &[RecordBatch],
    ) -> MappingResult {
        let mut result = self.infer(source_schema, target_entity);
        let source_max_lens = sample_column_max_lengths(sample_batches, source_schema);
        for m in &mut result.mappings {
            if m.risk.is_some() {
                continue; // 已有更高优先级风险，不覆盖
            }
            let target_field = match target_entity
                .fields
                .iter()
                .find(|f| f.name == m.target_field)
            {
                Some(f) => f,
                None => continue,
            };
            if let Some(max_len) = target_field.max_length
                && let Some(src_len) = source_max_lens.get(&m.source_field)
                    && *src_len > max_len {
                        let risk = RiskLevel::LengthTruncation {
                            source_len: *src_len,
                            target_len: max_len,
                        };
                        m.risk = Some(risk.clone());
                        result.risks.push(risk);
                    }
        }
        result
    }

    /// 从 Arrow Schema 提取源字段信息列表。
    fn extract_source_fields(&self, schema: &SchemaRef) -> Vec<SourceFieldInfo> {
        schema
            .fields()
            .iter()
            .map(|f| SourceFieldInfo::from_arrow_field(f.name(), f.data_type(), f.is_nullable()))
            .collect()
    }

    /// 为单个目标字段在源字段列表中查找最佳匹配。
    fn find_best_match(
        &self,
        target: &FieldDef,
        sources: &[SourceFieldInfo],
    ) -> Option<(usize, f64)> {
        let target_norm = normalize_name(&target.name);

        let mut best_idx = None;
        let mut best_score = 0.0;

        for (i, src) in sources.iter().enumerate() {
            let src_norm = normalize_name(&src.name);

            // 精确匹配（归一化后完全相同）
            if target_norm == src_norm {
                return Some((i, 1.0));
            }

            // 包含关系匹配
            if target_norm.contains(&src_norm) || src_norm.contains(&target_norm) {
                let score = 0.9;
                if score > best_score {
                    best_score = score;
                    best_idx = Some(i);
                }
            }

            // 编辑距离相似度
            let dist = edit_distance(&target_norm, &src_norm);
            let max_len = target_norm.len().max(src_norm.len()) as f64;
            if max_len > 0.0 {
                let similarity = 1.0 - (dist as f64) / max_len;
                if similarity >= self.name_similarity_threshold && similarity > best_score {
                    best_score = similarity;
                    best_idx = Some(i);
                }
            }
        }

        best_idx.map(|i| (i, best_score))
    }

    /// 根据源字段和目标字段的类型关系，确定转换规则和风险。
    fn determine_transform_and_risk(
        &self,
        source: &SourceFieldInfo,
        target: &FieldDef,
    ) -> (TransformRule, Option<RiskLevel>) {
        use TransformRule::*;

        let src_dt = parse_arrow_type(&source.arrow_type);
        let tgt_ft = &target.field_type;

        // 类型兼容性矩阵
        let (transform, base_risk) = match (&src_dt, tgt_ft) {
            // 整数 → 整数（直接映射）
            (DataType::Int64 | DataType::Int32 | DataType::UInt32, FieldType::I64) => {
                (Direct, None)
            }

            // 浮点 → 浮点（直接映射）
            (DataType::Float64 | DataType::Float32, FieldType::F64) => (Direct, None),

            // 文本 → 文本（直接映射）
            (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::String)
            | (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::Json) => {
                (Direct, None)
            }

            // 文本 → 整数（缩窄）
            (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::I64) => {
                let risk = Some(RiskLevel::TypeNarrowing {
                    detail: format!(
                        "source column is text '{}', target is I64; unparseable rows will be skipped",
                        source.name
                    ),
                });
                (ParseInt, risk)
            }

            // 文本 → 浮点（缩窄）
            (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::F64) => {
                let risk = Some(RiskLevel::TypeNarrowing {
                    detail: format!(
                        "source column is text '{}', target is F64; unparseable rows will be skipped",
                        source.name
                    ),
                });
                (ParseFloat, risk)
            }

            // Decimal → F64（精度丢失）
            (DataType::Decimal128(_, _), FieldType::F64) => {
                let risk = Some(RiskLevel::PrecisionLoss {
                    detail: format!("source Decimal -> target F64, decimal digits of {} will be lost", source.name),
                });
                (Direct, risk)
            }

            // Decimal → I64（精度丢失 + 类型缩窄）
            (DataType::Decimal128(_, _), FieldType::I64) => {
                let risk = Some(RiskLevel::PrecisionLoss {
                    detail: format!(
                        "source Decimal -> target I64, decimal digits and integer range of {} will be lost",
                        source.name
                    ),
                });
                (Direct, risk)
            }

            // 其余组合 → 字符串兜底
            _ => (ToString, None),
        };

        // 长度截断叠加检测：源宽度可确定 + 目标声明了 max_length，且源更宽 → LengthTruncation。
        // 与上述类型风险并存（取更严重者）。
        if let (Some(src_len), Some(tgt_len)) = (source.max_width, target.max_length)
            && src_len > tgt_len {
                let truncation = RiskLevel::LengthTruncation {
                    source_len: src_len,
                    target_len: tgt_len,
                };
                // 取风险更严重者（severity 越大越严重）
                let risk = match &base_risk {
                    Some(r) if r.severity() >= truncation.severity() => base_risk,
                    _ => Some(truncation),
                };
                // 写入目标为截断转换规则
                return (TransformRule::Truncate(tgt_len), risk);
            }

        (transform, base_risk)
    }
}

// ===== 辅助函数 =====

