//! dlopen'd loader, instance lifetime, and the two-call enumeration helper.
//!
//! Only `vkGetInstanceProcAddr` is looked up by name in the shared object; every other entry point
//! is resolved through it, as the Vulkan loader specifies.

use std::ffi::{c_void, CStr};
use std::marker::PhantomData;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use libloading::Library;

use crate::ffi::{
    PfnCreateInstance, PfnDestroyInstance, PfnEnumerateDeviceExtensionProperties,
    PfnEnumeratePhysicalDevices, PfnGetInstanceProcAddr, PfnGetPhysicalDeviceProperties2,
    PfnGetPhysicalDeviceQueueFamilyProperties, PfnVoidFunction, VkApplicationInfo,
    VkExtensionProperties, VkInstance, VkInstanceCreateInfo, VkPhysicalDevice,
    VkPhysicalDeviceDriverProperties, VkPhysicalDeviceDrmPropertiesEXT,
    VkPhysicalDeviceProperties2, VkQueueFamilyProperties, VkResult, EXT_PHYSICAL_DEVICE_DRM,
    KHR_DRIVER_PROPERTIES, VK_API_VERSION_1_1, VK_INCOMPLETE, VK_QUEUE_GRAPHICS_BIT,
    VK_STRUCTURE_TYPE_APPLICATION_INFO, VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, VK_SUCCESS,
};
use crate::{c_array_to_string, check, DeviceType, DrmIds, PhysicalDeviceInfo, VkError};

const LIBRARY_CANDIDATES: [&str; 2] = ["libvulkan.so.1", "libvulkan.so"];
/// Bounded retries for `VK_INCOMPLETE`. A device list that keeps changing is an error, not a spin.
const MAX_ENUM_ATTEMPTS: usize = 4;

/// An open Vulkan loader. Function pointers obtained through it are valid while it lives.
pub struct VulkanLoader {
    library: Library,
    get_instance_proc_addr: PfnGetInstanceProcAddr,
}

impl VulkanLoader {
    /// Opens `libvulkan.so.1`, falling back to `libvulkan.so`.
    pub fn open() -> Result<Self, VkError> {
        Self::open_from(&LIBRARY_CANDIDATES)
    }

