/// 鐭ヨ瘑鍥捐氨鎺ㄧ悊寮曟搸 鈥?鍩轰簬 SIGMOD'25 Atom
///
/// Atom: An Efficient Query Serving System for Embedding-based Knowledge
/// Graph Reasoning with Operator-level Batching
///
/// 鏍稿績鏋舵瀯锛?///   - 涓夊厓缁勫瓨鍌紙Subject-Predicate-Object锛?///   - 宓屽叆寮忔帹鐞嗭紙鍩轰簬瑙勫垯鐨勬帹鐞?+ 璺緞鎺ㄧ悊锛?///   - 绠楀瓙绾ф壒澶勭悊锛圤perator-level Batching锛?///   - 娣峰悎璋冨害绛栫暐锛圚ybrid Scheduling锛?///   - 鍙岀骇娴佹按绾匡紙Two-level Pipeline锛?///
/// 閫傞厤宓屽叆寮忓満鏅細
///   - 涓夊厓缁勪互 HashMap + 鍊掓帓绱㈠紩瀛樺偍
///   - 鎺ㄧ悊鍩轰簬瑙勫垯寮曟搸锛堥潪娣卞害瀛︿範宓屽叆锛?///   - 鎵瑰鐞嗗湪鎿嶄綔绗︾骇鍒悎骞剁浉浼兼煡璇?
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

// ========================================================================
// 涓夊厓缁?(Triple)
// ========================================================================

/// 鐭ヨ瘑鍥捐氨涓夊厓缁?#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Triple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
}

impl Triple {
    pub fn new(subject: impl Into<String>, predicate: impl Into<String>, object: impl Into<String>) -> Self {
        Triple {
            subject: subject.into(),
            predicate: predicate.into(),
            object: object.into(),
        }
    }
}

/// 涓夊厓缁勬煡璇㈡ā寮忥紙鏀寔閫氶厤绗︼級
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriplePattern {
    pub subject: Option<String>,
    pub predicate: Option<String>,
    pub object: Option<String>,
}

impl TriplePattern {
    /// 鍖归厤涓夊厓缁?    pub fn matches(&self, triple: &Triple) -> bool {
        if let Some(ref s) = self.subject {
            if s != &triple.subject {
                return false;
            }
        }
        if let Some(ref p) = self.predicate {
            if p != &triple.predicate {
                return false;
            }
        }
        if let Some(ref o) = self.object {
            if o != &triple.object {
                return false;
            }
        }
        true
    }

    /// 鍙橀噺缁戝畾锛氳繑鍥炲尮閰嶅埌鐨勫彉閲忓悕鍜屽€?    pub fn bindings(&self, triple: &Triple) -> HashMap<String, String> {
        let mut result = HashMap::new();
        if self.subject.is_none() {
            result.insert("?subject".into(), triple.subject.clone());
        }
        if self.predicate.is_none() {
            result.insert("?predicate".into(), triple.predicate.clone());
        }
        if self.object.is_none() {
            result.insert("?object".into(), triple.object.clone());
        }
        result
    }
}

// ========================================================================
// 鎺ㄧ悊绠楀瓙 (Reasoning Operators)
// ========================================================================

/// 鎺ㄧ悊绠楀瓙绫诲瀷 鈥?瀵瑰簲 Atom 鐨勭畻瀛愮骇鎵瑰鐞?#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ReasoningOp {
    /// 鏌ユ壘婊¤冻妯″紡鐨勪笁鍏冪粍
    Match(TriplePattern),
    /// 娌胯皳璇嶈矾寰勬帹鐞?(subject, [pred1, pred2, ...]) 鈫?鏈€缁?object
    PathQuery { subject: String, predicates: Vec<String> },
    /// 浼犻€掗棴鍖呮帹鐞嗭細鏌ユ壘浼犻€掗摼 (A rel B, B rel C 鈫?A rel C)
    TransitiveClosure { subject: String, predicate: String, max_depth: usize },
    /// 鍙嶅悜閾炬帹鐞嗭細閫氳繃瑙勫垯鎺ㄥ鏂颁笁鍏冪粍
    BackwardChain { target: TriplePattern, max_steps: usize },
    /// 鑱氬悎鏌ヨ锛氱粺璁℃弧瓒虫潯浠剁殑涓夊厓缁?    Aggregate { pattern: TriplePattern, agg_type: AggType },
}

/// 鑱氬悎绫诲瀷
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AggType {
    Count,
    CountDistinct { field: String },
    Collect { field: String },
}

/// 鎺ㄧ悊缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningResult {
    /// 鍖归厤鐨勪笁鍏冪粍
    pub triples: Vec<Triple>,
    /// 鍙橀噺缁戝畾鍒楄〃
    pub bindings: Vec<HashMap<String, String>>,
    /// 鑱氬悎鍊?    pub aggregate_value: Option<serde_json::Value>,
    /// 鎺ㄧ悊杩囩▼鑰楁椂 (渭s)
    pub elapsed_us: u64,
    /// 浣跨敤鐨勭畻瀛?    pub operator: String,
}

