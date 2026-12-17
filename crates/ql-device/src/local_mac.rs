//! Isolated Apple Silicon local Mac target support (`libMobileGestalt` UDID & `.app/Wrapper/`).

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use ql_types::{ErrorCode, QlError};

/// Process-wide cache: `MGCopyAnswer` opens and closes `libMobileGestalt` on every
/// call, and the local Mac UDID never changes for the lifetime of the process.
static LOCAL_MAC_UDID: OnceLock<Option<String>> = OnceLock::new();

/// Retrieves the local Apple Silicon Mac UDID via `libMobileGestalt` (`MGCopyAnswer("UniqueDeviceID")`).
pub fn local_mac_udid() -> Option<String> {
    LOCAL_MAC_UDID.get_or_init(query_local_mac_udid).clone()
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[allow(unsafe_code)]
fn query_local_mac_udid() -> Option<String> {
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFStringGetCStringPtr(string: *const c_void, encoding: u32) -> *const c_char;
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFRelease(cf: *const c_void);
    }

    type MgCopyAnswerFn = unsafe extern "C" fn(*const c_void) -> *const c_void;

    let lib_path = CString::new("/usr/lib/libMobileGestalt.dylib").ok()?;
    let sym_name = CString::new("MGCopyAnswer").ok()?;
    let key_cstr = CString::new("UniqueDeviceID").ok()?;

    unsafe {
        let handle = libc::dlopen(lib_path.as_ptr(), libc::RTLD_LAZY);
        if handle.is_null() {
            return None;
        }
        let sym = libc::dlsym(handle, sym_name.as_ptr());
        if sym.is_null() {
            libc::dlclose(handle);
            return None;
        }
        let mg_copy_answer = std::mem::transmute::<*mut c_void, MgCopyAnswerFn>(sym);
        let key_cf = CFStringCreateWithCString(std::ptr::null(), key_cstr.as_ptr(), UTF8);
        if key_cf.is_null() {
            libc::dlclose(handle);
            return None;
        }
        let answer_cf = mg_copy_answer(key_cf);
        CFRelease(key_cf);
        if answer_cf.is_null() {
            libc::dlclose(handle);
            return None;
        }

        let result = if CFGetTypeID(answer_cf) != CFStringGetTypeID() {
            None
        } else {
            let ptr = CFStringGetCStringPtr(answer_cf, UTF8);
            if !ptr.is_null() {
                Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
            } else {
                let mut buf = [0 as c_char; 256];
                (CFStringGetCString(answer_cf, buf.as_mut_ptr(), buf.len() as isize, UTF8) != 0)
                    .then(|| CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
            }
        };

        CFRelease(answer_cf);
        libc::dlclose(handle);
        result
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn query_local_mac_udid() -> Option<String> {
    None
}

/// Lists wrapped iOS apps installed under `apps_dir` (e.g. `/Applications/<App>.app/Wrapper/<App>.app`).
#[must_use]
pub fn list_wrapped_ios_apps(apps_dir: &Path) -> Vec<crate::InstalledAppInfo> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(apps_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let outer = entry.path();
        if outer.extension().and_then(|e| e.to_str()) != Some("app") {
            continue;
        }
        let wrapper = outer.join("Wrapper");
        let Ok(wrapper_entries) = std::fs::read_dir(&wrapper) else {
            continue;
        };
        for inner_entry in wrapper_entries.flatten() {
            let inner = inner_entry.path();
            if inner.extension().and_then(|e| e.to_str()) != Some("app") {
                continue;
            }
            let info_plist = inner.join("Info.plist");
            if let Ok(plist::Value::Dictionary(dict)) = plist::Value::from_file(&info_plist) {
                let bundle_id = dict
                    .get("CFBundleIdentifier")
                    .and_then(plist::Value::as_string)
                    .unwrap_or_default()
                    .to_owned();
                if bundle_id.is_empty() {
                    continue;
                }
                let name = dict
                    .get("CFBundleDisplayName")
                    .or_else(|| dict.get("CFBundleName"))
                    .and_then(plist::Value::as_string)
                    .unwrap_or(&bundle_id)
                    .to_owned();
                let version = dict
                    .get("CFBundleShortVersionString")
                    .and_then(plist::Value::as_string)
                    .map(str::to_owned);
                out.push(crate::InstalledAppInfo {
                    bundle_id,
                    name,
                    version,
                });
            }
        }
    }
    out
}

/// Wraps a signed iOS `.app` bundle into `<install_dir>/<App>.app/Wrapper/<App>.app`
/// with a relative `WrappedBundle -> Wrapper/<App>.app` symlink for Apple Silicon macOS.
pub fn install_wrapped_ios_app(
    signed_app_dir: &Path,
    install_dir: &Path,
) -> Result<PathBuf, QlError> {
    let app_name = signed_app_dir
        .file_name()
        .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "app"))
        .ok_or_else(|| QlError::new(ErrorCode::IpaUnsupportedBundle, "invalid .app path", false))?;
    if !std::fs::symlink_metadata(signed_app_dir)
        .map_err(install_error)?
        .is_dir()
    {
        return Err(install_error("the source app must be a directory"));
    }
    let source = signed_app_dir.canonicalize().map_err(install_error)?;
    std::fs::create_dir_all(install_dir).map_err(install_error)?;

    // Serialize validation and publication between Quantloadly processes.
    let install_lock = std::fs::File::open(install_dir).map_err(install_error)?;
    install_lock.lock().map_err(install_error)?;

    let outer_app = install_dir.join(app_name);
    let relative_inner = PathBuf::from("Wrapper").join(app_name);
    let replace = match std::fs::symlink_metadata(&outer_app) {
        Ok(metadata) => {
            if !metadata.is_dir() || !matches_existing_wrapper(&outer_app, &relative_inner, &source)
            {
                return Err(install_error(
                    "an app already exists at this destination with a different identity or layout",
                ));
            }
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(install_error(error)),
    };

    let stage = tempfile::tempdir_in(install_dir).map_err(install_error)?;
    let staged_app = stage.path().join(app_name);
    copy_dir_recursive(&source, &source, &staged_app.join(&relative_inner))?;
    std::os::unix::fs::symlink(&relative_inner, staged_app.join("WrappedBundle"))
        .map_err(install_error)?;
    publish_wrapper(&staged_app, &outer_app, replace).map_err(install_error)?;
    Ok(outer_app)
}

fn matches_existing_wrapper(outer: &Path, relative_inner: &Path, source: &Path) -> bool {
    let inner = outer.join(relative_inner);
    let is_dir = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    if !is_dir(&outer.join("Wrapper"))
        || !is_dir(&inner)
        || std::fs::symlink_metadata(outer.join("Contents")).is_ok()
        || std::fs::read_link(outer.join("WrappedBundle"))
            .ok()
            .as_deref()
            != Some(relative_inner)
    {
        return false;
    }

    let bundle_id = |app: &Path| {
        let path = app.join("Info.plist");
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let value = plist::Value::from_file(path).ok()?;
        let id = value
            .as_dictionary()?
            .get("CFBundleIdentifier")?
            .as_string()?;
        (!id.is_empty()).then(|| id.to_owned())
    };
    bundle_id(source).is_some_and(|id| bundle_id(&inner).as_deref() == Some(id.as_str()))
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn publish_wrapper(staged: &Path, destination: &Path, replace: bool) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let staged = CString::new(staged.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    let flags = if replace {
        libc::RENAME_SWAP
    } else {
        libc::RENAME_EXCL
    };
    // Both NUL-terminated paths live for the duration of the call and share a volume.
    if unsafe { libc::renamex_np(staged.as_ptr(), destination.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
fn publish_wrapper(_staged: &Path, _destination: &Path, _replace: bool) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "installing a wrapped app requires macOS",
    ))
}

fn copy_dir_recursive(root: &Path, src: &Path, dst: &Path) -> Result<(), QlError> {
    std::fs::create_dir_all(dst).map_err(install_error)?;
    for entry in std::fs::read_dir(src).map_err(install_error)? {
        let entry = entry.map_err(install_error)?;
        let ty = entry.file_type().map_err(install_error)?;
        let path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(root, &path, &dst_path)?;
        } else if ty.is_symlink() {
            let target = std::fs::read_link(&path).map_err(install_error)?;
            let mut depth = src
                .strip_prefix(root)
                .map_err(install_error)?
                .components()
                .count();
            for part in target.components() {
                match part {
                    Component::Normal(_) => depth += 1,
                    Component::CurDir => {}
                    Component::ParentDir if depth > 0 => depth -= 1,
                    _ => return Err(install_error("a bundle symlink points outside its app")),
                }
            }
            if !path
                .canonicalize()
                .map_err(install_error)?
                .starts_with(root)
            {
                return Err(install_error("a bundle symlink points outside its app"));
            }
            std::os::unix::fs::symlink(target, &dst_path).map_err(install_error)?;
        } else if ty.is_file() {
            std::fs::copy(path, &dst_path).map_err(install_error)?;
        } else {
            return Err(install_error("unsupported file type in the app bundle"));
        }
    }
    Ok(())
}

fn install_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::DeviceInstallFailed,
        format!("Local Mac install failed: {error}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn local_mac_udid_returns_valid_format_on_apple_silicon() {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            let udid = local_mac_udid().expect("expected MobileGestalt UDID on Apple Silicon");
            assert!(udid.len() >= 24);
        }
    }

    #[test]
    fn install_wrapped_ios_app_creates_wrapper_and_symlink() {
        let tmp = std::env::temp_dir().join(format!("ql-mac-wrap-{}", std::process::id()));
        let src_app = tmp.join("src/Demo.app");
        let dst_apps = tmp.join("Applications");
        std::fs::create_dir_all(&src_app).unwrap();
        std::fs::write(src_app.join("Info.plist"), b"<plist/>").unwrap();

        let installed = install_wrapped_ios_app(&src_app, &dst_apps).unwrap();
        assert!(installed.join("Wrapper/Demo.app/Info.plist").exists());
        let link = std::fs::read_link(installed.join("WrappedBundle")).unwrap();
        assert_eq!(link, PathBuf::from("Wrapper/Demo.app"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
    #[test]
    fn preserves_native_app_and_replaces_matching_wrapped_app() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("Payload/Demo.app");
        let apps = temp.path().join("Applications");
        let existing = apps.join("Demo.app");
        std::fs::create_dir_all(&source).unwrap();
        let mut metadata = plist::Dictionary::new();
        metadata.insert("CFBundleIdentifier".into(), "com.example.demo".into());
        plist::Value::Dictionary(metadata)
            .to_file_xml(source.join("Info.plist"))
            .unwrap();
        std::fs::write(source.join("Asset"), b"v1").unwrap();
        std::fs::create_dir_all(existing.join("Contents")).unwrap();
        let native_asset = existing.join("Contents/Sentinel");
        std::fs::write(&native_asset, b"native fixture").unwrap();

        assert!(install_wrapped_ios_app(&source, &apps).is_err());
        assert_eq!(std::fs::read(native_asset).unwrap(), b"native fixture");

        std::fs::rename(&existing, apps.join("Native.app")).unwrap();
        install_wrapped_ios_app(&source, &apps).unwrap();
        std::fs::write(source.join("Asset"), b"v2").unwrap();
        std::os::unix::fs::symlink("Asset", source.join("Alias")).unwrap();
        install_wrapped_ios_app(&source, &apps).unwrap();
        let installed_asset = existing.join("Wrapper/Demo.app/Alias");
        assert_eq!(std::fs::read(installed_asset).unwrap(), b"v2");

        std::os::unix::fs::symlink(temp.path(), source.join("Outside")).unwrap();
        assert!(install_wrapped_ios_app(&source, &apps).is_err());
        assert_eq!(
            std::fs::read(existing.join("Wrapper/Demo.app/Asset")).unwrap(),
            b"v2"
        );
    }
}
