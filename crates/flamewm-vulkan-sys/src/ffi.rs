//! Hand-declared Vulkan ABI subset: only the structures and entry points the physical-device
//! probe touches. Nothing is generated. Each declaration mirrors a `vulkan_core.h` type.
//!
//! Layout is pinned by the `const` assertions at the bottom: a wrong field type or missing
//! padding fails the host compile instead of corrupting memory at runtime. Enum values are the
//! Vulkan registry values; the host compile cannot check them, so they are GPU-proof owed.

use std::ffi::{c_char, c_void};
use std::mem::size_of;

pub type VkResult = i32;
pub type VkBool32 = u32;
/// Dispatchable handles are pointers on every platform this crate targets.
pub type VkInstance = *mut c_void;
pub type VkPhysicalDevice = *mut c_void;
/// The erased `PFN_vkVoidFunction`: a nullable generic function pointer.
pub type PfnVoidFunction = Option<unsafe extern "C" fn()>;

pub const VK_SUCCESS: VkResult = 0;
pub const VK_INCOMPLETE: VkResult = 5;
pub const VK_ERROR_OUT_OF_HOST_MEMORY: VkResult = -1;
pub const VK_ERROR_OUT_OF_DEVICE_MEMORY: VkResult = -2;
pub const VK_ERROR_INITIALIZATION_FAILED: VkResult = -3;
pub const VK_ERROR_DEVICE_LOST: VkResult = -4;
pub const VK_ERROR_LAYER_NOT_PRESENT: VkResult = -6;
pub const VK_ERROR_EXTENSION_NOT_PRESENT: VkResult = -7;
pub const VK_ERROR_INCOMPATIBLE_DRIVER: VkResult = -9;

pub const VK_STRUCTURE_TYPE_APPLICATION_INFO: i32 = 0;
pub const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: i32 = 1;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2: i32 = 1_000_059_001;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES: i32 = 1_000_196_000;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT: i32 = 1_000_353_000;

pub const VK_QUEUE_GRAPHICS_BIT: u32 = 0x0000_0001;

/// `VK_MAKE_API_VERSION(variant, major, minor, patch)`.
#[must_use]
pub const fn make_api_version(variant: u32, major: u32, minor: u32, patch: u32) -> u32 {
    (variant << 29) | (major << 22) | (minor << 12) | patch
}

/// Instance API level. 1.1 makes `vkGetPhysicalDeviceProperties2` core, so no instance
/// extension is needed for the property chain.
pub const VK_API_VERSION_1_1: u32 = make_api_version(0, 1, 1, 0);

pub const EXT_PHYSICAL_DEVICE_DRM: &str = "VK_EXT_physical_device_drm";
pub const KHR_DRIVER_PROPERTIES: &str = "VK_KHR_driver_properties";

#[repr(C)]
pub struct VkApplicationInfo {
    pub s_type: i32,
    pub p_next: *const c_void,
    pub p_application_name: *const c_char,
    pub application_version: u32,
    pub p_engine_name: *const c_char,
    pub engine_version: u32,
    pub api_version: u32,
}

#[repr(C)]
pub struct VkInstanceCreateInfo {
    pub s_type: i32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub p_application_info: *const VkApplicationInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
}

/// `VkPhysicalDeviceLimits` is 504 bytes of opaque data here: the probe never reads it, but the
/// driver writes all of it, so the size and 8-byte alignment must be exact.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceLimits(pub [u8; 504]);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkPhysicalDeviceProperties {
    pub api_version: u32,
    pub driver_version: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: i32,
    pub device_name: [c_char; 256],
    pub pipeline_cache_uuid: [u8; 16],
    pub limits: VkPhysicalDeviceLimits,
    /// `VkPhysicalDeviceSparseProperties`: five `VkBool32`.
    pub sparse_properties: [u8; 20],
}

#[repr(C)]
pub struct VkPhysicalDeviceProperties2 {
    pub s_type: i32,
    pub p_next: *mut c_void,
    pub properties: VkPhysicalDeviceProperties,
}

