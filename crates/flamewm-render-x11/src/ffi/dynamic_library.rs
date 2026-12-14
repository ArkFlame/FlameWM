use std::cell::UnsafeCell;
use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::mem;
use std::os::raw::{c_char, c_int, c_void};

// Explicit visibility and binding flags for every load (see `loader_options`).
// `RTLD_LOCAL` is 0, so omitting it would *happen* to mean LOCAL on glibc, but
// leaving the choice implicit risks a future `RTLD_GLOBAL` edit interposing
// libX11/libXrender/libXft internals into the application symbol namespace.
// `RTLD_NOW` resolves all relocations (including transitive dependencies and
// data/copy relocations that `dlsym` existence checks alone cannot validate)
// at load time, turning a deferred PLT crash into a load error.
const RTLD_LOCAL: c_int = 0;
const RTLD_NOW: c_int = 2;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const RTLD_NODELETE: c_int = 0x1000;

pub(crate) struct DynamicLibrary {
    handle: *mut c_void,
    close_on_drop: bool,
    // `UnsafeCell` makes this handle `!Sync` (while keeping `Send`): bridges
    // store function pointers resolved from this library next to the handle
    // and call them through `&self`, so no other thread may hold a shared
    // reference to a bridge while the owning thread drops the handle and
    // `dlclose` unmaps the code being called. Moving the handle to another
    // thread stays allowed because ownership of the drop moves with it.
    _not_sync: PhantomData<UnsafeCell<()>>,
}

impl DynamicLibrary {
    pub(crate) fn open(names: &[&str]) -> Result<Self, String> {
        let (flags, close_on_drop) = loader_options(false);
        Self::open_with_flags(names, flags, close_on_drop)
    }

    /// Keep a library mapped for process lifetime, including after its handle is dropped.
    pub(crate) fn open_nodelete(names: &[&str]) -> Result<Self, String> {
        let (flags, close_on_drop) = loader_options(true);
        Self::open_with_flags(names, flags, close_on_drop)
    }

    fn open_with_flags(names: &[&str], flags: c_int, close_on_drop: bool) -> Result<Self, String> {
        let mut last_error: Option<String> = None;
        for name in names {
            let Ok(c_name) = CString::new(*name) else {
                // A name with an interior NUL cannot be loaded; try the next candidate.
                continue;
            };
            // `c_name` remains alive for the call; `flags` are valid dlopen flags.
            let handle = unsafe { dlopen(c_name.as_ptr(), flags) };
            if !handle.is_null() {
                return Ok(Self {
                    handle,
                    close_on_drop,
                    _not_sync: PhantomData,
                });
            }
            // With `RTLD_NOW` a missing dependency or relocation fails here, at
            // load time; surface the loader message instead of a bare list.
            // SAFETY: `dlerror` only reads thread-local loader state; any
            // non-NULL pointer is a NUL-terminated message valid until the
            // next dl call on this thread, and it is copied out immediately.
            let error = unsafe { dlerror() };
            last_error = Some(if error.is_null() {
                "dlopen failed without an error message".to_string()
            } else {
                unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned()
            });
        }
        Err(match last_error {
            Some(error) => format!(
                "unable to load any of: {}; last error: {error}",
                names.join(", ")
            ),
            None => format!("unable to load any of: {}", names.join(", ")),
        })
    }

    /// # Safety
    ///
    /// `T` must be a function-pointer type (or another pointer-sized `Copy`
    /// type for which every non-NULL pointer bit pattern is valid) whose C
    /// signature matches the named symbol, and `name` must name a function,
    /// not a data object: `dlsym` returns the object's address for data, so
    /// reading it as a function pointer would be invalid. The returned
    /// pointer refers to code inside this library, so the caller must keep
    /// the library mapped (hold this handle, `mem::forget` it, or use
    /// [`Self::open_nodelete`]) for as long as the pointer can be called.
    pub(crate) unsafe fn symbol<T: Copy>(&self, name: &'static [u8]) -> Result<T, String> {
        // Runtime check, not only a debug assertion: a name that is empty,
        // unterminated, or contains an interior NUL would make `dlsym` read
        // past the intended string or resolve a truncated symbol name.
        if name.last().copied() != Some(0) || name[..name.len().saturating_sub(1)].contains(&0) {
            return Err(format!(
                "dynamic symbol name is not a single NUL-terminated string: {:?}",
                String::from_utf8_lossy(name)
            ));
        }
        // SAFETY: `dlerror` takes no arguments; it only clears thread-local dl state.
        unsafe { dlerror() };
        // SAFETY: `self.handle` is a live `dlopen` handle owned until drop, and
        // `name` was just checked to be a single NUL-terminated string.
        let raw = unsafe { dlsym(self.handle, name.as_ptr() as *const c_char) };
        // SAFETY: `dlerror` takes no arguments; it only reads thread-local dl state.
        let error = unsafe { dlerror() };
        if raw.is_null() || !error.is_null() {
            let message = if error.is_null() {
                "symbol resolved to NULL".to_string()
            } else {
                // SAFETY: `error` is non-NULL here; libdl guarantees a NUL-terminated
                // thread-local message valid until the next dl call on this thread.
                unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned()
            };
            return Err(format!(
                "{}: {message}",
                String::from_utf8_lossy(&name[..name.len() - 1])
            ));
        }
        if mem::size_of::<T>() != mem::size_of::<*mut c_void>() {
            return Err("dynamic function pointer has unexpected size".to_string());
        }
        // SAFETY: `raw` is a non-NULL initialized data pointer and `T` was just
        // checked to have exactly pointer size, so a bitwise copy is sound.
        Ok(unsafe { mem::transmute_copy(&raw) })
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        if self.close_on_drop && !self.handle.is_null() {
            // Handle was returned by `dlopen` and remains owned until this drop.
            unsafe {
                dlclose(self.handle);
            }
        }
    }
}

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

fn loader_options(nodelete: bool) -> (c_int, bool) {
    // Every site: `RTLD_NOW | RTLD_LOCAL` (never GLOBAL, so library internals
    // cannot interpose application symbols; NOW so unresolved deps/data
    // relocations fail at load, not at first PLT call).
    if !nodelete {
        return (RTLD_NOW | RTLD_LOCAL, true);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        (RTLD_NOW | RTLD_LOCAL | RTLD_NODELETE, true)
    }
    // RTLD_NODELETE is a GNU/Linux extension. On other targets retain the handle instead.
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        (RTLD_NOW | RTLD_LOCAL, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodelete_load_flags_are_limited_to_nodelete_loads() {
        assert_eq!(RTLD_NOW, 2);
        assert_eq!(loader_options(false), (RTLD_NOW, true));
        let (flags, close_on_drop) = loader_options(true);

        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            assert_eq!(RTLD_NODELETE, 0x1000);
            assert_eq!(flags, RTLD_NOW | RTLD_NODELETE);
            assert!(close_on_drop);
        }
        #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
        {
            // Without the GNU extension, open_nodelete retains the handle rather than dlclosing.
            assert_eq!(flags, RTLD_NOW);
            assert!(!close_on_drop);
        }
    }
}
