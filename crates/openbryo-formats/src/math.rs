//! Clean-room 3D math primitives for Gamebryo's right-handed Z-up world space.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[inline]
    pub const fn to_array(self) -> [f32; 2] {
        [self.x, self.y]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const ONE: Self = Self {
        x: 1.0,
        y: 1.0,
        z: 1.0,
    };
    pub const X: Self = Self {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };
    pub const Y: Self = Self {
        x: 0.0,
        y: 1.0,
        z: 0.0,
    };
    pub const Z: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub const fn from_array(a: [f32; 3]) -> Self {
        Self {
            x: a[0],
            y: a[1],
            z: a[2],
        }
    }

    #[inline]
    pub const fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    #[inline]
    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }

    #[inline]
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    #[inline]
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    #[inline]
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    #[inline]
    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }

    #[inline]
    pub fn normalize_or_z(self) -> Self {
        let len = self.length();
        if len > 1e-6 {
            self.scale(1.0 / len)
        } else {
            Self::Z
        }
    }

    #[inline]
    pub fn normalize_or_zero(self) -> Self {
        let len = self.length();
        if len > 1e-6 {
            self.scale(1.0 / len)
        } else {
            Self::ZERO
        }
    }

    #[inline]
    pub fn lerp(self, o: Self, t: f32) -> Self {
        Self::new(
            self.x + (o.x - self.x) * t,
            self.y + (o.y - self.y) * t,
            self.z + (o.z - self.z) * t,
        )
    }

    #[inline]
    pub fn min(self, o: Self) -> Self {
        Self::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }

    #[inline]
    pub fn max(self, o: Self) -> Self {
        Self::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Vec4 {
    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }
}

/// Row-major 3x3 matrix (`m[row * 3 + col]`), matching NIF's `NiMatrix3`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat3 {
    pub m: [f32; 9],
}

impl Mat3 {
    pub const IDENTITY: Self = Self {
        m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    };

    #[inline]
    pub const fn from_rows(m: [f32; 9]) -> Self {
        Self { m }
    }

    #[inline]
    pub fn mul_vec3(&self, v: Vec3) -> Vec3 {
        Vec3::new(
            self.m[0] * v.x + self.m[1] * v.y + self.m[2] * v.z,
            self.m[3] * v.x + self.m[4] * v.y + self.m[5] * v.z,
            self.m[6] * v.x + self.m[7] * v.y + self.m[8] * v.z,
        )
    }

    #[inline]
    pub fn mul_mat3(&self, o: &Self) -> Self {
        let mut out = [0.0f32; 9];
        for r in 0..3 {
            for c in 0..3 {
                out[r * 3 + c] = self.m[r * 3] * o.m[c]
                    + self.m[r * 3 + 1] * o.m[3 + c]
                    + self.m[r * 3 + 2] * o.m[6 + c];
            }
        }
        Self { m: out }
    }

    /// Gamebryo `REFR` rotation from Euler angles `(rx, ry, rz)` in radians.
    ///
    /// Gamebryo's `NiMatrix3::FromEulerAnglesXYZ` builds clockwise rotations
    /// `Rx(-rx) * Ry(-ry) * Rz(-rz)` when transforming column vectors `v' = R * v`.
    pub fn from_refr_euler(rx: f32, ry: f32, rz: f32) -> Self {
        let (sx, cx) = rx.sin_cos();
        let (sy, cy) = ry.sin_cos();
        let (sz, cz) = rz.sin_cos();

        let mx = Self::from_rows([1.0, 0.0, 0.0, 0.0, cx, sx, 0.0, -sx, cx]);
        let my = Self::from_rows([cy, 0.0, -sy, 0.0, 1.0, 0.0, sy, 0.0, cy]);
        let mz = Self::from_rows([cz, sz, 0.0, -sz, cz, 0.0, 0.0, 0.0, 1.0]);

        mx.mul_mat3(&my).mul_mat3(&mz)
    }

    #[inline]
    pub fn transpose(&self) -> Self {
        let m = &self.m;
        Self::from_rows([m[0], m[3], m[6], m[1], m[4], m[7], m[2], m[5], m[8]])
    }

