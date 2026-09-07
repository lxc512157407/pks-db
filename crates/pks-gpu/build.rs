//! Build script: GLSL -> SPIR-V 编译（gpu feature 启用时）
//!
//! Plan34 S2-1 随迁自根包 build.rs（dashboard 清单段留根包）。
//! 使用 naga（纯 Rust）编译 compute shader，无需 Vulkan SDK 或 C++ 编译器。

use std::env;
use std::path::PathBuf;
use std::process;

fn main() {
    if let Err(e) = run() {
        eprintln!("[build] GPU shader compilation failed: {e}");
        process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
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

    println!("cargo:rerun-if-changed=build.rs");
    for shader_name in &shaders {
        println!("cargo:rerun-if-changed=shaders/{}", shader_name);
    }
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_GPU");

    if env::var("CARGO_FEATURE_GPU").is_ok() {
        let manifest_dir = env::var("CARGO_MANIFEST_DIR")?;
        let out_dir = PathBuf::from(env::var("OUT_DIR")?);
        let shaders_dir = PathBuf::from(&manifest_dir).join("shaders");

        for shader_name in &shaders {
            let glsl_path = shaders_dir.join(shader_name);
            let spv_name = shader_name.replace(".comp", ".spv");
            let spv_path = out_dir.join(&spv_name);

            if glsl_path.exists() {
                compile_glsl_to_spirv(&glsl_path, &spv_path)?;
                eprintln!(
                    "[build] GPU shader compiled: {} -> {}",
                    shader_name, spv_name
                );
            }
        }
    }
    Ok(())
}

fn compile_glsl_to_spirv(
    glsl_path: &std::path::Path,
    spv_path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let glsl_source = std::fs::read_to_string(glsl_path)
        .map_err(|e| format!("failed to read GLSL shader {glsl_path:?}: {e}"))?;

    let mut parser = naga::front::glsl::Frontend::default();
    let module = parser
        .parse(
            &naga::front::glsl::Options {
                stage: naga::ShaderStage::Compute,
                defines: Default::default(),
            },
            &glsl_source,
        )
        .map_err(|errors| format!("failed to parse GLSL shader {glsl_path:?}: {errors:?}"))?;

    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|e| format!("failed to validate shader module {glsl_path:?}: {e:?}"))?;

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
    .map_err(|e| format!("failed to generate SPIR-V for {glsl_path:?}: {e:?}"))?;

    let spv_bytes: Vec<u8> = spv.iter().flat_map(|&w| w.to_le_bytes()).collect();
    std::fs::write(spv_path, &spv_bytes)
        .map_err(|e| format!("failed to write SPIR-V file {spv_path:?}: {e}"))?;
    Ok(())
}