    /// Opens the first candidate that loads and exports `vkGetInstanceProcAddr`. A candidate that
    /// fails either step is skipped; the error from the last one tried is returned.
    pub fn open_from(candidates: &[&str]) -> Result<Self, VkError> {
        let mut last = VkError::LibraryNotFound(String::from("no candidates given"));
        for &name in candidates {
            match Self::load(name) {
                Ok(loader) => return Ok(loader),
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    /// Loads one library and resolves its loader entry point. On failure the library is dropped,
    /// which unloads it again.
    fn load(name: &str) -> Result<Self, VkError> {
        // SAFETY: loading the Vulkan loader runs its constructors. It is the system library
        // the caller asked for, not attacker-controlled input.
        let library = unsafe { Library::new(name) }
            .map_err(|e| VkError::LibraryNotFound(format!("{name}: {e}")))?;
        let get_instance_proc_addr = {
            // SAFETY: the symbol is the loader's exported entry point, typed by the
            // `vulkan_core.h` signature in `ffi`. The copied pointer is only used
            // while `library` is kept alive in the returned struct.
            let symbol =
                unsafe { library.get::<PfnGetInstanceProcAddr>(b"vkGetInstanceProcAddr\0") }
                    .map_err(|e| VkError::MissingSymbol(format!("{name}: {e}")))?;
            *symbol
        };
        Ok(Self {
            library,
            get_instance_proc_addr,
        })
    }

    /// The library handle, kept so the function pointers stay mapped.
    #[must_use]
    pub fn library(&self) -> &Library {
        &self.library
    }
}

/// Reinterprets a generic loader result as one specific function-pointer type.
fn resolve<T: Copy>(
    get: PfnGetInstanceProcAddr,
    instance: VkInstance,
    name: &'static CStr,
) -> Result<T, VkError> {
    // Checked at compile time for every `T` this function is instantiated with, in all profiles.
    const { assert!(size_of::<T>() == size_of::<PfnVoidFunction>()) };
    // SAFETY: `name` is NUL-terminated (it is a `CStr`). `instance` is null for global
    // entry points or a handle this module created and still owns.
    let found = unsafe { get(instance, name.as_ptr()) };
    let Some(function) = found else {
        return Err(VkError::MissingEntry(name.to_string_lossy().into_owned()));
    };
    // SAFETY: `T` is a Vulkan function-pointer typedef from `ffi`. The const check above proves it
    // has the same width as the erased pointer, so `transmute_copy` reads only the pointer bytes.
    // The loader returned this pointer for `name`.
    Ok(unsafe { std::mem::transmute_copy::<unsafe extern "C" fn(), T>(&function) })
}

struct InstanceFns {
    destroy: PfnDestroyInstance,
    enumerate_physical_devices: PfnEnumeratePhysicalDevices,
    get_physical_device_properties2: PfnGetPhysicalDeviceProperties2,
    get_queue_family_properties: PfnGetPhysicalDeviceQueueFamilyProperties,
    enumerate_device_extensions: PfnEnumerateDeviceExtensionProperties,
}

impl InstanceFns {
    fn resolve(get: PfnGetInstanceProcAddr, instance: VkInstance) -> Result<Self, VkError> {
        Ok(Self {
            destroy: resolve(get, instance, c"vkDestroyInstance")?,
            enumerate_physical_devices: resolve(get, instance, c"vkEnumeratePhysicalDevices")?,
            get_physical_device_properties2: resolve(
                get,
                instance,
                c"vkGetPhysicalDeviceProperties2",
            )?,
            get_queue_family_properties: resolve(
                get,
                instance,
                c"vkGetPhysicalDeviceQueueFamilyProperties",
            )?,
            enumerate_device_extensions: resolve(
                get,
                instance,
                c"vkEnumerateDeviceExtensionProperties",
            )?,
        })
    }
}

/// A Vulkan instance created at API 1.1. Destroyed on drop.
pub struct Instance<'loader> {
    handle: VkInstance,
    fns: InstanceFns,
    _loader: PhantomData<&'loader VulkanLoader>,
}

impl<'loader> Instance<'loader> {
    /// Creates an instance with no layers and no instance extensions. API 1.1 makes the
    /// property-2 query core, so the probe needs nothing else at instance level.
    pub fn create(loader: &'loader VulkanLoader, application_name: &CStr) -> Result<Self, VkError> {
        let get = loader.get_instance_proc_addr;
        let create: PfnCreateInstance = resolve(get, null_mut(), c"vkCreateInstance")?;
        let app = VkApplicationInfo {
            s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
            p_next: null(),
            p_application_name: application_name.as_ptr(),
            application_version: 0,
            p_engine_name: null(),
            engine_version: 0,
            api_version: VK_API_VERSION_1_1,
        };
        let info = VkInstanceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            p_application_info: &app,
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: 0,
            pp_enabled_extension_names: null(),
        };
        let mut handle: VkInstance = null_mut();
        // SAFETY: `info` and `app` outlive the call; `handle` is a valid out-pointer; the
        // allocator is null (default allocation).
        let result: VkResult = unsafe { create(&info, null(), &mut handle) };
        check("vkCreateInstance", result)?;

        match InstanceFns::resolve(get, handle) {
            Ok(fns) => Ok(Self {
                handle,
                fns,
                _loader: PhantomData,
            }),
            Err(err) => {
                // The instance exists; do not leak it on a missing entry point.
                if let Ok(destroy) =
                    resolve::<PfnDestroyInstance>(get, handle, c"vkDestroyInstance")
                {
                    // SAFETY: `handle` was just created above and is destroyed exactly once.
                    unsafe { destroy(handle, null()) };
                }
                Err(err)
            }
        }
    }

    /// Enumerates physical devices and reads each one's properties, DRM ids and queue support.
    /// The returned infos borrow `self`, so they cannot outlive this instance.
    pub fn physical_devices(&self) -> Result<Vec<PhysicalDeviceInfo<'_>>, VkError> {
        let handle = self.handle;
        let enumerate = self.fns.enumerate_physical_devices;
        let devices: Vec<VkPhysicalDevice> =
            enumerate_with("vkEnumeratePhysicalDevices", null_mut(), |count, out| {
                let data = out.map_or(null_mut(), |slots| slots.as_mut_ptr());
                // SAFETY: `count` is a valid out-pointer. `data` is null (count query) or points
                // at a slice of exactly `*count` entries.
                unsafe { enumerate(handle, count, data) }
            })?;
        devices
            .into_iter()
            .enumerate()
            .map(|(index, device)| self.describe(index, device))
            .collect()
    }

    fn describe(
        &self,
        index: usize,
        device: VkPhysicalDevice,
    ) -> Result<PhysicalDeviceInfo<'_>, VkError> {
        let extensions = self.device_extensions(device)?;
        let has_drm = extensions
            .iter()
            .any(|name| name == EXT_PHYSICAL_DEVICE_DRM);
        let has_driver = extensions.iter().any(|name| name == KHR_DRIVER_PROPERTIES);
        let families = self.queue_families(device)?;
        let has_graphics_queue = families
            .iter()
            .any(|family| family.queue_flags & VK_QUEUE_GRAPHICS_BIT != 0);

