//! Worker-owned Core Audio taps; the native realtime callback uses a bounded ring.
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::NonNull,
};

#[derive(Clone, Debug)]
pub struct Application {
    pub bundle_id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotRunning,
    AppBundleRequired,
    PermissionDenied,
    Unavailable,
    UnsupportedFormat,
    UnsupportedHost,
    Ambiguous,
}
impl Error {
    fn from_status(status: i32) -> Self {
        match status {
            1 => Self::NotRunning,
            3 => Self::AppBundleRequired,
            4 => Self::PermissionDenied,
            6 => Self::UnsupportedFormat,
            7 => Self::UnsupportedHost,
            8 => Self::Ambiguous,
            _ => Self::Unavailable,
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::NotRunning => "Waiting for the selected application to run and play audio",
            Self::AppBundleRequired => {
                "Open the packaged Acheflow macOS app to capture application audio"
            }
            Self::PermissionDenied => {
                "Allow Acheflow system audio recording in macOS System Settings, then retry"
            }
            Self::Unavailable => {
                "Cannot capture application audio. Check system audio recording permission and retry"
            }
            Self::UnsupportedFormat => "The application audio format is unsupported",
            Self::UnsupportedHost => {
                "Application audio capture requires macOS 14.2 or later on the media server"
            }
            Self::Ambiguous => {
                "Multiple copies of the selected application are running. Close extra copies or select another application"
            }
        }
    }
}

unsafe extern "C" {
    fn acheflow_application_audio_support() -> c_int;
    fn acheflow_audio_applications(
        context: *mut c_void,
        callback: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    fn acheflow_application_audio_open(identity: *const c_char, status: *mut c_int) -> *mut c_void;
    fn acheflow_application_audio_read(
        handle: *mut c_void,
        samples: *mut i16,
        pts: *mut i64,
    ) -> c_int;
    fn acheflow_application_audio_changed(handle: *mut c_void) -> bool;
    fn acheflow_application_audio_close(handle: *mut c_void);
}

pub fn support() -> Result<(), Error> {
    // SAFETY: Native availability check has no arguments or retained state.
    let status = unsafe { acheflow_application_audio_support() };
    if status == 0 {
        Ok(())
    } else {
        Err(Error::from_status(status))
    }
}

pub fn applications() -> Vec<Application> {
    extern "C" fn add(context: *mut c_void, identity: *const c_char, name: *const c_char) {
        if identity.is_null() || name.is_null() {
            return;
        }
        // SAFETY: Synchronous discovery borrows the vector and valid strings only for this call.
        unsafe {
            (&mut *context.cast::<Vec<Application>>()).push(Application {
                bundle_id: CStr::from_ptr(identity).to_string_lossy().into_owned(),
                name: CStr::from_ptr(name).to_string_lossy().into_owned(),
            });
        }
    }
    let mut result: Vec<Application> = Vec::new();
    // SAFETY: Discovery calls add serially and never retains the vector pointer.
    unsafe { acheflow_audio_applications(std::ptr::from_mut(&mut result).cast(), add) };
    result.sort_by(|a, b| a.name.cmp(&b.name).then(a.bundle_id.cmp(&b.bundle_id)));
    result
}

/// Must remain on the owning worker. Drop stops IO before releasing its ring.
pub struct Capture(NonNull<c_void>);
impl Capture {
    pub fn open(identity: &str) -> Result<Self, Error> {
        let identity = CString::new(identity).map_err(|_| Error::NotRunning)?;
        let mut status = 0;
        // SAFETY: Native code copies identity and returns an exclusively owned handle.
        let handle = unsafe { acheflow_application_audio_open(identity.as_ptr(), &mut status) };
        NonNull::new(handle)
            .map(Self)
            .ok_or_else(|| Error::from_status(status))
    }
    pub fn read(&mut self, samples: &mut [i16; 65536]) -> Result<Option<(usize, i64)>, Error> {
        let mut pts = 0;
        // SAFETY: Native read writes at most 32768 stereo frames, confined to this worker.
        let frames = unsafe {
            acheflow_application_audio_read(self.0.as_ptr(), samples.as_mut_ptr(), &mut pts)
        };
        match frames {
            0 => Ok(None),
            1..=32768 => Ok(Some((frames as usize * 2, pts))),
            _ => Err(Error::UnsupportedFormat),
        }
    }
    pub fn changed(&self) -> bool {
        // SAFETY: Only this worker accesses the live handle.
        unsafe { acheflow_application_audio_changed(self.0.as_ptr()) }
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: This is the unique owner; close synchronously drains IO before freeing storage.
        unsafe { acheflow_application_audio_close(self.0.as_ptr()) };
    }
}
