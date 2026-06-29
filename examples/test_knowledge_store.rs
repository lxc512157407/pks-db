//! 测试知识库 CLI —— 用 PksDb 自身存储能力沉淀测试经验（吃自己的狗粮）
//!
//! **严格对齐 pks-test-autonomy 母系统的 SQLAlchemy 实体定义。**
//! 表名、字段名、枚举值 1:1 对齐，未来母系统适配 PksDb 后直接读，零迁移。
//!
//! # 设计原则
//!
//! - 表名无前缀：source_files / functions / coverage_missing / ...（与母系统一致）
//! - 字段名严格对齐：file_path（非 path）、function_name（非 name）、last_commit_hash（非 git_commit）
//! - Base 通用字段：id / uid / created_at / updated_at / is_deleted（软删除）
//! - 枚举值对齐：missing_type 用 branch/mc_dc_pair/error_path/boundary/function
//!
//! # 用法
//!
//! ```bash
//! cargo run --example test_knowledge_store -- init
//! cargo run --example test_knowledge_store -- add-source-file --file-path src/config/merge.rs --language rust --last-commit-hash abc123
//! cargo run --example test_knowledge_store -- query-source-files --file-path src/config/merge.rs
//! cargo run --example test_knowledge_store -- stats
//! ```

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::{DsqpOperation, DsqpRequest, PksDb, PksError, PksResult};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

// ───────────────────────────────────────────────────────────────────────────
// 常量（表名严格对齐母系统 __tablename__）
// ───────────────────────────────────────────────────────────────────────────

const DEFAULT_DIR: &str = "D:/pks-data/test-knowledge";

const T_SOURCE_FILES: &str = "source_files";
const T_FUNCTIONS: &str = "functions";
const T_COVERAGE_MISSING: &str = "coverage_missing";
const T_TEST_POINTS: &str = "generated_test_points";
const T_EXECUTION_RUNS: &str = "test_execution_runs";
const T_TRAINING_SAMPLES: &str = "ai_training_samples";
const T_VIOLATIONS: &str = "test_quality_violations";
// 补充实体（对齐母系统完整 16 实体）
const T_PROMPT_TEMPLATES: &str = "prompt_templates";
const T_PROMPT_USAGE_LOG: &str = "prompt_usage_log";
const T_GENERATION_METADATA: &str = "generation_metadata";
const T_VIOLATION_PATTERNS: &str = "violation_patterns";
const T_RULE_ASSETS: &str = "rule_assets";
const T_SYSTEM_ADJUSTMENTS: &str = "system_adjustment_records";
const T_ATTACK_VECTORS: &str = "attack_vectors";
// Demo 实体（保证母系统读任意表不报"表不存在"）
const T_USERS: &str = "users";
const T_STUDENTS: &str = "students";
const T_ORDERS: &str = "orders";

// ───────────────────────────────────────────────────────────────────────────
// Schema 定义（对齐母系统 entities/ 目录）
// ───────────────────────────────────────────────────────────────────────────

struct Spec {
    name: &'static str,
    ftype: FieldType,
    indexed: bool,
}

/// Base 通用字段（对齐 pointend.Base：id/uid/created_at/updated_at/is_deleted）
fn base_fields() -> Vec<FieldDef> {
    vec![
        FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        },
        FieldDef {
            name: "uid".into(),
            field_type: FieldType::String,
            ..Default::default()
        },
        FieldDef {
            name: "created_at".into(),
            field_type: FieldType::String,
            ..Default::default()
        },
        FieldDef {
            name: "updated_at".into(),
            field_type: FieldType::String,
            ..Default::default()
        },
        FieldDef {
            name: "is_deleted".into(),
            field_type: FieldType::Bool,
            ..Default::default()
        },
    ]
}

