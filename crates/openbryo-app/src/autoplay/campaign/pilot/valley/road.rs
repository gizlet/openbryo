//! Walk from the previously visited spring along the gap between the
//! prison and the northern Powder Ganger camp. Approach the west bunker
//! from the south through the unlocked road gate, away from the quarry.
use super::{dist, Goal, Vec3, View, BUNKER};

pub(in super::super) const SPRING: u32 = 0x000e_3938;
const JEAN: u32 = 0x0015_2967;
const CAMP: u32 = 0x0015_354f;
const VALLEY: u32 = 0x000c_da74;
const ROAD_GATE: u32 = 0x000a_f86d;

// Map offsets steer the stick. The gate instead uses its live leaf and prompt.
const BENDS: &[(u32, f32, f32)] = &[
    (SPRING, 0., 0.),
    (SPRING, 10., 742.),
    (SPRING, 522., 2150.),
    (SPRING, 906., 4454.),
    (SPRING, 2442., 5094.),
    (JEAN, -5458., 2479.),
    (JEAN, -3410., 1711.),
    (JEAN, -594., 1583.),
    (JEAN, 3246., 3247.),
    (JEAN, 3886., 3119.),
    (JEAN, 4910., 2991.),
    (JEAN, 6958., 1455.),
    (JEAN, 9774., 1199.),
    (CAMP, -7627., -4334.),
    (CAMP, -6859., -4590.),
    (CAMP, -6091., -4206.),
    (CAMP, -3275., -4590.),
    (CAMP, -2379., -4974.),
    (CAMP, 821., -2670.),
    (CAMP, 2613., -2670.),
    (CAMP, 3637., -2926.),
    (CAMP, 8117., -1518.),
    (VALLEY, -5867., -6400.),
    (ROAD_GATE, 0., 0.),
    (VALLEY, -5259., -6328.),
    (VALLEY, -4331., -4224.),
    (VALLEY, -3819., -3712.),
    (VALLEY, -3691., -2560.),
    (VALLEY, -3563., -2304.),
    (VALLEY, -3563., -1920.),
    (VALLEY, -3563., -1536.),
    (VALLEY, -3563., -1152.),
    (VALLEY, -3435., 0.),
    (VALLEY, -3563., 256.),
    (VALLEY, -3435., 640.),
    (VALLEY, -3179., 768.),
    (VALLEY, -2923., 640.),
    (VALLEY, -2539., 768.),
    (VALLEY, -2283., 1024.),
    (VALLEY, -2027., 1792.),
    (VALLEY, -2283., 2304.),
    (VALLEY, -2667., 2176.),
    (VALLEY, -2795., 1920.),
];

#[derive(Default)]
pub(in super::super) struct Road {
    leg: usize,
}

impl Road {
    pub(in super::super) fn on_bend(&self, rid: u32) -> bool {
        self.leg > 0
            && BENDS
                .get(self.leg)
                .is_some_and(|&(marker, ..)| rid == marker)
    }

    pub(super) fn approach(&mut self, v: &View<'_>) -> Result<Option<(u32, Goal)>, String> {
        let Some(w) = v.world else { return Ok(None) };
        let foot = w.player.foot_pos;
        while let Some(&(marker, x, y)) = BENDS.get(self.leg) {
            if marker == ROAD_GATE {
                let (index, gate) = w
                    .scene
                    .swing_doors
                    .iter()
                    .enumerate()
                    .find(|(_, d)| d.refr_form_id == ROAD_GATE)
                    .ok_or("Missing Hidden Valley road gate")?;
                if !v.rpg.is_ref_enabled(v.esm, ROAD_GATE)
                    || v.rpg.destroyed_refs.contains(&ROAD_GATE)
                    || v.rpg.disabled_path_links.contains(&ROAD_GATE)
                    || v.rpg.effective_lock(ROAD_GATE, gate.lock).is_some()
                    || v.esm.resolve_object_script(gate.base_id).is_some()
                {
                    return Err("Hidden Valley road gate unavailable".into());
                }
                let center = gate.aabb.center();
                match gate_step(foot, center, index, gate.is_open, gate.open_progress) {
                    Some(goal) => return Ok(Some((ROAD_GATE, goal))),
                    None => {
                        println!(
                            "[valley] road leg={} gate={ROAD_GATE:08X} open foot={foot:?}",
                            self.leg
                        );
                        self.leg += 1;
                        continue;
                    }
                }
            }
            let point = v
                .esm
                .find_map_marker_by_id(marker)
                .ok_or_else(|| format!("Missing valley road marker {marker:08X}"))?;
            let next = Vec3::new(point.pos[0] + x, point.pos[1] + y, foot.z);
            if dist(foot, next) > if self.leg == 0 { 420. } else { 74. } {
                return Ok(Some((marker, Goal::Reach(next))));
            }
            println!(
                "[valley] road leg={} marker={marker:08X} foot={foot:?}",
                self.leg
            );
            self.leg += 1;
        }
        Ok(super::approach(v, BUNKER))
    }
}

// The closed leaf spans most of the road. Approach its middle, not the
// hinge. The ordinary SwingDoor goal verifies the hit before pressing A.
fn gate_step(foot: Vec3, center: Vec3, index: usize, open: bool, progress: f32) -> Option<Goal> {
    if open {
        return (progress <= 0.35).then_some(Goal::Reach(foot));
    }
    if dist(foot, center) > crate::DOOR_INTERACT_REACH - 30. {
        return Some(Goal::Reach(Vec3::new(center.x, center.y, foot.z)));
    }
    Some(Goal::SwingDoor(index))
}

#[test]
fn the_road_gate_needs_one_reticle_hit_then_clearance() {
    let center = Vec3::new(240., 0., 114.);
    let near = Vec3::new(110., 0., 0.);
    assert_eq!(
        gate_step(Vec3::ZERO, center, 7, false, 0.),
        Some(Goal::Reach(Vec3::new(240., 0., 0.)))
    );
    assert_eq!(
        gate_step(near, center, 7, false, 0.),
        Some(Goal::SwingDoor(7))
    );
    assert_eq!(
        gate_step(near, center, 7, true, 0.35),
        Some(Goal::Reach(near))
    );
    assert_eq!(gate_step(near, center, 7, true, 0.36), None);
    assert_eq!(BENDS.iter().filter(|b| b.0 == ROAD_GATE).count(), 1);
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for &(id, _, _) in BENDS {
        if id == ROAD_GATE {
            continue;
        }
        assert!(esm.find_map_marker_by_id(id).is_some());
    }
}
