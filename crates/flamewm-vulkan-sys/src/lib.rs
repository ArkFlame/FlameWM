//! Physical-device probe over a dlopen'd Vulkan loader, so the renderer can pick the GPU that
//! owns the DRM node FlameWM already holds.
//!
//! Scope: load `libvulkan.so.1`, create an API 1.1 instance, enumerate physical devices, read
//! each device's properties (with the `VK_EXT_physical_device_drm` and `VK_KHR_driver_properties`
//! chains only when the device advertises them, as wlroots and gamescope gate them), note
//! graphics-queue support and the dmabuf extension set, and match a `st_rdev` to a device.
//! Logical devices, queues, memory and timeline semaphores are the next slice; see
//! `docs/VENDOR_FUSION_VULKAN_REFS.md`.
//!
//! The crate is `unsafe`-permitted (see `Cargo.toml`); every unsafe block states its invariant.
//! Nothing here was compiled or run by the author. The gate and the GPU proof are owed.

mod drm;
mod ffi;
mod loader;

use std::ffi::c_char;
use std::marker::PhantomData;

pub use drm::{make_dev_t, match_drm_node, split_dev_t};
pub use ffi::VkPhysicalDevice;
pub use loader::{Instance, VulkanLoader};

/// Extensions the dmabuf import/export path needs (`docs/VENDOR_FUSION_VULKAN_PLAN.md` V3, V4).
pub const DMABUF_EXTENSIONS: [&str; 4] = [
    "VK_KHR_external_memory_fd",
    "VK_EXT_external_memory_dma_buf",
    "VK_EXT_image_drm_format_modifier",
    "VK_KHR_external_semaphore_fd",
];

/// `VkPhysicalDeviceType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceType {
    Other,
    Integrated,
    Discrete,
    Virtual,
    Cpu,
}

impl DeviceType {
    #[must_use]
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            1 => Self::Integrated,
            2 => Self::Discrete,
            3 => Self::Virtual,
            4 => Self::Cpu,
            _ => Self::Other,
        }
    }
}

/// DRM identities from `VK_EXT_physical_device_drm`, each `(major, minor)` when present.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DrmIds {
    pub primary: Option<(u32, u32)>,
    pub render: Option<(u32, u32)>,
}

/// What the probe learned about one physical device.
///
/// The `'instance` lifetime borrows the [`Instance`] that enumerated the device, so the raw
/// `handle` cannot outlive the instance that owns it:
///
/// ```compile_fail
/// let devices = {
///     let loader = flamewm_vulkan_sys::VulkanLoader::open().unwrap();
///     let instance = flamewm_vulkan_sys::Instance::create(&loader, c"probe").unwrap();
///     instance.physical_devices().unwrap()
/// };
/// drop(devices);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysicalDeviceInfo<'instance> {
    /// Position in `vkEnumeratePhysicalDevices` order.
    pub index: usize,
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: DeviceType,
    /// Packed `VK_MAKE_API_VERSION` value the driver reports.
    pub api_version: u32,
    pub driver_name: Option<String>,
    pub extensions: Vec<String>,
    pub has_graphics_queue: bool,
    /// `Some` only when the device advertises `VK_EXT_physical_device_drm`.
    pub drm: Option<DrmIds>,
    /// Raw handle for the next slice (device creation). Valid only while the producing
    /// [`Instance`] is alive, which the `'instance` borrow enforces for safe callers.
    pub handle: VkPhysicalDevice,
    _instance: PhantomData<&'instance ()>,
}

impl PhysicalDeviceInfo<'_> {
    #[must_use]
    pub fn has_extension(&self, name: &str) -> bool {
        self.extensions.iter().any(|extension| extension == name)
    }

    /// The members of `required` this device does not advertise, in the order given.
    #[must_use]
    pub fn missing_extensions<'a>(&self, required: &'a [&'a str]) -> Vec<&'a str> {
        required
            .iter()
            .copied()
            .filter(|name| !self.has_extension(name))
            .collect()
    }

    /// True when the device has the graphics queue and every dmabuf extension.
    #[must_use]
    pub fn supports_dmabuf_path(&self) -> bool {
        self.has_graphics_queue && self.missing_extensions(&DMABUF_EXTENSIONS).is_empty()
    }
}

/// Probe failure. `Vk` carries the entry point that failed and the raw `VkResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VkError {
    LibraryNotFound(String),
    MissingSymbol(String),
    MissingEntry(String),
    Vk {
        call: &'static str,
        code: i32,
    },
    /// The driver kept reporting `VK_INCOMPLETE` while the device list was changing.
    Unstable(&'static str),
}

impl std::fmt::Display for VkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LibraryNotFound(detail) => write!(f, "no Vulkan loader: {detail}"),
            Self::MissingSymbol(detail) => write!(f, "loader lacks a required symbol: {detail}"),
            Self::MissingEntry(name) => write!(f, "instance lacks entry point {name}"),
            Self::Vk { call, code } => {
                write!(f, "{call} failed: {} ({code})", result_name(*code))
            }
            Self::Unstable(call) => write!(f, "{call} kept changing between calls"),
        }
    }
}

impl std::error::Error for VkError {}

