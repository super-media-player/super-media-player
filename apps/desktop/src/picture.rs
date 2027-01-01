//! mpv's picture, drawn offscreen at the size of the video area and then
//! drawn into place in the window. mpv only ever sees that size, so the
//! picture sits where this frame's layout puts it. (Drawing the whole window
//! with margins, which mpv takes a moment later, left it one size behind
//! while the window was being resized: the picture jumped about.)
//!
//! The copy into the window is a textured rectangle, not glBlitFramebuffer:
//! blitting into the window fails where its buffer is multisampled, and with
//! some drivers it never reaches the screen.

use std::ffi::{CStr, CString, c_char, c_void};

use player_core::RenderContext;

const GL_VERSION: u32 = 0x1F02;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_CURRENT_PROGRAM: u32 = 0x8B8D;
const GL_VERTEX_ARRAY_BINDING: u32 = 0x85B5;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_ACTIVE_TEXTURE: u32 = 0x84E0;
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_NEAREST: i32 = 0x2600;
const GL_RGBA8: i32 = 0x8058;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_VIEWPORT: u32 = 0x0BA2;
const GL_COLOR_CLEAR_VALUE: u32 = 0x0C22;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_COLOR_WRITEMASK: u32 = 0x0C23;
const GL_BLEND: u32 = 0x0BE2;
const GL_CULL_FACE: u32 = 0x0B44;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_STENCIL_TEST: u32 = 0x0B90;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_TRIANGLE_STRIP: u32 = 0x0005;
const GL_PIXEL_UNPACK_BUFFER: u32 = 0x88EC;
const GL_PIXEL_UNPACK_BUFFER_BINDING: u32 = 0x88EF;

const VERTEX: &str = "
out vec2 v_uv;
void main() {
    vec2 c = vec2(float(gl_VertexID & 1), float((gl_VertexID >> 1) & 1));
    v_uv = vec2(c.x, 1.0 - c.y);
    gl_Position = vec4(c * 2.0 - 1.0, 0.0, 1.0);
}
";
const FRAGMENT: &str = "
uniform sampler2D u_tex;
in vec2 v_uv;
out vec4 color;
void main() {
    color = texture(u_tex, v_uv);
}
";

#[derive(Clone, Copy)]
struct Gl {
    get_string: unsafe extern "C" fn(u32) -> *const c_char,
    get_integerv: unsafe extern "C" fn(u32, *mut i32),
    get_floatv: unsafe extern "C" fn(u32, *mut f32),
    get_booleanv: unsafe extern "C" fn(u32, *mut u8),
    is_enabled: unsafe extern "C" fn(u32) -> u8,
    enable: unsafe extern "C" fn(u32),
    disable: unsafe extern "C" fn(u32),
    viewport: unsafe extern "C" fn(i32, i32, i32, i32),
    color_mask: unsafe extern "C" fn(u8, u8, u8, u8),
    clear_color: unsafe extern "C" fn(f32, f32, f32, f32),
    clear: unsafe extern "C" fn(u32),
    bind_fb: unsafe extern "C" fn(u32, u32),
    gen_fb: unsafe extern "C" fn(i32, *mut u32),
    del_fb: unsafe extern "C" fn(i32, *const u32),
    fb_tex: unsafe extern "C" fn(u32, u32, u32, u32, i32),
    gen_tex: unsafe extern "C" fn(i32, *mut u32),
    del_tex: unsafe extern "C" fn(i32, *const u32),
    bind_tex: unsafe extern "C" fn(u32, u32),
    active_texture: unsafe extern "C" fn(u32),
    tex_image: unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
    tex_parameteri: unsafe extern "C" fn(u32, u32, i32),
    create_shader: unsafe extern "C" fn(u32) -> u32,
    shader_source: unsafe extern "C" fn(u32, i32, *const *const c_char, *const i32),
    compile_shader: unsafe extern "C" fn(u32),
    get_shaderiv: unsafe extern "C" fn(u32, u32, *mut i32),
    delete_shader: unsafe extern "C" fn(u32),
    create_program: unsafe extern "C" fn() -> u32,
    attach_shader: unsafe extern "C" fn(u32, u32),
    link_program: unsafe extern "C" fn(u32),
    get_programiv: unsafe extern "C" fn(u32, u32, *mut i32),
    delete_program: unsafe extern "C" fn(u32),
    use_program: unsafe extern "C" fn(u32),
    get_uniform_location: unsafe extern "C" fn(u32, *const c_char) -> i32,
    uniform_1i: unsafe extern "C" fn(i32, i32),
    gen_vertex_arrays: unsafe extern "C" fn(i32, *mut u32),
    del_vertex_arrays: unsafe extern "C" fn(i32, *const u32),
    bind_vertex_array: unsafe extern "C" fn(u32),
    draw_arrays: unsafe extern "C" fn(u32, i32, i32),
    bind_buffer: unsafe extern "C" fn(u32, u32),
}

impl Gl {
    fn int(&self, name: u32) -> i32 {
        let mut v = 0;
        // SAFETY: the names asked for hold one integer.
        unsafe { (self.get_integerv)(name, &mut v) };
        v
    }
}

