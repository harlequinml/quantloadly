#![allow(clippy::unwrap_used)]

use proptest::prelude::*;
use ql_ipa::archive::pack_ipa;

proptest! {
#[test]
fn failed_pack_preserves_existing_export_and_allows_retry(
    contents in proptest::collection::vec(any::<u8>(), 0..4096),
) {
    let fixture = tempfile::tempdir().unwrap();
    let staging = fixture.path().join("staging");
    let app = staging.join("Payload/Fixture.app");
    let output = fixture.path().join("existing.ipa");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("resource.txt"), &contents).unwrap();
    pack_ipa(&staging, &output).unwrap();
    let previous_export = std::fs::read(&output).unwrap();

    // Model a staging directory disappearing before the worker can read it.
    std::fs::remove_dir_all(&staging).unwrap();
    let error = pack_ipa(&staging, &output).unwrap_err();
    assert!(error.message.contains("walkdir error while packing IPA"));
    prop_assert_eq!(std::fs::read(&output).unwrap(), previous_export);

    std::fs::create_dir_all(&app).unwrap();
    let replacement = [b"replacement".as_slice(), &contents].concat();
    std::fs::write(app.join("resource.txt"), &replacement).unwrap();
    pack_ipa(&staging, &output).unwrap();
    let unpacked = fixture.path().join("unpacked");
    let app = ql_ipa::archive::unpack_ipa_safe(&output, &unpacked).unwrap();
    prop_assert_eq!(std::fs::read(app.join("resource.txt")).unwrap(), replacement);
}

#[test]
fn concurrent_packs_publish_one_complete_archive(
    first in proptest::collection::vec(any::<u8>(), 0..4096),
    second in proptest::collection::vec(any::<u8>(), 0..4096),
) {
    let fixture = tempfile::tempdir().unwrap();
    let output = fixture.path().join("shared.ipa");
    let mut staging = Vec::new();
    for content in [&first, &second] {
        let root = fixture.path().join(format!("staging-{}", staging.len()));
        let app = root.join("Payload/Fixture.app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("resource.txt"), content).unwrap();
        staging.push(root);
    }

    std::thread::scope(|scope| {
        for root in &staging {
            scope.spawn(|| pack_ipa(root, &output).unwrap());
        }
    });

    let unpacked = fixture.path().join("unpacked");
    let app = ql_ipa::archive::unpack_ipa_safe(&output, &unpacked).unwrap();
    let payload = std::fs::read(app.join("resource.txt")).unwrap();
    prop_assert!(payload == first || payload == second);
}
}
