//! Pictures other apps share on this computer (docs/13, "Built-in replacements"): Syphon on a
//! Mac, Spout on Windows. The servers there are, and a source's settings for one (the
//! compositor's providers receive them: `lightair-preview`'s `provide_syphon` and
//! `provide_spout`).

use serde_json::{Value, json};

/// The source kind that shows a shared picture here.
pub const KIND: &str = "syphon-input";

/// A source's settings for the picture `id` (`name`: what [`senders`] called it).
pub fn settings(id: &str, name: &str) -> Value {
    // a Spout sender is found by its name (its id here)
    if cfg!(windows) {
        return json!({ "uuid": id, "name": name, "allow_transparency": true });
    }
    json!({ "uuid": id, "allow_transparency": true })
}

/// The pictures being shared now: (what to call it, its id for [`settings`]).
#[cfg(target_os = "macos")]
pub fn senders() -> Vec<(String, String)> {
    mac::senders()
}

#[cfg(windows)]
pub fn senders() -> Vec<(String, String)> {
    spout::senders().into_iter().map(|s| (s.name.clone(), s.name)).collect()
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn senders() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(windows)]
pub use spout::Receiver as SpoutReceiver;

#[cfg(target_os = "macos")]
pub use mac::{framework, ns_string, string_at};

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr::NonNull;
    use std::sync::OnceLock;

    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_core_foundation::{CFRetained, CFString};

    /// Syphon's classes are there (loading its framework from the app bundle if they aren't yet).
    pub fn framework() -> bool {
        static FOUND: OnceLock<bool> = OnceLock::new();
        *FOUND.get_or_init(|| {
            if AnyClass::get(c"SyphonClientBase").is_some() {
                return true;
            }
            // Lightair.app/Contents/MacOS/<exe> → Lightair.app/Contents/Frameworks
            let path = std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.parent()?.join("Frameworks/Syphon.framework/Syphon")));
            if let Some(path) = path.filter(|p| p.exists()) {
                // SAFETY: Syphon's framework only registers its classes on load.
                match unsafe { libloading::Library::new(&path) } {
                    // kept loaded for the rest of the run: its classes stay registered
                    Ok(lib) => std::mem::forget(lib),
                    Err(e) => tracing::warn!(%e, "Syphon: couldn't load Syphon's framework"),
                }
            }
            let found =
                AnyClass::get(c"SyphonClientBase").is_some() && AnyClass::get(c"SyphonServerDirectory").is_some();
            if !found {
                tracing::info!("Syphon: no Syphon framework");
            }
            found
        })
    }

    /// `NSString` for `s` (toll-free bridged with `CFString`).
    pub fn ns_string(s: &str) -> CFRetained<CFString> {
        CFString::from_str(s)
    }

    /// The string `dict[key]`, when it's one.
    ///
    /// # Safety
    ///
    /// `dict` must be an `NSDictionary`.
    pub unsafe fn string_at(dict: *mut AnyObject, key: &CFString) -> String {
        let key = key as *const CFString as *const AnyObject;
        // SAFETY: `dict` is a dictionary; the key is a string.
        let value: *mut AnyObject = unsafe { msg_send![dict, objectForKey: key] };
        let Some(value) = NonNull::new(value) else { return String::new() };
        // SAFETY: Syphon's descriptions keep strings under these keys (NSString is a CFString).
        let is_string: Bool = unsafe { msg_send![value.as_ptr(), isKindOfClass: AnyClass::get(c"NSString")] };
        if !is_string.as_bool() {
            return String::new();
        }
        unsafe { &*(value.as_ptr() as *const CFString) }.to_string()
    }

    /// The Syphon servers running now: ("[app] name", its UUID).
    pub fn senders() -> Vec<(String, String)> {
        let Some(directory) = framework().then(|| AnyClass::get(c"SyphonServerDirectory")).flatten() else {
            return Vec::new();
        };
        let (uuid_key, name_key, app_key) = (
            ns_string("SyphonServerDescriptionUUIDKey"),
            ns_string("SyphonServerDescriptionNameKey"),
            ns_string("SyphonServerDescriptionAppNameKey"),
        );
        autoreleasepool(|_| unsafe {
            let directory: *mut AnyObject = msg_send![directory, sharedDirectory];
            let servers: *mut AnyObject = msg_send![directory, servers];
            if servers.is_null() {
                return Vec::new();
            }
            let count: usize = msg_send![servers, count];
            (0..count)
                .filter_map(|i| {
                    let d: *mut AnyObject = msg_send![servers, objectAtIndex: i];
                    let uuid = string_at(d, &uuid_key);
                    let (app, name) = (string_at(d, &app_key), string_at(d, &name_key));
                    let label = match (app.is_empty(), name.is_empty()) {
                        (false, false) => format!("[{app}] {name}"),
                        (false, true) => app,
                        _ => name,
                    };
                    (!uuid.is_empty()).then_some((label, uuid))
                })
                .collect()
        })
    }
}