    /// Rotation matrix around unit axis `axis` by `angle_rad` (right-handed).
    pub fn from_axis_angle(axis: Vec3, angle_rad: f32) -> Self {
        let u = axis.normalize_or_z();
        let (s, c) = angle_rad.sin_cos();
        let omc = 1.0 - c;
        Self::from_rows([
            c + u.x * u.x * omc,
            u.x * u.y * omc - u.z * s,
            u.x * u.z * omc + u.y * s,
            u.y * u.x * omc + u.z * s,
            c + u.y * u.y * omc,
            u.y * u.z * omc - u.x * s,
            u.z * u.x * omc - u.y * s,
            u.z * u.y * omc + u.x * s,
            c + u.z * u.z * omc,
        ])
    }
}

/// Similarity transform `p' = translation + scale * (rotation * p)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Mat3,
    pub scale: f32,
}

impl Transform {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Mat3::IDENTITY,
        scale: 1.0,
    };

    #[inline]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.rotation.mul_vec3(p).scale(self.scale).add(self.translation)
    }

    #[inline]
    pub fn transform_normal(&self, n: Vec3) -> Vec3 {
        self.rotation.mul_vec3(n).normalize_or_z()
    }

    /// Compose `self * child` so `(self * child)(p) = self(child(p))`.
    #[inline]
    pub fn combine(&self, child: &Self) -> Self {
        Self {
            translation: self.transform_point(child.translation),
            rotation: self.rotation.mul_mat3(&child.rotation),
            scale: self.scale * child.scale,
        }
    }

    /// Invert a similarity transform (`rotation` assumed orthonormal, `scale != 0`).
    #[inline]
    pub fn inverse(&self) -> Self {
        let inv_scale = if self.scale.abs() > 1e-6 {
            1.0 / self.scale
        } else {
            1.0
        };
        let inv_rot = self.rotation.transpose();
        let inv_trans = inv_rot.mul_vec3(self.translation).scale(-inv_scale);
        Self {
            translation: inv_trans,
            rotation: inv_rot,
            scale: inv_scale,
        }
    }
}

