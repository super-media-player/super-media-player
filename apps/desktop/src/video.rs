//! Draws mpv video underneath the Slint UI using Slint's rendering notifier.
//!
//! Slint clears the window, calls `BeforeRendering`, then draws the UI. We
//! render the current video frame in `BeforeRendering`, so the UI (with its
//! transparent window background) is composited on top of the video. mpv
//! draws into an offscreen image the size of the video area, copied into place.

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use player_core::{NativeDisplay, Player, RenderContext};
use slint::{ComponentHandle, GraphicsAPI, RenderingState};

use crate::AppWindow;

const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_VIEWPORT: u32 = 0x0BA2;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_PACK_ALIGNMENT: u32 = 0x0D05;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_SCISSOR_BOX: u32 = 0x0C10;
const GL_COLOR_CLEAR_VALUE: u32 = 0x0C22;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;

/// The few raw GL entry points we need besides mpv's own.
#[derive(Clone, Copy)]
struct Gl {
    get_integerv: unsafe extern "C" fn(u32, *mut i32),
    viewport: unsafe extern "C" fn(i32, i32, i32, i32),
    read_pixels: unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    pixel_storei: unsafe extern "C" fn(u32, i32),
    get_floatv: unsafe extern "C" fn(u32, *mut f32),
    is_enabled: unsafe extern "C" fn(u32) -> u8,
    enable: unsafe extern "C" fn(u32),
    disable: unsafe extern "C" fn(u32),
    scissor: unsafe extern "C" fn(i32, i32, i32, i32),
    clear_color: unsafe extern "C" fn(f32, f32, f32, f32),
    clear: unsafe extern "C" fn(u32),
}

