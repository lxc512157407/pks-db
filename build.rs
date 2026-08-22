//! Build script: GLSL → SPIR-V 编译（gpu feature 启用时）
//!
//! 使用 naga（纯 Rust）编译 compute shader，无需 Vulkan SDK 或 C++ 编译器。
//! 修复：2026-06-29 - 确保着色器修改后重新编译

use std::env;
use std::path::PathBuf;

fn main() {
    // shader 清单提前定义，供 rerun-if-changed 声明与编译循环复用
    let shaders = [
        "distance_l2.comp",
        "distance_cosine.comp",
        "topk.comp",
        "scan_filter.comp",
        "batch_insert.comp",
        "reduce.comp",
        "sm2_scalar_mul.comp",
        "sm9_scalar_mul.comp",
        "sm3_hash.comp",
    ];

    // 修复：cargo rerun-if-changed=shaders/ 只监听目录 entry 变化（增删文件），
    //       不监听目录内文件内容修改。必须逐文件声明，否则改 .comp 不触发重编译。
    println!("cargo:rerun-if-changed=build.rs");
    for shader_name in &shaders {
        println!("cargo:rerun-if-changed=shaders/{}", shader_name);
    }
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_GPU");

    if env::var("CARGO_FEATURE_GPU").is_ok() {
        let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let shaders_dir = PathBuf::from(&manifest_dir).join("shaders");

        for shader_name in &shaders {
            let glsl_path = shaders_dir.join(shader_name);
            let spv_name = shader_name.replace(".comp", ".spv");
            let spv_path = out_dir.join(&spv_name);

            if glsl_path.exists() {
                compile_glsl_to_spirv(&glsl_path, &spv_path);
                eprintln!(
                    "[build] GPU shader compiled: {} -> {}",
                    shader_name, spv_name
                );
            }
        }
    }

    // Plan 26 0.1：Dashboard 静态资源嵌入清单。
    // dashboard/dist 存在 → 递归枚举生成 include_bytes! 清单（Vite hash 文件名
    // 每次构建不同，不能硬编码）；缺失 → 空清单 + warning（fresh clone 不破编译，
    // 运行时 / 返回引导 JSON）。嵌入 vs 运行时读盘：单二进制分发形态不需要
    // 前端目录随行，include_bytes! 是零依赖方案。
    gen_dashboard_manifest();
}

fn gen_dashboard_manifest() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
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
        .expect("write dashboard_manifest.rs failed");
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

fn compile_glsl_to_spirv(glsl_path: &std::path::Path, spv_path: &std::path::Path) {
    let glsl_source = std::fs::read_to_string(glsl_path).expect("Failed to read GLSL shader");

    let mut parser = naga::front::glsl::Frontend::default();
    let module = parser
        .parse(
            &naga::front::glsl::Options {
                stage: naga::ShaderStage::Compute,
                defines: Default::default(),
            },
            &glsl_source,
        )
        .expect("Failed to parse GLSL shader");

    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("Failed to validate shader module");

    let spv = naga::back::spv::write_vec(
        &module,
        &info,
        &naga::back::spv::Options {
            lang_version: (1, 0),
            flags: naga::back::spv::WriterFlags::empty(),
            ..Default::default()
        },
        None,
    )
    .expect("Failed to generate SPIR-V");

    let spv_bytes: Vec<u8> = spv.iter().flat_map(|&w| w.to_le_bytes()).collect();
    std::fs::write(spv_path, &spv_bytes).expect("Failed to write SPIR-V file");
}
