//! Draws mpv's video into a texture that the UI shows as an ordinary image.
//!
//! The desktop app lets mpv draw straight into the window. Here Slint draws
//! with Skia, which remembers the OpenGL state and breaks when someone else
//! changes it. So mpv gets an OpenGL context of its own, which shares its
//! textures with the window's.

use std::ffi::{CStr, c_char, c_void};
use std::num::NonZeroU32;

use player_core::{NativeDisplay, Player, RenderContext};

type Handle = *mut c_void;

const EGL_NONE: i32 = 0x3038;
const EGL_CONFIG_ID: i32 = 0x3028;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_EXTENSIONS: i32 = 0x3055;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_DRAW: i32 = 0x3059;
const EGL_READ: i32 = 0x305A;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetCurrentDisplay() -> Handle;
    fn eglGetCurrentContext() -> Handle;
    fn eglGetCurrentSurface(which: i32) -> Handle;
    fn eglQueryContext(dpy: Handle, ctx: Handle, name: i32, value: *mut i32) -> u32;
    fn eglQueryString(dpy: Handle, name: i32) -> *const c_char;
    fn eglChooseConfig(
        dpy: Handle,
        attr: *const i32,
        out: *mut Handle,
        n: i32,
        got: *mut i32,
    ) -> u32;
    fn eglCreateContext(dpy: Handle, config: Handle, share: Handle, attr: *const i32) -> Handle;
    fn eglDestroyContext(dpy: Handle, ctx: Handle) -> u32;
    fn eglCreatePbufferSurface(dpy: Handle, config: Handle, attr: *const i32) -> Handle;
    fn eglDestroySurface(dpy: Handle, surface: Handle) -> u32;
    fn eglMakeCurrent(dpy: Handle, draw: Handle, read: Handle, ctx: Handle) -> u32;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
    fn eglGetError() -> i32;
}

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_RGBA8: u32 = 0x8058;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;

#[link(name = "GLESv3")]
unsafe extern "C" {
    fn glGenTextures(n: i32, out: *mut u32);
    fn glDeleteTextures(n: i32, tex: *const u32);
    fn glBindTexture(target: u32, tex: u32);
    fn glTexStorage2D(target: u32, levels: i32, format: u32, w: i32, h: i32);
    fn glTexParameteri(target: u32, name: u32, value: i32);
    fn glGenFramebuffers(n: i32, out: *mut u32);
    fn glDeleteFramebuffers(n: i32, fb: *const u32);
    fn glBindFramebuffer(target: u32, fb: u32);
    fn glFramebufferTexture2D(target: u32, at: u32, kind: u32, tex: u32, level: i32);
    fn glCheckFramebufferStatus(target: u32) -> u32;
    fn glFinish();
}

/// mpv's OpenGL context.
struct Context {
    display: Handle,
    context: Handle,
    /// Null where contexts work without a surface (nearly everywhere).
    surface: Handle,
}

/// Makes the window's context current again when dropped.
struct Restore {
    display: Handle,
    draw: Handle,
    read: Handle,
    context: Handle,
}

impl Drop for Restore {
    fn drop(&mut self) {
        // SAFETY: what was current when this was made, on the same thread.
        unsafe { eglMakeCurrent(self.display, self.draw, self.read, self.context) };
    }
}

impl Context {
    /// Sharing with the current context. Call it where the window's is current.
    fn new() -> Result<Self, String> {
        // SAFETY: plain EGL calls; every result is checked.
        unsafe {
            let display = eglGetCurrentDisplay();
            let window = eglGetCurrentContext();
            if display.is_null() || window.is_null() {
                return Err("the window has no OpenGL context".into());
            }
            let mut id = 0;
            if eglQueryContext(display, window, EGL_CONFIG_ID, &mut id) == 0 {
                return Err(format!("eglQueryContext: {:#x}", eglGetError()));
            }
            let mut config: Handle = std::ptr::null_mut();
            let mut found = 0;
            let wanted = [EGL_CONFIG_ID, id, EGL_NONE];
            if eglChooseConfig(display, wanted.as_ptr(), &mut config, 1, &mut found) == 0
                || found < 1
            {
                return Err(format!("no EGL config {id}"));
            }
            let attr = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
            let context = eglCreateContext(display, config, window, attr.as_ptr());
            if context.is_null() {
                return Err(format!("eglCreateContext: {:#x}", eglGetError()));
            }
            let mut this = Self {
                display,
                context,
                surface: std::ptr::null_mut(),
            };
            let extensions = eglQueryString(display, EGL_EXTENSIONS);
            let surfaceless = !extensions.is_null()
                && CStr::from_ptr(extensions)
                    .to_string_lossy()
                    .split(' ')
                    .any(|e| e == "EGL_KHR_surfaceless_context");
            if !surfaceless {
                let size = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
                this.surface = eglCreatePbufferSurface(display, config, size.as_ptr());
                if this.surface.is_null() {
                    return Err(format!("eglCreatePbufferSurface: {:#x}", eglGetError()));
                }
            }
            Ok(this)
        }
    }

