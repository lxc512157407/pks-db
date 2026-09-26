use super::*;



struct NoopProbe;

impl PksHook for NoopProbe {}



#[test]

fn default_hook_is_noop() {

    // 全默认实现的钩子：所有挂载点可安全调用（noop 契约）

    let h = NoopProbe;

    assert_eq!(h.name(), "anon", "默认名 anon");

}



#[test]

fn registry_register_and_len() {

    use std::sync::Arc;

    let r = HookRegistry::new();

    assert_eq!(r.len(), 0, "空注册表");

    r.register(Arc::new(NoopProbe));

    assert_eq!(r.len(), 1, "注册后 1");

}

