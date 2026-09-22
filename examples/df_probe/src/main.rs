use datafusion::prelude::*;
use datafusion::logical_expr::ScalarUDF;
use std::sync::Arc;

fn main() {
    let ctx = SessionContext::new();
    let funcs: Vec<Arc<ScalarUDF>> = ctx.state().scalar_functions().values().cloned().collect();
    let names: Vec<String> = funcs.iter().map(|f| f.name().to_string()).collect();
    
    for target in ["strpos", "position", "mod", "locate", "truncate", "datediff", "timediff", "if", "makedate", "etag"] {
        if names.iter().any(|n| n.eq_ignore_ascii_case(target)) {
            println!("{} found", target);
        } else {
            println!("{} NOT found", target);
        }
    }
}