/// Spout (Windows): senders are found in the shared memory Spout's senders keep, and their
/// pictures are Direct3D 11 textures shared by a handle.
///
/// The protocol, as Spout's documentation describes it: a file mapping named `SpoutSenderNames`
/// holds the senders' names, each a NUL-terminated string in a 256-byte slot (unused slots start
/// with a NUL); a sender called `name` keeps a file mapping of that name holding its texture's
/// description: width, height, the shared texture's handle (a 32-bit legacy DXGI shared handle),
/// its DXGI format and its usage flags, each a 32-bit integer in that order. The handle is
/// opened with `ID3D11Device::OpenSharedResource`. A sender that stopped leaves no description
/// mapping behind (its name may linger in the list for a moment), so a name whose description
/// can't be opened is not offered. A sender may also keep a named mutex, `<name>_SpoutAccessMutex`,
/// that it holds while it writes its texture; a receiver waits for it (briefly) while it reads.
#[cfg(windows)]
pub mod spout {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{HANDLE, HMODULE};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
        ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_SAMPLE_DESC,
    };
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::{OpenMutexW, ReleaseMutex, WaitForSingleObject};

    /// The mapping that lists the senders.
    const LIST: &str = "SpoutSenderNames";
    /// One sender's name in the list.
    const SLOT: usize = 256;
    /// No more senders than this are read from the list.
    const MOST: usize = 256;
    /// `SYNCHRONIZE`: what waiting for a mutex needs.
    const SYNCHRONIZE: u32 = 0x0010_0000;
    /// How long a read waits for a sender that is writing its texture.
    const WAIT_MS: u32 = 33;

    /// A sender as its description says.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Sender {
        pub name: String,
        pub size: (u32, u32),
        /// The shared texture's 32-bit handle.
        pub handle: u32,
        /// Its `DXGI_FORMAT`.
        pub format: u32,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A named file mapping opened for reading and mapped whole.
    struct View {
        mapping: *mut c_void,
        base: *const u8,
        len: usize,
    }

    impl View {
        fn open(name: &str) -> Option<View> {
            let name = wide(name);
            // SAFETY: a NUL-terminated name; the handle and view are released in `drop`.
            unsafe {
                let mapping = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
                if mapping.is_null() {
                    return None;
                }
                let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
                if view.Value.is_null() {
                    CloseHandle(mapping);
                    return None;
                }
                let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                let got = VirtualQuery(view.Value, &mut info, size_of::<MEMORY_BASIC_INFORMATION>());
                let len = if got == 0 { 0 } else { info.RegionSize };
                Some(View { mapping, base: view.Value as *const u8, len })
            }
        }

        fn bytes(&self) -> &[u8] {
            // SAFETY: the view is mapped (and readable) for `len` bytes until it's dropped.
            unsafe { std::slice::from_raw_parts(self.base, self.len) }
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            // SAFETY: the view and the mapping were made in `open`.
            unsafe {
                UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.base as *mut c_void,
                });
                CloseHandle(self.mapping);
            }
        }
    }

    /// The names in the senders' list, in its order.
    fn names() -> Vec<String> {
        let Some(list) = View::open(LIST) else { return Vec::new() };
        list.bytes()
            .as_chunks::<SLOT>()
            .0
            .iter()
            .take(MOST)
            .filter_map(|slot| {
                let end = slot.iter().position(|&b| b == 0)?;
                (end > 0).then(|| String::from_utf8_lossy(&slot[..end]).into_owned())
            })
            .collect()
    }

    /// `name`'s description, when it has one now (and it's a texture this can read).
    pub fn sender(name: &str) -> Option<Sender> {
        let info = View::open(name)?;
        let b = info.bytes();
        if b.len() < 16 {
            return None;
        }
        let word = |i: usize| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
        let (width, height, handle, format) = (word(0), word(1), word(2), word(3));
        (width > 0 && height > 0 && width <= 16384 && height <= 16384 && handle != 0)
            .then(|| Sender { name: name.to_owned(), size: (width, height), handle, format })
    }

    /// The senders running now.
    pub fn senders() -> Vec<Sender> {
        names().iter().filter_map(|n| sender(n)).collect()
    }

    /// A sender's pictures: its texture opened on a Direct3D device here, copied to the CPU.
    pub struct Receiver {
        name: String,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        /// The texture as opened, for the description it was opened for.
        opened: Option<(Sender, ID3D11Texture2D)>,
        staging: Option<((u32, u32), DXGI_FORMAT, ID3D11Texture2D)>,
        mutex: *mut c_void,
    }

    // SAFETY: used by one thread at a time (the provider's); the device is multithread-protected.
    unsafe impl Send for Receiver {}

    impl Receiver {
        /// A receiver of the sender called `name`, when there is one now.
        pub fn open(name: &str) -> Option<Receiver> {
            sender(name)?;
            let device = match crate::buffers::device() {
                Some(d) => d,
                None => {
                    let (mut device, mut context) = (None, None);
                    // SAFETY: plain device creation on the default hardware adapter.
                    unsafe {
                        D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            None,
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            None,
                            Some(&mut context),
                        )
                    }
                    .ok()?;
                    device?
                }
            };
            let context = unsafe { device.GetImmediateContext() }.ok()?;
            let mutex_name = wide(&format!("{name}_SpoutAccessMutex"));
            // SAFETY: a NUL-terminated name; the handle is closed in `drop`.
            let mutex = unsafe { OpenMutexW(SYNCHRONIZE, 0, mutex_name.as_ptr()) };
            Some(Receiver { name: name.to_owned(), device, context, opened: None, staging: None, mutex })
        }

        /// The sender is still sharing.
        pub fn alive(&self) -> bool {
            sender(&self.name).is_some()
        }

        /// The sender's newest picture as BGRA rows packed in `out` (colours multiplied by alpha,
        /// or alpha set to 1 when `opaque`), and its size; `None` when it has nothing readable.
        pub fn read(&mut self, out: &mut Vec<u8>, opaque: bool) -> Option<(u32, u32)> {
            let now = sender(&self.name)?;
            if self.opened.as_ref().is_none_or(|(s, _)| *s != now) {
                self.opened = None;
                let mut texture: Option<ID3D11Texture2D> = None;
                // SAFETY: `handle` is the sender's shared texture handle (a legacy 32-bit one,
                // widened the way Windows does for handles shared between processes).
                let raw = HANDLE(now.handle as i32 as isize as *mut c_void);
                unsafe { self.device.OpenSharedResource(raw, &mut texture) }.ok()?;
                self.opened = Some((now.clone(), texture?));
            }
            let (_, texture) = self.opened.as_ref()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut desc) };
            let (swap, ignore_alpha) = match desc.Format {
                f if f == DXGI_FORMAT_B8G8R8A8_UNORM => (false, false),
                f if f == DXGI_FORMAT_B8G8R8X8_UNORM => (false, true),
                f if f == DXGI_FORMAT_R8G8B8A8_UNORM => (true, false),
                _ => return None,
            };
            let size = (desc.Width, desc.Height);
            if self.staging.as_ref().is_none_or(|(s, f, _)| *s != size || *f != desc.Format) {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: size.0,
                    Height: size.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging = None;
                unsafe { self.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }.ok()?;
                self.staging = Some((size, desc.Format, staging?));
            }
            let (_, _, staging) = self.staging.as_ref()?;
            // the sender holds its mutex while it writes: wait for it a moment (and read anyway
            // when it doesn't let go: a torn picture beats a frozen one)
            let held = !self.mutex.is_null() && unsafe { WaitForSingleObject(self.mutex, WAIT_MS) } == 0;
            unsafe { self.context.CopyResource(staging, texture) };
            if held {
                unsafe { ReleaseMutex(self.mutex) };
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe { self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.ok()?;
            let (w, h) = (size.0 as usize, size.1 as usize);
            let stride = mapped.RowPitch as usize;
            out.clear();
            out.reserve(w * h * 4);
            // SAFETY: the mapped subresource holds `h` rows `stride` bytes apart, `w` pixels each.
            let rows = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, stride * h) };
            for row in rows.chunks_exact(stride) {
                for px in row[..w * 4].as_chunks::<4>().0 {
                    let (b, g, r) = if swap { (px[2], px[1], px[0]) } else { (px[0], px[1], px[2]) };
                    let a = if opaque || ignore_alpha { 255 } else { px[3] };
                    if a == 255 {
                        out.extend_from_slice(&[b, g, r, 255]);
                    } else {
                        let mul = |v: u8| ((v as u16 * a as u16 + 127) / 255) as u8;
                        out.extend_from_slice(&[mul(b), mul(g), mul(r), a]);
                    }
                }
            }
            unsafe { self.context.Unmap(staging, 0) };
            Some(size)
        }
    }

    impl Drop for Receiver {
        fn drop(&mut self) {
            if !self.mutex.is_null() {
                // SAFETY: opened in `open`.
                unsafe { CloseHandle(self.mutex) };
            }
        }
    }
}
