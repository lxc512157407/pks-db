//! Build script: GPU shader 编译已随 pks-gpu 迁出（Plan34 S2-1）。
//! 本文件仅保留 Dashboard 静态资源嵌入清单生成。

use std::env;
use std::path::PathBuf;

fn main() {
    gen_dashboard_manifest();
}

fn gen_dashboard_manifest() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR must be set by cargo");
    let out_dir = PathBuf::from(
        env::var("OUT_DIR").expect("OUT_DIR must be set by cargo")
    );
    let dist = PathBuf::from(&manifest_dir).join("dashboard").join("dist");

    println!("cargo:rerun-if-changed=dashboard/dist");
    println!("cargo:rerun-if-changed=dashboard/dist/assets");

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
    std::fs::write(out_dir.join("dashboard_manifest.rs"), code)
        .expect("写入 dashboard_manifest.rs 失败：确保有写权限");
    eprintln!("[build] dashboard manifest: {} files embedded", files.len());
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
            let rel = path
                .strip_prefix(root)
                .expect("collect path must be under root");
            let url = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push((format!("/{url}"), path));
        }
    }
}

