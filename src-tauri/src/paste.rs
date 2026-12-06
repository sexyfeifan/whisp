use enigo::{Direction, Enigo, Key, Keyboard, Settings};
#[cfg(target_os = "linux")]
use std::process::Command;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

#[derive(PartialEq)]
pub(crate) struct PasteTarget {
    #[cfg(target_os = "macos")]
    focus: macos::Focus,
    #[cfg(target_os = "windows")]
    id: usize,
    #[cfg(target_os = "linux")]
    focus: (u32, u32),
}

impl PasteTarget {
    pub(crate) fn capture() -> Option<Self> {
        #[cfg(target_os = "macos")]
        {
            Some(Self {
                focus: macos::Focus::capture()?,
            })
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
            let window = unsafe { GetForegroundWindow() };
            let mut pid = 0;
            if window.is_null() {
                return None;
            }
            unsafe { GetWindowThreadProcessId(window, &mut pid) };
            (pid != 0 && pid != std::process::id()).then_some(Self { id: window as usize })
        }
        #[cfg(target_os = "linux")]
        {
            Some(Self { focus: x11_focus()? })
        }
    }

    pub(crate) fn is_current(&self) -> bool {
        Self::capture().as_ref() == Some(self)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("XDG_SESSION_TYPE").is_some_and(|session| session == "wayland")
}

#[cfg(target_os = "linux")]
fn x11_focus() -> Option<(u32, u32)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    if is_wayland() {
        return None;
    }
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let active_atom = conn.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom;
    let pid_atom = conn.intern_atom(true, b"_NET_WM_PID").ok()?.reply().ok()?.atom;
    let window = conn
        .get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()?;
    let pid = conn
        .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()?;
    let focused = conn.get_input_focus().ok()?.reply().ok()?.focus;
    (pid != 0 && pid != std::process::id() && focused > 1 && focused != root).then_some((window, focused))
}

#[cfg(target_os = "macos")]
mod macos {
    use core_foundation::base::{CFType, CFTypeID, CFTypeRef, TCFType};
    use core_foundation::string::{CFString, CFStringRef};
    use std::os::raw::c_int;

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXUIElementCreateSystemWide() -> CFTypeRef;
        fn AXUIElementGetTypeID() -> CFTypeID;
        fn AXUIElementCopyAttributeValue(element: CFTypeRef, attribute: CFStringRef, value: *mut CFTypeRef) -> c_int;
        fn AXUIElementGetPid(element: CFTypeRef, pid: *mut c_int) -> c_int;
        fn AXUIElementSetMessagingTimeout(element: CFTypeRef, timeout: f32) -> c_int;
    }

    #[derive(PartialEq)]
    pub(super) struct Focus {
        pid: c_int,
        window: CFType,
        editor: CFType,
        title: Option<String>,
        document: Option<String>,
    }

    // AXUIElement values are retained opaque Core Foundation proxies. The recording
    // session moves them from the capture thread to the delivery thread for CFEqual.
    unsafe impl Send for Focus {}

    impl Focus {
        pub(super) fn capture() -> Option<Self> {
            if !super::is_accessibility_trusted() {
                return None;
            }

            let system = unsafe { AXUIElementCreateSystemWide() };
            if system.is_null() {
                return None;
            }
            let system = unsafe { CFType::wrap_under_create_rule(system) };
            unsafe { AXUIElementSetMessagingTimeout(system.as_CFTypeRef(), 0.3) };
            let app = copy_element(&system, "AXFocusedApplication")?;
            let mut pid = 0;
            let result = unsafe { AXUIElementGetPid(app.as_CFTypeRef(), &mut pid) };
            if result != 0 || pid <= 0 || pid as u32 == std::process::id() {
                return None;
            }

            let window = copy_element(&app, "AXFocusedWindow")?;
            let editor = copy_element(&app, "AXFocusedUIElement")?;
            if editor == window || editor == app {
                return None;
            }
            let title = copy_string(&window, "AXTitle");
            let document = copy_string(&window, "AXDocument");
            Some(Self {
                pid,
                window,
                editor,
                title,
                document,
            })
        }
    }

    fn copy_attribute(element: &CFType, name: &str) -> Option<CFType> {
        let name = CFString::new(name);
        let mut value: CFTypeRef = std::ptr::null();
        let result =
            unsafe { AXUIElementCopyAttributeValue(element.as_CFTypeRef(), name.as_concrete_TypeRef(), &mut value) };
        (result == 0 && !value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
    }

    fn copy_element(element: &CFType, name: &str) -> Option<CFType> {
        copy_attribute(element, name).filter(|value| value.type_of() == unsafe { AXUIElementGetTypeID() })
    }

    fn copy_string(element: &CFType, name: &str) -> Option<String> {
        copy_attribute(element, name)?
            .downcast::<CFString>()
            .map(|value| value.to_string())
    }
}