// ========================================================================
// 瑙勫垯瀹氫箟
// ========================================================================

/// 鎺ㄧ悊瑙勫垯锛圛F-THEN 褰㈠紡锛?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceRule {
    pub name: String,
    /// 鍓嶆彁鏉′欢锛堝涓ā寮忛渶鍏ㄩ儴婊¤冻锛?    pub premises: Vec<TriplePattern>,
    /// 鎺ㄥ缁撹
    pub conclusion: TriplePattern,
    /// 缃俊搴?(0.0 - 1.0)
    pub confidence: f64,
    /// 鏄惁鍚敤
    pub enabled: bool,
}

impl InferenceRule {
    pub fn new(
        name: impl Into<String>,
        premises: Vec<TriplePattern>,
        conclusion: TriplePattern,
        confidence: f64,
    ) -> Self {
        InferenceRule {
            name: name.into(),
            premises,
            conclusion,
            confidence,
            enabled: true,
        }
    }
}

// ========================================================================
// 鐭ヨ瘑鍥捐氨瀛樺偍 + 鎺ㄧ悊寮曟搸
// ========================================================================

/// 鐭ヨ瘑鍥捐氨 鈥?涓夊厓缁勫瓨鍌?+ 鎺ㄧ悊寮曟搸
pub struct KnowledgeGraph {
    /// 涓夊厓缁勯泦鍚?    triples: HashSet<Triple>,
    /// 鍊掓帓绱㈠紩锛歴ubject 鈫?鐩稿叧涓夊厓缁?    subject_index: HashMap<String, HashSet<Triple>>,
    /// 鍊掓帓绱㈠紩锛歱redicate 鈫?鐩稿叧涓夊厓缁?    predicate_index: HashMap<String, HashSet<Triple>>,
    /// 鍊掓帓绱㈠紩锛歰bject 鈫?鐩稿叧涓夊厓缁?    object_index: HashMap<String, HashSet<Triple>>,
    /// 鎺ㄧ悊瑙勫垯
    rules: Vec<InferenceRule>,
    /// 鎺ㄧ悊缁撴灉缂撳瓨锛堟淳鐢熶笁鍏冪粍锛?    derived: HashSet<Triple>,
    /// 缁熻
    stats: KgStats,
}

/// 缁熻淇℃伅
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KgStats {
    pub num_triples: usize,
    pub num_entities: usize,
    pub num_predicates: usize,
    pub num_rules: usize,
    pub num_derived: usize,
    pub queries_processed: u64,
}

impl KnowledgeGraph {
    pub fn new() -> Self {
        KnowledgeGraph {
            triples: HashSet::new(),
            subject_index: HashMap::new(),
            predicate_index: HashMap::new(),
            object_index: HashMap::new(),
            rules: Vec::new(),
            derived: HashSet::new(),
            stats: KgStats::default(),
        }
    }