fn entity_def(table: &str, business_fields: &[Spec]) -> EntityDef {
    let mut fields = base_fields();
    for s in business_fields {
        fields.push(FieldDef {
            name: s.name.into(),
            field_type: s.ftype.clone(),
            primary_key: false,
            indexed: s.indexed,
            ..Default::default()
        });
    }
    EntityDef {
        table_name: table.into(),
        fields,
        ..Default::default()
    }
}

/// 所有测试知识表的 schema（字段名严格对齐母系统 entities/*.py）
fn all_entities() -> Vec<EntityDef> {
    vec![
        // 1. source_files —— 对齐 SourceFile 实体
        entity_def(
            T_SOURCE_FILES,
            &[
                Spec {
                    name: "file_path",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "language",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "last_commit_hash",
                    ftype: FieldType::String,
                    indexed: false,
                },
            ],
        ),
        // 2. functions —— 对齐 Function 实体
        entity_def(
            T_FUNCTIONS,
            &[
                Spec {
                    name: "source_file_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "function_name",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "signature",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "start_line",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "end_line",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "complexity",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "last_analysis_at",
                    ftype: FieldType::String,
                    indexed: false,
                },
            ],
        ),
        // 3. coverage_missing —— 对齐 CoverageMissing 实体
        entity_def(
            T_COVERAGE_MISSING,
            &[
                Spec {
                    name: "function_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "missing_type",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "condition_loc",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "required_test_points",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "priority",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "status",
                    ftype: FieldType::String,
                    indexed: true,
                },
            ],
        ),
        // 4. generated_test_points —— 对齐 GeneratedTestPoint 实体（完整 30 字段）
        entity_def(
            T_TEST_POINTS,
            &[
                // 基础字段（已实现 12 个）
                Spec {
                    name: "coverage_missing_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "test_code",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "test_file_path",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "generator_version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "quality_label",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "quality_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "is_active",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "executed",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "passed",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "effectiveness_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "model_name",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "embedding",
                    ftype: FieldType::String,
                    indexed: false,
                },
                // 组 A：生成溯源与提示词链路（影响可重现性）
                Spec {
                    name: "prompt_template_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "run_id",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "example_ids",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "database_snapshot_id",
                    ftype: FieldType::String,
                    indexed: false,
                },
                // 组 B：质量深度信息（影响质量分析）
                Spec {
                    name: "review_comment",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "failure_reason",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "is_code_truncated",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "garbage_assertions_count",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                // 组 C：执行反馈与效用闭环（effectiveness 算法硬依赖）
                Spec {
                    name: "coverage_delta",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "execution_time_ms",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "times_used_as_example",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                // 组 D：模型超参数可重现（LLM 实验复现）
                Spec {
                    name: "test_code_truncated",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "random_seed",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "generation_temperature",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "top_p",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "model_version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                // 组 E：版本与快照溯源
                Spec {
                    name: "embedding_model_version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "rule_version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "retention_days",
                    ftype: FieldType::I64,
                    indexed: false,
                },
            ],
        ),
        // 5. test_execution_runs —— 对齐 TestExecutionRun 实体
        entity_def(
            T_EXECUTION_RUNS,
            &[
                Spec {
                    name: "run_uuid",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "test_point_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "status",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "error_message",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "timestamp",
                    ftype: FieldType::String,
                    indexed: false,
                },
            ],
        ),
        // 6. ai_training_samples —— 对齐 AITrainingSample 实体
        entity_def(
            T_TRAINING_SAMPLES,
            &[
                Spec {
                    name: "test_point_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "input_prompt",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "output_code",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "label",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "weight",
                    ftype: FieldType::F64,
                    indexed: false,
                },
            ],
        ),
        // 7. test_quality_violations —— 对齐 TestQualityViolation 实体
        entity_def(
            T_VIOLATIONS,
            &[
                Spec {
                    name: "violation_type",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "test_file_path",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "test_function_name",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "code_snippet",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "reason",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "severity",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "gate_name",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "test_point_id",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "auto_fix_suggestion",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "is_fixed",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
            ],
        ),
        // 8. prompt_templates —— 对齐 PromptTemplate 实体（提示词版本化）
        entity_def(
            T_PROMPT_TEMPLATES,
            &[
                Spec {
                    name: "template_name",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "template_version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "system_prompt",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "user_prompt_template",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "model_settings",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "description",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "author",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "is_active",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "is_baseline",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "avg_quality_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "total_runs",
                    ftype: FieldType::I64,
                    indexed: false,
                },
            ],
        ),
        // 9. prompt_usage_log —— 对齐 PromptUsageLog 实体（每次生成的参数+结果日志）
        entity_def(
            T_PROMPT_USAGE_LOG,
            &[
                Spec {
                    name: "template_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "run_id",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "actual_prompt",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "example_test_ids",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "random_seed",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "model_name",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "model_version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "generation_temperature",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "top_p",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "result_quality_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "result_garbage_rate",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "result_coverage_delta",
                    ftype: FieldType::F64,
                    indexed: false,
                },
            ],
        ),
        // 10. generation_metadata —— 对齐 GenerationMetadata 实体（生成批次统计）
        entity_def(
            T_GENERATION_METADATA,
            &[
                Spec {
                    name: "run_id",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "module",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "temperature",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "top_p",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "quality_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "bug_found",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "test_count",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "spam_count",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "coverage_delta",
                    ftype: FieldType::F64,
                    indexed: false,
                },
            ],
        ),
        // 11. violation_patterns —— 对齐 ViolationPattern 实体（门禁违规自学习）
        entity_def(
            T_VIOLATION_PATTERNS,
            &[
                Spec {
                    name: "pattern_type",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "pattern_regex",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "description",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "gate_name",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "severity",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "is_enabled",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "usage_count",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "false_positive_count",
                    ftype: FieldType::I64,
                    indexed: false,
                },
            ],
        ),
        // 12. rule_assets —— 对齐 RuleAsset 实体（可版本化规则）
        entity_def(
            T_RULE_ASSETS,
            &[
                Spec {
                    name: "rule_type",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "rule_name",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "rule_definition",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "version",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "description",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "is_active",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "priority",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "false_positive_rate",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "hit_count",
                    ftype: FieldType::I64,
                    indexed: false,
                },
            ],
        ),
        // 13. system_adjustment_records —— 对齐 SystemAdjustmentRecord 实体（元演化调整日志）
        entity_def(
            T_SYSTEM_ADJUSTMENTS,
            &[
                Spec {
                    name: "adjustment_type",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "target_table",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "target_id",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "action",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "reason",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "before_state",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "after_state",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "effectiveness_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
            ],
        ),
        // 14. attack_vectors —— 对齐 AttackVector 实体（威胁情报驱动测试）
        entity_def(
            T_ATTACK_VECTORS,
            &[
                Spec {
                    name: "attack_uid",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "category",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "title",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "description",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "payload",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "affected_components",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "source_url",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "cvss_score",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "test_written",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
                Spec {
                    name: "test_result",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "bugs_found",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "cwe_id",
                    ftype: FieldType::String,
                    indexed: false,
                },
            ],
        ),
        // 15. users —— Demo 实体（保证母系统读任意表不报"表不存在"）
        entity_def(
            T_USERS,
            &[
                Spec {
                    name: "username",
                    ftype: FieldType::String,
                    indexed: true,
                },
                Spec {
                    name: "email",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "level",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "phone",
                    ftype: FieldType::String,
                    indexed: false,
                },
            ],
        ),
        // 16. students —— Demo 实体
        entity_def(
            T_STUDENTS,
            &[
                Spec {
                    name: "name",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "age",
                    ftype: FieldType::I64,
                    indexed: false,
                },
                Spec {
                    name: "grade",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "email",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "enrolled",
                    ftype: FieldType::Bool,
                    indexed: false,
                },
            ],
        ),
        // 17. orders —— Demo 实体
        entity_def(
            T_ORDERS,
            &[
                Spec {
                    name: "user_id",
                    ftype: FieldType::I64,
                    indexed: true,
                },
                Spec {
                    name: "product_name",
                    ftype: FieldType::String,
                    indexed: false,
                },
                Spec {
                    name: "amount",
                    ftype: FieldType::F64,
                    indexed: false,
                },
                Spec {
                    name: "status",
                    ftype: FieldType::String,
                    indexed: false,
                },
            ],
        ),
    ]
}

// ───────────────────────────────────────────────────────────────────────────
// DB 封装
// ───────────────────────────────────────────────────────────────────────────

struct TkDb(PksDb);

impl TkDb {
    fn open() -> PksResult<Self> {
        let dir = std::env::var("PKS_TEST_KNOWLEDGE_DIR").unwrap_or_else(|_| DEFAULT_DIR.into());
        let dir_path = PathBuf::from(&dir);
        if !dir_path.exists() {
            std::fs::create_dir_all(&dir_path)
                .map_err(|e| pks_db::PksError::Internal(format!("创建目录失败: {e}")))?;
        }
        // Bitcask 引擎期望文件路径（region 0 = path 本身），不是目录路径。
        // 传目录会触发 Windows os error 5（拒绝访问）：无法以文件方式打开目录。
        let db_file = dir_path.join("tknowledge.pksdb");
        let db = PksDb::open_path(&db_file)?;
        Ok(Self(db))
    }

    fn init_schema(&self) -> PksResult<()> {
        for entity in all_entities() {
            let _ = self.0.create_table(entity);
        }
        Ok(())
    }

    fn insert(&self, table: &str, data: Value) -> PksResult<i64> {
        let resp = self.0.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.into(),
            data,
            ..Default::default()
        })?;
        let id = resp
            .data
            .first()
            .and_then(|v| v.get("id"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        Ok(id)
    }

    fn query_eq(
        &self,
        table: &str,
        field: &str,
        value: Value,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        let resp = self.0.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            filters: [(table.into(), json!({ field: value }))]
                .into_iter()
                .collect(),
            ..Default::default()
        })?;
        Ok(resp.data)
    }

    fn select_all(&self, table: &str) -> PksResult<Vec<HashMap<String, Value>>> {
        let resp = self.0.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            ..Default::default()
        })?;
        Ok(resp.data)
    }
}

// ───────────────────────────────────────────────────────────────────────────
// CLI 命令
// ───────────────────────────────────────────────────────────────────────────

fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

/// 简单 uid 生成（不引入 uuid crate，用时间戳+计数）
fn gen_uid() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("uid-{secs}-{n}")
}

/// 为 data 注入 Base 通用字段
fn with_base_fields(mut data: Value) -> Value {
    if let Some(obj) = data.as_object_mut() {
        let now = now_iso();
        obj.entry("uid").or_insert(json!(gen_uid()));
        obj.entry("created_at").or_insert(json!(now));
        obj.entry("updated_at").or_insert(json!(now));
        obj.entry("is_deleted").or_insert(json!(false));
    }
    data
}

fn cmd_init() -> PksResult<()> {
    let db = TkDb::open()?;
    db.init_schema()?;
    println!("[OK] 测试知识库 schema 已初始化（17 张表，完整对齐母系统 16 实体）");
    let dir = std::env::var("PKS_TEST_KNOWLEDGE_DIR").unwrap_or_else(|_| DEFAULT_DIR.into());
    println!("     存储目录: {dir}");
    Ok(())
}

fn cmd_add_source_file(args: &[String]) -> PksResult<()> {
    let file_path = arg_str(args, "--file-path")?;
    let language = arg_str(args, "--language").unwrap_or_else(|_| "rust".into());
    let last_commit_hash = arg_str(args, "--last-commit-hash").unwrap_or_else(|_| "unknown".into());

    let db = TkDb::open()?;
    db.init_schema()?;
    let id = db.insert(
        T_SOURCE_FILES,
        with_base_fields(json!({
            "file_path": file_path,
            "language": language,
            "last_commit_hash": last_commit_hash,
        })),
    )?;
    println!("[OK] source_file 已记录, id={id}, file_path={file_path}");
    Ok(())
}

fn cmd_add_test_point(args: &[String]) -> PksResult<()> {
    let test_code = arg_str(args, "--test-code")?;
    let test_file_path = arg_str(args, "--test-file-path").ok();
    let quality_label = arg_str(args, "--quality-label").unwrap_or_else(|_| "acceptable".into());
    let quality_score: f64 = arg_str(args, "--quality-score")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.5);
    let coverage_missing_id: i64 = arg_str(args, "--coverage-missing-id")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let db = TkDb::open()?;
    db.init_schema()?;
    let id = db.insert(
        T_TEST_POINTS,
        with_base_fields(json!({
            "coverage_missing_id": coverage_missing_id,
            "test_code": test_code,
            "test_file_path": test_file_path,
            "quality_label": quality_label,
            "quality_score": quality_score,
            "is_active": true,
            "executed": false,
            "effectiveness_score": 0.5,
        })),
    )?;
    println!("[OK] test_point 已记录, id={id}");
    Ok(())
}

