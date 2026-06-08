/// Build script: GLSL → SPIR-V 编译（gpu feature 启用时）
///
/// 使用 naga（纯 Rust）编译 compute shader，无需 Vulkan SDK 或 C++ 编译器。

use std::env;
use std::path::PathBuf;

fn main() {
    if env::var("CARGO_FEATURE_GPU").is_ok() {
        let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let glsl_path = PathBuf::from(&manifest_dir).join("shaders/distance_l2.comp");
        let spv_path = out_dir.join("distance_l2.spv");

        compile_glsl_to_spirv(&glsl_path, &spv_path);

        println!("cargo:warning=GPU shader compiled: {}", spv_path.display());
    }

    println!("cargo:rerun-if-changed=shaders/distance_l2.comp");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_GPU");
}

fn compile_glsl_to_spirv(glsl_path: &std::path::Path, spv_path: &std::path::Path) {
    let glsl_source = std::fs::read_to_string(glsl_path)
        .expect("Failed to read GLSL shader");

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
        naga::valid::Capabilities::PUSH_CONSTANT,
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
