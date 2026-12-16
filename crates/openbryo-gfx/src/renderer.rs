//! Static-batch + dynamic-actor OpenGL 3.3 / GLES 3.0 renderer with compact RGB565 textures,
//! 8 active point lights, dynamic Mojave sky/time-of-day, animated water, crisp 2D HUD,
//! exact VRAM accounting, frustum culling, and offscreen PPM screenshots.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::os::raw::c_void;
use std::path::Path;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::math::{Aabb, Frustum, Mat3, Mat4, Transform, Vec3};
use openbryo_world::scene::{PointLight, Scene, WaterPlane};
use openbryo_world::{AlphaMode, Vertex};

use crate::gl::*;
use crate::hud::{HudRenderer, HudState};
use crate::shader::{SkyProgram, WaterProgram, WorldProgram, MAX_POINT_LIGHTS};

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

#[derive(Clone, Copy, Debug)]
pub struct MojaveEnvironment {
    pub sun_dir: Vec3,
    pub light_dir: Vec3,
    pub moon_dir: Vec3,
    pub sun_color: [f32; 3],
    pub ambient_color: [f32; 3],
    pub sky_top: [f32; 3],
    pub sky_mid: [f32; 3],
    pub sky_horizon: [f32; 3],
    pub ground_color: [f32; 3],
    pub fog_color: [f32; 3],
    pub night_factor: f32,
}

