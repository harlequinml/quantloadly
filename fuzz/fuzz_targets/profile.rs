#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = ql_sign::provision::parse_verified_mobileprovision(data);
});