    /// 娣诲姞涓夊厓缁?    pub fn add_triple(&mut self, triple: Triple) -> bool {
        if self.triples.contains(&triple) {
            return false;
        }
        self.subject_index
            .entry(triple.subject.clone())
            .or_default()
            .insert(triple.clone());
        self.predicate_index
            .entry(triple.predicate.clone())
            .or_default()
            .insert(triple.clone());
        self.object_index
            .entry(triple.object.clone())
            .or_default()
            .insert(triple.clone());
        self.triples.insert(triple);
        self.stats.num_triples = self.triples.len();
        true
    }

    /// 鍒犻櫎涓夊厓缁?    pub fn remove_triple(&mut self, triple: &Triple) -> bool {
        if !self.triples.remove(triple) {
            return false;
        }
        if let Some(set) = self.subject_index.get_mut(&triple.subject) {
            set.remove(triple);
        }
        if let Some(set) = self.predicate_index.get_mut(&triple.predicate) {
            set.remove(triple);
        }
        if let Some(set) = self.object_index.get_mut(&triple.object) {
            set.remove(triple);
        }
        self.stats.num_triples = self.triples.len();
        true
    }

    /// 鏌ヨ涓夊厓缁勶紙浣跨敤鍊掓帓绱㈠紩鍔犻€燂級
    pub fn query(&mut self, pattern: &TriplePattern) -> Vec<Triple> {
        self.stats.queries_processed += 1;

        // 鍒╃敤绱㈠紩缂╁皬鎼滅储鑼冨洿
        let candidates: Vec<Triple> = match (&pattern.subject, &pattern.predicate, &pattern.object) {
            (Some(s), Some(p), Some(o)) => {
                // 绮剧‘鏌ユ壘
                let t = Triple::new(s, p, o);
                if self.triples.contains(&t) {
                    vec![t]
                } else {
                    vec![]
                }
            }
            (Some(s), Some(p), None) => {
                // s + p 绱㈠紩浜ゅ弶
                let sub_set = self.subject_index.get(s);
                let pred_set = self.predicate_index.get(p);
                match (sub_set, pred_set) {
                    (Some(sub), Some(pred)) => {
                        sub.intersection(pred).cloned().collect()
                    }
                    _ => vec![],
                }
            }
            (Some(s), None, Some(o)) => {
                let sub_set = self.subject_index.get(s);
                let obj_set = self.object_index.get(o);
                match (sub_set, obj_set) {
                    (Some(sub), Some(obj)) => {
                        sub.intersection(obj).cloned().collect()
                    }
                    _ => vec![],
                }
            }
            (None, Some(p), Some(o)) => {
                let pred_set = self.predicate_index.get(p);
                let obj_set = self.object_index.get(o);
                match (pred_set, obj_set) {
                    (Some(pred), Some(obj)) => {
                        pred.intersection(obj).cloned().collect()
                    }
                    _ => vec![],
                }
            }
            (Some(s), None, None) => {
                self.subject_index.get(s).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, Some(p), None) => {
                self.predicate_index.get(p).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, Some(o)) => {
                self.object_index.get(o).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, None) => {
                self.triples.iter().cloned().collect()
            }
        };

        // 鏈€缁堣繃婊わ紙纭繚妯″紡鍖归厤锛?        candidates.into_iter().filter(|t| pattern.matches(t)).collect()
    }

    /// 涓嶅彲鍙樻煡璇紙鐢ㄤ簬鎺ㄧ悊鍐呴儴璋冪敤锛屼笉鏇存柊缁熻锛?    fn query_immutable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let candidates: Vec<Triple> = match (&pattern.subject, &pattern.predicate, &pattern.object) {
            (Some(s), Some(p), Some(o)) => {
                let t = Triple::new(s, p, o);
                if self.triples.contains(&t) {
                    vec![t]
                } else {
                    vec![]
                }
            }
            (Some(s), Some(p), None) => {
                let sub_set = self.subject_index.get(s);
                let pred_set = self.predicate_index.get(p);
                match (sub_set, pred_set) {
                    (Some(sub), Some(pred)) => sub.intersection(pred).cloned().collect(),
                    _ => vec![],
                }
            }
            (Some(s), None, Some(o)) => {
                let sub_set = self.subject_index.get(s);
                let obj_set = self.object_index.get(o);
                match (sub_set, obj_set) {
                    (Some(sub), Some(obj)) => sub.intersection(obj).cloned().collect(),
                    _ => vec![],
                }
            }
            (None, Some(p), Some(o)) => {
                let pred_set = self.predicate_index.get(p);
                let obj_set = self.object_index.get(o);
                match (pred_set, obj_set) {
                    (Some(pred), Some(obj)) => pred.intersection(obj).cloned().collect(),
                    _ => vec![],
                }
            }
            (Some(s), None, None) => {
                self.subject_index.get(s).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, Some(p), None) => {
                self.predicate_index.get(p).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, Some(o)) => {
                self.object_index.get(o).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, None) => {
                self.triples.iter().cloned().collect()
            }
        };
        candidates.into_iter().filter(|t| pattern.matches(t)).collect()
    }

    /// 娣诲姞鎺ㄧ悊瑙勫垯
    pub fn add_rule(&mut self, rule: InferenceRule) {
        self.rules.push(rule);
        self.stats.num_rules = self.rules.len();
    }

    /// 鎵ц鍓嶅悜鎺ㄧ悊锛堝簲鐢ㄦ墍鏈夎鍒欙級
    pub fn forward_reason(&mut self) -> usize {
        let mut new_triples = 0;
        let mut changed = true;
        let mut iterations = 0;
        let max_iterations = 100;

        while changed && iterations < max_iterations {
            changed = false;
            iterations += 1;
            let mut to_add = Vec::new();

            for rule in &self.rules {
                if !rule.enabled {
                    continue;
                }
                let derived = self.apply_rule(rule);
                for triple in derived {
                    if !self.triples.contains(&triple) && !self.derived.contains(&triple) {
                        to_add.push(triple);
                        changed = true;
                    }
                }
            }

            for triple in to_add {
                self.derived.insert(triple.clone());
                self.add_triple(triple);
                new_triples += 1;
            }
        }

        self.stats.num_derived = self.derived.len();
        new_triples
    }

    /// 搴旂敤鍗曟潯瑙勫垯
    fn apply_rule(&self, rule: &InferenceRule) -> Vec<Triple> {
        if rule.premises.is_empty() {
            return vec![];
        }

        // 鑾峰彇绗竴涓墠鎻愮殑鍖归厤锛堜娇鐢ㄤ笉鍙彉鏌ヨ锛?        let first_matches = self.query_immutable(&rule.premises[0]);
        if first_matches.is_empty() {
            return vec![];
        }

        let mut all_bindings: Vec<HashMap<String, String>> = first_matches
            .iter()
            .map(|t| rule.premises[0].bindings(t))
            .collect();

        // 閫愪釜鍖归厤鍚庣画鍓嶆彁
        for premise in &rule.premises[1..] {
            let mut new_bindings = Vec::new();
            for binding in &all_bindings {
                let concrete = self.bind_pattern(premise, binding);
                let matches = self.query_immutable(&concrete);
                for m in matches {
                    let mut new_binding = binding.clone();
                    for (k, v) in premise.bindings(&m) {
                        new_binding.insert(k, v);
                    }
                    new_bindings.push(new_binding);
                }
            }
            all_bindings = new_bindings;
            if all_bindings.is_empty() {
                return vec![];
            }
        }

        // 鐢ㄧ粦瀹氱敓鎴愮粨璁?        all_bindings
            .iter()
            .filter_map(|binding| self.instantiate_conclusion(&rule.conclusion, binding))
            .collect()
    }

    /// 鐢ㄧ粦瀹氬€煎疄渚嬪寲妯″紡
    fn bind_pattern(&self, pattern: &TriplePattern, binding: &HashMap<String, String>) -> TriplePattern {
        TriplePattern {
            subject: pattern.subject.as_ref().map(|s| {
                binding.get(s).cloned().unwrap_or_else(|| s.clone())
            }),
            predicate: pattern.predicate.as_ref().map(|p| {
                binding.get(p).cloned().unwrap_or_else(|| p.clone())
            }),
            object: pattern.object.as_ref().map(|o| {
                binding.get(o).cloned().unwrap_or_else(|| o.clone())
            }),
        }
    }

    /// 瀹炰緥鍖栫粨璁?    fn instantiate_conclusion(&self, conclusion: &TriplePattern, binding: &HashMap<String, String>) -> Option<Triple> {
        let subject = conclusion.subject.as_ref().map(|s| {
            binding.get(s).cloned().unwrap_or_else(|| s.clone())
        })?;
        let predicate = conclusion.predicate.as_ref().map(|p| {
            binding.get(p).cloned().unwrap_or_else(|| p.clone())
        })?;
        let object = conclusion.object.as_ref().map(|o| {
            binding.get(o).cloned().unwrap_or_else(|| o.clone())
        })?;
        Some(Triple::new(subject, predicate, object))
    }

    /// 璺緞鎺ㄧ悊锛氭部璋撹瘝閾炬帹鐞?    pub fn path_query(&mut self, start: &str, predicates: &[String]) -> Vec<String> {
        self.stats.queries_processed += 1;
        let mut current_entities: HashSet<String> = vec![start.to_string()].into_iter().collect();

        for pred in predicates {
            let mut next_entities = HashSet::new();
            for entity in &current_entities {
                let pattern = TriplePattern {
                    subject: Some(entity.clone()),
                    predicate: Some(pred.clone()),
                    object: None,
                };
                for triple in self.query(&pattern) {
                    next_entities.insert(triple.object.clone());
                }
            }
            current_entities = next_entities;
            if current_entities.is_empty() {
                break;
            }
        }

        current_entities.into_iter().collect()
    }

    /// 浼犻€掗棴鍖呮帹鐞?    pub fn transitive_closure(&mut self, start: &str, predicate: &str, max_depth: usize) -> HashSet<String> {
        self.stats.queries_processed += 1;
        let mut visited = HashSet::new();
        visited.insert(start.to_string());
        let mut queue = VecDeque::new();
        queue.push_back((start.to_string(), 0usize));

        while let Some((entity, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let pattern = TriplePattern {
                subject: Some(entity.clone()),
                predicate: Some(predicate.to_string()),
                object: None,
            };
            for triple in self.query(&pattern) {
                if visited.insert(triple.object.clone()) {
                    queue.push_back((triple.object.clone(), depth + 1));
                }
            }
        }

        visited.remove(start);
        visited
    }

    /// 鍙嶅悜閾炬帹鐞?    pub fn backward_chain(&mut self, target: &TriplePattern, max_steps: usize) -> Vec<Triple> {
        self.stats.queries_processed += 1;
        let mut results = Vec::new();
        let mut step = 0;

        // 鐩存帴鍖归厤
        let direct = self.query(target);
        results.extend(direct);

        // 閫氳繃瑙勫垯鍙嶅悜鎺ㄥ
        while step < max_steps {
            let mut new_triples = Vec::new();
            for rule in &self.rules {
                if !rule.enabled {
                    continue;
                }
                // 妫€鏌ヨ鍒欑粨璁烘槸鍚﹀尮閰嶇洰鏍?                if !self.conclusion_matches_target(&rule.conclusion, target) {
                    continue;
                }
                // 搴旂敤瑙勫垯
                let derived = self.apply_rule(rule);
                for triple in derived {
                    if target.matches(&triple) && !results.iter().any(|r| r == &triple) {
                        new_triples.push(triple);
                    }
                }
            }
            if new_triples.is_empty() {
                break;
            }
            results.extend(new_triples);
            step += 1;
        }

        results
    }

    /// 妫€鏌ヨ鍒欑粨璁烘槸鍚﹀彲鑳藉尮閰嶇洰鏍囨ā寮?    fn conclusion_matches_target(&self, conclusion: &TriplePattern, target: &TriplePattern) -> bool {
        // 濡傛灉缁撹鐨勫浐瀹氬瓧娈典笌鐩爣涓嶅尮閰嶏紝鍒欎笉鍙兘
        if let (Some(ref c), Some(ref t)) = (&conclusion.predicate, &target.predicate) {
            if c != t {
                return false;
            }
        }
        true
    }

    /// 鑾峰彇缁熻淇℃伅
    pub fn stats(&self) -> KgStats {
        let mut s = self.stats.clone();
        s.num_triples = self.triples.len();
        s.num_entities = self.subject_index.len();
        s.num_predicates = self.predicate_index.len();
        s.num_rules = self.rules.len();
        s.num_derived = self.derived.len();
        s
    }

    /// 鑾峰彇鎵€鏈夊疄浣擄紙subjects + objects锛?    pub fn entities(&self) -> BTreeSet<String> {
        let mut entities = BTreeSet::new();
        for t in &self.triples {
            entities.insert(t.subject.clone());
            entities.insert(t.object.clone());
        }
        entities
    }

    /// 鑾峰彇鎵€鏈夎皳璇?    pub fn predicates(&self) -> BTreeSet<String> {
        self.predicate_index.keys().cloned().collect()
    }

    /// 瀵煎嚭鎵€鏈変笁鍏冪粍
    pub fn all_triples(&self) -> Vec<&Triple> {
        self.triples.iter().collect()
    }
}