/// Create and use it only inside the rendering callbacks, where the window's
/// GL context is current.
pub struct Picture {
    gl: Gl,
    program: u32,
    vao: u32,
    fbo: u32,
    tex: u32,
    size: (i32, i32),
}

impl Picture {
    /// `None` when this OpenGL is too old (needs OpenGL 3.2 / OpenGL ES 3).
    pub fn new(get: &dyn Fn(&CStr) -> *const c_void) -> Option<Self> {
        unsafe fn f<T: Copy>(p: *const c_void) -> Option<T> {
            (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
        }
        // SAFETY: these are the GL functions of those names, and the window's
        // GL context is current.
        unsafe {
            let gl = Gl {
                get_string: f(get(c"glGetString"))?,
                get_integerv: f(get(c"glGetIntegerv"))?,
                get_floatv: f(get(c"glGetFloatv"))?,
                get_booleanv: f(get(c"glGetBooleanv"))?,
                is_enabled: f(get(c"glIsEnabled"))?,
                enable: f(get(c"glEnable"))?,
                disable: f(get(c"glDisable"))?,
                viewport: f(get(c"glViewport"))?,
                color_mask: f(get(c"glColorMask"))?,
                clear_color: f(get(c"glClearColor"))?,
                clear: f(get(c"glClear"))?,
                bind_fb: f(get(c"glBindFramebuffer"))?,
                gen_fb: f(get(c"glGenFramebuffers"))?,
                del_fb: f(get(c"glDeleteFramebuffers"))?,
                fb_tex: f(get(c"glFramebufferTexture2D"))?,
                gen_tex: f(get(c"glGenTextures"))?,
                del_tex: f(get(c"glDeleteTextures"))?,
                bind_tex: f(get(c"glBindTexture"))?,
                active_texture: f(get(c"glActiveTexture"))?,
                tex_image: f(get(c"glTexImage2D"))?,
                tex_parameteri: f(get(c"glTexParameteri"))?,
                create_shader: f(get(c"glCreateShader"))?,
                shader_source: f(get(c"glShaderSource"))?,
                compile_shader: f(get(c"glCompileShader"))?,
                get_shaderiv: f(get(c"glGetShaderiv"))?,
                delete_shader: f(get(c"glDeleteShader"))?,
                create_program: f(get(c"glCreateProgram"))?,
                attach_shader: f(get(c"glAttachShader"))?,
                link_program: f(get(c"glLinkProgram"))?,
                get_programiv: f(get(c"glGetProgramiv"))?,
                delete_program: f(get(c"glDeleteProgram"))?,
                use_program: f(get(c"glUseProgram"))?,
                get_uniform_location: f(get(c"glGetUniformLocation"))?,
                uniform_1i: f(get(c"glUniform1i"))?,
                gen_vertex_arrays: f(get(c"glGenVertexArrays"))?,
                del_vertex_arrays: f(get(c"glDeleteVertexArrays"))?,
                bind_vertex_array: f(get(c"glBindVertexArray"))?,
                draw_arrays: f(get(c"glDrawArrays"))?,
                bind_buffer: f(get(c"glBindBuffer"))?,
            };
            let version = (gl.get_string)(GL_VERSION);
            let es =
                !version.is_null() && CStr::from_ptr(version).to_bytes().starts_with(b"OpenGL ES");
            let head = if es {
                "#version 300 es\nprecision highp float;\n"
            } else {
                "#version 150\n"
            };
            let program = (gl.create_program)();
            for (kind, body) in [(GL_VERTEX_SHADER, VERTEX), (GL_FRAGMENT_SHADER, FRAGMENT)] {
                let source = CString::new(format!("{head}{body}")).ok()?;
                let shader = (gl.create_shader)(kind);
                (gl.shader_source)(shader, 1, &source.as_ptr(), std::ptr::null());
                (gl.compile_shader)(shader);
                let mut ok = 0;
                (gl.get_shaderiv)(shader, GL_COMPILE_STATUS, &mut ok);
                (gl.attach_shader)(program, shader);
                (gl.delete_shader)(shader);
                if ok == 0 {
                    (gl.delete_program)(program);
                    return None;
                }
            }
            (gl.link_program)(program);
            let mut ok = 0;
            (gl.get_programiv)(program, GL_LINK_STATUS, &mut ok);
            if ok == 0 {
                (gl.delete_program)(program);
                return None;
            }
            let old = gl.int(GL_CURRENT_PROGRAM) as u32;
            (gl.use_program)(program);
            (gl.uniform_1i)((gl.get_uniform_location)(program, c"u_tex".as_ptr()), 0);
            (gl.use_program)(old);
            let mut vao = 0;
            (gl.gen_vertex_arrays)(1, &mut vao);
            Some(Self {
                gl,
                program,
                vao,
                fbo: 0,
                tex: 0,
                size: (0, 0),
            })
        }
    }

    /// Have mpv draw its current frame and put it into `rect` (window pixels
    /// from the top left) of framebuffer `target`, which is `win_h` pixels
    /// high, with black around it. With no `rect`, mpv draws a tiny picture
    /// that is not shown: it waits for each frame to be drawn, and would
    /// stutter otherwise. The GL state is left as it was, apart from what mpv
    /// itself changes.
    pub fn draw(
        &mut self,
        ctx: &RenderContext,
        target: u32,
        win_h: i32,
        rect: Option<(i32, i32, i32, i32)>,
    ) {
        let gl = self.gl;
        // SAFETY: the window's GL context is current (rendering callback).
        unsafe {
            let program = gl.int(GL_CURRENT_PROGRAM) as u32;
            let vao = gl.int(GL_VERTEX_ARRAY_BINDING) as u32;
            let unit = gl.int(GL_ACTIVE_TEXTURE) as u32;
            (gl.active_texture)(GL_TEXTURE0);
            let tex = gl.int(GL_TEXTURE_BINDING_2D) as u32;
            let mut view = [0i32; 4];
            (gl.get_integerv)(GL_VIEWPORT, view.as_mut_ptr());
            let mut clear = [0f32; 4];
            (gl.get_floatv)(GL_COLOR_CLEAR_VALUE, clear.as_mut_ptr());
            let mut mask = [1u8; 4];
            (gl.get_booleanv)(GL_COLOR_WRITEMASK, mask.as_mut_ptr());
            let off = [
                GL_BLEND,
                GL_CULL_FACE,
                GL_DEPTH_TEST,
                GL_STENCIL_TEST,
                GL_SCISSOR_TEST,
            ];
            let was = off.map(|c| (gl.is_enabled)(c) != 0);
            off.iter().for_each(|c| (gl.disable)(*c));
            (gl.color_mask)(1, 1, 1, 1);

            let (w, h) = rect.map_or((2, 2), |r| (r.2, r.3));
            self.resize(w, h);
            // Top row first; the copy below turns it over. Asked to draw it
            // flipped, mpv writes the height into its shaders and compiles new
            // ones for every size, which stops the picture while the window is
            // being resized.
            if let Err(e) = ctx.render(self.fbo as i32, w, h, false) {
                log::warn!("{e}");
            }
            // mpv leaves its own state behind: set what drawing needs again.
            off.iter().for_each(|c| (gl.disable)(*c));
            (gl.color_mask)(1, 1, 1, 1);

            (gl.bind_fb)(GL_FRAMEBUFFER, target);
            if let Some((x, y, w, h)) = rect {
                // Black around the picture, as when mpv drew the whole window.
                (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
                (gl.clear)(GL_COLOR_BUFFER_BIT);
                (gl.viewport)(x, win_h - y - h, w, h);
                (gl.use_program)(self.program);
                (gl.bind_vertex_array)(self.vao);
                (gl.active_texture)(GL_TEXTURE0);
                (gl.bind_tex)(GL_TEXTURE_2D, self.tex);
                (gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            }

            (gl.bind_tex)(GL_TEXTURE_2D, tex);
            (gl.active_texture)(unit);
            (gl.bind_vertex_array)(vao);
            (gl.use_program)(program);
            (gl.viewport)(view[0], view[1], view[2], view[3]);
            (gl.clear_color)(clear[0], clear[1], clear[2], clear[3]);
            (gl.color_mask)(mask[0], mask[1], mask[2], mask[3]);
            off.iter()
                .zip(was)
                .filter(|(_, on)| *on)
                .for_each(|(c, _)| (gl.enable)(*c));
        }
    }

    /// Make the offscreen picture `w`×`h` pixels. Leaves texture unit 0 and
    /// the framebuffer bound to it.
    unsafe fn resize(&mut self, w: i32, h: i32) {
        let gl = self.gl;
        unsafe {
            if self.size == (w, h) {
                return;
            }
            if self.fbo == 0 {
                (gl.gen_fb)(1, &mut self.fbo);
                (gl.gen_tex)(1, &mut self.tex);
            }
            (gl.bind_tex)(GL_TEXTURE_2D, self.tex);
            // With a pixel buffer bound, the null below would mean "copy from
            // it" rather than "leave empty".
            let unpack = gl.int(GL_PIXEL_UNPACK_BUFFER_BINDING) as u32;
            (gl.bind_buffer)(GL_PIXEL_UNPACK_BUFFER, 0);
            (gl.tex_image)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            (gl.bind_buffer)(GL_PIXEL_UNPACK_BUFFER, unpack);
            // One texel per window pixel: no filtering, no mipmaps.
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            let fb = gl.int(GL_FRAMEBUFFER_BINDING) as u32;
            (gl.bind_fb)(GL_FRAMEBUFFER, self.fbo);
            (gl.fb_tex)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.tex,
                0,
            );
            (gl.bind_fb)(GL_FRAMEBUFFER, fb);
        }
        self.size = (w, h);
    }
}

impl Drop for Picture {
    /// Drop it only where the window's GL context is current (teardown).
    fn drop(&mut self) {
        let gl = self.gl;
        unsafe {
            if self.fbo != 0 {
                (gl.del_fb)(1, &self.fbo);
                (gl.del_tex)(1, &self.tex);
            }
            (gl.del_vertex_arrays)(1, &self.vao);
            (gl.delete_program)(self.program);
        }
    }
}
