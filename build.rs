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