    /// Make it current until the result is dropped.
    fn enter(&self) -> Result<Restore, String> {
        // SAFETY: this context is only ever used on the window's thread.
        unsafe {
            let restore = Restore {
                display: self.display,
                draw: eglGetCurrentSurface(EGL_DRAW),
                read: eglGetCurrentSurface(EGL_READ),
                context: eglGetCurrentContext(),
            };
            if eglMakeCurrent(self.display, self.surface, self.surface, self.context) == 0 {
                return Err(format!("eglMakeCurrent: {:#x}", eglGetError()));
            }
            Ok(restore)
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: not current any more (`Restore`), and used nowhere else.
        unsafe {
            if !self.surface.is_null() {
                eglDestroySurface(self.display, self.surface);
            }
            eglDestroyContext(self.display, self.context);
        }
    }
}

/// A texture mpv draws into.
#[derive(Default)]
struct Target {
    texture: u32,
    framebuffer: u32,
    size: (u32, u32),
}

/// Create, use and drop it only in the rendering callbacks.
pub struct Video {
    /// Dropped by hand, while `context` is current.
    mpv: Option<RenderContext>,
    target: Target,
    context: Context,
}

impl Video {
    pub fn new(
        player: &Player,
        on_frame: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let context = Context::new()?;
        let restore = context.enter()?;
        let mpv = RenderContext::new_opengl(
            player,
            NativeDisplay::None,
            None,
            // SAFETY: any name may be asked for.
            &|name| unsafe { eglGetProcAddress(name.as_ptr()) },
            on_frame,
        )
        .map_err(|e| e.to_string())?;
        drop(restore);
        Ok(Self {
            mpv: Some(mpv),
            target: Target::default(),
            context,
        })
    }

    /// Have mpv draw its newest frame, if there is one or the size changed.
    /// Returns an image to show instead of the last one when the size changed.
    pub fn draw(&mut self, size: (u32, u32)) -> Result<Option<slint::Image>, String> {
        let Some(mpv) = &self.mpv else {
            return Ok(None);
        };
        let _restore = self.context.enter()?;
        let resized = self.target.size != size;
        if !mpv.update() && !resized {
            return Ok(None);
        }
        // The old texture stays until the new one is drawn and shown.
        let old = if resized {
            let new = Target::new(size)?;
            Some(std::mem::replace(&mut self.target, new))
        } else {
            None
        };
        mpv.render(
            self.target.framebuffer as i32,
            size.0 as i32,
            size.1 as i32,
            false,
        )
        .map_err(|e| e.to_string())?;
        // SAFETY: the context is current. Tiled GPUs need glFinish so the
        // window's shared context sees the completed render before sampling.
        unsafe { glFinish() };
        let Some(old) = old else { return Ok(None) };
        drop(old);
        let id = NonZeroU32::new(self.target.texture).ok_or("no texture")?;
        // SAFETY: a texture shared with the window's context; the app takes
        // the image away before this is dropped.
        let image =
            unsafe { slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, size.into()) }
                .build();
        Ok(Some(image))
    }

    pub fn shown(&self) {
        if let Some(mpv) = &self.mpv {
            mpv.report_swap();
        }
    }
}

impl Target {
    fn new(size: (u32, u32)) -> Result<Self, String> {
        let (mut texture, mut framebuffer) = (0, 0);
        // SAFETY: called with mpv's context current.
        let status = unsafe {
            glGenTextures(1, &mut texture);
            glBindTexture(GL_TEXTURE_2D, texture);
            glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, size.0 as i32, size.1 as i32);
            for (name, value) in [
                (GL_TEXTURE_MIN_FILTER, GL_LINEAR),
                (GL_TEXTURE_MAG_FILTER, GL_LINEAR),
                (GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE),
                (GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE),
            ] {
                glTexParameteri(GL_TEXTURE_2D, name, value);
            }
            glBindTexture(GL_TEXTURE_2D, 0);
            glGenFramebuffers(1, &mut framebuffer);
            glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            glFramebufferTexture2D(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                texture,
                0,
            );
            let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            status
        };
        let this = Self {
            texture,
            framebuffer,
            size,
        };
        if status != GL_FRAMEBUFFER_COMPLETE {
            drop(this);
            return Err(format!("no {}x{} picture: {status:#x}", size.0, size.1));
        }
        Ok(this)
    }
}

impl Drop for Target {
    /// Must be dropped while mpv's context is current (or after zeroing names).
    fn drop(&mut self) {
        if self.framebuffer != 0 || self.texture != 0 {
            // SAFETY: names made by this context; zero is ignored.
            unsafe {
                glDeleteFramebuffers(1, &self.framebuffer);
                glDeleteTextures(1, &self.texture);
            }
            self.framebuffer = 0;
            self.texture = 0;
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        match self.context.enter() {
            Ok(_restore) => {
                self.mpv = None;
                drop(std::mem::take(&mut self.target));
            }
            // mpv must still be told, or it waits for its frames for ever.
            Err(e) => {
                log::error!("{e}");
                self.mpv = None;
                // Context is not current; don't issue GL deletes on the wrong context.
                self.target.framebuffer = 0;
                self.target.texture = 0;
            }
        }
    }
}
