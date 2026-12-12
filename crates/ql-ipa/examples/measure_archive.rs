//! Compare staging costs on a single synthetic Demo.app/Assets.car payload.
//! Excludes transport, remote provisioning and signing.
use ql_ipa::archive::{StreamingIpaWriter, pack_ipa, unpack_ipa_safe};
use std::io::Read;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("expected standard or streaming")?;
    let source = PathBuf::from(args.next().ok_or("missing synthetic IPA")?);
    let dir = tempfile::tempdir()?;
    let work = dir.path().join("work");
    let app = unpack_ipa_safe(&source, &work)?;
    let asset = PathBuf::from("Assets.car");
    let input = std::fs::metadata(app.join(&asset))?.len();
    let (bytes, staged) = match mode.as_str() {
        "standard" => {
            let output = dir.path().join("out.ipa");
            pack_ipa(&work, &output)?;
            let mut file = std::fs::File::open(output)?;
            let mut buf = vec![0; 1024 * 1024];
            let mut n = 0;
            loop {
                let count = file.read(&mut buf)?;
                if count == 0 {
                    break;
                }
                n += count as u64;
            }
            (n, n)
        }
        "streaming" => {
            let mut writer = StreamingIpaWriter::new("Demo.app".into(), 1024 * 1024, |chunk| {
                std::hint::black_box(chunk);
                Ok(())
            })?;
            writer.write_static_files(&source, &app, &[asset])?;
            writer.write_remaining_bundle_files(&app)?;
            (writer.finish()?, 0)
        }
        _ => return Err("invalid mode".into()),
    };
    println!(
        "{mode}: {bytes} output bytes, {} temporary payload bytes",
        input + staged
    );
    Ok(())
}
