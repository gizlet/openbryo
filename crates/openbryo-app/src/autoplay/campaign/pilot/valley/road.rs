//! Walk from the previously visited spring along the gap between the
//! prison and the northern Powder Ganger camp. Approach the west bunker
//! from the south, following the break in the fence away from the quarry.
use super::{dist, Goal, Vec3, View, BUNKER};

pub(in super::super) const SPRING: u32 = 0x000e_3938;
const JEAN: u32 = 0x0015_2967;
const CAMP: u32 = 0x0015_354f;
const VALLEY: u32 = 0x000c_da74;

// Offsets from authored map landmarks, used only for steering the stick.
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
    (VALLEY, -5355., -5888.),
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

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for &(id, _, _) in BENDS {
        assert!(esm.find_map_marker_by_id(id).is_some());
    }
}
