//! Static-batch OpenGL 3.3 / GLES 3.0 renderer with compact RGB565 textures,
//! exact VRAM accounting, frustum culling, multi-pass alpha/splat ordering, and PPM screenshots.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::os::raw::c_void;
use std::path::Path;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::math::{Aabb, Frustum, Mat4, Vec3};
use openbryo_world::scene::Scene;
use openbryo_world::{AlphaMode, Vertex};

use crate::gl::*;
use crate::shader::{SkyProgram, WorldProgram};

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub pos: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub fov_y_deg: f32,
    pub z_near: f32,
    pub z_far: f32,
}

impl Camera {
    pub fn forward(&self) -> Vec3 {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        Vec3::new(yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()).normalize_or_z()
    }

    pub fn right(&self) -> Vec3 {
        self.forward().cross(Vec3::Z).normalize_or_z()
    }

    pub fn up(&self) -> Vec3 {
        self.right().cross(self.forward()).normalize_or_z()
    }

    pub fn view_matrix(&self) -> Mat4 {
        Mat4::look_at(self.pos, self.pos.add(self.forward()), Vec3::Z)
    }

    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        Mat4::perspective(self.fov_y_deg.to_radians(), aspect, self.z_near, self.z_far)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub draw_calls: usize,
    pub triangles: usize,
    pub culled_batches: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuMemoryStats {
    pub texture_count: usize,
    pub compact_rgb565_count: usize,
    pub rgba8_count: usize,
    pub missing_textures: usize,
    pub texture_vram_bytes: usize,
    pub geometry_vram_bytes: usize,
}

impl GpuMemoryStats {
    pub fn total_vram_bytes(&self) -> usize {
        self.texture_vram_bytes + self.geometry_vram_bytes
    }

    pub fn total_vram_mib(&self) -> f64 {
        self.total_vram_bytes() as f64 / (1024.0 * 1024.0)
    }

    pub fn texture_vram_mib(&self) -> f64 {
        self.texture_vram_bytes as f64 / (1024.0 * 1024.0)
    }
}

struct GpuBatch {
    vao: GLuint,
    vbo: GLuint,
    ebo: GLuint,
    index_count: GLsizei,
    texture: GLuint,
    alpha_mode: AlphaMode,
    double_sided: bool,
    aabb: Aabb,
}

struct SceneLightingState {
    is_interior: bool,
    sun_dir: Vec3,
    sun_color: [f32; 3],
    ambient_color: [f32; 3],
    sky_color: [f32; 3],
    ground_color: [f32; 3],
    fog_color: [f32; 3],
    fog_near: f32,
    fog_far: f32,
}

pub struct Renderer {
    gl: Gl,
    world_prog: WorldProgram,
    sky_prog: SkyProgram,
    empty_vao: GLuint,
    white_tex: GLuint,
    missing_tex: GLuint,
    textures: HashMap<String, GLuint>,
    batches: Vec<GpuBatch>,
    lighting: SceneLightingState,
    pub mem_stats: GpuMemoryStats,
}

impl Renderer {
    pub fn new(gl: Gl) -> Result<Self, String> {
        let world_prog = WorldProgram::build(&gl)?;
        let sky_prog = SkyProgram::build(&gl)?;

        let mut empty_vao = 0;
        unsafe {
            (gl.GenVertexArrays)(1, &mut empty_vao);
            (gl.PixelStorei)(GL_UNPACK_ALIGNMENT, 1);
            (gl.PixelStorei)(GL_PACK_ALIGNMENT, 1);
            (gl.Enable)(GL_DEPTH_TEST);
            (gl.DepthFunc)(GL_LESS);
            (gl.FrontFace)(GL_CCW);
            (gl.CullFace)(GL_BACK);
        }

        let white_tex = upload_solid_rgba(&gl, [255, 255, 255, 255]);
        let missing_tex = upload_solid_rgba(&gl, [185, 175, 160, 255]);

        Ok(Self {
            gl,
            world_prog,
            sky_prog,
            empty_vao,
            white_tex,
            missing_tex,
            textures: HashMap::new(),
            batches: Vec::new(),
            lighting: SceneLightingState {
                is_interior: false,
                sun_dir: Vec3::new(0.4, -0.5, 0.75).normalize_or_z(),
                sun_color: [1.0, 0.95, 0.85],
                ambient_color: [0.45, 0.45, 0.45],
                sky_color: [0.68, 0.80, 0.95],
                ground_color: [0.55, 0.45, 0.35],
                fog_color: [0.80, 0.72, 0.60],
                fog_near: 4500.0,
                fog_far: 16500.0,
            },
            mem_stats: GpuMemoryStats::default(),
        })
    }