        // SAFETY: every field of these plain C structs is an integer, a pointer or an array of
        // those, and all-zero is a valid value for each.
        let mut drm: VkPhysicalDeviceDrmPropertiesEXT = unsafe { zeroed() };
        drm.s_type = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRM_PROPERTIES_EXT;
        // SAFETY: as above.
        let mut driver: VkPhysicalDeviceDriverProperties = unsafe { zeroed() };
        driver.s_type = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES;
        // SAFETY: as above.
        let mut props: VkPhysicalDeviceProperties2 = unsafe { zeroed() };
        props.s_type = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;

        // Chain props -> driver -> drm. Each link is added only when the device advertises the
        // extension; an unadvertised struct in the chain is undefined behaviour on some drivers.
        if has_driver {
            props.p_next = (&raw mut driver).cast::<c_void>();
            if has_drm {
                driver.p_next = (&raw mut drm).cast::<c_void>();
            }
        } else if has_drm {
            props.p_next = (&raw mut drm).cast::<c_void>();
        }

        let query = self.fns.get_physical_device_properties2;
        // SAFETY: `device` is a handle this instance enumerated; the chained structs are locals
        // that outlive the call and carry the sTypes the chain requires.
        unsafe { query(device, &raw mut props) };

        let base = &props.properties;
        Ok(PhysicalDeviceInfo {
            index,
            name: c_array_to_string(&base.device_name),
            vendor_id: base.vendor_id,
            device_id: base.device_id,
            device_type: DeviceType::from_raw(base.device_type),
            api_version: base.api_version,
            driver_name: has_driver.then(|| c_array_to_string(&driver.driver_name)),
            extensions,
            has_graphics_queue,
            drm: has_drm.then(|| DrmIds {
                primary: (drm.has_primary != 0)
                    .then_some((drm.primary_major as u32, drm.primary_minor as u32)),
                render: (drm.has_render != 0)
                    .then_some((drm.render_major as u32, drm.render_minor as u32)),
            }),
            handle: device,
            _instance: PhantomData,
        })
    }

    fn device_extensions(&self, device: VkPhysicalDevice) -> Result<Vec<String>, VkError> {
        let enumerate = self.fns.enumerate_device_extensions;
        // SAFETY: all-zero is a valid `VkExtensionProperties` (a char array and an integer).
        let zero: VkExtensionProperties = unsafe { zeroed() };
        let props = enumerate_with(
            "vkEnumerateDeviceExtensionProperties",
            zero,
            |count, out| {
                let data = out.map_or(null_mut(), |slots| slots.as_mut_ptr());
                // SAFETY: `count` is valid; `data` is null or spans exactly `*count` entries; a null
                // layer name selects the device's own extensions.
                unsafe { enumerate(device, null(), count, data) }
            },
        )?;
        Ok(props
            .iter()
            .map(|p| c_array_to_string(&p.extension_name))
            .collect())
    }

    fn queue_families(
        &self,
        device: VkPhysicalDevice,
    ) -> Result<Vec<VkQueueFamilyProperties>, VkError> {
        let query = self.fns.get_queue_family_properties;
        // SAFETY: all-zero is a valid `VkQueueFamilyProperties` (integers and an extent).
        let zero: VkQueueFamilyProperties = unsafe { zeroed() };
        // This entry point returns void, so it can never report VK_INCOMPLETE.
        enumerate_with(
            "vkGetPhysicalDeviceQueueFamilyProperties",
            zero,
            |count, out| {
                let data = out.map_or(null_mut(), |slots| slots.as_mut_ptr());
                // SAFETY: as in `physical_devices`; the void return means no status to check.
                unsafe { query(device, count, data) };
                VK_SUCCESS
            },
        )
    }
}

impl Drop for Instance<'_> {
    fn drop(&mut self) {
        // SAFETY: `handle` was created by `create` and is destroyed only here. No child handles
        // are kept alive past this point: every `PhysicalDeviceInfo<'_>` borrows this instance, so
        // the borrow checker keeps it from outliving the drop.
        unsafe { (self.fns.destroy)(self.handle, null()) };
    }
}

