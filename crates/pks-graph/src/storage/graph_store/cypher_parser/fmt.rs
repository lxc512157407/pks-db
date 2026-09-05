use crate::storage::graph_store::pattern::MatchResult;

pub fn format_results(results: &[MatchResult], returns: &[String]) -> String {
    if results.is_empty() {
        return "(no results)".to_string();
    }

    let mut output = String::new();

    // 表头
    output.push_str(&returns.join(" | "));
    output.push('\n');
    output.push_str(&"-".repeat(returns.len() * 12).chars().collect::<String>());
    output.push('\n');

    // 行
    for row in results {
        let values: Vec<String> = returns
            .iter()
            .map(|r| {
                // r = "var" 或 "var.prop"
                let var = r.split('.').next().unwrap_or(r);
                row.get(var).unwrap_or("").to_string()
            })
            .collect();
        output.push_str(&values.join(" | "));
        output.push('\n');
    }

    output
}