fn cmd_add_violation(args: &[String]) -> PksResult<()> {
    let violation_type = arg_str(args, "--violation-type")?;
    let gate_name = arg_str(args, "--gate-name").unwrap_or_else(|_| "GATE-UNKNOWN".into());
    let reason = arg_str(args, "--reason")?;
    let auto_fix_suggestion = arg_str(args, "--auto-fix-suggestion").unwrap_or_default();
    let severity: i64 = arg_str(args, "--severity")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let test_file_path = arg_str(args, "--test-file-path").ok();

    let db = TkDb::open()?;
    db.init_schema()?;
    let id = db.insert(
        T_VIOLATIONS,
        with_base_fields(json!({
            "violation_type": violation_type,
            "gate_name": gate_name,
            "reason": reason,
            "auto_fix_suggestion": auto_fix_suggestion,
            "severity": severity,
            "test_file_path": test_file_path,
            "is_fixed": false,
        })),
    )?;
    println!("[OK] violation 已记录, id={id}, gate={gate_name}");
    Ok(())
}

fn cmd_query_source_files(args: &[String]) -> PksResult<()> {
    let file_path = arg_str(args, "--file-path")?;
    let db = TkDb::open()?;
    let rows = db.query_eq(T_SOURCE_FILES, "file_path", json!(file_path))?;
    print_rows(T_SOURCE_FILES, &rows);
    Ok(())
}

