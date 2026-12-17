//! Minimal OpenGL 3.3 Core / OpenGL ES 3.0 function table loaded via `SDL_GL_GetProcAddress`.

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_uint, c_void};

use crate::sdl::SdlWindow;

pub type GLenum = c_uint;
pub type GLboolean = u8;
pub type GLbitfield = c_uint;
pub type GLint = c_int;
pub type GLuint = c_uint;
pub type GLsizei = c_int;
pub type GLfloat = f32;
pub type GLintptr = isize;
pub type GLsizeiptr = isize;

pub const GL_FALSE: GLboolean = 0;
pub const GL_TRUE: GLboolean = 1;
pub const GL_NO_ERROR: GLenum = 0;

pub const GL_DEPTH_BUFFER_BIT: GLbitfield = 0x0000_0100;
pub const GL_COLOR_BUFFER_BIT: GLbitfield = 0x0000_4000;

pub const GL_TRIANGLES: GLenum = 0x0004;
pub const GL_LESS: GLenum = 0x0201;
pub const GL_LEQUAL: GLenum = 0x0203;
pub const GL_ONE: GLenum = 1;
pub const GL_SRC_ALPHA: GLenum = 0x0302;
pub const GL_ONE_MINUS_SRC_ALPHA: GLenum = 0x0303;
pub const GL_BACK: GLenum = 0x0405;
pub const GL_CCW: GLenum = 0x0901;
pub const GL_CULL_FACE: GLenum = 0x0B44;
pub const GL_DEPTH_TEST: GLenum = 0x0B71;
pub const GL_BLEND: GLenum = 0x0BE2;
pub const GL_UNPACK_ALIGNMENT: GLenum = 0x0CF5;
pub const GL_PACK_ALIGNMENT: GLenum = 0x0D05;
pub const GL_TEXTURE_2D: GLenum = 0x0DE1;
pub const GL_UNSIGNED_BYTE: GLenum = 0x1401;
pub const GL_UNSIGNED_INT: GLenum = 0x1405;
pub const GL_FLOAT: GLenum = 0x1406;
pub const GL_RGB: GLenum = 0x1907;
pub const GL_RGBA: GLenum = 0x1908;
pub const GL_NEAREST: GLint = 0x2600;
pub const GL_LINEAR: GLint = 0x2601;
pub const GL_LINEAR_MIPMAP_LINEAR: GLint = 0x2703;
pub const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
pub const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
pub const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
pub const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
pub const GL_REPEAT: GLint = 0x2901;
pub const GL_CLAMP_TO_EDGE: GLint = 0x812F;
pub const GL_TEXTURE_BASE_LEVEL: GLenum = 0x813C;
pub const GL_TEXTURE_MAX_LEVEL: GLenum = 0x813D;
pub const GL_POLYGON_OFFSET_FILL: GLenum = 0x8037;

pub const GL_RGB8: GLenum = 0x8051;
pub const GL_RGBA4: GLenum = 0x8056;
pub const GL_RGBA8: GLenum = 0x8058;
pub const GL_RGB565: GLenum = 0x8D62;
pub const GL_COMPRESSED_RGB8_ETC2: GLenum = 0x9274;
pub const GL_COMPRESSED_RGBA8_ETC2_EAC: GLenum = 0x9278;
pub const GL_UNSIGNED_SHORT_4_4_4_4: GLenum = 0x8033;
pub const GL_UNSIGNED_SHORT_5_6_5: GLenum = 0x8363;

pub const GL_TEXTURE0: GLenum = 0x84C0;
pub const GL_ARRAY_BUFFER: GLenum = 0x8892;
pub const GL_ELEMENT_ARRAY_BUFFER: GLenum = 0x8893;
pub const GL_STATIC_DRAW: GLenum = 0x88E4;
pub const GL_STREAM_DRAW: GLenum = 0x88E0;
pub const GL_DYNAMIC_DRAW: GLenum = 0x88E8;