/// Runs a Vulkan two-call enumeration: a count query, then a fill. Retries on `VK_INCOMPLETE`.
///
/// `call` receives the count pointer and `None` for the query, `Some(slots)` for the fill. A
/// fill may write fewer entries than the query reported; the result is truncated to that.
pub(crate) fn enumerate_with<T: Clone>(
    call_name: &'static str,
    zero: T,
    mut call: impl FnMut(&mut u32, Option<&mut [T]>) -> VkResult,
) -> Result<Vec<T>, VkError> {
    for _ in 0..MAX_ENUM_ATTEMPTS {
        let mut count = 0u32;
        check(call_name, call(&mut count, None))?;
        let mut items = vec![zero.clone(); count as usize];
        let mut written = count;
        let result = call(&mut written, Some(items.as_mut_slice()));
        if result == VK_INCOMPLETE {
            continue;
        }
        check(call_name, result)?;
        items.truncate((written as usize).min(items.len()));
        return Ok(items);
    }
    Err(VkError::Unstable(call_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::VK_ERROR_INITIALIZATION_FAILED;

    #[test]
    fn enumerate_fills_after_a_count_query() {
        let items = enumerate_with("test", 0u32, |count, out| match out {
            None => {
                *count = 3;
                VK_SUCCESS
            }
            Some(slots) => {
                for (slot, value) in slots.iter_mut().zip([7u32, 8, 9]) {
                    *slot = value;
                }
                *count = 3;
                VK_SUCCESS
            }
        })
        .expect("enumeration succeeds");
        assert_eq!(items, vec![7, 8, 9]);
    }

    #[test]
    fn enumerate_retries_once_on_incomplete_then_succeeds() {
        let mut incomplete_left = 1;
        let items = enumerate_with("test", 0u32, |count, out| match out {
            None => {
                *count = 2;
                VK_SUCCESS
            }
            Some(slots) => {
                if incomplete_left > 0 {
                    incomplete_left -= 1;
                    return VK_INCOMPLETE;
                }
                slots[0] = 1;
                slots[1] = 2;
                *count = 2;
                VK_SUCCESS
            }
        })
        .expect("second attempt succeeds");
        assert_eq!(items, vec![1, 2]);
    }

    #[test]
    fn enumerate_truncates_when_driver_writes_fewer_entries() {
        let items = enumerate_with("test", 0u32, |count, out| match out {
            None => {
                *count = 4;
                VK_SUCCESS
            }
            Some(slots) => {
                slots[0] = 5;
                *count = 1;
                VK_SUCCESS
            }
        })
        .expect("succeeds");
        assert_eq!(items, vec![5]);
    }

    #[test]
    fn enumerate_reports_a_negative_result_with_its_call_name() {
        let err = enumerate_with("vkEnumeratePhysicalDevices", 0u32, |_, _| {
            VK_ERROR_INITIALIZATION_FAILED
        })
        .unwrap_err();
        assert_eq!(
            err,
            VkError::Vk {
                call: "vkEnumeratePhysicalDevices",
                code: VK_ERROR_INITIALIZATION_FAILED
            }
        );
    }

    #[test]
    fn enumerate_gives_up_when_incomplete_never_clears() {
        let err = enumerate_with("test", 0u32, |count, out| match out {
            None => {
                *count = 1;
                VK_SUCCESS
            }
            Some(_) => VK_INCOMPLETE,
        })
        .unwrap_err();
        assert_eq!(err, VkError::Unstable("test"));
    }

    #[test]
    fn missing_loader_is_reported_without_touching_vulkan() {
        let err = VulkanLoader::open_from(&["/nonexistent/flamewm-test/libvulkan-absent.so"])
            .err()
            .expect("absent library must not load");
        assert!(matches!(err, VkError::LibraryNotFound(ref detail) if detail.contains("absent")));
    }

    #[test]
    fn library_without_the_loader_entry_point_does_not_stop_the_search() {
        // libc loads wherever glibc does but exports no `vkGetInstanceProcAddr`. The search must
        // move on to the next candidate and report that one's failure, not stop at the symbol.
        let err = VulkanLoader::open_from(&[
            "libc.so.6",
            "/nonexistent/flamewm-test/libvulkan-absent.so",
        ])
        .err()
        .expect("no candidate provides the loader");
        assert!(matches!(err, VkError::LibraryNotFound(ref detail) if detail.contains("absent")));
    }

    #[test]
    fn empty_candidate_list_is_a_clean_error() {
        assert!(matches!(
            VulkanLoader::open_from(&[]).err(),
            Some(VkError::LibraryNotFound(_))
        ));
    }

    /// GPU hardware proof owed: this runs only with a real loader; see `lib.rs`.
    #[test]
    #[ignore = "GPU hardware proof owed: needs libvulkan.so.1 and a Vulkan device"]
    fn drm_ids_are_reported_for_devices_that_advertise_the_extension() {
        let loader = VulkanLoader::open().expect("loader");
        let instance = Instance::create(&loader, c"flamewm-vulkan-sys-probe").expect("instance");
        for device in instance.physical_devices().expect("devices") {
            if device.has_extension(EXT_PHYSICAL_DEVICE_DRM) {
                assert!(
                    device.drm.is_some(),
                    "{} advertises DRM but reported no ids",
                    device.name
                );
            }
        }
    }
}
