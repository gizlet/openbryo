//! Rigid controlled nodes in non-actor NIFs. Geometry is already flattened into
//! the placed bind pose, so playback must undo that pose before applying keys.

use super::{is_node_block_type, parse_nif_header, sample_to_local};
use crate::kf::{parse_controller_sequences_from_nif_blocks, KfClip};
use crate::math::Transform;
use crate::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct MotionNode {
    pub name: String,
    pub parent: Option<u16>,
    pub bind: Transform,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectRig {
    pub nodes: Vec<MotionNode>,
    pub clips: Vec<KfClip>,
}

/// One mesh's placement and closest controlled ancestor. Parts with different
/// ancestors must remain separate during local and world-space rebatching.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionBinding {
    pub rig: Arc<ObjectRig>,
    pub node: u16,
    pub placement: Transform,
}

fn group_name(id: u16) -> Option<&'static str> {
    Some(match id {
        0 => "Idle",
        3 => "Forward",
        4 => "Backward",
        5 => "Left",
        6 => "Right",
        _ => return None,
    })
}

impl MotionBinding {
    /// Duration (in seconds) of a finite (`CYCLE_CLAMP`) animation group, or
    /// `None` if the clip loops or is absent from this rig.
    pub fn finite_duration(&self, group: u16) -> Option<f32> {
        let name = group_name(group)?;
        let clip = self
            .rig
            .clips
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))?;
        if clip.cycle_type != 2 || clip.duration <= 1e-4 {
            return None;
        }
        let freq = if clip.frequency > 0.01 {
            clip.frequency
        } else {
            1.0
        };
        Some(clip.duration / freq)
    }

    /// Sample the full parent chain, retaining bind channels that have no keys.
    /// Never substitute a different sequence when a requested group is missing.
    pub fn sample(&self, group: u16, elapsed: f32) -> Option<Transform> {
        let name = group_name(group)?;
        let clip = self
            .rig
            .clips
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))?;
        let time = clip.normalize_time(elapsed);
        let mut index = self.node;
        let mut bind = Transform::IDENTITY;
        let mut pose = Transform::IDENTITY;
        loop {
            let node = self.rig.nodes.get(index as usize)?;
            let local = clip
                .sample_bone_lower(&node.name, time)
                .map_or(node.bind, |s| sample_to_local(s, node.bind));
            bind = node.bind.combine(&bind);
            pose = local.combine(&pose);
            let Some(parent) = node.parent else { break };
            if parent >= index {
                return None;
            }
            index = parent;
        }
        let delta = self
            .placement
            .combine(&pose)
            .combine(&self.placement.combine(&bind).inverse());
        (delta
            .translation
            .to_array()
            .iter()
            .chain(&delta.rotation.m)
            .all(|x| x.is_finite())
            && delta.scale.is_finite())
        .then_some(delta)
    }
}

/// The name-to-node lookup only exists during source loading. The pack stores
/// the resolved per-batch index and a single shared hierarchy instead.
#[derive(Clone, Debug)]
pub struct ModelMotion {
    pub rig: Arc<ObjectRig>,
    geometry: HashMap<String, u16>,
}

impl ModelMotion {
    pub fn bind(&self, mesh_name: &str, placement: Transform) -> Option<Box<MotionBinding>> {
        let node = *self.geometry.get(mesh_name)?;
        Some(Box::new(MotionBinding {
            rig: self.rig.clone(),
            node,
            placement,
        }))
    }
}