/// Maps a `VkResult` to a name for logs. Unknown codes are reported by number only.
#[must_use]
pub fn result_name(code: i32) -> &'static str {
    match code {
        ffi::VK_ERROR_OUT_OF_HOST_MEMORY => "VK_ERROR_OUT_OF_HOST_MEMORY",
        ffi::VK_ERROR_OUT_OF_DEVICE_MEMORY => "VK_ERROR_OUT_OF_DEVICE_MEMORY",
        ffi::VK_ERROR_INITIALIZATION_FAILED => "VK_ERROR_INITIALIZATION_FAILED",
        ffi::VK_ERROR_DEVICE_LOST => "VK_ERROR_DEVICE_LOST",
        ffi::VK_ERROR_LAYER_NOT_PRESENT => "VK_ERROR_LAYER_NOT_PRESENT",
        ffi::VK_ERROR_EXTENSION_NOT_PRESENT => "VK_ERROR_EXTENSION_NOT_PRESENT",
        ffi::VK_ERROR_INCOMPATIBLE_DRIVER => "VK_ERROR_INCOMPATIBLE_DRIVER",
        _ => "unknown VkResult",
    }
}

/// `Err` only for negative codes. `VK_INCOMPLETE` and other positive codes are successes.
pub(crate) fn check(call: &'static str, code: i32) -> Result<(), VkError> {
    if code < 0 {
        Err(VkError::Vk { call, code })
    } else {
        Ok(())
    }
}

/// Reads a NUL-terminated `char` array, the Vulkan convention for names.
pub(crate) fn c_array_to_string(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(extensions: &[&str], graphics: bool) -> PhysicalDeviceInfo<'static> {
        PhysicalDeviceInfo {
            index: 0,
            name: String::from("test"),
            vendor_id: 0x1002,
            device_id: 0x73bf,
            device_type: DeviceType::Discrete,
            api_version: 0,
            driver_name: None,
            extensions: extensions.iter().map(|s| (*s).to_owned()).collect(),
            has_graphics_queue: graphics,
            drm: None,
            handle: std::ptr::null_mut(),
            _instance: PhantomData,
        }
    }

    fn c_chars(text: &str) -> Vec<c_char> {
        text.bytes().map(|b| b as c_char).collect()
    }

    #[test]
    fn device_type_maps_spec_values_and_defaults_unknown_to_other() {
        assert_eq!(DeviceType::from_raw(0), DeviceType::Other);
        assert_eq!(DeviceType::from_raw(1), DeviceType::Integrated);
        assert_eq!(DeviceType::from_raw(2), DeviceType::Discrete);
        assert_eq!(DeviceType::from_raw(3), DeviceType::Virtual);
        assert_eq!(DeviceType::from_raw(4), DeviceType::Cpu);
        assert_eq!(DeviceType::from_raw(99), DeviceType::Other);
    }

    #[test]
    fn c_array_stops_at_nul_and_handles_full_width() {
        let mut name = c_chars("RADV");
        name.resize(256, 0);
        assert_eq!(c_array_to_string(&name), "RADV");
        let full: Vec<c_char> = c_chars(&"x".repeat(256));
        assert_eq!(c_array_to_string(&full).len(), 256);
        assert_eq!(c_array_to_string(&[]), "");
    }

    #[test]
    fn result_names_cover_the_probe_errors() {
        assert_eq!(result_name(-9), "VK_ERROR_INCOMPATIBLE_DRIVER");
        assert_eq!(result_name(-3), "VK_ERROR_INITIALIZATION_FAILED");
        assert_eq!(result_name(-1234), "unknown VkResult");
    }

    #[test]
    fn check_treats_negative_as_error_and_incomplete_as_success() {
        assert!(check("call", 0).is_ok());
        assert!(check("call", 5).is_ok());
        assert_eq!(
            check("vkCreateInstance", -9),
            Err(VkError::Vk {
                call: "vkCreateInstance",
                code: -9
            })
        );
    }

    #[test]
    fn missing_extensions_keeps_request_order() {
        let device = info(
            &[
                "VK_KHR_external_memory_fd",
                "VK_EXT_image_drm_format_modifier",
            ],
            true,
        );
        let required = [
            "VK_KHR_external_memory_fd",
            "VK_KHR_external_semaphore_fd",
            "VK_EXT_external_memory_dma_buf",
        ];
        assert_eq!(
            device.missing_extensions(&required),
            vec![
                "VK_KHR_external_semaphore_fd",
                "VK_EXT_external_memory_dma_buf"
            ]
        );
    }

    #[test]
    fn dmabuf_path_needs_graphics_queue_and_all_four_extensions() {
        let all = info(&DMABUF_EXTENSIONS, true);
        assert!(all.supports_dmabuf_path());
        assert!(!info(&DMABUF_EXTENSIONS, false).supports_dmabuf_path());
        let partial = info(&DMABUF_EXTENSIONS[..3], true);
        assert!(!partial.supports_dmabuf_path());
    }

    #[test]
    fn error_display_names_the_failing_call() {
        let text = VkError::Vk {
            call: "vkEnumeratePhysicalDevices",
            code: -3,
        }
        .to_string();
        assert!(text.contains("vkEnumeratePhysicalDevices"));
        assert!(text.contains("VK_ERROR_INITIALIZATION_FAILED"));
    }

    /// GPU hardware proof owed: needs a Vulkan loader and at least one device on the host.
    /// Run with `cargo test -p flamewm-vulkan-sys -- --ignored` once the gate admits it.
    #[test]
    #[ignore = "GPU hardware proof owed: needs libvulkan.so.1 and a Vulkan device"]
    fn enumerates_local_devices() {
        let loader = VulkanLoader::open().expect("libvulkan.so.1 loads");
        let instance = Instance::create(&loader, c"flamewm-vulkan-sys").expect("instance");
        let devices = instance.physical_devices().expect("enumeration");
        assert!(!devices.is_empty(), "no Vulkan physical device");
        for device in &devices {
            assert!(!device.name.is_empty());
        }
    }
}
