fn main() {
    let key1 = 100i64;
    let key2 = 200i64;
    let key3 = 300i64;
    let bytes1 = key1.to_be_bytes();
    let bytes2 = key2.to_be_bytes();
    let bytes3 = key3.to_be_bytes();
    println!("key1 (100): {:?}", bytes1);
    println!("key2 (200): {:?}", bytes2);
    println!("key3 (300): {:?}", bytes3);
    for i in 0..8 {
        println!(
            "depth {}: 100={} 200={} 300={} same(100,200)={} same(100,300)={}",
            i, bytes1[i], bytes2[i], bytes3[i],
            bytes1[i] == bytes2[i],
            bytes1[i] == bytes3[i]
        );
    }
}