/// Unit quaternion `(w, x, y, z)` matching NIF's `NiQuaternion` layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub w: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    #[inline]
    pub const fn new(w: f32, x: f32, y: f32, z: f32) -> Self {
        Self { w, x, y, z }
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let len_sq = self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z;
        if len_sq > 1e-12 && len_sq.is_finite() {
            let inv = 1.0 / len_sq.sqrt();
            Self::new(self.w * inv, self.x * inv, self.y * inv, self.z * inv)
        } else {
            Self::IDENTITY
        }
    }

    #[inline]
    pub fn dot(self, o: Self) -> f32 {
        self.w * o.w + self.x * o.x + self.y * o.y + self.z * o.z
    }

    /// Shortest-arc spherical linear interpolation between two unit quaternions.
    pub fn slerp(self, mut other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mut cos_theta = self.dot(other);
        if cos_theta < 0.0 {
            other = Self::new(-other.w, -other.x, -other.y, -other.z);
            cos_theta = -cos_theta;
        }
        if cos_theta > 0.9995 {
            return Self::new(
                self.w + (other.w - self.w) * t,
                self.x + (other.x - self.x) * t,
                self.y + (other.y - self.y) * t,
                self.z + (other.z - self.z) * t,
            )
            .normalize();
        }
        let theta = cos_theta.clamp(-1.0, 1.0).acos();
        let sin_theta = theta.sin();
        if sin_theta.abs() < 1e-6 {
            return self.normalize();
        }
        let s0 = ((1.0 - t) * theta).sin() / sin_theta;
        let s1 = (t * theta).sin() / sin_theta;
        Self::new(
            self.w * s0 + other.w * s1,
            self.x * s0 + other.x * s1,
            self.y * s0 + other.y * s1,
            self.z * s0 + other.z * s1,
        )
        .normalize()
    }

    /// Convert quaternion `(w, x, y, z)` to row-major right-handed `Mat3` matching NIF `NiMatrix3`.
    #[inline]
    pub fn to_mat3(self) -> Mat3 {
        let q = self.normalize();
        let xx = q.x * q.x;
        let yy = q.y * q.y;
        let zz = q.z * q.z;
        let xy = q.x * q.y;
        let xz = q.x * q.z;
        let yz = q.y * q.z;
        let wx = q.w * q.x;
        let wy = q.w * q.y;
        let wz = q.w * q.z;
        Mat3::from_rows([
            1.0 - 2.0 * (yy + zz),
            2.0 * (xy - wz),
            2.0 * (xz + wy),
            2.0 * (xy + wz),
            1.0 - 2.0 * (xx + zz),
            2.0 * (yz - wx),
            2.0 * (xz - wy),
            2.0 * (yz + wx),
            1.0 - 2.0 * (xx + yy),
        ])
    }

    /// Convert a row-major right-handed orthonormal `Mat3` to a unit quaternion `(w, x, y, z)`
    /// using Shepperd's method.
    #[inline]
    pub fn from_mat3(mat: &Mat3) -> Self {
        let m = mat.m;
        let trace = m[0] + m[4] + m[8];
        if trace > 0.0 {
            let s = (trace + 1.0).sqrt() * 2.0;
            Self::new(
                0.25 * s,
                (m[7] - m[5]) / s,
                (m[2] - m[6]) / s,
                (m[3] - m[1]) / s,
            )
            .normalize()
        } else if m[0] > m[4] && m[0] > m[8] {
            let s = (1.0 + m[0] - m[4] - m[8]).max(1e-12).sqrt() * 2.0;
            Self::new(
                (m[7] - m[5]) / s,
                0.25 * s,
                (m[1] + m[3]) / s,
                (m[2] + m[6]) / s,
            )
            .normalize()
        } else if m[4] > m[8] {
            let s = (1.0 + m[4] - m[0] - m[8]).max(1e-12).sqrt() * 2.0;
            Self::new(
                (m[2] - m[6]) / s,
                (m[1] + m[3]) / s,
                0.25 * s,
                (m[5] + m[7]) / s,
            )
            .normalize()
        } else {
            let s = (1.0 + m[8] - m[0] - m[4]).max(1e-12).sqrt() * 2.0;
            Self::new(
                (m[3] - m[1]) / s,
                (m[2] + m[6]) / s,
                (m[5] + m[7]) / s,
                0.25 * s,
            )
            .normalize()
        }
    }

    /// Build quaternion from Gamebryo XYZ Euler angles (radians).
    pub fn from_euler_xyz(rx: f32, ry: f32, rz: f32) -> Self {
        let (sx, cx) = (rx * 0.5).sin_cos();
        let (sy, cy) = (ry * 0.5).sin_cos();
        let (sz, cz) = (rz * 0.5).sin_cos();
        Self::new(
            cx * cy * cz - sx * sy * sz,
            sx * cy * cz + cx * sy * sz,
            cx * sy * cz - sx * cy * sz,
            cx * cy * sz + sx * sy * cz,
        )
        .normalize()
    }
}