fn cmd_query_violations(args: &[String]) -> PksResult<()> {
    let db = TkDb::open()?;
    let rows = if let Some(gate) = arg_str(args, "--gate-name").ok() {
        db.query_eq(T_VIOLATIONS, "gate_name", json!(gate))?
    } else {
        db.select_all(T_VIOLATIONS)?
    };
    print_rows(T_VIOLATIONS, &rows);
    Ok(())
}

fn cmd_stats() -> PksResult<()> {
    let db = TkDb::open()?;
    let tables = [
        // 测试知识核心 7 表
        T_SOURCE_FILES,
        T_FUNCTIONS,
        T_COVERAGE_MISSING,
        T_TEST_POINTS,
        T_EXECUTION_RUNS,
        T_TRAINING_SAMPLES,
        T_VIOLATIONS,
        // 补充业务 7 表
        T_PROMPT_TEMPLATES,
        T_PROMPT_USAGE_LOG,
        T_GENERATION_METADATA,
        T_VIOLATION_PATTERNS,
        T_RULE_ASSETS,
        T_SYSTEM_ADJUSTMENTS,
        T_ATTACK_VECTORS,
        // Demo 3 表
        T_USERS,
        T_STUDENTS,
        T_ORDERS,
    ];
    println!("┌─ 测试知识库统计（对齐母系统 schema） ──────────────");
    let mut total = 0usize;
    for t in &tables {
        let rows = db.select_all(t)?;
        let n = rows.len();
        total += n;
        println!("│ {t:<30} {n:>6}");
    }
    println!("├──────────────────────────────────────────────────");
    println!("│ {:<30} {:>6}", "合计", total);
    println!("└──────────────────────────────────────────────────");
    Ok(())
}

