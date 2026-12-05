use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use vello::AaConfig;
use wgpu::{Adapter, AdapterInfo, Device, Features, PipelineCache, PipelineCacheDescriptor};

const DISABLE_ENV_VAR: &str = "PAGEFRAME_DISABLE_PIPELINE_CACHE";
const MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) struct PersistentPipelineCache {
    cache: PipelineCache,
    path: PathBuf,
    loaded_bytes: Option<Vec<u8>>,
}

impl PersistentPipelineCache {
    pub(crate) fn load(device: &Device, adapter: &Adapter, aa_config: AaConfig) -> Option<Self> {
        if !device.features().contains(Features::PIPELINE_CACHE) {
            return None;
        }
        if is_disabled_from_env() {
            return None;
        }
        let cache_dir = cache_directory()?;
        let adapter_info = adapter.get_info();
        let filename = cache_filename(&adapter_info, env!("CARGO_PKG_VERSION"), aa_config);
        let path = cache_dir.join(filename);
        let loaded_bytes = read_bounded(&path, MAX_CACHE_BYTES);

        // SAFETY: `fallback: true` instructs wgpu to validate the cache header and
        // silently fall back to an empty pipeline cache if the data is corrupt,
        // truncated, from a different wgpu version, or incompatible with the driver.
        // The cache filename is also keyed on adapter backend/vendor/device/driver,
        // crate version, and antialiasing config.
        let cache = unsafe {
            device.create_pipeline_cache(&PipelineCacheDescriptor {
                label: Some("anyrender_vello persistent pipeline cache"),
                data: loaded_bytes.as_deref(),
                fallback: true,
            })
        };

        Some(Self {
            cache,
            path,
            loaded_bytes,
        })
    }

    pub(crate) fn cache(&self) -> &PipelineCache {
        &self.cache
    }

    pub(crate) fn save(&self) {
        let Some(bytes) = self.cache.get_data() else {
            return;
        };
        if bytes.is_empty() || self.loaded_bytes.as_deref() == Some(bytes.as_slice()) {
            return;
        }
        if let Err(error) = write_atomic(&self.path, &bytes) {
            tracing::debug!(path = %self.path.display(), %error, "failed to persist wgpu pipeline cache");
        }
    }
}

fn is_disabled_from_env() -> bool {
    is_disabled_value(env::var(DISABLE_ENV_VAR).ok().as_deref())
}

fn is_disabled_value(value: Option<&str>) -> bool {
    matches!(value, Some("1"))
}

fn cache_directory() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let local_app_data = env::var_os("LOCALAPPDATA")?;
        if local_app_data.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(local_app_data)
                .join("Pageframe")
                .join("pipeline-cache"),
        )
    }

    #[cfg(target_os = "macos")]
    {
        let home = env::var_os("HOME")?;
        if home.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("Pageframe")
                .join("pipeline-cache"),
        )
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = env::var_os("XDG_CACHE_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("pageframe").join("pipeline-cache"));
        }
        let home = env::var_os("HOME")?;
        if home.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(home)
                .join(".cache")
                .join("pageframe")
                .join("pipeline-cache"),
        )
    }
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn fnv1a_field(hash: u64, bytes: &[u8]) -> u64 {
    let hash = fnv1a_update(hash, bytes);
    fnv1a_update(hash, &[0xff])
}

fn sanitize_ascii(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if cleaned.is_empty() {
        String::from("unknown")
    } else {
        cleaned
    }
}

fn aa_config_name(aa_config: AaConfig) -> &'static str {
    match aa_config {
        AaConfig::Area => "area",
        AaConfig::Msaa8 => "msaa8",
        AaConfig::Msaa16 => "msaa16",
    }
}

fn cache_filename(adapter_info: &AdapterInfo, pkg_version: &str, aa_config: AaConfig) -> String {
    let backend = sanitize_ascii(&format!("{:?}", adapter_info.backend));
    let aa_name = aa_config_name(aa_config);

    let mut hash = FNV_OFFSET_BASIS;
    hash = fnv1a_field(hash, backend.as_bytes());
    hash = fnv1a_field(hash, &adapter_info.vendor.to_le_bytes());
    hash = fnv1a_field(hash, &adapter_info.device.to_le_bytes());
    hash = fnv1a_field(hash, adapter_info.driver.as_bytes());
    hash = fnv1a_field(hash, adapter_info.driver_info.as_bytes());
    hash = fnv1a_field(hash, pkg_version.as_bytes());
    hash = fnv1a_field(hash, aa_name.as_bytes());

    format!(
        "vello-{backend}-{:04x}-{:04x}-{aa_name}-{hash:016x}.bin",
        adapter_info.vendor, adapter_info.device
    )
}