/// `VK_EXT_physical_device_drm`: the `dev_t` pair of each DRM node the device maps to.
#[repr(C)]
pub struct VkPhysicalDeviceDrmPropertiesEXT {
    pub s_type: i32,
    pub p_next: *mut c_void,
    pub has_primary: VkBool32,
    pub has_render: VkBool32,
    pub primary_major: i64,
    pub primary_minor: i64,
    pub render_major: i64,
    pub render_minor: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkConformanceVersion {
    pub major: u8,
    pub minor: u8,
    pub subminor: u8,
    pub patch: u8,
}

/// `VK_KHR_driver_properties`: the driver's name and info strings.
#[repr(C)]
pub struct VkPhysicalDeviceDriverProperties {
    pub s_type: i32,
    pub p_next: *mut c_void,
    pub driver_id: i32,
    pub driver_name: [c_char; 256],
    pub driver_info: [c_char; 256],
    pub conformance_version: VkConformanceVersion,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkExtent3D {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkQueueFamilyProperties {
    pub queue_flags: u32,
    pub queue_count: u32,
    pub timestamp_valid_bits: u32,
    pub min_image_transfer_granularity: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VkExtensionProperties {
    pub extension_name: [c_char; 256],
    pub spec_version: u32,
}

pub type PfnGetInstanceProcAddr =
    unsafe extern "C" fn(instance: VkInstance, name: *const c_char) -> PfnVoidFunction;
pub type PfnCreateInstance = unsafe extern "C" fn(
    create_info: *const VkInstanceCreateInfo,
    allocator: *const c_void,
    instance: *mut VkInstance,
) -> VkResult;
pub type PfnDestroyInstance = unsafe extern "C" fn(instance: VkInstance, allocator: *const c_void);
pub type PfnEnumeratePhysicalDevices = unsafe extern "C" fn(
    instance: VkInstance,
    count: *mut u32,
    devices: *mut VkPhysicalDevice,
) -> VkResult;
pub type PfnGetPhysicalDeviceProperties2 =
    unsafe extern "C" fn(device: VkPhysicalDevice, properties: *mut VkPhysicalDeviceProperties2);
pub type PfnGetPhysicalDeviceQueueFamilyProperties = unsafe extern "C" fn(
    device: VkPhysicalDevice,
    count: *mut u32,
    properties: *mut VkQueueFamilyProperties,
);
pub type PfnEnumerateDeviceExtensionProperties = unsafe extern "C" fn(
    device: VkPhysicalDevice,
    layer_name: *const c_char,
    count: *mut u32,
    properties: *mut VkExtensionProperties,
) -> VkResult;

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<VkPhysicalDeviceLimits>() == 504);
    // 20 bytes of device info + 256 name + 16 UUID, padded to 296 for the 8-aligned limits,
    // then 504 + 20 sparse, padded to 824. Matches the spec's well-known 824-byte struct.
    assert!(size_of::<VkPhysicalDeviceProperties>() == 824);
    assert!(size_of::<VkPhysicalDeviceProperties2>() == 840);
    assert!(size_of::<VkPhysicalDeviceDrmPropertiesEXT>() == 56);
    assert!(size_of::<VkPhysicalDeviceDriverProperties>() == 536);
    assert!(size_of::<VkApplicationInfo>() == 48);
};
const _: () = {
    assert!(size_of::<VkQueueFamilyProperties>() == 24);
    assert!(size_of::<VkExtensionProperties>() == 260);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_version_1_1_encodes_like_the_macro() {
        assert_eq!(VK_API_VERSION_1_1, 4_198_400);
        assert_eq!(make_api_version(0, 1, 2, 3), (1 << 22) | (2 << 12) | 3);
    }

    #[test]
    fn structure_types_are_distinct() {
        let types = [
            VK_STRUCTURE_TYPE_APPLICATION_INFO,
            VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT,
        ];
        for (i, a) in types.iter().enumerate() {
            for b in &types[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