impl Gl {
    fn load(get: &dyn Fn(&CStr) -> *const c_void) -> Option<Self> {
        unsafe fn f<T: Copy>(p: *const c_void) -> Option<T> {
            (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
        }
        unsafe {
            Some(Self {
                get_integerv: f(get(c"glGetIntegerv"))?,
                viewport: f(get(c"glViewport"))?,
                read_pixels: f(get(c"glReadPixels"))?,
                pixel_storei: f(get(c"glPixelStorei"))?,
                get_floatv: f(get(c"glGetFloatv"))?,
                is_enabled: f(get(c"glIsEnabled"))?,
                enable: f(get(c"glEnable"))?,
                disable: f(get(c"glDisable"))?,
                scissor: f(get(c"glScissor"))?,
                clear_color: f(get(c"glClearColor"))?,
                clear: f(get(c"glClear"))?,
            })
        }
    }

    fn integers<const N: usize>(&self, pname: u32) -> [i32; N] {
        let mut v = [0i32; N];
        unsafe { (self.get_integerv)(pname, v.as_mut_ptr()) };
        v
    }

    /// Fill the top `height` pixels of a `win_height`-tall framebuffer with
    /// `color`, leaving the GL state the UI renderer relies on as it was.
    fn fill_top_strip(&self, win_height: i32, height: i32, color: [f32; 4]) {
        if height <= 0 {
            return;
        }
        let mut old_clear = [0f32; 4];
        let old_box = self.integers::<4>(GL_SCISSOR_BOX);
        unsafe {
            (self.get_floatv)(GL_COLOR_CLEAR_VALUE, old_clear.as_mut_ptr());
            let had_scissor = (self.is_enabled)(GL_SCISSOR_TEST) != 0;
            (self.enable)(GL_SCISSOR_TEST);
            // GL's origin is bottom-left.
            (self.scissor)(0, win_height - height, i32::MAX / 2, height);
            (self.clear_color)(color[0], color[1], color[2], color[3]);
            (self.clear)(GL_COLOR_BUFFER_BIT);
            (self.clear_color)(old_clear[0], old_clear[1], old_clear[2], old_clear[3]);
            (self.scissor)(old_box[0], old_box[1], old_box[2], old_box[3]);
            if !had_scissor {
                (self.disable)(GL_SCISSOR_TEST);
            }
        }
    }
}

thread_local! {
    static ORIGIN: Cell<(f64, f64)> = const { Cell::new((0.0, 0.0)) };
}

/// Where mpv's drawing area starts in the window, in pixels from the top
/// left. mpv's own coordinates (`osd-dimensions`, overlays) count from there.
pub fn picture_origin() -> (f64, f64) {
    ORIGIN.with(Cell::get)
}

/// The area the UI keeps for the picture (below the menu bar, or the
/// visualizer window of the compact view): window pixels from the top left,
/// `(x, y, width, height)`. `None` while it has no room.
fn video_area(ui: &AppWindow) -> Option<(i32, i32, i32, i32)> {
    let window = ui.window();
    let scale = window.scale_factor() as f64;
    let size = window.size();
    let (w, h) = (size.width as f64, size.height as f64);
    // The menu bar sits above the content and is not part of root.height.
    let menu = (h - ui.get_content_height() as f64 * scale).max(0.0);
    let x = ui.get_video_x() as f64 * scale;
    let y = ui.get_video_y() as f64 * scale + menu;
    let x0 = x.round().clamp(0.0, w);
    let y0 = y.round().clamp(0.0, h);
    let x1 = (x + ui.get_video_width() as f64 * scale)
        .round()
        .clamp(0.0, w);
    let y1 = (y + ui.get_video_height() as f64 * scale)
        .round()
        .clamp(0.0, h);
    let rect = (x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32);
    (rect.2 >= 2 && rect.3 >= 2).then_some(rect)
}

/// The height of the title that lies over the top of the picture in the media
/// player view, in window pixels from the top, menu bar included.
fn title_bottom(ui: &AppWindow) -> f64 {
    let window = ui.window();
    let scale = window.scale_factor() as f64;
    let menu = (window.size().height as f64 - ui.get_content_height() as f64 * scale).max(0.0);
    if ui.get_s_view_mode() != 0 {
        0.0
    } else {
        56.0 * scale + menu
    }
}

/// `osd-margin-x`, `osd-margin-y` for mpv drawing only `rect`: text that
/// scripts show (top left) stays clear of the title. mpv counts these as if
/// its drawing area were 720 high.
fn osd_margins(ui: &AppWindow, (_, y, _, h): (i32, i32, i32, i32)) -> [i32; 2] {
    let title = (title_bottom(ui) - y as f64).max(0.0);
    [
        25,
        (title / h as f64 * 720.0 + 10.0).min(600.0).round() as i32,
    ]
}

/// Where mpv puts the picture when it draws the whole window (no offscreen
/// drawing): video margins in fractions of the window, and the OSD margins.
fn whole_window_layout(ui: &AppWindow) -> Option<([f64; 4], [i32; 2])> {
    let window = ui.window();
    let scale = window.scale_factor() as f64;
    let size = window.size();
    let (w, h) = (size.width as f64, size.height as f64);
    if w < 1.0 || h < 1.0 {
        return None;
    }
    // The menu bar sits above the content and is not part of root.height.
    let menu = (h - ui.get_content_height() as f64 * scale).max(0.0);
    let (x, y) = (
        ui.get_video_x() as f64 * scale,
        ui.get_video_y() as f64 * scale + menu,
    );
    let (vw, vh) = (
        ui.get_video_width() as f64 * scale,
        ui.get_video_height() as f64 * scale,
    );
    let clamp = |v: f64| (v.clamp(0.0, 0.95) * 1000.0).round() / 1000.0;
    let m = [
        clamp(x / w),
        clamp(y / h),
        clamp((w - x - vw) / w),
        clamp((h - y - vh) / h),
    ];
    let title = (title_bottom(ui) - y).max(0.0) / h;
    let osd = [
        (m[0] * w / h * 720.0 + 25.0).min(300.0).round() as i32,
        ((m[1] + title) * 720.0 + 10.0).min(600.0).round() as i32,
    ];
    Some((m, osd))
}

/// Dev aid: save the composited window (video + UI) to a PPM file after a delay.
pub struct SnapshotRequest {
    pub path: PathBuf,
    pub after: Duration,
    pub then_quit: bool,
}

pub struct VideoRenderer {
    /// Filled in once the playback engine has started (after the first frame).
    player: Rc<OnceCell<Rc<Player>>>,
    ctx: Option<RenderContext>,
    /// The GL context exists, but mpv's render context is not created yet.
    setup_pending: bool,
    gl: Option<Gl>,
    /// Whether the current file has a video track to draw.
    pub active: Rc<Cell<bool>>,
    snapshot: Option<(SnapshotRequest, Instant)>,
    on_first_frame: Option<Box<dyn FnOnce()>>,
    on_ready: Option<Box<dyn FnOnce()>>,
    /// mpv's picture, drawn offscreen (picture.rs).
    picture: Option<crate::picture::Picture>,
    /// Video margins (left, top, right, bottom) and `osd-margin-x`,
    /// `osd-margin-y` last sent to mpv.
    sent: Cell<Option<([f64; 4], [i32; 2])>>,
    /// Sends the `osd-margin`s once the window rests.
    osd_timer: slint::Timer,
    /// The MilkDrop visualizer, while it is on (milkdrop.rs).
    milkdrop: Option<crate::milkdrop::Renderer>,
    /// projectM failed to start in this context: don't retry every frame.
    milkdrop_failed: bool,
    /// Rounds the window's corners when it has no frame.
    corners: Option<crate::frame::Corners>,
}

impl VideoRenderer {
    /// Install the renderer on `ui`. `on_first_frame` runs after the window has
    /// been drawn once, so slow startup work can happen behind a visible
    /// splash. `on_ready` runs once `player` is set and mpv's render context
    /// exists (files given on the command line should be loaded only then,
    /// because mpv's `vo=libmpv` needs the render context to show video).
    pub fn install(
        ui: &AppWindow,
        player: Rc<OnceCell<Rc<Player>>>,
        active: Rc<Cell<bool>>,
        snapshot: Option<SnapshotRequest>,
        on_first_frame: impl FnOnce() + 'static,
        on_ready: impl FnOnce() + 'static,
    ) -> Result<(), slint::SetRenderingNotifierError> {
        let state = Rc::new(RefCell::new(VideoRenderer {
            player,
            ctx: None,
            setup_pending: false,
            gl: None,
            active,
            snapshot: snapshot.map(|s| (s, Instant::now())),
            on_first_frame: Some(Box::new(on_first_frame)),
            on_ready: Some(Box::new(on_ready)),
            picture: None,
            sent: Cell::new(None),
            osd_timer: slint::Timer::default(),
            milkdrop: None,
            milkdrop_failed: false,
            corners: None,
        }));
        let weak = ui.as_weak();
        ui.window().set_rendering_notifier(move |rs, api| {
            let Some(ui) = weak.upgrade() else { return };
            state.borrow_mut().notify(&ui, rs, api);
        })
    }