pub const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
pub const GL_VERTEX_SHADER: GLenum = 0x8B31;
pub const GL_COMPILE_STATUS: GLenum = 0x8B81;
pub const GL_LINK_STATUS: GLenum = 0x8B82;
pub const GL_INFO_LOG_LENGTH: GLenum = 0x8B84;

pub const GL_FRAMEBUFFER: GLenum = 0x8D40;
pub const GL_RENDERBUFFER: GLenum = 0x8D41;
pub const GL_DEPTH_COMPONENT24: GLenum = 0x81A6;
pub const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;
pub const GL_DEPTH_ATTACHMENT: GLenum = 0x8D00;
pub const GL_FRAMEBUFFER_COMPLETE: GLenum = 0x8CD5;

pub const GL_VENDOR: GLenum = 0x1F00;
pub const GL_RENDERER: GLenum = 0x1F01;
pub const GL_VERSION: GLenum = 0x1F02;

#[allow(non_snake_case)]
pub struct Gl {
    pub GetError: unsafe extern "C" fn() -> GLenum,
    pub GetString: unsafe extern "C" fn(GLenum) -> *const u8,
    pub Viewport: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei),
    pub ClearColor: unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat),
    pub Clear: unsafe extern "C" fn(GLbitfield),
    pub Enable: unsafe extern "C" fn(GLenum),
    pub Disable: unsafe extern "C" fn(GLenum),
    pub DepthMask: unsafe extern "C" fn(GLboolean),
    pub DepthFunc: unsafe extern "C" fn(GLenum),
    pub BlendFunc: unsafe extern "C" fn(GLenum, GLenum),
    pub CullFace: unsafe extern "C" fn(GLenum),
    pub FrontFace: unsafe extern "C" fn(GLenum),
    pub PolygonOffset: unsafe extern "C" fn(GLfloat, GLfloat),
    pub PixelStorei: unsafe extern "C" fn(GLenum, GLint),
    pub ReadPixels: unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *mut c_void),

    pub GenVertexArrays: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub BindVertexArray: unsafe extern "C" fn(GLuint),
    pub DeleteVertexArrays: unsafe extern "C" fn(GLsizei, *const GLuint),

    pub GenBuffers: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub BindBuffer: unsafe extern "C" fn(GLenum, GLuint),
    pub BufferData: unsafe extern "C" fn(GLenum, GLsizeiptr, *const c_void, GLenum),
    pub BufferSubData: unsafe extern "C" fn(GLenum, GLintptr, GLsizeiptr, *const c_void),
    pub DeleteBuffers: unsafe extern "C" fn(GLsizei, *const GLuint),
    pub EnableVertexAttribArray: unsafe extern "C" fn(GLuint),
    pub VertexAttribPointer: unsafe extern "C" fn(GLuint, GLint, GLenum, GLboolean, GLsizei, *const c_void),

    pub DrawArrays: unsafe extern "C" fn(GLenum, GLint, GLsizei),
    pub DrawElements: unsafe extern "C" fn(GLenum, GLsizei, GLenum, *const c_void),

    pub GenTextures: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub BindTexture: unsafe extern "C" fn(GLenum, GLuint),
    pub ActiveTexture: unsafe extern "C" fn(GLenum),
    pub TexParameteri: unsafe extern "C" fn(GLenum, GLenum, GLint),
    pub TexImage2D: unsafe extern "C" fn(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, *const c_void),
    pub TexSubImage2D: unsafe extern "C" fn(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *const c_void),
    pub CompressedTexImage2D: unsafe extern "C" fn(GLenum, GLint, GLenum, GLsizei, GLsizei, GLint, GLsizei, *const c_void),
    pub GenerateMipmap: unsafe extern "C" fn(GLenum),
    pub DeleteTextures: unsafe extern "C" fn(GLsizei, *const GLuint),

    pub CreateShader: unsafe extern "C" fn(GLenum) -> GLuint,
    pub ShaderSource: unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint),
    pub CompileShader: unsafe extern "C" fn(GLuint),
    pub GetShaderiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    pub GetShaderInfoLog: unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut c_char),
    pub DeleteShader: unsafe extern "C" fn(GLuint),

    pub CreateProgram: unsafe extern "C" fn() -> GLuint,
    pub AttachShader: unsafe extern "C" fn(GLuint, GLuint),
    pub LinkProgram: unsafe extern "C" fn(GLuint),
    pub GetProgramiv: unsafe extern "C" fn(GLuint, GLenum, *mut GLint),
    pub GetProgramInfoLog: unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut c_char),
    pub UseProgram: unsafe extern "C" fn(GLuint),
    pub DeleteProgram: unsafe extern "C" fn(GLuint),

    pub GetUniformLocation: unsafe extern "C" fn(GLuint, *const c_char) -> GLint,
    pub Uniform1i: unsafe extern "C" fn(GLint, GLint),
    pub Uniform1f: unsafe extern "C" fn(GLint, GLfloat),
    pub Uniform2f: unsafe extern "C" fn(GLint, GLfloat, GLfloat),
    pub Uniform3f: unsafe extern "C" fn(GLint, GLfloat, GLfloat, GLfloat),
    pub Uniform4f: unsafe extern "C" fn(GLint, GLfloat, GLfloat, GLfloat, GLfloat),
    pub Uniform4fv: unsafe extern "C" fn(GLint, GLsizei, *const GLfloat),
    pub UniformMatrix4fv: unsafe extern "C" fn(GLint, GLsizei, GLboolean, *const GLfloat),

    pub GenFramebuffers: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub BindFramebuffer: unsafe extern "C" fn(GLenum, GLuint),
    pub DeleteFramebuffers: unsafe extern "C" fn(GLsizei, *const GLuint),
    pub CheckFramebufferStatus: unsafe extern "C" fn(GLenum) -> GLenum,
    pub GenRenderbuffers: unsafe extern "C" fn(GLsizei, *mut GLuint),
    pub BindRenderbuffer: unsafe extern "C" fn(GLenum, GLuint),
    pub RenderbufferStorage: unsafe extern "C" fn(GLenum, GLenum, GLsizei, GLsizei),
    pub FramebufferRenderbuffer: unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint),
    pub FramebufferTexture2D: unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint, GLint),
    pub DeleteRenderbuffers: unsafe extern "C" fn(GLsizei, *const GLuint),
}

