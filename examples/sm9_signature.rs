use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Session, Sm9Signature, Sm9UserKey};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let master = Sm9MasterKey::generate()?;
    println!("Master public key generated");

    let user_key: Sm9UserKey = master.generate_user_key(b"alice@example.com")?;
    println!("User key generated for: alice@example.com");

    let message = b"Hello, PKS-DB SM9 Signature!";

    let signature = Sm9Signature::sign(&user_key, message)?;
    println!("Signature generated");

    let mut session = Sm9Session::new(&master);
    let is_valid = session.verify(b"alice@example.com", message, &signature);

    if is_valid {
        println!("✅ Signature verification PASSED");
    } else {
        println!("❌ Signature verification FAILED");
        std::process::exit(1);
    }

    let ks_hex = "000130E78459D78545CB54C587E02CF480CE0B66340F319F348A1D5B1F2DC5F4";
    let ks_bytes: Vec<u8> = (0..ks_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&ks_hex[i..i + 2], 16).unwrap())
        .collect();
    let master_from_ks = Sm9MasterKey::from_private_key(&ks_bytes)?;
    let alice_key: Sm9UserKey = master_from_ks.generate_user_key(b"Alice")?;

    let alice_message = b"Chinese IBS standard";
    let alice_sig = Sm9Signature::sign(&alice_key, alice_message)?;

    let mut alice_session = Sm9Session::new(&master_from_ks);
    let alice_valid = alice_session.verify(b"Alice", alice_message, &alice_sig);

    if alice_valid {
        println!("✅ Alice signature verification PASSED (gm-sm9 reference vector)");
    } else {
        println!("❌ Alice signature verification FAILED");
        std::process::exit(1);
    }

    Ok(())
}