    fn notify(&mut self, ui: &AppWindow, state: RenderingState, api: &GraphicsAPI) {
        match state {
            RenderingState::RenderingSetup => {
                if let GraphicsAPI::NativeOpenGL { get_proc_address } = api {
                    self.gl = Gl::load(*get_proc_address);
                    self.picture = crate::picture::Picture::new(*get_proc_address);
                    if self.picture.is_none() {
                        log::warn!(
                            "no offscreen drawing (needs OpenGL 3.2): video fills the window"
                        );
                    }
                    self.corners = crate::frame::Corners::new(*get_proc_address);
                } else {
                    log::error!(
                        "video needs an OpenGL renderer, got {api:?}; video output disabled"
                    );
                }
                self.setup_pending = true;
            }
            RenderingState::BeforeRendering => {
                if self.setup_pending && self.player.get().is_some() {
                    self.setup_pending = false;
                    self.create_context(ui, api);
                }
                let Some(gl) = self.gl else { return };
                let size = ui.window().size();
                if let Some(ctx) = &self.ctx {
                    // Always let mpv process its update so it doesn't stall.
                    ctx.update();
                    if self.active.get() {
                        let [fbo] = gl.integers::<1>(GL_FRAMEBUFFER_BINDING);
                        let viewport = gl.integers::<4>(GL_VIEWPORT);
                        match (self.picture.as_mut(), video_area(ui)) {
                            (Some(picture), Some(rect)) => {
                                ORIGIN.set((rect.0 as f64, rect.1 as f64));
                                picture.draw(ctx, fbo as u32, size.height as i32, Some(rect));
                                self.send_layout(ui, [0.0; 4], osd_margins(ui, rect));
                            }
                            // No room for the picture: mpv still draws (out of
                            // sight), or it waits for each frame and stutters.
                            (Some(picture), None) => {
                                ORIGIN.set((0.0, 0.0));
                                picture.draw(ctx, fbo as u32, size.height as i32, None);
                            }
                            // No offscreen drawing: mpv draws the whole window and
                            // margins keep the picture in its area.
                            (None, _) => {
                                ORIGIN.set((0.0, 0.0));
                                if let Some((m, osd)) = whole_window_layout(ui) {
                                    self.send_layout(ui, m, osd);
                                }
                                let (w, h) = (size.width as i32, size.height as i32);
                                if let Err(e) = ctx.render(fbo, w, h, true) {
                                    log::warn!("{e}");
                                }
                            }
                        }
                        // mpv changes the viewport; give the UI renderer its own back.
                        unsafe {
                            (gl.viewport)(viewport[0], viewport[1], viewport[2], viewport[3])
                        };
                    }
                }
                self.draw_milkdrop(ui, api, gl);
                // The window is transparent so the video shows through, and the
                // menu bar draws no background of its own: give it an opaque one,
                // or the desktop shows through behind the menu titles.
                let scale = ui.window().scale_factor() as f64;
                let menu = (size.height as f64 - ui.get_content_height() as f64 * scale)
                    .max(0.0)
                    .round() as i32;
                // The top of the app background's gradient.
                let bg = slint::RgbaColor::<f32>::from(ui.get_bar_color());
                gl.fill_top_strip(size.height as i32, menu, [bg.red, bg.green, bg.blue, 1.0]);
            }
            RenderingState::AfterRendering => {
                if let Some(ctx) = &self.ctx {
                    ctx.report_swap();
                }
                if self.milkdrop.is_some() {
                    // projectM animates by itself: keep frames coming.
                    ui.window().request_redraw();
                }
                if let Some(f) = self.on_first_frame.take() {
                    // A short pause lets the compositor actually show the frame.
                    slint::Timer::single_shot(Duration::from_millis(30), f);
                }
                if ui.get_own_frame()
                    && let Some(corners) = &self.corners
                {
                    let size = ui.window().size();
                    let r = crate::frame::RADIUS as f32 * ui.window().scale_factor();
                    corners.draw(size.width as i32, size.height as i32, r);
                }
                self.maybe_snapshot(ui);
            }
            RenderingState::RenderingTeardown => {
                self.picture = None;
                self.milkdrop = None;
                self.milkdrop_failed = false;
                self.corners = None;
                self.ctx = None;
                self.gl = None;
            }
            _ => {}
        }
    }