// ========================================================================
// 绠楀瓙绾ф壒澶勭悊鍣?(Operator-level Batching)
// ========================================================================

/// 鎵瑰鐞嗚姹?#[derive(Debug, Clone)]
pub struct BatchOp {
    pub op: ReasoningOp,
    pub id: usize,
}

/// 鎵瑰鐞嗚皟搴﹀櫒 鈥?Atom 鏍稿績锛氱畻瀛愮骇鎵瑰鐞?+ 娣峰悎璋冨害
pub struct OpBatchProcessor {
    /// 寰呭鐞嗛槦鍒?    pending: VecDeque<BatchOp>,
    /// 宸插畬鎴愮粨鏋?    #[allow(dead_code)]
    results: HashMap<usize, ReasoningResult>,
    /// 鎵瑰ぇ灏?    batch_size: usize,
    /// 妯″紡锛氬欢杩熶紭鍏?vs 鍚炲悙浼樺厛
    #[allow(dead_code)]
    mode: ScheduleMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ScheduleMode {
    /// 浣庡欢杩燂細绔嬪嵆澶勭悊锛屼笉绛夋壒婊?    LowLatency,
    /// 楂樺悶鍚愶細绛夋壒婊″啀澶勭悊
    HighThroughput,
    /// 娣峰悎锛氬皬鎵圭珛鍗冲鐞嗭紝澶ф壒绛夋壒婊?    Hybrid { threshold: usize },
}

impl Default for ScheduleMode {
    fn default() -> Self {
        ScheduleMode::Hybrid { threshold: 4 }
    }
}

impl OpBatchProcessor {
    pub fn new(batch_size: usize, mode: ScheduleMode) -> Self {
        OpBatchProcessor {
            pending: VecDeque::new(),
            results: HashMap::new(),
            batch_size,
            mode,
        }
    }