/// Called exclusively for scripted placements requesting model animation.
pub fn parse_model_motion(data: &[u8]) -> Result<Option<ModelMotion>> {
    let parsed = parse_nif_header(data)?;
    let ctx = parsed.ctx();
    let mut clips = parse_controller_sequences_from_nif_blocks(
        &parsed.type_names,
        &parsed.block_type_indices,
        &parsed.block_slices,
        &parsed.strings,
    );
    clips.retain(|c| {
        !c.tracks.is_empty()
            && (0..=6)
                .any(|id| group_name(id).is_some_and(|name| c.name.eq_ignore_ascii_case(name)))
    });
    if clips.is_empty() {
        return Ok(None);
    }
    let mut nodes = Vec::new();
    let mut geometry = HashMap::new();
    let mut ambiguous = HashSet::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<_> = parsed.roots.iter().map(|&i| (i, None, None)).collect();
    while let Some((id, parent, inherited)) = stack.pop() {
        let i = id as usize;
        if i >= parsed.block_slices.len() || !seen.insert(i) {
            continue;
        }
        let kind = ctx.block_type(i);
        let (header, children) = if is_node_block_type(kind) {
            let Ok(mut n) = ctx.parse_node(
                i,
                matches!(kind, "NiSwitchNode" | "NiLODNode" | "BSRangeNode"),
            ) else {
                continue;
            };
            if n.is_switch_or_lod {
                n.children
                    .retain(|&child| (child as usize) < parsed.block_slices.len());
                n.children.truncate(1);
            }
            (n.header, Some(n.children))
        } else if matches!(kind, "NiTriShape" | "NiTriStrips" | "BSSegmentedTriShape") {
            let Ok(g) = ctx.parse_geom(i) else { continue };
            if g.skin_idx >= 0 {
                continue;
            }
            (g.header, None)
        } else {
            continue;
        };
        if header.flags & super::NODE_FLAG_HIDDEN != 0 || super::is_editor_marker(&header.name) {
            continue;
        }
        let name = header.name.to_ascii_lowercase();
        let is_controlled = clips.iter().any(|c| c.tracks.contains_key(&name));
        let Ok(index) = u16::try_from(nodes.len()) else {
            return Ok(None);
        };
        let next = if is_controlled {
            Some(index)
        } else {
            inherited
        };
        if children.is_some() || is_controlled {
            // Placed objects replace the root local transform, as in walk_block.
            let bind = if parent.is_none() {
                Transform::IDENTITY
            } else {
                header.transform
            };
            nodes.push(MotionNode { name, parent, bind });
        }
        if let Some(children) = children {
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, Some(index), next)),
            );
        } else if let Some(target) = next {
            if !header.name.is_empty() && geometry.insert(header.name.clone(), target).is_some() {
                ambiguous.insert(header.name);
            }
        }
    }
    geometry.retain(|name, _| !ambiguous.contains(name));
    Ok((!geometry.is_empty()).then(|| ModelMotion {
        rig: Arc::new(ObjectRig { nodes, clips }),
        geometry,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kf::BoneTrack,
        math::{Mat3, Vec3},
    };

    #[test]
    fn motion_applies_nested_keys_in_placed_space_and_clamps_only_authored_groups() {
        let offset = |translation| Transform {
            translation,
            ..Transform::IDENTITY
        };
        let placement = Transform {
            translation: Vec3::new(41., 80., 12.),
            rotation: Mat3::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2),
            scale: 2.,
        };
        let parent = MotionNode {
            name: "root".into(),
            parent: None,
            bind: offset(Vec3::X),
        };
        let child = MotionNode {
            name: "panel".into(),
            parent: Some(0),
            bind: offset(Vec3::Y),
        };
        let track = |a, b| BoneTrack {
            trans_keys: vec![(0., a), (2., b)],
            ..Default::default()
        };
        let clip = KfClip {
            name: "Forward".into(),
            frequency: 1.,
            duration: 2.,
            cycle_type: 2,
            tracks: HashMap::from([
                ("root".into(), track(Vec3::X, Vec3::X.scale(3.))),
                (
                    "panel".into(),
                    track(Vec3::Y, Vec3::Y.add(Vec3::Z.scale(2.))),
                ),
            ]),
            ..Default::default()
        };
        let rig = Arc::new(ObjectRig {
            nodes: vec![parent, child],
            clips: vec![clip],
        });
        let part = MotionBinding {
            node: 1,
            placement,
            rig,
        };
        let p = placement.transform_point(Vec3::X.add(Vec3::Y));
        let at = |time| part.sample(3, time).unwrap().transform_point(p);
        assert!(at(0.).sub(p).length() < 0.001);
        assert!(at(1.).sub(p.add(Vec3::new(0., 2., 2.))).length() < 0.001);
        assert!(at(2.).sub(at(8.)).length() < 0.001);
        assert!(part.sample(0, 1.).is_none());
        assert!(part.sample(99, 1.).is_none());
    }
}
