//! Windows ML execution provider catalog: the flat C API of `Microsoft.Windows.AI.MachineLearning.dll`
//! (`include/WinMLEpCatalog.h` in the `NuGet` package `Microsoft.Windows.AI.MachineLearning` 2.5.96), loaded from the
//! runtime directory. On Windows 11 24H2+ it lists certified vendor EPs (NVIDIA, Intel, AMD, Qualcomm);
//! `WinMLEpEnsureReady` installs one that is not present yet, which may download it from Microsoft.
//! Older Windows, a missing DLL or any failure yields no libraries, and the caller uses `DirectML` or CPU.
//!
//! Only called when the GPU setting is on. Untested on real hardware.

#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};

use super::TryOnce;

const LIBRARY: &str = "Microsoft.Windows.AI.MachineLearning.dll";

/// `WinMLEpReadyState_Ready`.
const READY: i32 = 0;
/// `WinMLEpCertification_Certified`.
const CERTIFIED: i32 = 1;

type Handle = *mut c_void;

/// `WinMLEpInfo`.
#[repr(C)]
struct EpInfo {
    name: *const c_char,
    version: *const c_char,
    package_family_name: *const c_char,
    library_path: *const c_char,
    package_root_path: *const c_char,
    ready_state: i32,
    certification: i32,
}

type EnumCallback = unsafe extern "system" fn(Handle, *const EpInfo, *mut c_void) -> i32;
type CatalogCreate = unsafe extern "system" fn(*mut Handle) -> i32;
type CatalogRelease = unsafe extern "system" fn(Handle);
type CatalogEnum = unsafe extern "system" fn(Handle, EnumCallback, *mut c_void) -> i32;
type EnsureReady = unsafe extern "system" fn(Handle) -> i32;
type LibraryPathSize = unsafe extern "system" fn(Handle, *mut usize) -> i32;
type LibraryPath = unsafe extern "system" fn(Handle, usize, *mut c_char, *mut usize) -> i32;

struct Found {
    handle: Handle,
    name: String,
    ready_state: i32,
}

/// Collects certified providers; returns TRUE to continue the enumeration.
unsafe extern "system" fn collect(ep: Handle, info: *const EpInfo, context: *mut c_void) -> i32 {
    // SAFETY: `context` is the `Vec<Found>` passed by `catalog_libraries`, alive for the whole call;
    // `info` and its strings are valid for the duration of this callback.
    let found = unsafe { &mut *context.cast::<Vec<Found>>() };
    if let Some(info) = unsafe { info.as_ref() }
        && info.certification == CERTIFIED
        && !info.name.is_null()
    {
        let name = unsafe { CStr::from_ptr(info.name) }
            .to_string_lossy()
            .into_owned();
        found.push(Found {
            handle: ep,
            name,
            ready_state: info.ready_state,
        });
    }
    1
}

fn check(hresult: i32, call: &str) -> Result<(), String> {
    if hresult < 0 {
        Err(format!("{call} failed: HRESULT {hresult:#010x}"))
    } else {
        Ok(())
    }
}

/// A DLL load failure leaves discovery available for the next GPU session request.
pub fn certified_provider_libraries(runtime_dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    static LIB: TryOnce<libloading::Library> = TryOnce::new();
    let dll = runtime_dir.join(LIBRARY);
    // Keep one owning reference: an observed thread-pool callback executed after unload.
    // SAFETY: load the deployment's WinML catalog from the runtime directory.
    let library = LIB.get_or_try_init(|| unsafe {
        libloading::Library::new(&dll)
            .map_err(|e| format!("loading {}: {e}", crate::redact::redact_fs_path(&dll)))
    })?;
    Ok(match catalog_libraries(library) {
        Ok(libraries) => libraries,
        Err(error) => {
            tracing::info!(%error, "Windows ML execution provider catalog unavailable; using DirectML or CPU");
            Vec::new()
        }
    })
}

fn catalog_libraries(library: &libloading::Library) -> Result<Vec<(String, PathBuf)>, String> {
    // SAFETY: the pinned Microsoft DLL from our runtime directory; the symbol types match the header.
    unsafe {
        let symbol_error = |e: libloading::Error| e.to_string();
        let create = library
            .get::<CatalogCreate>(b"WinMLEpCatalogCreate\0")
            .map_err(symbol_error)?;
        let release = library
            .get::<CatalogRelease>(b"WinMLEpCatalogRelease\0")
            .map_err(symbol_error)?;
        let enumerate = library
            .get::<CatalogEnum>(b"WinMLEpCatalogEnumProviders\0")
            .map_err(symbol_error)?;
        let ensure_ready = library
            .get::<EnsureReady>(b"WinMLEpEnsureReady\0")
            .map_err(symbol_error)?;
        let path_size = library
            .get::<LibraryPathSize>(b"WinMLEpGetLibraryPathSize\0")
            .map_err(symbol_error)?;
        let path = library
            .get::<LibraryPath>(b"WinMLEpGetLibraryPath\0")
            .map_err(symbol_error)?;

        let mut catalog: Handle = std::ptr::null_mut();
        check(create(&raw mut catalog), "WinMLEpCatalogCreate")?;
        let mut found: Vec<Found> = Vec::new();
        let listed = check(
            enumerate(catalog, collect, (&raw mut found).cast()),
            "WinMLEpCatalogEnumProviders",
        );
        let mut libraries = Vec::new();
        if listed.is_ok() {
            for ep in &found {
                if ep.ready_state != READY {
                    tracing::info!(ep = %ep.name, "preparing Windows ML execution provider (may download)");
                    if let Err(error) = check(ensure_ready(ep.handle), "WinMLEpEnsureReady") {
                        tracing::warn!(ep = %ep.name, %error, "Windows ML execution provider not ready");
                        continue;
                    }
                }
                let mut size = 0usize;
                let mut used = 0usize;
                let library_path = check(
                    path_size(ep.handle, &raw mut size),
                    "WinMLEpGetLibraryPathSize",
                )
                .and_then(|()| {
                    let mut buffer = vec![0u8; size + 1];
                    check(
                        path(
                            ep.handle,
                            buffer.len(),
                            buffer.as_mut_ptr().cast(),
                            &raw mut used,
                        ),
                        "WinMLEpGetLibraryPath",
                    )?;
                    buffer.truncate(used.min(buffer.len()));
                    while buffer.last() == Some(&0) {
                        buffer.pop();
                    }
                    Ok(PathBuf::from(String::from_utf8_lossy(&buffer).into_owned()))
                });
                match library_path {
                    Ok(library_path) => libraries.push((ep.name.clone(), library_path)),
                    Err(error) => {
                        tracing::warn!(ep = %ep.name, %error, "Windows ML execution provider has no library");
                    }
                }
            }
        }
        release(catalog);
        listed.map(|()| libraries)
    }
}