impl MojaveEnvironment {
    /// Compute smooth Mojave Desert sun, sky gradient, moonlight, and fog colors for `hour` in `0.0..24.0`.
    pub fn from_hour(hour: f32) -> Self {
        let h = hour.rem_euclid(24.0);

        // Sun elevation peaks at 12:30, rises around 6:00 (+X East), sets around 19:00 (-X West).
        let sun_angle = ((h - 6.0) / 13.0) * std::f32::consts::PI;
        let elev = sun_angle.sin(); // >0 during day, <0 at night
        let east_west = sun_angle.cos(); // +1 East at 6:00, -1 West at 19:00
        let sun_dir = Vec3::new(east_west * 0.92, -0.34, elev * 0.90).normalize_or_z();
        let moon_dir = Vec3::new(-east_west * 0.55, 0.42, 0.72).normalize_or_z();

        struct Key {
            h: f32,
            top: [f32; 3],
            mid: [f32; 3],
            hor: [f32; 3],
            sun: [f32; 3],
            amb: [f32; 3],
            gnd: [f32; 3],
            fog: [f32; 3],
            night: f32,
        }

        const KEYS: &[Key] = &[
            Key {
                h: 0.0,
                top: [0.02, 0.04, 0.11],
                mid: [0.04, 0.07, 0.15],
                hor: [0.08, 0.10, 0.17],
                sun: [0.22, 0.27, 0.38],
                amb: [0.24, 0.28, 0.38],
                gnd: [0.16, 0.17, 0.22],
                fog: [0.07, 0.09, 0.15],
                night: 1.0,
            },
            Key {
                h: 5.0,
                top: [0.05, 0.07, 0.18],
                mid: [0.15, 0.13, 0.25],
                hor: [0.28, 0.19, 0.24],
                sun: [0.30, 0.26, 0.30],
                amb: [0.28, 0.27, 0.34],
                gnd: [0.22, 0.20, 0.22],
                fog: [0.22, 0.17, 0.22],
                night: 0.75,
            },
            Key {
                h: 6.2,
                top: [0.18, 0.30, 0.56],
                mid: [0.66, 0.44, 0.40],
                hor: [0.96, 0.60, 0.36],
                sun: [1.14, 0.68, 0.40],
                amb: [0.46, 0.40, 0.36],
                gnd: [0.44, 0.34, 0.26],
                fog: [0.84, 0.58, 0.40],
                night: 0.06,
            },
            Key {
                h: 9.0,
                top: [0.20, 0.48, 0.84],
                mid: [0.48, 0.70, 0.90],
                hor: [0.84, 0.80, 0.69],
                sun: [1.08, 0.98, 0.84],
                amb: [0.50, 0.49, 0.46],
                gnd: [0.56, 0.46, 0.35],
                fog: [0.82, 0.76, 0.64],
                night: 0.0,
            },
            Key {
                h: 12.5,
                top: [0.17, 0.44, 0.84],
                mid: [0.44, 0.68, 0.90],
                hor: [0.84, 0.80, 0.70],
                sun: [1.14, 1.05, 0.90],
                amb: [0.54, 0.52, 0.49],
                gnd: [0.60, 0.48, 0.36],
                fog: [0.83, 0.78, 0.68],
                night: 0.0,
            },
            Key {
                h: 15.5,
                top: [0.23, 0.47, 0.78],
                mid: [0.56, 0.68, 0.80],
                hor: [0.88, 0.76, 0.58],
                sun: [1.12, 0.95, 0.74],
                amb: [0.52, 0.48, 0.43],
                gnd: [0.58, 0.44, 0.32],
                fog: [0.84, 0.74, 0.58],
                night: 0.0,
            },
            Key {
                h: 18.4,
                top: [0.15, 0.20, 0.44],
                mid: [0.76, 0.37, 0.23],
                hor: [0.99, 0.54, 0.22],
                sun: [1.30, 0.62, 0.25],
                amb: [0.46, 0.35, 0.29],
                gnd: [0.46, 0.30, 0.20],
                fog: [0.86, 0.50, 0.28],
                night: 0.04,
            },
            Key {
                h: 19.7,
                top: [0.06, 0.09, 0.22],
                mid: [0.24, 0.15, 0.25],
                hor: [0.42, 0.21, 0.19],
                sun: [0.38, 0.25, 0.24],
                amb: [0.30, 0.26, 0.31],
                gnd: [0.22, 0.19, 0.20],
                fog: [0.25, 0.17, 0.20],
                night: 0.68,
            },
            Key {
                h: 21.2,
                top: [0.02, 0.04, 0.11],
                mid: [0.04, 0.07, 0.15],
                hor: [0.08, 0.10, 0.17],
                sun: [0.22, 0.27, 0.38],
                amb: [0.24, 0.28, 0.38],
                gnd: [0.16, 0.17, 0.22],
                fog: [0.07, 0.09, 0.15],
                night: 1.0,
            },
            Key {
                h: 24.0,
                top: [0.02, 0.04, 0.11],
                mid: [0.04, 0.07, 0.15],
                hor: [0.08, 0.10, 0.17],
                sun: [0.22, 0.27, 0.38],
                amb: [0.24, 0.28, 0.38],
                gnd: [0.16, 0.17, 0.22],
                fog: [0.07, 0.09, 0.15],
                night: 1.0,
            },
        ];

        let mut i = 0usize;
        while i + 1 < KEYS.len() && h > KEYS[i + 1].h {
            i += 1;
        }
        let a = &KEYS[i];
        let b = &KEYS[(i + 1).min(KEYS.len() - 1)];
        let span = (b.h - a.h).max(1e-4);
        let t = ((h - a.h) / span).clamp(0.0, 1.0);
        // Smoothstep for gentle twilight transitions
        let s = t * t * (3.0 - 2.0 * t);

        let lerp3 = |x: [f32; 3], y: [f32; 3]| {
            [
                x[0] + (y[0] - x[0]) * s,
                x[1] + (y[1] - x[1]) * s,
                x[2] + (y[2] - x[2]) * s,
            ]
        };

        let night_factor = a.night + (b.night - a.night) * s;
        let light_dir = if sun_dir.z >= 0.04 {
            sun_dir
        } else {
            moon_dir
        };

        Self {
            sun_dir,
            light_dir,
            moon_dir,
            sun_color: lerp3(a.sun, b.sun),
            ambient_color: lerp3(a.amb, b.amb),
            sky_top: lerp3(a.top, b.top),
            sky_mid: lerp3(a.mid, b.mid),
            sky_horizon: lerp3(a.hor, b.hor),
            ground_color: lerp3(a.gnd, b.gnd),
            fog_color: lerp3(a.fog, b.fog),
            night_factor,
        }
    }