    pub fn gl_info(&self) -> (String, String) {
        (
            self.gl.info_string(GL_RENDERER),
            self.gl.info_string(GL_VERSION),
        )
    }

    pub fn clear_scene(&mut self) {
        unsafe {
            for b in self.batches.drain(..) {
                (self.gl.DeleteBuffers)(1, &b.ebo);
                (self.gl.DeleteBuffers)(1, &b.vbo);
                (self.gl.DeleteVertexArrays)(1, &b.vao);
            }
            for (_, tex) in self.textures.drain() {
                (self.gl.DeleteTextures)(1, &tex);
            }
        }
        self.mem_stats = GpuMemoryStats::default();
    }

    pub fn upload_scene(&mut self, scene: &Scene, vfs: &Vfs, max_tex: u32, compact_tex: bool) {
        self.clear_scene();
        self.lighting = SceneLightingState {
            is_interior: scene.is_interior,
            sun_dir: scene.sun_dir,
            sun_color: scene.sun_color,
            ambient_color: scene.ambient_color,
            sky_color: scene.sky_color,
            ground_color: scene.ground_color,
            fog_color: scene.fog_color,
            fog_near: scene.fog_near,
            fog_far: scene.fog_far,
        };

        for batch in &scene.batches {
            if batch.indices.is_empty() || batch.vertices.is_empty() {
                continue;
            }
            let texture = match batch.texture_path.as_deref() {
                Some(path) => self.get_or_upload_texture(path, vfs, max_tex, compact_tex),
                None => self.white_tex,
            };

            let (vao, vbo, ebo) = upload_mesh(&self.gl, &batch.vertices, &batch.indices);
            self.mem_stats.geometry_vram_bytes +=
                batch.vertices.len() * size_of::<Vertex>() + batch.indices.len() * size_of::<u32>();

            self.batches.push(GpuBatch {
                vao,
                vbo,
                ebo,
                index_count: batch.indices.len() as GLsizei,
                texture,
                alpha_mode: batch.alpha_mode,
                double_sided: batch.double_sided,
                aabb: batch.aabb,
            });
        }
    }

    fn get_or_upload_texture(
        &mut self,
        path: &str,
        vfs: &Vfs,
        max_tex: u32,
        compact_tex: bool,
    ) -> GLuint {
        if let Some(&tex) = self.textures.get(path) {
            return tex;
        }

        let decoded = vfs
            .read(path)
            .ok()
            .and_then(|bytes| decode_dds(&bytes, max_tex).ok());

        let Some(img) = decoded else {
            self.mem_stats.missing_textures += 1;
            self.textures.insert(path.to_string(), self.missing_tex);
            return self.missing_tex;
        };

        let mut tex_id = 0;
        unsafe {
            (self.gl.GenTextures)(1, &mut tex_id);
            (self.gl.BindTexture)(GL_TEXTURE_2D, tex_id);
            (self.gl.PixelStorei)(GL_UNPACK_ALIGNMENT, 1);

            let use_rgb565 = compact_tex && !img.has_alpha;
            if use_rgb565 {
                let packed = img.to_rgb565();
                #[cfg(target_os = "macos")]
                let internal_fmt = GL_RGB as GLint;
                #[cfg(not(target_os = "macos"))]
                let internal_fmt = GL_RGB565 as GLint;

                (self.gl.TexImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    internal_fmt,
                    img.width as GLsizei,
                    img.height as GLsizei,
                    0,
                    GL_RGB,
                    GL_UNSIGNED_SHORT_5_6_5,
                    packed.as_ptr() as *const c_void,
                );
                self.mem_stats.compact_rgb565_count += 1;
            } else {
                (self.gl.TexImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA8 as GLint,
                    img.width as GLsizei,
                    img.height as GLsizei,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    img.rgba.as_ptr() as *const c_void,
                );
                self.mem_stats.rgba8_count += 1;
            }

            (self.gl.GenerateMipmap)(GL_TEXTURE_2D);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_LINEAR);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT);
        }

