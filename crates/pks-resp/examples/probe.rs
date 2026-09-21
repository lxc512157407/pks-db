fn main() {
    let engine = pks_bitcask::bitcask::engine::PksEngine::open_ephemeral().unwrap();
    match engine.get("resp", b"newkey") {
        Ok(None) => println!("get Ok(None) - this is the expected path"),
        Ok(Some(_)) => println!("get Ok(Some) - unexpected"),
        Err(e) => println!("get Err: {:?}", e),
    }
}
