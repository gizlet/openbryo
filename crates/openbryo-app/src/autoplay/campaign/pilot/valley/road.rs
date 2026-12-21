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

// The second bunker sits in the southeast hollow. Follow the valley floor
// around the ridge in both directions, with no trip back to Goodsprings.
// Offsets use the same Hidden Valley map marker as the first approach.
const RANGER_WALK: &[(f32, f32)] = &[
    (-2955., 1760.),
    (-2539., 1472.),
    (-1611., -640.),
    (-1707., -1216.),
    (-2059., -1856.),
    (-2283., -2080.),
    (-2219., -3072.),
    (-1867., -3520.),
    // Leave headroom beside the low southern overhang.
    (-587., -4480.),
    (-555., -4640.),
    (-779., -5120.),
    (-811., -5152.),
];
const CENTER: u32 = 0xe379b;
const FIRST_WARNING: f32 = 16000.;

#[derive(Default)]
pub(in super::super) struct Road {
    leg: usize,
    to_camp: usize,
    to_elder: usize,
    clinic_stocked: bool,
}

impl Road {
    pub(in super::super) fn clinic_stocked(&self) -> bool {
        self.clinic_stocked
    }

    pub(in super::super) fn finish_clinic(&mut self) {
        self.clinic_stocked = true;
    }

    pub(in super::super) fn on_bend(&self, rid: u32) -> bool {
        if rid == CENTER {
            return true;
        }
        self.leg > 0
            && BENDS
                .get(self.leg)
                .is_some_and(|&(marker, ..)| rid == marker)
    }

    pub(super) fn ranger_walk(
        &mut self,
        v: &View<'_>,
        returning: bool,
    ) -> Result<Option<(u32, Goal)>, String> {
        let w = v.world.ok_or("No exterior on the ranger assignment")?;
        let foot = w.player.foot_pos;
        let center = Vec3::from_array(
            *v.esm
                .persistent_positions
                .get(&CENTER)
                .ok_or("Missing collar reference marker")?,
        );
        let anchor = v
            .esm
            .find_map_marker_by_id(VALLEY)
            .ok_or("Missing Hidden Valley marker")?
            .pos;
        let leg = if returning {
            &mut self.to_elder
        } else {
            &mut self.to_camp
        };
        while *leg < RANGER_WALK.len() {
            let i = if returning {
                RANGER_WALK.len() - 1 - *leg
            } else {
                *leg
            };
            let (x, y) = RANGER_WALK[i];
            let next = Vec3::new(anchor[0] + x, anchor[1] + y, foot.z);
            if next.sub(center).length() >= FIRST_WARNING
                || foot.sub(center).length() >= FIRST_WARNING
            {
                return Err("Ranger route outside the collar warning radius".into());
            }
            if dist(foot, next) > 48. {
                return Ok(Some((CENTER, Goal::Reach(next))));
            }
            println!(
                "[valley] ranger return={returning} bend={i} radius={:.1} foot={foot:?}",
                foot.sub(center).length()
            );
            *leg += 1;
        }
        super::at(v, if returning { BUNKER } else { super::CAMP_ENTRY })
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
    let center = Vec3::from_array(esm.persistent_positions[&CENTER]);
    let anchor = esm.find_map_marker_by_id(VALLEY).unwrap().pos;
    let trail: Vec<_> = RANGER_WALK
        .iter()
        .map(|&(x, y)| Vec3::new(anchor[0] + x, anchor[1] + y, anchor[2]))
        .collect();
    assert!(trail
        .iter()
        .all(|point| point.sub(center).length() < FIRST_WARNING));
    for (portal, dst, bend) in [
        (super::OUTSIDE, BUNKER, trail[0]),
        (super::CAMP_EXIT, super::CAMP_ENTRY, *trail.last().unwrap()),
    ] {
        let door = esm
            .door_portals
            .iter()
            .find(|p| p.door_ref_id == portal)
            .unwrap();
        assert_eq!(door.dest_door_ref_id, dst);
        assert!(dist(Vec3::from_array(door.dest_pos), bend) < 48.);
    }
    assert!(esm.scripts[&0xe378d].refs.contains(&CENTER));
    for &(id, _, _) in BENDS {
        if id == ROAD_GATE {
            continue;
        }
        assert!(esm.find_map_marker_by_id(id).is_some());
    }
}