pub struct EnigoState(pub Mutex<Enigo>);

impl EnigoState {
    pub fn new() -> Result<Self, String> {
        let enigo = Enigo::new(&Settings::default()).map_err(|e| format!("Failed to initialize Enigo: {}", e))?;
        Ok(Self(Mutex::new(enigo)))
    }
}

/// Check if accessibility permission is granted (macOS)
pub fn is_accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn AXIsProcessTrusted() -> bool;
        }
        unsafe { AXIsProcessTrusted() }
    }
    #[cfg(not(target_os = "macos"))]
    true
}

/// Request accessibility permission using AXIsProcessTrustedWithOptions.
/// This adds the app to the Accessibility list and shows a system prompt.
pub fn request_accessibility_with_prompt() -> bool {
    #[cfg(target_os = "macos")]
    {
        if is_accessibility_trusted() {
            return true;
        }

        use core_foundation::base::TCFType;
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::CFString;

        extern "C" {
            fn AXIsProcessTrustedWithOptions(options: core_foundation::base::CFTypeRef) -> bool;
        }

        let key = CFString::new("AXTrustedCheckOptionPrompt");
        let value = CFBoolean::true_value();
        let options = CFDictionary::from_CFType_pairs(&[(key, value)]);

        unsafe { AXIsProcessTrustedWithOptions(options.as_CFTypeRef()) }
    }
    #[cfg(not(target_os = "macos"))]
    true
}

/// Simulate a paste only after the caller has verified the destination.
pub fn simulate_paste(app: &AppHandle) -> Result<(), String> {
    let result = enigo_paste(app);
    #[cfg(target_os = "linux")]
    if result.is_err() {
        let status = Command::new("xdotool").args(["key", "ctrl+v"]).status();
        if status.is_ok_and(|status| status.success()) {
            return Ok(());
        }
    }
    result
}

fn enigo_paste(app: &AppHandle) -> Result<(), String> {
    if app.try_state::<EnigoState>().is_none() {
        if !is_accessibility_trusted() {
            return Err("Accessibility not granted".into());
        }
        app.manage(EnigoState::new()?);
    }
    let state = app.try_state::<EnigoState>().ok_or("Enigo not initialized")?;
    let mut enigo = state.0.lock().map_err(|error| error.to_string())?;

    #[cfg(target_os = "macos")]
    let (modifier, v_key) = (Key::Meta, Key::Other(9));
    #[cfg(target_os = "windows")]
    let (modifier, v_key) = (Key::Control, Key::Other(0x56));
    #[cfg(target_os = "linux")]
    let (modifier, v_key) = (Key::Control, Key::Unicode('v'));

    enigo
        .key(modifier, Direction::Press)
        .map_err(|error| error.to_string())?;
    std::thread::sleep(std::time::Duration::from_millis(20));
    let press = enigo.key(v_key, Direction::Click);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let release = enigo.key(modifier, Direction::Release);
    press.and(release).map_err(|error| error.to_string())
}