impl Gl {
    pub fn load(win: &SdlWindow) -> Result<Self, String> {
        macro_rules! load_fn {
            ($name:ident, $ty:ty) => {{
                let full = concat!("gl", stringify!($name));
                let ptr = win.gl_get_proc_address(full);
                if ptr.is_null() {
                    return Err(format!("missing OpenGL symbol {full}"));
                }
                unsafe { std::mem::transmute::<*const c_void, $ty>(ptr) }
            }};
        }

        Ok(Self {
            GetError: load_fn!(GetError, unsafe extern "C" fn() -> GLenum),
            GetString: load_fn!(GetString, unsafe extern "C" fn(GLenum) -> *const u8),
            Viewport: load_fn!(Viewport, unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei)),
            ClearColor: load_fn!(ClearColor, unsafe extern "C" fn(GLfloat, GLfloat, GLfloat, GLfloat)),
            Clear: load_fn!(Clear, unsafe extern "C" fn(GLbitfield)),
            Enable: load_fn!(Enable, unsafe extern "C" fn(GLenum)),
            Disable: load_fn!(Disable, unsafe extern "C" fn(GLenum)),
            DepthMask: load_fn!(DepthMask, unsafe extern "C" fn(GLboolean)),
            DepthFunc: load_fn!(DepthFunc, unsafe extern "C" fn(GLenum)),
            BlendFunc: load_fn!(BlendFunc, unsafe extern "C" fn(GLenum, GLenum)),
            CullFace: load_fn!(CullFace, unsafe extern "C" fn(GLenum)),
            FrontFace: load_fn!(FrontFace, unsafe extern "C" fn(GLenum)),
            PolygonOffset: load_fn!(PolygonOffset, unsafe extern "C" fn(GLfloat, GLfloat)),
            PixelStorei: load_fn!(PixelStorei, unsafe extern "C" fn(GLenum, GLint)),
            ReadPixels: load_fn!(
                ReadPixels,
                unsafe extern "C" fn(GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *mut c_void)
            ),

            GenVertexArrays: load_fn!(GenVertexArrays, unsafe extern "C" fn(GLsizei, *mut GLuint)),
            BindVertexArray: load_fn!(BindVertexArray, unsafe extern "C" fn(GLuint)),
            DeleteVertexArrays: load_fn!(DeleteVertexArrays, unsafe extern "C" fn(GLsizei, *const GLuint)),

            GenBuffers: load_fn!(GenBuffers, unsafe extern "C" fn(GLsizei, *mut GLuint)),
            BindBuffer: load_fn!(BindBuffer, unsafe extern "C" fn(GLenum, GLuint)),
            BufferData: load_fn!(
                BufferData,
                unsafe extern "C" fn(GLenum, GLsizeiptr, *const c_void, GLenum)
            ),
            BufferSubData: load_fn!(
                BufferSubData,
                unsafe extern "C" fn(GLenum, GLintptr, GLsizeiptr, *const c_void)
            ),
            DeleteBuffers: load_fn!(DeleteBuffers, unsafe extern "C" fn(GLsizei, *const GLuint)),
            EnableVertexAttribArray: load_fn!(EnableVertexAttribArray, unsafe extern "C" fn(GLuint)),
            VertexAttribPointer: load_fn!(
                VertexAttribPointer,
                unsafe extern "C" fn(GLuint, GLint, GLenum, GLboolean, GLsizei, *const c_void)
            ),

            DrawArrays: load_fn!(DrawArrays, unsafe extern "C" fn(GLenum, GLint, GLsizei)),
            DrawElements: load_fn!(
                DrawElements,
                unsafe extern "C" fn(GLenum, GLsizei, GLenum, *const c_void)
            ),

            GenTextures: load_fn!(GenTextures, unsafe extern "C" fn(GLsizei, *mut GLuint)),
            BindTexture: load_fn!(BindTexture, unsafe extern "C" fn(GLenum, GLuint)),
            ActiveTexture: load_fn!(ActiveTexture, unsafe extern "C" fn(GLenum)),
            TexParameteri: load_fn!(TexParameteri, unsafe extern "C" fn(GLenum, GLenum, GLint)),
            TexImage2D: load_fn!(
                TexImage2D,
                unsafe extern "C" fn(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, *const c_void)
            ),
            TexSubImage2D: load_fn!(
                TexSubImage2D,
                unsafe extern "C" fn(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, *const c_void)
            ),
            CompressedTexImage2D: load_fn!(
                CompressedTexImage2D,
                unsafe extern "C" fn(GLenum, GLint, GLenum, GLsizei, GLsizei, GLint, GLsizei, *const c_void)
            ),
            GenerateMipmap: load_fn!(GenerateMipmap, unsafe extern "C" fn(GLenum)),
            DeleteTextures: load_fn!(DeleteTextures, unsafe extern "C" fn(GLsizei, *const GLuint)),

            CreateShader: load_fn!(CreateShader, unsafe extern "C" fn(GLenum) -> GLuint),
            ShaderSource: load_fn!(
                ShaderSource,
                unsafe extern "C" fn(GLuint, GLsizei, *const *const c_char, *const GLint)
            ),
            CompileShader: load_fn!(CompileShader, unsafe extern "C" fn(GLuint)),
            GetShaderiv: load_fn!(GetShaderiv, unsafe extern "C" fn(GLuint, GLenum, *mut GLint)),
            GetShaderInfoLog: load_fn!(
                GetShaderInfoLog,
                unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut c_char)
            ),
            DeleteShader: load_fn!(DeleteShader, unsafe extern "C" fn(GLuint)),

            CreateProgram: load_fn!(CreateProgram, unsafe extern "C" fn() -> GLuint),
            AttachShader: load_fn!(AttachShader, unsafe extern "C" fn(GLuint, GLuint)),
            LinkProgram: load_fn!(LinkProgram, unsafe extern "C" fn(GLuint)),
            GetProgramiv: load_fn!(GetProgramiv, unsafe extern "C" fn(GLuint, GLenum, *mut GLint)),
            GetProgramInfoLog: load_fn!(
                GetProgramInfoLog,
                unsafe extern "C" fn(GLuint, GLsizei, *mut GLsizei, *mut c_char)
            ),
            UseProgram: load_fn!(UseProgram, unsafe extern "C" fn(GLuint)),
            DeleteProgram: load_fn!(DeleteProgram, unsafe extern "C" fn(GLuint)),

            GetUniformLocation: load_fn!(GetUniformLocation, unsafe extern "C" fn(GLuint, *const c_char) -> GLint),
            Uniform1i: load_fn!(Uniform1i, unsafe extern "C" fn(GLint, GLint)),
            Uniform1f: load_fn!(Uniform1f, unsafe extern "C" fn(GLint, GLfloat)),
            Uniform2f: load_fn!(Uniform2f, unsafe extern "C" fn(GLint, GLfloat, GLfloat)),
            Uniform3f: load_fn!(Uniform3f, unsafe extern "C" fn(GLint, GLfloat, GLfloat, GLfloat)),
            Uniform4f: load_fn!(
                Uniform4f,
                unsafe extern "C" fn(GLint, GLfloat, GLfloat, GLfloat, GLfloat)
            ),
            Uniform4fv: load_fn!(Uniform4fv, unsafe extern "C" fn(GLint, GLsizei, *const GLfloat)),
            UniformMatrix4fv: load_fn!(
                UniformMatrix4fv,
                unsafe extern "C" fn(GLint, GLsizei, GLboolean, *const GLfloat)
            ),

            GenFramebuffers: load_fn!(GenFramebuffers, unsafe extern "C" fn(GLsizei, *mut GLuint)),
            BindFramebuffer: load_fn!(BindFramebuffer, unsafe extern "C" fn(GLenum, GLuint)),
            DeleteFramebuffers: load_fn!(DeleteFramebuffers, unsafe extern "C" fn(GLsizei, *const GLuint)),
            CheckFramebufferStatus: load_fn!(CheckFramebufferStatus, unsafe extern "C" fn(GLenum) -> GLenum),
            GenRenderbuffers: load_fn!(GenRenderbuffers, unsafe extern "C" fn(GLsizei, *mut GLuint)),
            BindRenderbuffer: load_fn!(BindRenderbuffer, unsafe extern "C" fn(GLenum, GLuint)),
            RenderbufferStorage: load_fn!(
                RenderbufferStorage,
                unsafe extern "C" fn(GLenum, GLenum, GLsizei, GLsizei)
            ),
            FramebufferRenderbuffer: load_fn!(
                FramebufferRenderbuffer,
                unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint)
            ),
            FramebufferTexture2D: load_fn!(
                FramebufferTexture2D,
                unsafe extern "C" fn(GLenum, GLenum, GLenum, GLuint, GLint)
            ),
            DeleteRenderbuffers: load_fn!(DeleteRenderbuffers, unsafe extern "C" fn(GLsizei, *const GLuint)),
        })
    }

    pub fn info_string(&self, name: GLenum) -> String {
        unsafe {
            let p = (self.GetString)(name);
            if p.is_null() {
                return "<unknown>".to_string();
            }
            std::ffi::CStr::from_ptr(p as *const c_char)
                .to_string_lossy()
                .into_owned()
        }
    }

    pub fn uniform_location(&self, prog: GLuint, name: &str) -> GLint {
        let c = CString::new(name).unwrap();
        unsafe { (self.GetUniformLocation)(prog, c.as_ptr()) }
    }
}
