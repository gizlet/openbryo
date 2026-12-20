//! The landing and both sides of the stockade are in the same worldspace.
//! Follow the actual approach, gate script and tent flap before seeking Caesar.
use super::{active, dist, target, travel, Goal, Vec3, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_world::script::get_quest_var;

const INVITATION: u32 = 0x129d14;
const FORT: u32 = 0x11f9cf;
const STORAGE: u32 = 0x164762;
const GATE: u32 = 0x141145;
const OUTSIDE: u32 = 0x14113c;
const INSIDE: u32 = 0x14113b;
const FLAP: u32 = 0x13d4a5;
const CAESAR: u32 = 0x121ff0;

// Offsets from the two real gate landings. The trail winds north around the
// cliff before doubling back. A line to the tent intersects the stockade.
const ASCENT: &[(f32, f32)] = &[
    (1914., -6269.),
    (2458., -5021.),
    (2458., -3869.),
    (2234., -2781.),
    (2618., 835.),
    (2394., 2051.),
    (1722., 2051.),
    (858., 1379.),
    (826., 1027.),
    (538., 259.),
    (314., 35.),
    (0., 0.),
];
const CAMP: &[(f32, f32)] = &[
    (-1205., -194.),
    (-1941., -738.),
    (-2293., -770.),
    (-3157., -642.),
    (-3285., -578.),
    (-3797., 670.),
];

#[derive(Default)]
pub(super) struct Visit {
    approach: usize,
    camp: usize,
}

pub(super) fn on_trail(id: u32) -> bool {
    matches!(id, OUTSIDE | INSIDE)
}

pub(super) fn meeting(v: &View<'_>, q: &QuestRecord) -> bool {
    (q.form_id == INVITATION || travel::seeking_fort(v, q))
        && (active(v, INVITATION, 2) || active(v, INVITATION, 3))
}

impl Visit {
    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
    ) -> Result<Option<(u32, Goal)>, String> {
        if !meeting(v, q) {
            return Ok(None);
        }
        let w = v.world.ok_or("Missing world at the Fort")?;
        let rid = if w.world_edid == "TheFortWorld" {
            CAESAR
        } else if !w.scene.is_interior
            && w.world_edid == "WastelandNV"
            && travel::arrived_at_fort(v)
        {
            let inside = get_quest_var(v.esm, v.rpg, FORT, "bPlayerInside")
                .ok_or("Missing main camp gate status")?
                == 1.;
            // Wait at the dock for the forced conversation and inventory
            // script to finish. The usual no-progress guard remains active.
            if !inside && get_quest_var(v.esm, v.rpg, STORAGE, "bFortEquipmentStored") != Some(1.) {
                return Ok(Some((STORAGE, Goal::Reach(w.player.foot_pos))));
            }
            let (marker, path, leg, door) = if inside {
                (INSIDE, CAMP, &mut self.camp, FLAP)
            } else {
                (OUTSIDE, ASCENT, &mut self.approach, GATE)
            };
            let anchor = v
                .esm
                .persistent_positions
                .get(&marker)
                .ok_or("Missing camp approach marker")?;
            let foot = w.player.foot_pos;
            while let Some(&(dx, dy)) = path.get(*leg) {
                let point = Vec3::new(anchor[0] + dx, anchor[1] + dy, foot.z);
                if dist(point, foot) > 75. {
                    return Ok(Some((marker, Goal::Reach(point))));
                }
                println!("[route] fort inside={inside} bend={} foot={foot:?}", *leg);
                *leg += 1;
            }
            door
        } else {
            return Ok(None);
        };
        let (goal, _) = target(v, rid, false, false)
            .ok_or_else(|| format!("Fort target {rid:08X} unavailable"))?;
        if matches!(goal, Goal::Shoot(_)) {
            return Err("Hostile meeting at the Fort".into());
        }
        Ok(Some((rid, goal)))
    }
}

pub(super) fn priority(v: &View<'_>, quest: &QuestRecord, speaker: u32, info: u32) -> u8 {
    if speaker != CAESAR || !meeting(v, quest) {
        return 0;
    }
    match info {
        0x14460e | 0x14460f => 26,
        0x152a06 => 25,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for (quest, field) in [(FORT, "bPlayerInside"), (STORAGE, "bFortEquipmentStored")] {
        assert!(super::super::variable(esm, quest, field).is_ok());
    }
    for marker in [INSIDE, OUTSIDE] {
        assert!(esm.persistent_positions.contains_key(&marker));
    }
    for (door, dest) in [(GATE, 0x141147), (FLAP, 0x13d4a3)] {
        assert!(esm
            .door_portals
            .iter()
            .any(|p| p.door_ref_id == door && p.dest_door_ref_id == dest));
    }
    for index in [2, 3] {
        assert!(esm.quests[&INVITATION]
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&CAESAR)));
    }
    for id in [0x14460e, 0x14460f, 0x152a06] {
        let info = esm
            .dialogue()
            .infos
            .iter()
            .find(|i| i.form_id == id)
            .unwrap();
        assert_eq!(
            info.speaker_id,
            Some(esm.persistent_actors[&CAESAR].base_id)
        );
        let mut assigned = false;
        for script in info.result_scripts.iter().chain(&info.end_scripts) {
            super::dialogue::effects(script, |op, q, n| {
                assigned |=
                    op == openbryo_world::script::FN_SET_STAGE && q == INVITATION && n == Some(5);
            });
        }
        assert!(assigned, "missing assignment result on {id:08X}");
    }
}
