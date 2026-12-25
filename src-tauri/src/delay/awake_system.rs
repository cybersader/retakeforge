//! The request itself, in each system's own way. All of them stop only what happens by itself when
//! nobody touches the computer. Choosing Sleep, closing a lid, locking the screen and an empty
//! battery work as before, and no saved setting changes.
use std::future::Future;

#[cfg(target_os = "linux")]
const APP: &str = "RetakeForge Replay";
/// Shown by the system to a person who asks why the screen stays on.
#[cfg(target_os = "linux")]
pub(super) const REASON: &str = "Playing delayed video";
#[cfg(not(target_os = "linux"))]
pub(super) const REASON: &str = "RetakeForge Replay is playing delayed video";

pub(crate) trait System: Send {
    type Hold: Hold;
    fn hold(&self) -> impl Future<Output = Result<Self::Hold, String>> + Send;
}
/// Dropping it ends the request.
pub(crate) trait Hold: Send + Sync {
    fn alive(&self) -> impl Future<Output = bool> + Send {
        async { true }
    }
    fn release(self) -> impl Future<Output = ()> + Send;
}

/// This computer.
pub(crate) struct Host;

/// `org.freedesktop.ScreenSaver` is what video players use on KDE Plasma, GNOME and most other
/// desktops. The desktop drops the request when the connection that made it closes.
#[cfg(target_os = "linux")]
mod host {
    use super::*;
    use zbus::Connection;

    const NAME: &str = "org.freedesktop.ScreenSaver";
    const PATH: &str = "/org/freedesktop/ScreenSaver";

    pub(crate) struct Request {
        connection: Connection,
        cookie: u32,
        /// The running service that accepted the request. A restarted one has another name.
        service: String,
    }
    async fn ask() -> zbus::Result<Request> {
        let connection = Connection::session().await?;
        let reply = connection
            .call_method(Some(NAME), PATH, Some(NAME), "Inhibit", &(APP, REASON))
            .await?;
        let service = reply.header().sender().map(ToString::to_string);
        Ok(Request {
            cookie: reply.body().deserialize()?,
            service: service.unwrap_or_default(),
            connection,
        })
    }
    impl System for Host {
        type Hold = Request;
        async fn hold(&self) -> Result<Request, String> {
            ask().await.map_err(|error| error.to_string())
        }
    }
    impl Hold for Request {
        async fn alive(&self) -> bool {
            const BUS: &str = "org.freedesktop.DBus";
            let answer = self
                .connection
                .call_method(
                    Some(BUS),
                    "/org/freedesktop/DBus",
                    Some(BUS),
                    "NameHasOwner",
                    &self.service,
                )
                .await;
            answer.is_ok_and(|reply| reply.body().deserialize().unwrap_or(false))
        }
        async fn release(self) {
            let bus = &self.connection;
            let _ = bus
                .call_method(Some(NAME), PATH, Some(NAME), "UnInhibit", &self.cookie)
                .await;
            // KDE Plasma does not start its idle times again by itself. If nobody touched the
            // computer, its screen would stay on and it would never sleep. GNOME needs no help and
            // refuses this.
            let _ = bus
                .call_method(Some(NAME), PATH, Some(NAME), "SimulateUserActivity", &())
                .await;
        }
    }
}

/// A power request belongs to the process, not to a thread. Closing the handle ends it.
#[cfg(target_os = "windows")]
mod host {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Power::{
                PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired,
                PowerSetRequest,
            },
            SystemServices::POWER_REQUEST_CONTEXT_VERSION,
            Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
        },
    };

    pub(crate) struct Request(#[allow(dead_code)] OwnedHandle);
    fn ask() -> std::io::Result<Request> {
        let mut reason: Vec<u16> = REASON.encode_utf16().chain([0]).collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: the context and its text live through the call, which copies them.
        let handle = unsafe { PowerCreateRequest(&context) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: a new handle that nothing else owns.
        let request = unsafe { OwnedHandle::from_raw_handle(handle) };
        for kind in [PowerRequestDisplayRequired, PowerRequestSystemRequired] {
            // SAFETY: the handle is open.
            if unsafe { PowerSetRequest(request.as_raw_handle(), kind) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(Request(request))
    }
    impl System for Host {
        type Hold = Request;
        async fn hold(&self) -> Result<Request, String> {
            ask().map_err(|error| error.to_string())
        }
    }
    impl Hold for Request {
        async fn release(self) {}
    }
}

/// The assertion video players use. It also keeps the computer itself awake.
#[cfg(target_os = "macos")]
mod host {
    use super::*;
    use std::ffi::{c_char, c_void, CString};

    const UTF8: u32 = 0x0800_0100;
    const LEVEL_ON: u32 = 255;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFRelease(object: *const c_void);
    }
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            kind: *const c_void,
            level: u32,
            name: *const c_void,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    struct Text(*const c_void);
    impl Text {
        fn new(text: &str) -> Option<Self> {
            let text = CString::new(text).ok()?;
            // SAFETY: a valid C string that the call copies.
            let made = unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) };
            (!made.is_null()).then_some(Self(made))
        }
    }
    impl Drop for Text {
        fn drop(&mut self) {
            // SAFETY: we own this one reference.
            unsafe { CFRelease(self.0) }
        }
    }
    pub(crate) struct Request(u32);
    impl Drop for Request {
        fn drop(&mut self) {
            // SAFETY: an assertion that this process created and has not released yet.
            unsafe { IOPMAssertionRelease(self.0) };
        }
    }
    fn ask() -> Result<Request, String> {
        let kind = Text::new("PreventUserIdleDisplaySleep").ok_or("no text")?;
        let name = Text::new(REASON).ok_or("no text")?;
        let mut id = 0;
        // SAFETY: both texts outlive the call, which writes one u32 that we own.
        match unsafe { IOPMAssertionCreateWithName(kind.0, LEVEL_ON, name.0, &mut id) } {
            0 => Ok(Request(id)),
            code => Err(format!("power assertion refused ({code:#x})")),
        }
    }
    impl System for Host {
        type Hold = Request;
        async fn hold(&self) -> Result<Request, String> {
            ask()
        }
    }
    impl Hold for Request {
        async fn release(self) {}
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod host {
    use super::*;
    pub(crate) enum Request {}
    impl System for Host {
        type Hold = Request;
        async fn hold(&self) -> Result<Request, String> {
            Err("not supported on this system".into())
        }
    }
    impl Hold for Request {
        async fn release(self) {}
    }
}
