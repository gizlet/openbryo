//! Model transforms selected by an ACTI's PlayGroup. Vertex and index buffers
//! remain immutable. The same pose drives culling, color, depth and shadows.

use super::{Aabb, GpuBatch, HashMap, Mat4, Renderer, Vec3};
use openbryo_formats::nif::motion::MotionBinding;

pub(super) struct AnimatedBatch {
    pub(super) binding: MotionBinding,
    pub(super) original: Aabb,
    pub(super) matrix: Mat4,
}

impl GpuBatch {
    pub(super) fn model_matrix(&self) -> Mat4 {
        self.motion.as_ref().map_or(Mat4::IDENTITY, |m| m.matrix)
    }
}

impl Renderer {
    /// Only visit batches bound to a real NiControllerSequence hierarchy.
    pub fn sync_object_groups(&mut self, groups: &HashMap<u32, (u16, f32)>) {
        for &index in &self.motion_batches {
            let batch = &mut self.batches[index];
            let Some(anim) = &mut batch.motion else {
                continue;
            };
            let Some(xf) = groups
                .get(&batch.visibility_ref)
                .and_then(|&(group, time)| anim.binding.sample(group, time))
            else {
                anim.matrix = Mat4::IDENTITY;
                batch.aabb = anim.original;
                continue;
            };
            anim.matrix = Mat4::from_transform(&xf);
            let (min, max) = (anim.original.min, anim.original.max);
            let mut aabb = Aabb::EMPTY;
            for x in [min.x, max.x] {
                for y in [min.y, max.y] {
                    for z in [min.z, max.z] {
                        aabb.expand(xf.transform_point(Vec3::new(x, y, z)));
                    }
                }
            }
            batch.aabb = aabb;
        }
    }
}