fn read_bounded(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    let len = u64::try_from(bytes.len()).ok()?;
    if len == 0 || len > max_bytes {
        return None;
    }
    Some(bytes)
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("pipeline cache path has no parent directory"))?;
    fs::create_dir_all(parent)?;

    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("pipeline_cache");
    let temp_path = parent.join(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

    if let Err(write_err) = fs::write(&temp_path, data) {
        let _ = fs::remove_file(&temp_path);
        return Err(write_err);
    }

    if let Err(rename_err) = fs::rename(&temp_path, path) {
        #[cfg(target_os = "windows")]
        {
            if fs::remove_file(path).is_ok() && fs::rename(&temp_path, path).is_ok() {
                return Ok(());
            }
        }
        let _ = fs::remove_file(&temp_path);
        return Err(rename_err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{Backend, DeviceType};

    fn sample_adapter_info() -> AdapterInfo {
        AdapterInfo {
            name: String::from("Test GPU"),
            vendor: 0x10de,
            device: 0x2684,
            device_type: DeviceType::DiscreteGpu,
            device_pci_bus_id: String::new(),
            driver: String::from("NVIDIA"),
            driver_info: String::from("572.16"),
            backend: Backend::Vulkan,
            subgroup_min_size: 32,
            subgroup_max_size: 32,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    #[test]
    fn cache_filename_changes_when_adapter_driver_version_or_aa_changes() {
        let base_info = sample_adapter_info();
        let base = cache_filename(&base_info, "0.15.0", AaConfig::Msaa16);
        assert_eq!(base, cache_filename(&base_info, "0.15.0", AaConfig::Msaa16));
        assert!(base.starts_with("vello-vulkan-10de-2684-msaa16-"));
        assert!(base.ends_with(".bin"));

        let mut other_backend = base_info.clone();
        other_backend.backend = Backend::Dx12;
        assert_ne!(
            base,
            cache_filename(&other_backend, "0.15.0", AaConfig::Msaa16)
        );

        let mut other_vendor = base_info.clone();
        other_vendor.vendor = 0x1002;
        assert_ne!(
            base,
            cache_filename(&other_vendor, "0.15.0", AaConfig::Msaa16)
        );

        let mut other_device = base_info.clone();
        other_device.device = 0x2685;
        assert_ne!(
            base,
            cache_filename(&other_device, "0.15.0", AaConfig::Msaa16)
        );

        let mut other_driver = base_info.clone();
        other_driver.driver = String::from("RADV");
        assert_ne!(
            base,
            cache_filename(&other_driver, "0.15.0", AaConfig::Msaa16)
        );

        let mut other_driver_info = base_info.clone();
        other_driver_info.driver_info = String::from("572.42");
        assert_ne!(
            base,
            cache_filename(&other_driver_info, "0.15.0", AaConfig::Msaa16)
        );

        assert_ne!(base, cache_filename(&base_info, "0.16.0", AaConfig::Msaa16));
        assert_ne!(base, cache_filename(&base_info, "0.15.0", AaConfig::Area));
        assert_ne!(base, cache_filename(&base_info, "0.15.0", AaConfig::Msaa8));
    }

    #[test]
    fn read_bounded_rejects_missing_empty_and_oversized_files() {
        let dir = env::temp_dir().join(format!(
            "pageframe_pipeline_cache_read_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");

        let missing = dir.join("missing.bin");
        assert_eq!(read_bounded(&missing, 16), None);

        let empty = dir.join("empty.bin");
        fs::write(&empty, b"").expect("write empty file");
        assert_eq!(read_bounded(&empty, 16), None);

        let valid = dir.join("valid.bin");
        fs::write(&valid, b"12345678").expect("write valid file");
        assert_eq!(read_bounded(&valid, 8), Some(b"12345678".to_vec()));
        assert_eq!(read_bounded(&valid, 7), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_creates_and_replaces_without_leaving_temp_files() {
        let dir = env::temp_dir().join(format!(
            "pageframe_pipeline_cache_write_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let target = dir.join("nested").join("cache.bin");

        write_atomic(&target, b"first-version").expect("first atomic write");
        assert_eq!(fs::read(&target).expect("read first"), b"first-version");

        write_atomic(&target, b"second-version").expect("second atomic write");
        assert_eq!(fs::read(&target).expect("read second"), b"second-version");

        let entries: Vec<_> = fs::read_dir(target.parent().expect("parent"))
            .expect("read dir")
            .collect();
        assert_eq!(entries.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disable_flag_only_triggers_on_one() {
        assert!(is_disabled_value(Some("1")));
        assert!(!is_disabled_value(Some("0")));
        assert!(!is_disabled_value(Some("")));
        assert!(!is_disabled_value(None));
    }
}