    /// 鎻愪氦鎿嶄綔
    pub fn submit(&mut self, op: BatchOp) {
        self.pending.push_back(op);
    }

    /// 妫€鏌ユ槸鍚﹀簲璇ョ珛鍗冲鐞?    #[allow(dead_code)]
    fn should_process_now(&self) -> bool {
        let pending_len = self.pending.len();
        match &self.mode {
            ScheduleMode::LowLatency => true,
            ScheduleMode::HighThroughput => pending_len >= self.batch_size,
            ScheduleMode::Hybrid { threshold } => {
                pending_len >= self.batch_size || pending_len <= *threshold
            }
        }
    }

    /// 鎵ц涓€鎵规搷浣?    pub fn flush(&mut self, kg: &mut KnowledgeGraph) -> Vec<(usize, ReasoningResult)> {
        let mut batch = Vec::new();
        while batch.len() < self.batch_size {
            if let Some(op) = self.pending.pop_front() {
                batch.push(op);
            } else {
                break;
            }
        }

        // 鎸夌畻瀛愮被鍨嬪垎缁勶紙绠楀瓙绾ф壒澶勭悊锛?        let mut grouped: HashMap<String, Vec<&BatchOp>> = HashMap::new();
        for op in &batch {
            let key = match &op.op {
                ReasoningOp::Match(p) => format!("match:{}:{}", p.subject.is_some(), p.predicate.is_some()),
                ReasoningOp::PathQuery { predicates, .. } => format!("path:{}", predicates.len()),
                ReasoningOp::TransitiveClosure { .. } => "transitive".into(),
                ReasoningOp::BackwardChain { .. } => "backward".into(),
                ReasoningOp::Aggregate { .. } => "aggregate".into(),
            };
            grouped.entry(key).or_default().push(op);
        }

        let mut results = Vec::new();
        let start = std::time::Instant::now();

        for (_group_key, ops) in &grouped {
            for op in ops {
                let result = self.execute_op(kg, &op.op, start);
                results.push((op.id, result));
            }
        }

        results
    }