/// Column-major 4x4 matrix suitable for OpenGL `glUniformMatrix4fv(..., GL_FALSE, ...)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4 {
    pub c: [f32; 16],
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        c: [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ],
    };

    #[inline]
    pub fn mul(&self, rhs: &Self) -> Self {
        let mut out = [0.0f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = self.c[row] * rhs.c[col * 4]
                    + self.c[4 + row] * rhs.c[col * 4 + 1]
                    + self.c[8 + row] * rhs.c[col * 4 + 2]
                    + self.c[12 + row] * rhs.c[col * 4 + 3];
            }
        }
        Self { c: out }
    }

    /// Right-handed OpenGL perspective projection (clip Z in `[-1, 1]`).
    pub fn perspective(fov_y_rad: f32, aspect: f32, z_near: f32, z_far: f32) -> Self {
        let f = 1.0 / (0.5 * fov_y_rad).tan();
        let nf = 1.0 / (z_near - z_far);
        Self {
            c: [
                f / aspect.max(1e-4),
                0.0,
                0.0,
                0.0,
                0.0,
                f,
                0.0,
                0.0,
                0.0,
                0.0,
                (z_far + z_near) * nf,
                -1.0,
                0.0,
                0.0,
                2.0 * z_far * z_near * nf,
                0.0,
            ],
        }
    }

    /// Right-handed OpenGL orthographic projection (clip Z in `[-1, 1]`).
    pub fn ortho(left: f32, right: f32, bottom: f32, top: f32, z_near: f32, z_far: f32) -> Self {
        let rl = (right - left).max(1e-5);
        let tb = (top - bottom).max(1e-5);
        let fn_ = (z_far - z_near).max(1e-5);
        Self {
            c: [
                2.0 / rl,
                0.0,
                0.0,
                0.0,
                0.0,
                2.0 / tb,
                0.0,
                0.0,
                0.0,
                0.0,
                -2.0 / fn_,
                0.0,
                -(right + left) / rl,
                -(top + bottom) / tb,
                -(z_far + z_near) / fn_,
                1.0,
            ],
        }
    }

    /// Right-handed look-at view matrix.
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let f = target.sub(eye).normalize_or_z();
        let s = f.cross(up).normalize_or_z();
        let u = s.cross(f);
        Self {
            c: [
                s.x,
                u.x,
                -f.x,
                0.0,
                s.y,
                u.y,
                -f.y,
                0.0,
                s.z,
                u.z,
                -f.z,
                0.0,
                -s.dot(eye),
                -u.dot(eye),
                f.dot(eye),
                1.0,
            ],
        }
    }

    /// Build a column-major 4x4 matrix from a similarity `Transform`.
    pub fn from_transform(t: &Transform) -> Self {
        let m = &t.rotation.m;
        let s = t.scale;
        Self {
            c: [
                m[0] * s,
                m[3] * s,
                m[6] * s,
                0.0,
                m[1] * s,
                m[4] * s,
                m[7] * s,
                0.0,
                m[2] * s,
                m[5] * s,
                m[8] * s,
                0.0,
                t.translation.x,
                t.translation.y,
                t.translation.z,
                1.0,
            ],
        }
    }
}

/// Axis-aligned bounding box in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const EMPTY: Self = Self {
        min: Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY),
        max: Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
    };

    #[inline]
    pub fn expand(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    #[inline]
    pub fn merge(&mut self, other: Self) {
        if other.is_valid() {
            self.expand(other.min);
            self.expand(other.max);
        }
    }

    #[inline]
    pub fn is_valid(&self) -> bool {
        self.min.x <= self.max.x && self.min.y <= self.max.y && self.min.z <= self.max.z
    }

    #[inline]
    pub fn center(&self) -> Vec3 {
        self.min.add(self.max).scale(0.5)
    }

    #[inline]
    pub fn expanded(&self, margin: f32) -> Self {
        let m = Vec3::new(margin, margin, margin);
        Self {
            min: self.min.sub(m),
            max: self.max.add(m),
        }
    }

    /// Ray-AABB slab intersection returning nearest distance `t` in `[0.0, max_dist]`.
    pub fn intersects_ray(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
        if !self.is_valid() {
            return None;
        }
        let mut tmin = 0.0f32;
        let mut tmax = max_dist;

        let axes = [
            (origin.x, dir.x, self.min.x, self.max.x),
            (origin.y, dir.y, self.min.y, self.max.y),
            (origin.z, dir.z, self.min.z, self.max.z),
        ];
        for (o, d, bmin, bmax) in axes {
            if d.abs() < 1e-8 {
                if o < bmin || o > bmax {
                    return None;
                }
            } else {
                let inv = 1.0 / d;
                let mut t1 = (bmin - o) * inv;
                let mut t2 = (bmax - o) * inv;
                if t1 > t2 {
                    std::mem::swap(&mut t1, &mut t2);
                }
                tmin = tmin.max(t1);
                tmax = tmax.min(t2);
                if tmin > tmax {
                    return None;
                }
            }
        }
        Some(tmin)
    }
}

/// Six frustum planes `(a, b, c, d)` with inward-pointing normals (`a*x + b*y + c*z + d >= 0` inside).
#[derive(Clone, Copy, Debug)]
pub struct Frustum {
    pub planes: [Vec4; 6],
}

impl Frustum {
    /// Extract frustum planes from a combined view-projection matrix (Gribb-Hartmann method).
    pub fn from_view_proj(vp: &Mat4) -> Self {
        let m = &vp.c;
        let row = |r: usize| Vec4::new(m[r], m[4 + r], m[8 + r], m[12 + r]);
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);

        let norm = |p: Vec4| {
            let len = (p.x * p.x + p.y * p.y + p.z * p.z).sqrt();
            if len > 1e-6 {
                Vec4::new(p.x / len, p.y / len, p.z / len, p.w / len)
            } else {
                p
            }
        };

