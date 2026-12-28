//! Streams the app makes itself: `protocol://…` links that mpv reads through
//! a callback (mpv's `stream_cb` API).

use std::ffi::{CStr, c_char, c_int, c_void};

use mpv_sys::*;

use crate::{Player, Result, cstring};

/// One open stream. Reads happen on an mpv thread, one at a time.
pub trait StreamSource: Send {
    /// Fill the start of `buf`; the number of bytes, 0 at the end.
    fn read(&mut self, buf: &mut [u8]) -> usize;
}

type OpenFn = dyn Fn(&str) -> Option<Box<dyn StreamSource>> + Send + Sync;

struct RawOpenFn(*mut Box<OpenFn>);

// SAFETY: `OpenFn` is `Send + Sync`, and the raw pointer is only reclaimed
// inside `Inner::drop` after `mpv_terminate_destroy` completes.
unsafe impl Send for RawOpenFn {}

impl Player {
    /// Answer `protocol://` links: `open` gets the whole link and returns its
    /// stream, which can't seek. Once per protocol and player.
    pub fn add_protocol(
        &self,
        protocol: &str,
        open: impl Fn(&str) -> Option<Box<dyn StreamSource>> + Send + Sync + 'static,
    ) -> Result<()> {
        let name = cstring(protocol)?;
        let open: Box<Box<OpenFn>> = Box::new(Box::new(open));
        let raw = Box::into_raw(open);
        let inner = self.inner();
        let rc = unsafe {
            (inner.api.mpv_stream_cb_add_ro)(
                inner.handle,
                name.as_ptr(),
                raw.cast(),
                Some(open_trampoline),
            )
        };
        if rc < 0 {
            // SAFETY: mpv rejected registration so it will never call `open_trampoline` with `raw`.
            drop(unsafe { Box::from_raw(raw) });
            return inner.check(rc, || format!("protocol {protocol}"));
        }
        let owned = RawOpenFn(raw);
        inner
            .protocol_cleanups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Box::new(move || {
                let raw = owned;
                // SAFETY: called from `Inner::drop` after `mpv_terminate_destroy` completes.
                drop(unsafe { Box::from_raw(raw.0) });
            }));
        Ok(())
    }
}

unsafe extern "C" fn open_trampoline(
    user_data: *mut c_void,
    uri: *mut c_char,
    info: *mut mpv_stream_cb_info,
) -> c_int {
    if user_data.is_null() || uri.is_null() || info.is_null() {
        return MPV_ERROR_LOADING_FAILED;
    }
    let open = unsafe { &*(user_data as *const Box<OpenFn>) };
    let uri = unsafe { CStr::from_ptr(uri) }.to_string_lossy();
    let source = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| open(&uri)));
    let Ok(Some(source)) = source else {
        return MPV_ERROR_LOADING_FAILED;
    };
    let cookie: Box<Box<dyn StreamSource>> = Box::new(source);
    let info = unsafe { &mut *info };
    info.cookie = Box::into_raw(cookie).cast();
    info.read_fn = Some(read_trampoline);
    info.close_fn = Some(close_trampoline);
    0
}

unsafe extern "C" fn read_trampoline(cookie: *mut c_void, buf: *mut c_char, nbytes: u64) -> i64 {
    if cookie.is_null() || buf.is_null() {
        return -1;
    }
    if nbytes == 0 {
        return 0;
    }
    let len = usize::try_from(nbytes)
        .unwrap_or(isize::MAX as usize)
        .min(isize::MAX as usize);
    let source = unsafe { &mut *(cookie as *mut Box<dyn StreamSource>) };
    let buf = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), len) };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.read(buf)))
        .map_or(-1, |n| i64::try_from(n.min(len)).unwrap_or(i64::MAX))
}

unsafe extern "C" fn close_trampoline(cookie: *mut c_void) {
    if cookie.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(cookie as *mut Box<dyn StreamSource>) });
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OverReportingSource;
    impl StreamSource for OverReportingSource {
        fn read(&mut self, buf: &mut [u8]) -> usize {
            if !buf.is_empty() {
                buf[0] = b'x';
            }
            usize::MAX
        }
    }

    struct PanicOnDropSource;
    impl StreamSource for PanicOnDropSource {
        fn read(&mut self, _buf: &mut [u8]) -> usize {
            0
        }
    }
    impl Drop for PanicOnDropSource {
        fn drop(&mut self) {
            panic!("boom on drop");
        }
    }

    #[test]
    fn trampolines_guard_null_zero_overflow_and_panics() {
        let mut info = mpv_stream_cb_info {
            cookie: std::ptr::null_mut(),
            read_fn: None,
            seek_fn: None,
            size_fn: None,
            close_fn: None,
            cancel_fn: None,
        };
        let uri = std::ffi::CString::new("test://a").unwrap();
        let open: Box<Box<OpenFn>> = Box::new(Box::new(|_| Some(Box::new(OverReportingSource))));
        let open_ptr = Box::into_raw(open);

        // Null checks in open_trampoline.
        assert_eq!(
            unsafe { open_trampoline(std::ptr::null_mut(), uri.as_ptr() as *mut _, &mut info) },
            MPV_ERROR_LOADING_FAILED
        );
        assert_eq!(
            unsafe { open_trampoline(open_ptr.cast(), std::ptr::null_mut(), &mut info) },
            MPV_ERROR_LOADING_FAILED
        );
        assert_eq!(
            unsafe { open_trampoline(open_ptr.cast(), uri.as_ptr() as *mut _, std::ptr::null_mut()) },
            MPV_ERROR_LOADING_FAILED
        );

        // Valid open.
        assert_eq!(
            unsafe { open_trampoline(open_ptr.cast(), uri.as_ptr() as *mut _, &mut info) },
            0
        );
        let cookie = info.cookie;
        assert!(!cookie.is_null());

        // Null checks and nbytes == 0 in read_trampoline.
        let mut buf = [0u8; 4];
        assert_eq!(
            unsafe { read_trampoline(std::ptr::null_mut(), buf.as_mut_ptr().cast(), 4) },
            -1
        );
        assert_eq!(unsafe { read_trampoline(cookie, std::ptr::null_mut(), 4) }, -1);
        assert_eq!(
            unsafe { read_trampoline(cookie, buf.as_mut_ptr().cast(), 0) },
            0
        );

        // Over-reporting source is clamped to `len` (4), never overflows i64.
        assert_eq!(
            unsafe { read_trampoline(cookie, buf.as_mut_ptr().cast(), 4) },
            4
        );
        assert_eq!(buf[0], b'x');

        // Close valid cookie and null cookie safely.
        unsafe { close_trampoline(cookie) };
        unsafe { close_trampoline(std::ptr::null_mut()) };

        // Panic in Drop is caught by close_trampoline.
        let panicking: Box<Box<dyn StreamSource>> = Box::new(Box::new(PanicOnDropSource));
        unsafe { close_trampoline(Box::into_raw(panicking).cast()) };

        // Clean up test open closure.
        drop(unsafe { Box::from_raw(open_ptr) });
    }
}