    /// MilkDrop, in the area the UI keeps for the picture, while it is on.
    fn draw_milkdrop(&mut self, ui: &AppWindow, api: &GraphicsAPI, gl: Gl) {
        if !crate::milkdrop::active() {
            self.milkdrop = None;
            return;
        }
        if self.milkdrop.is_none() && !self.milkdrop_failed {
            if let GraphicsAPI::NativeOpenGL { get_proc_address } = api {
                self.milkdrop = crate::milkdrop::Renderer::new(*get_proc_address);
            }
            self.milkdrop_failed = self.milkdrop.is_none();
            if self.milkdrop_failed {
                log::warn!("MilkDrop could not start in this window");
            }
        }
        let Some(md) = self.milkdrop.as_mut() else {
            return;
        };
        let Some((x, top, w, h)) = video_area(ui) else {
            return;
        };
        let win_h = ui.window().size().height as i32;
        let [fbo] = gl.integers::<1>(GL_FRAMEBUFFER_BINDING);
        md.draw(fbo as u32, (x, win_h - top - h, w, h));
    }

    /// Send mpv where to draw: video margins in fractions of its drawing
    /// area (all zero when it draws only the video area), and how far text
    /// that scripts show stays from the top left. Only changes are sent, from
    /// a timer and without waiting: mpv may be waiting for this thread to
    /// draw. The text's place alone waits until the window rests, so that
    /// mpv isn't kept busy with it at every size on the way.
    fn send_layout(&self, ui: &AppWindow, m: [f64; 4], osd: [i32; 2]) {
        let Some(player) = self.player.get().cloned() else {
            return;
        };
        let before = self.sent.replace(Some((m, osd)));
        if before == Some((m, osd)) {
            return;
        }
        log::debug!(
            "video layout: window {:?}, margins {m:?}, osd {osd:?}",
            ui.window().size()
        );
        let set = |player: &Player, name: &str, v: &str| {
            if let Err(e) = player.command_async(&["set", name, v]) {
                log::debug!("{e}");
            }
        };
        if before.is_none_or(|(b, _)| b != m) {
            let player = player.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                for (name, v) in ["left", "top", "right", "bottom"].iter().zip(m) {
                    set(
                        &player,
                        &format!("video-margin-ratio-{name}"),
                        &v.to_string(),
                    );
                }
                // Subtitles may use black bars, but not room kept for the
                // controls below the picture: they would be under them.
                let below = m[3] > 0.0;
                set(&player, "sub-use-margins", if below { "no" } else { "yes" });
            });
        }
        let rest = if before.is_none() {
            Duration::ZERO
        } else {
            Duration::from_millis(200)
        };
        self.osd_timer
            .start(slint::TimerMode::SingleShot, rest, move || {
                set(&player, "osd-margin-x", &osd[0].to_string());
                set(&player, "osd-margin-y", &osd[1].to_string());
            });
    }

    /// Create mpv's render context on the window's GL context. Runs inside a
    /// rendering callback, where that context is current.
    fn create_context(&mut self, ui: &AppWindow, api: &GraphicsAPI) {
        let (Some(player), GraphicsAPI::NativeOpenGL { get_proc_address }) =
            (self.player.get(), api)
        else {
            self.ready();
            return;
        };
        let weak = ui.as_weak();
        let redraw = move || {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.window().request_redraw();
                }
            });
        };
        let display = native_display(ui);
        // On X11 mpv opens VA-API through the X display. On Wayland the
        // packaged engine can't (it is built without Wayland), so it needs
        // the GPU itself, or hardware decoding falls back to copying every
        // frame through system memory (slow for 4K).
        let render_node = match display {
            NativeDisplay::Wayland(_) => egl_render_node(*get_proc_address),
            _ => None,
        };
        log::info!(
            "video output: OpenGL render API, display {display:?}, GPU {}",
            render_node
                .as_deref()
                .map_or("from display".into(), |p| p.display().to_string())
        );
        match RenderContext::new_opengl(
            player,
            display,
            render_node.as_deref(),
            *get_proc_address,
            redraw,
        ) {
            Ok(ctx) => self.ctx = Some(ctx),
            Err(e) => log::error!("video output disabled: {e}"),
        }
        self.ready();
    }

    fn ready(&mut self) {
        if let Some(f) = self.on_ready.take() {
            // Defer so it runs outside the rendering callback.
            slint::Timer::single_shot(Duration::ZERO, f);
        }
    }

    fn maybe_snapshot(&mut self, ui: &AppWindow) {
        let due = matches!(&self.snapshot, Some((req, start)) if start.elapsed() >= req.after);
        if !due {
            if self.snapshot.is_some() {
                // Keep frames coming until the snapshot time.
                ui.window().request_redraw();
            }
            return;
        }
        let (req, _) = self.snapshot.take().unwrap();
        let Some(gl) = self.gl else { return };
        let size = ui.window().size();
        let (w, h) = (size.width as usize, size.height as usize);
        if w == 0 || h == 0 {
            if req.then_quit {
                let _ = slint::quit_event_loop();
            }
            return;
        }
        let Some(row_bytes) = w.checked_mul(4) else {
            return;
        };
        let Some(total_bytes) = row_bytes.checked_mul(h) else {
            return;
        };
        let mut rgba = vec![0u8; total_bytes];
        let [prev_align] = gl.integers::<1>(GL_PACK_ALIGNMENT);
        unsafe {
            (gl.pixel_storei)(GL_PACK_ALIGNMENT, 1);
            (gl.read_pixels)(
                0,
                0,
                w as i32,
                h as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                rgba.as_mut_ptr().cast(),
            );
            (gl.pixel_storei)(GL_PACK_ALIGNMENT, prev_align);
        }
        // GL rows are bottom-up; PPM is top-down RGB.
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for row in rgba.chunks_exact(row_bytes).rev() {
            for px in row.as_chunks::<4>().0 {
                ppm.extend_from_slice(&px[..3]);
            }
        }
        match std::fs::write(&req.path, ppm) {
            Ok(()) => log::info!("snapshot saved to {}", req.path.display()),
            Err(e) => log::error!("snapshot failed: {e}"),
        }
        if req.then_quit {
            let _ = slint::quit_event_loop();
        }
    }
}

