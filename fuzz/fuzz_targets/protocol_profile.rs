#![no_main]
use ed25519_dalek::{Signer, SigningKey};
use libfuzzer_sys::fuzz_target;
use ql_apple::profile::ProtocolProfile;

// Signs each input with a fixed test key so the JSON, date and header checks
// behind the signature are exercised, then checks a raw envelope as well.
fuzz_target!(|data: &[u8]| {
    let key = SigningKey::from_bytes(&[7; 32]);
    let keys = [key.verifying_key()];
    let now = chrono::Utc::now();
    let signature = key.sign(data).to_bytes();
    let _ = ProtocolProfile::verify_signed_update(data, &signature, &keys, 0, now);
    let _ = ProtocolProfile::verify_envelope_with(data, &keys, 0, now);
});