    pub fn format_clock(hour: f32) -> String {
        let h = hour.rem_euclid(24.0);
        let hh = h.floor() as u32 % 24;
        let mm = ((h - hh as f32) * 60.0).floor() as u32 % 60;
        format!("{hh:02}:{mm:02}")
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub draw_calls: usize,
    pub triangles: usize,
    pub culled_batches: usize,
    pub active_point_lights: usize,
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
    unlit: bool,
    aabb: Aabb,
}

struct GpuActorGroup {
    transform: Transform,
    aabb: Aabb,
    phase: f32,
    batches: Vec<GpuBatch>,
}

struct GpuWater {
    vao: GLuint,
    vbo: GLuint,
    vertex_count: GLsizei,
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
    water_prog: WaterProgram,
    hud: HudRenderer,
    empty_vao: GLuint,
    white_tex: GLuint,
    missing_tex: GLuint,
    textures: HashMap<String, GLuint>,
    batches: Vec<GpuBatch>,
    actors: Vec<GpuActorGroup>,
    point_lights: Vec<PointLight>,
    water: Option<GpuWater>,
    lighting: SceneLightingState,
    pub mem_stats: GpuMemoryStats,
}

impl Renderer {
    pub fn new(gl: Gl) -> Result<Self, String> {
        let world_prog = WorldProgram::build(&gl)?;
        let sky_prog = SkyProgram::build(&gl)?;
        let water_prog = WaterProgram::build(&gl)?;
        let hud = HudRenderer::new(&gl)?;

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
            water_prog,
            hud,
            empty_vao,
            white_tex,
            missing_tex,
            textures: HashMap::new(),
            batches: Vec::new(),
            actors: Vec::new(),
            point_lights: Vec::new(),
            water: None,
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
                delete_gpu_batch(&self.gl, &b);
            }
            for actor in self.actors.drain(..) {
                for b in &actor.batches {
                    delete_gpu_batch(&self.gl, b);
                }
            }
            if let Some(w) = self.water.take() {
                (self.gl.DeleteBuffers)(1, &w.vbo);
                (self.gl.DeleteVertexArrays)(1, &w.vao);
            }
            for (_, tex) in self.textures.drain() {
                (self.gl.DeleteTextures)(1, &tex);
            }
        }
        self.point_lights.clear();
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
        self.point_lights = scene.point_lights.clone();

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
                unlit: batch.unlit,
                aabb: batch.aabb,
            });
        }

        for actor in &scene.actors {
            let mut gpu_batches = Vec::with_capacity(actor.batches.len());
            for batch in &actor.batches {
                if batch.indices.is_empty() || batch.vertices.is_empty() {
                    continue;
                }
                let texture = match batch.texture_path.as_deref() {
                    Some(path) => self.get_or_upload_texture(path, vfs, max_tex, compact_tex),
                    None => self.white_tex,
                };
                let (vao, vbo, ebo) = upload_mesh(&self.gl, &batch.vertices, &batch.indices);
                self.mem_stats.geometry_vram_bytes += batch.vertices.len() * size_of::<Vertex>()
                    + batch.indices.len() * size_of::<u32>();
                gpu_batches.push(GpuBatch {
                    vao,
                    vbo,
                    ebo,
                    index_count: batch.indices.len() as GLsizei,
                    texture,
                    alpha_mode: batch.alpha_mode,
                    double_sided: batch.double_sided,
                    unlit: batch.unlit,
                    aabb: batch.aabb,
                });
            }
            if !gpu_batches.is_empty() {
                self.actors.push(GpuActorGroup {
                    transform: actor.transform,
                    aabb: actor.aabb,
                    phase: actor.phase,
                    batches: gpu_batches,
                });
            }
        }

        if let Some(wp) = scene.water {
            self.water = Some(upload_water_plane(&self.gl, wp));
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

    pub fn render(
        &self,
        camera: &Camera,
        width: i32,
        height: i32,
        time_sec: f32,
        hour: f32,
        hud: Option<&HudState>,
    ) -> FrameStats {
        let aspect = (width.max(1) as f32) / (height.max(1) as f32);
        let view = camera.view_matrix();
        let proj = camera.proj_matrix(aspect);
        let vp = proj.mul(&view);
        let frustum = Frustum::from_view_proj(&vp);

        let env = MojaveEnvironment::from_hour(hour);
        let (sun_dir, sun_color, ambient_color, sky_color, ground_color, fog_color) =
            if self.lighting.is_interior {
                (
                    self.lighting.sun_dir,
                    self.lighting.sun_color,
                    self.lighting.ambient_color,
                    self.lighting.sky_color,
                    self.lighting.ground_color,
                    self.lighting.fog_color,
                )
            } else {
                (
                    env.light_dir,
                    env.sun_color,
                    env.ambient_color,
                    env.sky_mid,
                    env.ground_color,
                    env.fog_color,
                )
            };

        // Pick up to MAX_POINT_LIGHTS nearest/most influential active point lights.
        let mut light_rel_rad = [0.0f32; MAX_POINT_LIGHTS * 4];
        let mut light_col_int = [0.0f32; MAX_POINT_LIGHTS * 4];
        let active_lights = self.select_active_lights(
            camera.pos,
            time_sec,
            &mut light_rel_rad,
            &mut light_col_int,
        );

        let mut stats = FrameStats {
            active_point_lights: active_lights,
            ..Default::default()
        };

        // Precompute visible actor model matrices with subtle idle breathing/sway.
        let visible_actors: Vec<(&GpuActorGroup, Mat4)> = self
            .actors
            .iter()
            .filter(|a| frustum.intersects_aabb(&a.aabb))
            .map(|a| (a, actor_idle_model_matrix(a, time_sec)))
            .collect();

        unsafe {
            (self.gl.Viewport)(0, 0, width.max(1), height.max(1));
            (self.gl.DepthMask)(GL_TRUE);
            if self.lighting.is_interior {
                (self.gl.ClearColor)(fog_color[0], fog_color[1], fog_color[2], 1.0);
            } else {
                (self.gl.ClearColor)(env.sky_top[0], env.sky_top[1], env.sky_top[2], 1.0);
            }
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

            // Sky pass for exteriors.
            if !self.lighting.is_interior {
                self.draw_sky(camera, aspect, &env);
            }

            (self.gl.UseProgram)(self.world_prog.program);
            (self.gl.UniformMatrix4fv)(self.world_prog.u_view_proj, 1, GL_FALSE, vp.c.as_ptr());
            (self.gl.UniformMatrix4fv)(
                self.world_prog.u_model,
                1,
                GL_FALSE,
                Mat4::IDENTITY.c.as_ptr(),
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_cam_pos,
                camera.pos.x,
                camera.pos.y,
                camera.pos.z,
            );
            (self.gl.Uniform1i)(self.world_prog.u_tex, 0);
            (self.gl.Uniform3f)(self.world_prog.u_sun_dir, sun_dir.x, sun_dir.y, sun_dir.z);
            (self.gl.Uniform3f)(
                self.world_prog.u_sun_color,
                sun_color[0],
                sun_color[1],
                sun_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_ambient_color,
                ambient_color[0],
                ambient_color[1],
                ambient_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_sky_color,
                sky_color[0],
                sky_color[1],
                sky_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_ground_color,
                ground_color[0],
                ground_color[1],
                ground_color[2],
            );
            (self.gl.Uniform3f)(
                self.world_prog.u_fog_color,
                fog_color[0],
                fog_color[1],
                fog_color[2],
            );
            (self.gl.Uniform2f)(
                self.world_prog.u_fog_range,
                self.lighting.fog_near,
                self.lighting.fog_far,
            );
            (self.gl.Uniform1i)(self.world_prog.u_num_lights, active_lights as GLint);
            if active_lights > 0 {
                (self.gl.Uniform4fv)(
                    self.world_prog.u_light_rel_rad,
                    MAX_POINT_LIGHTS as GLsizei,
                    light_rel_rad.as_ptr(),
                );
                (self.gl.Uniform4fv)(
                    self.world_prog.u_light_col_int,
                    MAX_POINT_LIGHTS as GLsizei,
                    light_col_int.as_ptr(),
                );
            }

            (self.gl.ActiveTexture)(GL_TEXTURE0);
            (self.gl.Enable)(GL_DEPTH_TEST);

            // Pass 1: Opaque world + opaque actors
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
            for (actor, model) in &visible_actors {
                (self.gl.UniformMatrix4fv)(self.world_prog.u_model, 1, GL_FALSE, model.c.as_ptr());
                for b in &actor.batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        self.draw_batch(b, &mut stats);
                    }
                }
            }
            (self.gl.UniformMatrix4fv)(
                self.world_prog.u_model,
                1,
                GL_FALSE,
                Mat4::IDENTITY.c.as_ptr(),
            );

            // Pass 2: Terrain alpha splats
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

            // Pass 3: Alpha-tested cutouts (foliage, fences, grates, actor hair/beards)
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
            for (actor, model) in &visible_actors {
                (self.gl.UniformMatrix4fv)(self.world_prog.u_model, 1, GL_FALSE, model.c.as_ptr());
                for b in &actor.batches {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    (self.gl.Uniform1f)(self.world_prog.u_alpha_ref, thresh as f32 / 255.0);
                    self.draw_batch(b, &mut stats);
                }
            }
            (self.gl.UniformMatrix4fv)(
                self.world_prog.u_model,
                1,
                GL_FALSE,
                Mat4::IDENTITY.c.as_ptr(),
            );

            // Pass 4: Water surface (if cell has valid XCLW water plane)
            if let Some(water) = &self.water {
                self.draw_water(
                    water,
                    &vp,
                    camera.pos,
                    time_sec,
                    sun_dir,
                    sun_color,
                    sky_color,
                    fog_color,
                    &mut stats,
                );
                // Rebind world program for alpha-blended pass
                (self.gl.UseProgram)(self.world_prog.program);
            }

            // Pass 5: Alpha-blended & additive transparent geometry (sorted back-to-front)
            let mut blended: Vec<(f32, &GpuBatch, Option<Mat4>)> = Vec::new();
            for b in &self.batches {
                if !matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                let d2 = b.aabb.center().sub(camera.pos).length_sq();
                blended.push((d2, b, None));
            }
            for (actor, model) in &visible_actors {
                let d2 = actor.aabb.center().sub(camera.pos).length_sq();
                for b in &actor.batches {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, b, Some(*model)));
                    }
                }
            }
            blended.sort_by(|a, b| b.0.total_cmp(&a.0));

            (self.gl.Enable)(GL_BLEND);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Uniform1f)(self.world_prog.u_alpha_ref, 0.01);
            for (_, b, model_opt) in blended {
                if matches!(b.alpha_mode, AlphaMode::Additive) {
                    (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE);
                } else {
                    (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                }
                let m = model_opt.unwrap_or(Mat4::IDENTITY);
                (self.gl.UniformMatrix4fv)(self.world_prog.u_model, 1, GL_FALSE, m.c.as_ptr());
                self.draw_batch(b, &mut stats);
            }

            (self.gl.DepthMask)(GL_TRUE);
            (self.gl.Disable)(GL_BLEND);
            (self.gl.BindVertexArray)(0);

            // Pass 6: Crisp 2D HUD overlay
            if let Some(hud_state) = hud {
                self.hud.draw(&self.gl, width, height, hud_state);
                stats.draw_calls += 1;
            }
        }

        stats
    }

    fn select_active_lights(
        &self,
        cam_pos: Vec3,
        time_sec: f32,
        out_rel_rad: &mut [f32; MAX_POINT_LIGHTS * 4],
        out_col_int: &mut [f32; MAX_POINT_LIGHTS * 4],
    ) -> usize {
        if self.point_lights.is_empty() {
            return 0;
        }
        let mut ranked: Vec<(f32, &PointLight)> = self
            .point_lights
            .iter()
            .map(|l| {
                let d = l.pos.sub(cam_pos).length();
                // Rank by normalized distance so bright close lights win cleanly.
                let score = d / l.radius.max(64.0) + d * 0.0005;
                (score, l)
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

        let count = ranked.len().min(MAX_POINT_LIGHTS);
        for (i, (_, l)) in ranked.into_iter().take(count).enumerate() {
            let rel = l.pos.sub(cam_pos);
            let mut intensity = l.intensity;
            if l.flicker {
                let wave = (time_sec * 7.3 + l.phase).sin() * 0.6
                    + (time_sec * 13.7 + l.phase * 1.9).cos() * 0.4;
                intensity *= 0.88 + 0.12 * wave;
            }
            out_rel_rad[i * 4] = rel.x;
            out_rel_rad[i * 4 + 1] = rel.y;
            out_rel_rad[i * 4 + 2] = rel.z;
            out_rel_rad[i * 4 + 3] = l.radius;

            out_col_int[i * 4] = l.color[0];
            out_col_int[i * 4 + 1] = l.color[1];
            out_col_int[i * 4 + 2] = l.color[2];
            out_col_int[i * 4 + 3] = intensity;
        }
        count
    }

    unsafe fn draw_sky(&self, camera: &Camera, aspect: f32, env: &MojaveEnvironment) {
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
            env.sun_dir.x,
            env.sun_dir.y,
            env.sun_dir.z,
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sun_color,
            env.sun_color[0],
            env.sun_color[1],
            env.sun_color[2],
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_moon_dir,
            env.moon_dir.x,
            env.moon_dir.y,
            env.moon_dir.z,
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_top,
            env.sky_top[0],
            env.sky_top[1],
            env.sky_top[2],
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_mid,
            env.sky_mid[0],
            env.sky_mid[1],
            env.sky_mid[2],
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_horizon,
            env.sky_horizon[0],
            env.sky_horizon[1],
            env.sky_horizon[2],
        );
        (self.gl.Uniform1f)(self.sky_prog.u_night_factor, env.night_factor);

        (self.gl.BindVertexArray)(self.empty_vao);
        (self.gl.DrawArrays)(GL_TRIANGLES, 0, 3);
        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Enable)(GL_DEPTH_TEST);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_water(
        &self,
        water: &GpuWater,
        vp: &Mat4,
        cam_pos: Vec3,
        time_sec: f32,
        sun_dir: Vec3,
        sun_color: [f32; 3],
        sky_color: [f32; 3],
        fog_color: [f32; 3],
        stats: &mut FrameStats,
    ) {
        (self.gl.Enable)(GL_BLEND);
        (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
        (self.gl.DepthMask)(GL_FALSE);
        (self.gl.Disable)(GL_CULL_FACE);

        (self.gl.UseProgram)(self.water_prog.program);
        (self.gl.UniformMatrix4fv)(self.water_prog.u_view_proj, 1, GL_FALSE, vp.c.as_ptr());
        (self.gl.Uniform3f)(self.water_prog.u_cam_pos, cam_pos.x, cam_pos.y, cam_pos.z);
        (self.gl.Uniform1f)(self.water_prog.u_time, time_sec);
        (self.gl.Uniform3f)(self.water_prog.u_sun_dir, sun_dir.x, sun_dir.y, sun_dir.z);
        (self.gl.Uniform3f)(
            self.water_prog.u_sun_color,
            sun_color[0],
            sun_color[1],
            sun_color[2],
        );
        (self.gl.Uniform3f)(
            self.water_prog.u_sky_color,
            sky_color[0],
            sky_color[1],
            sky_color[2],
        );
        (self.gl.Uniform3f)(
            self.water_prog.u_fog_color,
            fog_color[0],
            fog_color[1],
            fog_color[2],
        );
        (self.gl.Uniform2f)(
            self.water_prog.u_fog_range,
            self.lighting.fog_near,
            self.lighting.fog_far,
        );

        (self.gl.BindVertexArray)(water.vao);
        (self.gl.DrawArrays)(GL_TRIANGLES, 0, water.vertex_count);
        stats.draw_calls += 1;
        stats.triangles += (water.vertex_count as usize) / 3;
    }

    unsafe fn draw_batch(&self, b: &GpuBatch, stats: &mut FrameStats) {
        if b.double_sided {
            (self.gl.Disable)(GL_CULL_FACE);
        } else {
            (self.gl.Enable)(GL_CULL_FACE);
        }
        (self.gl.Uniform1f)(self.world_prog.u_unlit, if b.unlit { 1.0 } else { 0.0 });
        (self.gl.BindTexture)(GL_TEXTURE_2D, b.texture);
        (self.gl.BindVertexArray)(b.vao);
        (self.gl.DrawElements)(
            GL_TRIANGLES,
            b.index_count,
            GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        stats.draw_calls += 1;
        stats.triangles += (b.index_count as usize) / 3;
    }

    /// Render the scene (including HUD if provided) into an offscreen FBO of exact `(width, height)`
    /// and write a binary P6 PPM file.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_ppm<P: AsRef<Path>>(
        &self,
        camera: &Camera,
        width: i32,
        height: i32,
        time_sec: f32,
        hour: f32,
        hud: Option<&HudState>,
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

            stats = self.render(camera, w, h, time_sec, hour, hud);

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
        self.hud.destroy(&self.gl);
        unsafe {
            (self.gl.DeleteTextures)(1, &self.white_tex);
            (self.gl.DeleteTextures)(1, &self.missing_tex);
            (self.gl.DeleteVertexArrays)(1, &self.empty_vao);
            (self.gl.DeleteProgram)(self.world_prog.program);
            (self.gl.DeleteProgram)(self.sky_prog.program);
            (self.gl.DeleteProgram)(self.water_prog.program);
        }
    }
}

fn actor_idle_model_matrix(actor: &GpuActorGroup, time_sec: f32) -> Mat4 {
    let sway = (time_sec * 0.85 + actor.phase).sin() * 2.4_f32.to_radians();
    let breathe = (time_sec * 1.75 + actor.phase).sin() * 0.55;
    let rot = Mat3::from_axis_angle(Vec3::Z, sway).mul_mat3(&actor.transform.rotation);
    Mat4::from_transform(&Transform {
        translation: Vec3::new(
            actor.transform.translation.x,
            actor.transform.translation.y,
            actor.transform.translation.z + breathe,
        ),
        rotation: rot,
        scale: actor.transform.scale,
    })
}

unsafe fn delete_gpu_batch(gl: &Gl, b: &GpuBatch) {
    (gl.DeleteBuffers)(1, &b.ebo);
    (gl.DeleteBuffers)(1, &b.vbo);
    (gl.DeleteVertexArrays)(1, &b.vao);
}

fn upload_water_plane(gl: &Gl, wp: WaterPlane) -> GpuWater {
    let z = wp.height;
    let verts: [[f32; 3]; 6] = [
        [wp.min_x, wp.min_y, z],
        [wp.max_x, wp.min_y, z],
        [wp.max_x, wp.max_y, z],
        [wp.min_x, wp.min_y, z],
        [wp.max_x, wp.max_y, z],
        [wp.min_x, wp.max_y, z],
    ];
    let mut vao = 0;
    let mut vbo = 0;
    unsafe {
        (gl.GenVertexArrays)(1, &mut vao);
        (gl.BindVertexArray)(vao);
        (gl.GenBuffers)(1, &mut vbo);
        (gl.BindBuffer)(GL_ARRAY_BUFFER, vbo);
        (gl.BufferData)(
            GL_ARRAY_BUFFER,
            (verts.len() * size_of::<[f32; 3]>()) as GLsizeiptr,
            verts.as_ptr() as *const c_void,
            GL_STATIC_DRAW,
        );
        (gl.EnableVertexAttribArray)(0);
        (gl.VertexAttribPointer)(0, 3, GL_FLOAT, GL_FALSE, 12, std::ptr::null());
        (gl.BindVertexArray)(0);
    }
    GpuWater {
        vao,
        vbo,
        vertex_count: 6,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mojave_time_of_day_transitions_cleanly() {
        let noon = MojaveEnvironment::from_hour(12.5);
        let sunset = MojaveEnvironment::from_hour(18.5);
        let night = MojaveEnvironment::from_hour(23.0);

        assert!(noon.sun_dir.z > 0.7);
        assert_eq!(noon.night_factor, 0.0);
        // Golden sunset has strongly warmer red channel than blue
        assert!(sunset.sun_color[0] > sunset.sun_color[2] * 2.0);
        // Night enables starfield & moon
        assert!(night.night_factor > 0.9);
        assert_eq!(MojaveEnvironment::format_clock(15.5), "15:30");
    }
}