/// The DRM render node (`/dev/dri/renderD128`) of the GPU the current EGL
/// context draws on, so hardware decoding uses the same GPU on a PC with two.
/// Falls back to the only render node there is. Call with an EGL context
/// current (GLX hands out stubs for EGL names, unsafe to call).
#[cfg(target_os = "linux")]
fn egl_render_node(get: &dyn Fn(&CStr) -> *const c_void) -> Option<PathBuf> {
    const EGL_EXTENSIONS: i32 = 0x3055;
    const EGL_DEVICE_EXT: i32 = 0x322C;
    const EGL_DRM_DEVICE_FILE_EXT: i32 = 0x3233;
    const EGL_DRM_RENDER_NODE_FILE_EXT: i32 = 0x3377;
    type QueryString = unsafe extern "C" fn(*mut c_void, i32) -> *const std::ffi::c_char;
    type GetCurrentDisplay = unsafe extern "C" fn() -> *mut c_void;
    type QueryDisplayAttrib = unsafe extern "C" fn(*mut c_void, i32, *mut isize) -> u32;
    type QueryDeviceString = unsafe extern "C" fn(*mut c_void, i32) -> *const std::ffi::c_char;

    let from_egl = || -> Option<PathBuf> {
        let load = |name: &CStr| {
            let p = get(name);
            (!p.is_null()).then_some(p)
        };
        // SAFETY: the pointers come from EGL's loader for these exact names
        // and signatures (EGL_EXT_device_query); an EGL context is current.
        unsafe {
            let query_string: QueryString = std::mem::transmute(load(c"eglQueryString")?);
            let client_exts = query_string(std::ptr::null_mut(), EGL_EXTENSIONS);
            if client_exts.is_null()
                || !CStr::from_ptr(client_exts)
                    .to_str()
                    .ok()?
                    .split_whitespace()
                    .any(|e| e == "EGL_EXT_device_query")
            {
                return None;
            }
            let current: GetCurrentDisplay = std::mem::transmute(load(c"eglGetCurrentDisplay")?);
            let attrib: QueryDisplayAttrib =
                std::mem::transmute(load(c"eglQueryDisplayAttribEXT")?);
            let string: QueryDeviceString = std::mem::transmute(load(c"eglQueryDeviceStringEXT")?);
            let dpy = current();
            let mut device: isize = 0;
            if dpy.is_null() || attrib(dpy, EGL_DEVICE_EXT, &mut device) == 0 || device == 0 {
                return None;
            }
            let query = |name| {
                let s = string(device as *mut c_void, name);
                (!s.is_null()).then(|| PathBuf::from(CStr::from_ptr(s).to_string_lossy().as_ref()))
            };
            query(EGL_DRM_RENDER_NODE_FILE_EXT)
                .or_else(|| query(EGL_DRM_DEVICE_FILE_EXT).and_then(|card| render_node_of(&card)))
        }
    };
    from_egl().or_else(|| {
        let nodes = render_nodes(std::path::Path::new("/dev/dri"));
        match nodes.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        }
    })
}