        self.mem_stats.texture_count += 1;
        self.mem_stats.texture_vram_bytes += img.estimated_gpu_bytes(compact_tex, true);
        self.textures.insert(path.to_string(), tex_id);
        tex_id
    }

    pub fn render(&self, camera: &Camera, width: i32, height: i32) -> FrameStats {
        let aspect = (width.max(1) as f32) / (height.max(1) as f32);
        let view = camera.view_matrix();
        let proj = camera.proj_matrix(aspect);
        let vp = proj.mul(&view);
        let frustum = Frustum::from_view_proj(&vp);

        let mut stats = FrameStats::default();

        unsafe {
            (self.gl.Viewport)(0, 0, width.max(1), height.max(1));
            (self.gl.DepthMask)(GL_TRUE);
            if self.lighting.is_interior {
                (self.gl.ClearColor)(
                    self.lighting.fog_color[0],
                    self.lighting.fog_color[1],
                    self.lighting.fog_color[2],
                    1.0,
                );
            } else {
                (self.gl.ClearColor)(
                    self.lighting.sky_color[0],
                    self.lighting.sky_color[1],
                    self.lighting.sky_color[2],
                    1.0,
                );
            }
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

            // Sky gradient pass for exteriors.
            if !self.lighting.is_interior {
                self.draw_sky(camera, aspect);
            }

            (self.gl.UseProgram)(self.world_prog.program);
            (self.gl.UniformMatrix4fv)(self.world_prog.u_mvp, 1, GL_FALSE, vp.c.as_ptr());
            (self.gl.Uniform3f)(
                self.world_prog.u_cam_pos,
                camera.pos.x,
                camera.pos.y,
                camera.pos.z,
            );
            (self.gl.Uniform1i)(self.world_prog.u_tex, 0);
            (self.gl.Uniform3f)(
                self.world_prog.u_sun_dir,
                self.lighting.sun_dir.x,
                self.lighting.sun_dir.y,
                self.lighting.sun_dir.z,
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_sun_color,
                self.lighting.sun_color[0],
                self.lighting.sun_color[1],
                self.lighting.sun_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_ambient_color,
                self.lighting.ambient_color[0],
                self.lighting.ambient_color[1],
                self.lighting.ambient_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_sky_color,
                self.lighting.sky_color[0],
                self.lighting.sky_color[1],
                self.lighting.sky_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_ground_color,
                self.lighting.ground_color[0],
                self.lighting.ground_color[1],
                self.lighting.ground_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_fog_color,
                self.lighting.fog_color[0],
                self.lighting.fog_color[1],
                self.lighting.fog_color[2],
            );
            (self.gl.Uniform2f)(
                self.world_prog.u_fog_range,
                self.lighting.fog_near,
                self.lighting.fog_far,
            );

            (self.gl.ActiveTexture)(GL_TEXTURE0);
            (self.gl.Enable)(GL_DEPTH_TEST);

            // Pass 1: Opaque
            (self.gl.Disable)(GL_BLEND);
            (self.gl.Disable)(GL_POLYGON_OFFSET_FILL);
            (self.gl.DepthFunc)(GL_LESS);
            (self.gl.DepthMask)(GL_TRUE);
            (self.gl.Uniform1f)(self.world_prog.u_alpha_ref, 0.0);
            for b in &self.batches {
                if !matches!(b.alpha_mode, AlphaMode::Opaque) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                self.draw_batch(b, &mut stats);
            }

            // Pass 2: Terrain alpha splats (layer-ordered with polygon offset to avoid z-fighting)
            (self.gl.Enable)(GL_BLEND);
            (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.gl.DepthFunc)(GL_LEQUAL);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Enable)(GL_POLYGON_OFFSET_FILL);
            (self.gl.PolygonOffset)(-1.0, -1.0);
            (self.gl.Uniform1f)(self.world_prog.u_alpha_ref, 0.004);
            for b in &self.batches {
                if !matches!(b.alpha_mode, AlphaMode::TerrainSplat) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                self.draw_batch(b, &mut stats);
            }
            (self.gl.Disable)(GL_POLYGON_OFFSET_FILL);

            // Pass 3: Alpha-tested cutouts (foliage, fences, grates)
            (self.gl.Disable)(GL_BLEND);
            (self.gl.DepthFunc)(GL_LESS);
            (self.gl.DepthMask)(GL_TRUE);
            for b in &self.batches {
                let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                    continue;
                };
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                (self.gl.Uniform1f)(self.world_prog.u_alpha_ref, thresh as f32 / 255.0);
                self.draw_batch(b, &mut stats);
            }

            // Pass 4: Alpha-blended transparent geometry (sorted back-to-front)
            let mut blended: Vec<(f32, &GpuBatch)> = Vec::new();
            for b in &self.batches {
                if !matches!(b.alpha_mode, AlphaMode::AlphaBlend) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                let d2 = b.aabb.center().sub(camera.pos).length_sq();
                blended.push((d2, b));
            }
            blended.sort_by(|a, b| b.0.total_cmp(&a.0));

            (self.gl.Enable)(GL_BLEND);
            (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Uniform1f)(self.world_prog.u_alpha_ref, 0.01);
            for (_, b) in blended {
                self.draw_batch(b, &mut stats);
            }

            (self.gl.DepthMask)(GL_TRUE);
            (self.gl.Disable)(GL_BLEND);
            (self.gl.BindVertexArray)(0);
        }

        stats
    }

    unsafe fn draw_sky(&self, camera: &Camera, aspect: f32) {
        let fwd = camera.forward();
        let right = camera.right();
        let up = camera.up();
        let tan_half = (0.5 * camera.fov_y_deg.to_radians()).tan();

        (self.gl.Disable)(GL_DEPTH_TEST);
        (self.gl.DepthMask)(GL_FALSE);
        (self.gl.Disable)(GL_CULL_FACE);
        (self.gl.Disable)(GL_BLEND);

        (self.gl.UseProgram)(self.sky_prog.program);
        (self.gl.Uniform3f)(self.sky_prog.u_cam_forward, fwd.x, fwd.y, fwd.z);
        (self.gl.Uniform3f)(self.sky_prog.u_cam_right, right.x, right.y, right.z);
        (self.gl.Uniform3f)(self.sky_prog.u_cam_up, up.x, up.y, up.z);
        (self.gl.Uniform2f)(self.sky_prog.u_proj_scale, tan_half * aspect, tan_half);
        (self.gl.Uniform3f)(
            self.sky_prog.u_sun_dir,
            self.lighting.sun_dir.x,
            self.lighting.sun_dir.y,
            self.lighting.sun_dir.z,
        );
        (self.gl.Uniform3f)(self.sky_prog.u_sky_top, 0.28, 0.50, 0.80);
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_horizon,
            self.lighting.fog_color[0],
            self.lighting.fog_color[1],
            self.lighting.fog_color[2],
        );

        (self.gl.BindVertexArray)(self.empty_vao);
        (self.gl.DrawArrays)(GL_TRIANGLES, 0, 3);
        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Enable)(GL_DEPTH_TEST);
    }

    unsafe fn draw_batch(&self, b: &GpuBatch, stats: &mut FrameStats) {
        if b.double_sided {
            (self.gl.Disable)(GL_CULL_FACE);
        } else {
            (self.gl.Enable)(GL_CULL_FACE);
        }
        (self.gl.BindTexture)(GL_TEXTURE_2D, b.texture);
        (self.gl.BindVertexArray)(b.vao);
        (self.gl.DrawElements)(GL_TRIANGLES, b.index_count, GL_UNSIGNED_INT, std::ptr::null());
        stats.draw_calls += 1;
        stats.triangles += (b.index_count as usize) / 3;
    }

    /// Render the scene into an offscreen FBO of exact `(width, height)` and write a binary PPM file.
    pub fn render_to_ppm<P: AsRef<Path>>(
        &self,
        camera: &Camera,
        width: i32,
        height: i32,
        out_path: P,
    ) -> Result<FrameStats, String> {
        let w = width.max(1);
        let h = height.max(1);

        let mut fbo = 0;
        let mut color_rb = 0;
        let mut depth_rb = 0;
        let stats;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];

        unsafe {
            (self.gl.GenFramebuffers)(1, &mut fbo);
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, fbo);

            (self.gl.GenRenderbuffers)(1, &mut color_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, color_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_RGBA8, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_RENDERBUFFER,
                color_rb,
            );

            (self.gl.GenRenderbuffers)(1, &mut depth_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, depth_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_RENDERBUFFER,
                depth_rb,
            );

            let status = (self.gl.CheckFramebufferStatus)(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
                (self.gl.DeleteRenderbuffers)(1, &depth_rb);
                (self.gl.DeleteRenderbuffers)(1, &color_rb);
                (self.gl.DeleteFramebuffers)(1, &fbo);
                return Err(format!("offscreen FBO incomplete: 0x{status:x}"));
            }

            stats = self.render(camera, w, h);

            (self.gl.PixelStorei)(GL_PACK_ALIGNMENT, 1);
            (self.gl.ReadPixels)(
                0,
                0,
                w,
                h,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_mut_ptr() as *mut c_void,
            );

            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.DeleteRenderbuffers)(1, &depth_rb);
            (self.gl.DeleteRenderbuffers)(1, &color_rb);
            (self.gl.DeleteFramebuffers)(1, &fbo);
        }

        // Write binary P6 PPM (flipping vertically from OpenGL bottom-left to image top-left).
        let mut f = File::create(out_path.as_ref())
            .map_err(|e| format!("failed to create PPM {}: {e}", out_path.as_ref().display()))?;
        write!(f, "P6\n{w} {h}\n255\n").map_err(|e| format!("PPM header write failed: {e}"))?;
        let mut row_rgb = vec![0u8; (w as usize) * 3];
        for y in (0..h as usize).rev() {
            let row_src = &pixels[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
            for x in 0..w as usize {
                row_rgb[x * 3] = row_src[x * 4];
                row_rgb[x * 3 + 1] = row_src[x * 4 + 1];
                row_rgb[x * 3 + 2] = row_src[x * 4 + 2];
            }
            f.write_all(&row_rgb)
                .map_err(|e| format!("PPM write failed: {e}"))?;
        }
        Ok(stats)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.clear_scene();
        unsafe {
            (self.gl.DeleteTextures)(1, &self.white_tex);
            (self.gl.DeleteTextures)(1, &self.missing_tex);
            (self.gl.DeleteVertexArrays)(1, &self.empty_vao);
            (self.gl.DeleteProgram)(self.world_prog.program);
            (self.gl.DeleteProgram)(self.sky_prog.program);
        }
    }
}