        let add = |a: Vec4, b: Vec4| Vec4::new(a.x + b.x, a.y + b.y, a.z + b.z, a.w + b.w);
        let sub = |a: Vec4, b: Vec4| Vec4::new(a.x - b.x, a.y - b.y, a.z - b.z, a.w - b.w);

        Self {
            planes: [
                norm(add(r3, r0)), // Left
                norm(sub(r3, r0)), // Right
                norm(add(r3, r1)), // Bottom
                norm(sub(r3, r1)), // Top
                norm(add(r3, r2)), // Near
                norm(sub(r3, r2)), // Far
            ],
        }
    }

    #[inline]
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        if !aabb.is_valid() {
            return false;
        }
        for p in &self.planes {
            let px = if p.x >= 0.0 { aabb.max.x } else { aabb.min.x };
            let py = if p.y >= 0.0 { aabb.max.y } else { aabb.min.y };
            let pz = if p.z >= 0.0 { aabb.max.z } else { aabb.min.z };
            if p.x * px + p.y * py + p.z * pz + p.w < 0.0 {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refr_yaw_rotates_north_toward_east() {
        let r = Mat3::from_refr_euler(0.0, 0.0, std::f32::consts::FRAC_PI_2);
        let east = r.mul_vec3(Vec3::Y);
        assert!((east.x - 1.0).abs() < 1e-5);
        assert!(east.y.abs() < 1e-5);
        assert!(east.z.abs() < 1e-5);
    }

    #[test]
    fn transform_combine_matches_sequential_application() {
        let parent = Transform {
            translation: Vec3::new(10.0, -5.0, 3.0),
            rotation: Mat3::from_refr_euler(0.3, -0.4, 0.8),
            scale: 2.0,
        };
        let child = Transform {
            translation: Vec3::new(1.0, 2.0, -4.0),
            rotation: Mat3::from_refr_euler(-0.2, 0.5, 0.1),
            scale: 0.5,
        };
        let p = Vec3::new(3.0, -1.0, 7.0);
        let a = parent.transform_point(child.transform_point(p));
        let b = parent.combine(&child).transform_point(p);
        assert!((a.x - b.x).abs() < 1e-4);
        assert!((a.y - b.y).abs() < 1e-4);
        assert!((a.z - b.z).abs() < 1e-4);
    }

    #[test]
    fn frustum_culling_accepts_front_and_rejects_behind() {
        let view = Mat4::look_at(Vec3::ZERO, Vec3::Y, Vec3::Z);
        let proj = Mat4::perspective(60.0_f32.to_radians(), 16.0 / 9.0, 1.0, 1000.0);
        let frustum = Frustum::from_view_proj(&proj.mul(&view));

        let in_front = Aabb {
            min: Vec3::new(-5.0, 20.0, -5.0),
            max: Vec3::new(5.0, 30.0, 5.0),
        };
        let behind = Aabb {
            min: Vec3::new(-5.0, -30.0, -5.0),
            max: Vec3::new(5.0, -20.0, 5.0),
        };
        assert!(frustum.intersects_aabb(&in_front));
        assert!(!frustum.intersects_aabb(&behind));
    }

    #[test]
    fn quat_slerp_and_mat3_roundtrip_work() {
        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_euler_xyz(0.0, 0.0, std::f32::consts::FRAC_PI_2);
        let qmid = q0.slerp(q1, 0.5);
        let m = qmid.to_mat3();
        let v = m.mul_vec3(Vec3::X);
        let expected = std::f32::consts::FRAC_1_SQRT_2;
        assert!((v.x - expected).abs() < 1e-4);
        assert!((v.y - expected).abs() < 1e-4);
        assert!(v.z.abs() < 1e-4);

        let xf = Transform {
            translation: Vec3::new(12.0, -5.0, 8.0),
            rotation: m,
            scale: 1.5,
        };
        let p = Vec3::new(3.0, 4.0, -2.0);
        let back = xf.inverse().transform_point(xf.transform_point(p));
        assert!((back.x - p.x).abs() < 1e-4);
        assert!((back.y - p.y).abs() < 1e-4);
        assert!((back.z - p.z).abs() < 1e-4);
    }
}