#[cfg(not(target_os = "linux"))]
fn egl_render_node(_: &dyn Fn(&CStr) -> *const c_void) -> Option<PathBuf> {
    None
}

/// `renderD*` entries of `dir`, sorted.
#[cfg(target_os = "linux")]
fn render_nodes(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        .map(|e| PathBuf::from("/dev/dri").join(e.file_name()))
        .collect();
    nodes.sort();
    nodes
}

/// The render node of the same GPU as `/dev/dri/cardN`.
#[cfg(target_os = "linux")]
fn render_node_of(card: &std::path::Path) -> Option<PathBuf> {
    let name = card.file_name()?;
    let sys = std::path::Path::new("/sys/class/drm")
        .join(name)
        .join("device/drm");
    render_nodes(&sys).into_iter().next()
}

/// The window's Wayland/X11 display, for zero-copy hardware decoding on Linux.
fn native_display(ui: &AppWindow) -> NativeDisplay {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    let handle = ui.window().window_handle();
    let Ok(display) = handle.display_handle() else {
        return NativeDisplay::None;
    };
    match display.as_raw() {
        RawDisplayHandle::Wayland(h) => NativeDisplay::Wayland(h.display.as_ptr()),
        RawDisplayHandle::Xlib(h) => h
            .display
            .map_or(NativeDisplay::None, |d| NativeDisplay::X11(d.as_ptr())),
        _ => NativeDisplay::None,
    }
}
