use super::*;



#[test]

fn nonexistent_path_rejected() {

    let err = validate_import_path("Z:/no/such/file.csv").unwrap_err();

    assert!(err.to_string().contains("invalid or nonexistent"), "{err}");

}



#[test]

fn tempdir_file_accepted() {

    // Windows 实锤：file canonicalize 产 \\?\ 前缀而 temp_dir() 原样短路径，

    // starts_with 不匹配——temp_dir 回退白名单在 Windows 需显式 PKS_IMPORT_DIR。

    // 锁语义：显式白名单内路径必过。

    let dir = tempfile::tempdir().unwrap();

    let p = dir.path().join("ok.csv");

    std::fs::write(&p, "a\n1\n").unwrap();

    // edition 2024: set_var/remove_var 为 unsafe（进程级 env 竞态）

    // 测试进程内串行使用安全

    // SAFETY: 测试进程内串行使用，进程级环境变量写入不会竞争；set_var 在 edition
    // 2024 下为 unsafe（全局 env 竞态），此处仅改测试专用变量 PKS_IMPORT_DIR。
    unsafe { std::env::set_var("PKS_IMPORT_DIR", dir.path()) };

    let r = validate_import_path(p.to_str().unwrap());

    // SAFETY: 测试进程内串行使用，进程级环境变量清除不会竞争；remove_var 在 edition
    // 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量 PKS_IMPORT_DIR。
    unsafe { std::env::remove_var("PKS_IMPORT_DIR") };

    assert!(r.is_ok(), "显式白名单内应过: {:?}", r.err());

}

