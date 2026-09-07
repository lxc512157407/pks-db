//! Build script（Plan34 S5-批D 随迁自 root build.rs）：
//! Dashboard 静态资源嵌入清单生成。dist 真身在仓库根 dashboard/dist，
//! 本 crate 位于 crates/pks-mcp，路径相对上跳两级。

use std::env;
use std::path::PathBuf;

fn main() {
    gen_dashboard_manifest();
}

fn gen_dashboard_manifest() {
    // cargo 注入的环境变量，缺失 = 构建环境异常，构建期 fail-fast
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .unwrap_or_else(|_| "../..".to_string());
    let out_dir = PathBuf::from(
        env::var("OUT_DIR").unwrap_or_else(|_| {
            panic!("build.rs: OUT_DIR not set by cargo (must run under cargo build)")
        }),
    );
    let dist = PathBuf::from(&manifest_dir)
        .join("..")
        .join("..")
        .join("dashboard")
        .join("dist");

    println!("cargo:rerun-if-changed=../../dashboard/dist");
    println!("cargo:rerun-if-changed=../../dashboard/dist/assets");

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if dist.is_dir() {
        collect_dist_files(&dist, &dist, &mut files);
        files.sort();
    } else {
        println!(
            "cargo:warning=dashboard/dist 不存在——静态资源以空清单嵌入；\
             构建 Dashboard 后（dashboard/ 下 npm run build）重新 cargo build 即可嵌入"
        );
    }

    let mut code = String::from(
        "// 由 build.rs 生成的 Dashboard 静态资源清单（plan26 0.1）。请勿手改。\n\
         // (URL 路径, 文件字节) 对；URL 路径以 / 开头（如 /assets/index-AbC.js）。\n",
    );
    code.push_str("pub static DASHBOARD_FILES: &[(&str, &[u8])] = &[\n");
    for (url_path, fs_path) in &files {
        code.push_str(&format!(
            "    ({:?}, include_bytes!({:?}) as &[u8]),\n",
            url_path,
            fs_path.to_string_lossy()
        ));
    }
    code.push_str("];\n");
    if let Err(e) = std::fs::write(out_dir.join("dashboard_manifest.rs"), code) {
        // 写清单失败 = 后续 include! 必炸，构建期 fail-fast 并给出可诊断信息
        panic!("build.rs: failed to write dashboard manifest: {e}");
    }
}

/// 递归收集 dist 下全部文件，映射为 URL 路径（/ 开头，Windows 分隔符归一为 /）
fn collect_dist_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, PathBuf)>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_dist_files(root, &path, out);
        } else {
            // path 由 root 递归 join 产生，strip_prefix 恒成功；失败跳过该文件
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let url = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push((format!("/{url}"), path));
        }
    }
}