// ───────────────────────────────────────────────────────────────────────────
// CLI 辅助
// ───────────────────────────────────────────────────────────────────────────

fn arg_str(args: &[String], flag: &str) -> PksResult<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .ok_or_else(|| PksError::ConfigError(format!("缺少参数 {flag}")))
}

fn print_rows(label: &str, rows: &[HashMap<String, Value>]) {
    if rows.is_empty() {
        println!("[空] {label}: 无记录");
        return;
    }
    println!("[{label}] 共 {} 条:", rows.len());
    for (i, row) in rows.iter().enumerate() {
        println!(
            "  #{}: {}",
            i + 1,
            serde_json::to_string_pretty(row).unwrap_or_default()
        );
    }
}

fn usage() {
    eprintln!("用法: cargo run --example test_knowledge_store -- <command> [args]");
    eprintln!();
    eprintln!("命令（字段名严格对齐 pks-test-autonomy 母系统）:");
    eprintln!("  init                          初始化 schema（17 张表，幂等）");
    eprintln!("  add-source-file               记录源文件（对齐 SourceFile）");
    eprintln!("    --file-path <path>          源文件路径");
    eprintln!("    --language <lang>           语言（默认 rust）");
    eprintln!("    --last-commit-hash <hash>   Git commit hash");
    eprintln!("  add-test-point                记录测试点（对齐 GeneratedTestPoint）");
    eprintln!("    --test-code <code>          测试代码");
    eprintln!("    --test-file-path <path>     测试文件路径");
    eprintln!("    --quality-label <label>     excellent/good/acceptable/poor/spam");
    eprintln!("    --quality-score <0-1>       质量分数");
    eprintln!("    --coverage-missing-id <id>  关联的覆盖缺失 ID");
    eprintln!("  add-violation                 记录质量违规（对齐 TestQualityViolation）");
    eprintln!("    --violation-type <type>     违规类型");
    eprintln!("    --gate-name <gate>          GATE-17/GATE-01/...");
    eprintln!("    --reason <description>      违规原因");
    eprintln!("    --auto-fix-suggestion <hint> 自动修复建议");
    eprintln!("    --severity <1-5>            严重度（默认 1）");
    eprintln!("    --test-file-path <path>     测试文件路径");
    eprintln!("  query-source-files            按 file-path 查询源文件");
    eprintln!("    --file-path <path>          源文件路径");
    eprintln!("  query-violations              查询违规（可选 --gate-name 过滤）");
    eprintln!("  stats                         统计各表记录数");
    eprintln!();
    eprintln!("环境变量:");
    eprintln!("  PKS_TEST_KNOWLEDGE_DIR        存储目录（默认 {DEFAULT_DIR})");
}

// ───────────────────────────────────────────────────────────────────────────
// main
// ───────────────────────────────────────────────────────────────────────────

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return ExitCode::FAILURE;
    }

    let result = match args[0].as_str() {
        "init" => cmd_init(),
        "add-source-file" => cmd_add_source_file(&args[1..]),
        "add-test-point" => cmd_add_test_point(&args[1..]),
        "add-violation" => cmd_add_violation(&args[1..]),
        "query-source-files" => cmd_query_source_files(&args[1..]),
        "query-violations" => cmd_query_violations(&args[1..]),
        "stats" => cmd_stats(),
        cmd => {
            eprintln!("未知命令: {cmd}");
            usage();
            return ExitCode::FAILURE;
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[ERROR] {e}");
            ExitCode::FAILURE
        }
    }
}