fn upload_solid_rgba(gl: &Gl, rgba: [u8; 4]) -> GLuint {
    let mut id = 0;
    unsafe {
        (gl.GenTextures)(1, &mut id);
        (gl.BindTexture)(GL_TEXTURE_2D, id);
        (gl.TexImage2D)(
            GL_TEXTURE_2D,
            0,
            GL_RGBA8 as GLint,
            1,
            1,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            rgba.as_ptr() as *const c_void,
        );
        (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    }
    id
}

fn upload_mesh(gl: &Gl, verts: &[Vertex], indices: &[u32]) -> (GLuint, GLuint, GLuint) {
    let mut vao = 0;
    let mut vbo = 0;
    let mut ebo = 0;
    let stride = size_of::<Vertex>() as GLsizei;

    unsafe {
        (gl.GenVertexArrays)(1, &mut vao);
        (gl.BindVertexArray)(vao);

        (gl.GenBuffers)(1, &mut vbo);
        (gl.BindBuffer)(GL_ARRAY_BUFFER, vbo);
        (gl.BufferData)(
            GL_ARRAY_BUFFER,
            (verts.len() * size_of::<Vertex>()) as GLsizeiptr,
            verts.as_ptr() as *const c_void,
            GL_STATIC_DRAW,
        );

        (gl.GenBuffers)(1, &mut ebo);
        (gl.BindBuffer)(GL_ELEMENT_ARRAY_BUFFER, ebo);
        (gl.BufferData)(
            GL_ELEMENT_ARRAY_BUFFER,
            (indices.len() * size_of::<u32>()) as GLsizeiptr,
            indices.as_ptr() as *const c_void,
            GL_STATIC_DRAW,
        );

        // layout(location=0) pos: [f32; 3] @ offset 0
        (gl.EnableVertexAttribArray)(0);
        (gl.VertexAttribPointer)(0, 3, GL_FLOAT, GL_FALSE, stride, std::ptr::null());
        // layout(location=1) normal: [f32; 3] @ offset 12
        (gl.EnableVertexAttribArray)(1);
        (gl.VertexAttribPointer)(1, 3, GL_FLOAT, GL_FALSE, stride, 12 as *const c_void);
        // layout(location=2) uv: [f32; 2] @ offset 24
        (gl.EnableVertexAttribArray)(2);
        (gl.VertexAttribPointer)(2, 2, GL_FLOAT, GL_FALSE, stride, 24 as *const c_void);
        // layout(location=3) color: [u8; 4] normalized @ offset 32
        (gl.EnableVertexAttribArray)(3);
        (gl.VertexAttribPointer)(3, 4, GL_UNSIGNED_BYTE, GL_TRUE, stride, 32 as *const c_void);

        (gl.BindVertexArray)(0);
    }

    (vao, vbo, ebo)
}