    /// 鎵ц鍗曚釜绠楀瓙
    fn execute_op(&self, kg: &mut KnowledgeGraph, op: &ReasoningOp, start: std::time::Instant) -> ReasoningResult {
        match op {
            ReasoningOp::Match(pattern) => {
                let triples = kg.query(pattern);
                let bindings: Vec<HashMap<String, String>> = triples.iter()
                    .map(|t| pattern.bindings(t))
                    .collect();
                ReasoningResult {
                    triples,
                    bindings,
                    aggregate_value: None,
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "match".into(),
                }
            }
            ReasoningOp::PathQuery { subject, predicates } => {
                let targets = kg.path_query(subject, predicates);
                let triples: Vec<Triple> = targets.iter()
                    .map(|o| Triple::new(subject.clone(), predicates.join("鈫?), o.clone()))
                    .collect();
                ReasoningResult {
                    triples,
                    bindings: vec![HashMap::from([("?targets".into(), targets.join(", "))])],
                    aggregate_value: Some(serde_json::json!(targets.len())),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "path_query".into(),
                }
            }
            ReasoningOp::TransitiveClosure { subject, predicate, max_depth } => {
                let closure = kg.transitive_closure(subject, predicate, *max_depth);
                let triples: Vec<Triple> = closure.iter()
                    .map(|o| Triple::new(subject.clone(), format!("{}*", predicate), o.clone()))
                    .collect();
                let closure_str: String = closure.iter().cloned().collect::<Vec<_>>().join(", ");
                ReasoningResult {
                    triples,
                    bindings: vec![HashMap::from([("?closure".into(), closure_str)])],
                    aggregate_value: Some(serde_json::json!(closure.len())),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "transitive_closure".into(),
                }
            }
            ReasoningOp::BackwardChain { target, max_steps } => {
                let triples = kg.backward_chain(target, *max_steps);
                ReasoningResult {
                    triples: triples.clone(),
                    bindings: vec![],
                    aggregate_value: Some(serde_json::json!(triples.len())),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "backward_chain".into(),
                }
            }
            ReasoningOp::Aggregate { pattern, agg_type } => {
                let triples = kg.query(pattern);
                let value = match agg_type {
                    AggType::Count => serde_json::json!(triples.len()),
                    AggType::CountDistinct { field } => {
                        let values: HashSet<String> = triples.iter()
                            .map(|t| match field.as_str() {
                                "subject" => t.subject.clone(),
                                "predicate" => t.predicate.clone(),
                                "object" => t.object.clone(),
                                _ => String::new(),
                            })
                            .collect();
                        serde_json::json!(values.len())
                    }
                    AggType::Collect { field } => {
                        let values: Vec<String> = triples.iter()
                            .map(|t| match field.as_str() {
                                "subject" => t.subject.clone(),
                                "predicate" => t.predicate.clone(),
                                "object" => t.object.clone(),
                                _ => String::new(),
                            })
                            .collect();
                        serde_json::json!(values)
                    }
                };
                ReasoningResult {
                    triples,
                    bindings: vec![],
                    aggregate_value: Some(value),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "aggregate".into(),
                }
            }
        }
    }

    /// 澶勭悊鎵€鏈夊緟澶勭悊鎿嶄綔
    pub fn process_all(&mut self, kg: &mut KnowledgeGraph) -> Vec<(usize, ReasoningResult)> {
        let mut all_results = Vec::new();
        while !self.pending.is_empty() {
            all_results.extend(self.flush(kg));
        }
        all_results
    }
}

// ========================================================================
// KG 绠＄悊鍣紙鍏ㄥ眬锛?// ========================================================================

pub struct KgManager {
    graphs: HashMap<String, KnowledgeGraph>,
}

impl KgManager {
    pub fn new() -> Self {
        KgManager {
            graphs: HashMap::new(),
        }
    }

    pub fn get_or_create(&mut self, name: &str) -> &mut KnowledgeGraph {
        self.graphs.entry(name.to_string()).or_insert_with(KnowledgeGraph::new)
    }

    pub fn get(&self, name: &str) -> Option<&KnowledgeGraph> {
        self.graphs.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut KnowledgeGraph> {
        self.graphs.get_mut(name)
    }

    pub fn list(&self) -> Vec<&str> {
        self.graphs.keys().map(|s| s.as_str()).collect()
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_family_graph() -> KnowledgeGraph {
        let mut kg = KnowledgeGraph::new();
        // 瀹舵棌鍏崇郴
        kg.add_triple(Triple::new("Alice", "parent_of", "Bob"));
        kg.add_triple(Triple::new("Alice", "parent_of", "Carol"));
        kg.add_triple(Triple::new("Bob", "parent_of", "David"));
        kg.add_triple(Triple::new("Bob", "parent_of", "Eve"));
        kg.add_triple(Triple::new("Carol", "parent_of", "Frank"));
        kg.add_triple(Triple::new("David", "brother_of", "Eve"));
        kg.add_triple(Triple::new("Eve", "sister_of", "David"));
        kg.add_triple(Triple::new("Alice", "age", "60"));
        kg.add_triple(Triple::new("Bob", "age", "35"));
        kg
    }

    #[test]
    fn test_triple_basic() {
        let t = Triple::new("Alice", "knows", "Bob");
        assert_eq!(t.subject, "Alice");
        assert_eq!(t.predicate, "knows");
        assert_eq!(t.object, "Bob");
    }

    #[test]
    fn test_add_and_query_triple() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "rel", "B"));
        kg.add_triple(Triple::new("A", "rel", "C"));
        kg.add_triple(Triple::new("B", "rel", "D"));

        // 鏌ヨ A 鐨勬墍鏈夊叧绯?        let pattern = TriplePattern {
            subject: Some("A".into()),
            predicate: Some("rel".into()),
            object: None,
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_query_by_predicate() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: None,
            predicate: Some("parent_of".into()),
            object: None,
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 5); // Alice鈫払ob, Alice鈫扖arol, Bob鈫扗avid, Bob鈫扙ve, Carol鈫扚rank
    }

    #[test]
    fn test_query_by_object() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: None,
            predicate: None,
            object: Some("David".into()),
        };
        let results = kg.query(&pattern);
        // Bob parent_of David
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_query_wildcard() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: None,
            predicate: None,
            object: None,
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 9);
    }

    #[test]
    fn test_path_query() {
        let mut kg = setup_family_graph();
        // Alice 鈫?parent_of 鈫?Bob 鈫?parent_of 鈫?David
        let targets = kg.path_query("Alice", &["parent_of".into(), "parent_of".into()]);
        assert!(targets.contains(&"David".to_string()));
        assert!(targets.contains(&"Eve".to_string()));
        assert!(targets.contains(&"Frank".to_string())); // Alice鈫扖arol鈫扚rank
    }

    #[test]
    fn test_transitive_closure() {
        let mut kg = setup_family_graph();
        // 鎵€鏈夊悗浠?        let closure = kg.transitive_closure("Alice", "parent_of", 10);
        assert!(closure.contains("Bob"));
        assert!(closure.contains("Carol"));
        assert!(closure.contains("David"));
        assert!(closure.contains("Eve"));
        assert!(closure.contains("Frank"));
        assert_eq!(closure.len(), 5);
    }

    #[test]
    fn test_transitive_closure_depth_limited() {
        let mut kg = setup_family_graph();
        let closure = kg.transitive_closure("Alice", "parent_of", 1);
        assert_eq!(closure.len(), 2); // 鍙湁 Bob 鍜?Carol
    }

    #[test]
    fn test_forward_reasoning() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("Alice", "parent_of", "Bob"));
        kg.add_triple(Triple::new("Bob", "parent_of", "Carol"));

        // 瑙勫垯锛歡randparent(X, Z) 鈫?parent_of(X, Y) 鈭?parent_of(Y, Z)
        kg.add_rule(InferenceRule::new(
            "grandparent_rule",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("parent_of".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("parent_of".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("grandparent_of".into()), object: Some("?z".into()) },
            1.0,
        ));

        let derived = kg.forward_reason();
        assert!(derived > 0);

        // 楠岃瘉锛欰lice grandparent_of Carol
        let pattern = TriplePattern {
            subject: Some("Alice".into()),
            predicate: Some("grandparent_of".into()),
            object: Some("Carol".into()),
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_backward_chain() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "rel1", "B"));
        kg.add_triple(Triple::new("B", "rel2", "C"));

        // 瑙勫垯锛歝omposed(A, C) 鈫?rel1(A, B) 鈭?rel2(B, C)
        kg.add_rule(InferenceRule::new(
            "compose",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("rel1".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("rel2".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("composed".into()), object: Some("?z".into()) },
            1.0,
        ));

        let target = TriplePattern {
            subject: Some("A".into()),
            predicate: Some("composed".into()),
            object: None,
        };
        let results = kg.backward_chain(&target, 5);
        assert!(results.iter().any(|t| t.object == "C"));
    }

    #[test]
    fn test_aggregate_count() {
        let mut kg = setup_family_graph();
        let op = ReasoningOp::Aggregate {
            pattern: TriplePattern {
                subject: None,
                predicate: Some("parent_of".into()),
                object: None,
            },
            agg_type: AggType::Count,
        };
        let processor = OpBatchProcessor::new(10, ScheduleMode::default());
        let start = std::time::Instant::now();
        let result = processor.execute_op(&mut kg, &op, start);
        assert_eq!(result.aggregate_value, Some(serde_json::json!(5)));
    }

    #[test]
    fn test_aggregate_collect() {
        let mut kg = setup_family_graph();
        let op = ReasoningOp::Aggregate {
            pattern: TriplePattern {
                subject: Some("Alice".into()),
                predicate: Some("parent_of".into()),
                object: None,
            },
            agg_type: AggType::Collect { field: "object".into() },
        };
        let processor = OpBatchProcessor::new(10, ScheduleMode::default());
        let start = std::time::Instant::now();
        let result = processor.execute_op(&mut kg, &op, start);
        let binding = result.aggregate_value.unwrap();
        let objects = binding.as_array().unwrap();
        assert_eq!(objects.len(), 2);
    }

    #[test]
    fn test_batch_processor() {
        let mut kg = setup_family_graph();
        let mut processor = OpBatchProcessor::new(4, ScheduleMode::default());

        // 鎻愪氦澶氫釜鎿嶄綔
        processor.submit(BatchOp {
            op: ReasoningOp::Match(TriplePattern {
                subject: Some("Alice".into()),
                predicate: Some("parent_of".into()),
                object: None,
            }),
            id: 1,
        });
        processor.submit(BatchOp {
            op: ReasoningOp::Match(TriplePattern {
                subject: Some("Bob".into()),
                predicate: Some("parent_of".into()),
                object: None,
            }),
            id: 2,
        });
        processor.submit(BatchOp {
            op: ReasoningOp::Aggregate {
                pattern: TriplePattern {
                    subject: None,
                    predicate: Some("parent_of".into()),
                    object: None,
                },
                agg_type: AggType::Count,
            },
            id: 3,
        });

        let results = processor.process_all(&mut kg);
        assert_eq!(results.len(), 3);

        // 楠岃瘉缁撴灉鎸?id 鎺掑簭
        let ids: Vec<usize> = results.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn test_schedule_modes() {
        let proc_ll = OpBatchProcessor::new(10, ScheduleMode::LowLatency);
        assert!(proc_ll.should_process_now());

        let mut proc_ht = OpBatchProcessor::new(10, ScheduleMode::HighThroughput);
        assert!(!proc_ht.should_process_now());
        for _ in 0..10 {
            proc_ht.submit(BatchOp { op: ReasoningOp::Match(TriplePattern { subject: None, predicate: None, object: None }), id: 0 });
        }
        assert!(proc_ht.should_process_now());

        let proc_hybrid = OpBatchProcessor::new(10, ScheduleMode::Hybrid { threshold: 3 });
        assert!(proc_hybrid.should_process_now()); // 0 <= 3
    }

    #[test]
    fn test_remove_triple() {
        let mut kg = KnowledgeGraph::new();
        let t = Triple::new("A", "rel", "B");
        kg.add_triple(t.clone());
        assert_eq!(kg.stats().num_triples, 1);

        assert!(kg.remove_triple(&t));
        assert_eq!(kg.stats().num_triples, 0);

        // 鍐嶅垹闄ゅ簲璇ュけ璐?        assert!(!kg.remove_triple(&t));
    }

    #[test]
    fn test_kg_stats() {
        let kg = setup_family_graph();
        let stats = kg.stats();
        assert_eq!(stats.num_triples, 9);
        assert!(stats.num_entities > 0);
        assert!(stats.num_predicates > 0);
    }

    #[test]
    fn test_kg_entities_and_predicates() {
        let kg = setup_family_graph();
        let entities = kg.entities();
        assert!(entities.contains("Alice"));
        assert!(entities.contains("Frank"));

        let predicates = kg.predicates();
        assert!(predicates.contains("parent_of"));
        assert!(predicates.contains("brother_of"));
    }

    #[test]
    fn test_kg_manager() {
        let mut mgr = KgManager::new();
        mgr.get_or_create("family");
        {
            let kg = mgr.get_mut("family").unwrap();
            kg.add_triple(Triple::new("A", "rel", "B"));
        }
        assert!(mgr.list().contains(&"family"));
        let kg = mgr.get("family").unwrap();
        assert_eq!(kg.stats().num_triples, 1);
    }

    #[test]
    fn test_exact_lookup() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: Some("Alice".into()),
            predicate: Some("parent_of".into()),
            object: Some("Bob".into()),
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_empty_result() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: Some("NonExistent".into()),
            predicate: None,
            object: None,
        };
        let results = kg.query(&pattern);
        assert!(results.is_empty());
    }

    #[test]
    fn test_duplicate_triple() {
        let mut kg = KnowledgeGraph::new();
        assert!(kg.add_triple(Triple::new("A", "rel", "B")));
        assert!(!kg.add_triple(Triple::new("A", "rel", "B"))); // 閲嶅
        assert_eq!(kg.stats().num_triples, 1);
    }

    #[test]
    fn test_multiple_rules() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "parent_of", "B"));
        kg.add_triple(Triple::new("B", "parent_of", "C"));
        kg.add_triple(Triple::new("C", "parent_of", "D"));

        // 瑙勫垯1: grandparent
        kg.add_rule(InferenceRule::new(
            "grandparent",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("parent_of".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("parent_of".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("grandparent_of".into()), object: Some("?z".into()) },
            1.0,
        ));

        // 瑙勫垯2: great-grandparent (鍩轰簬 grandparent)
        kg.add_rule(InferenceRule::new(
            "great_grandparent",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("grandparent_of".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("parent_of".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("great_grandparent_of".into()), object: Some("?z".into()) },
            1.0,
        ));

        let derived = kg.forward_reason();
        assert!(derived >= 3); // A grandparent_of C, B grandparent_of D, A great_grandparent_of D

        // 楠岃瘉 A great_grandparent_of D
        let results = kg.query(&TriplePattern {
            subject: Some("A".into()),
            predicate: Some("great_grandparent_of".into()),
            object: Some("D".into()),
        });
        assert_eq!(results.len(), 1);
    }
}
