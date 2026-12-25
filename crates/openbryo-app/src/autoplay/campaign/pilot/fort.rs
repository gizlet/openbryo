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
const DIALOGUE: u32 = 0x1227a1;
const MARJORIE: u32 = 0x10d4f1;
const MORTIMER: u32 = 0x10d4f2;
const WHITE_GLOVE: u32 = 0x10d2c6;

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

// Some reports are accepted before the next greeting assigns the work.
// Leave for Nellis as soon as its objective appears. The direct pledge
// report (144609) is available without a second briefing.
pub(super) fn next_briefing(v: &View<'_>, q: &QuestRecord) -> bool {
    if q.form_id != INVITATION
        || !v.world.is_some_and(|w| w.world_edid == "TheFortWorld")
        || v.rpg.dead_actors.contains(&CAESAR)
        || v.rpg.failed_quests.contains(&INVITATION)
        || v.rpg.stopped_quests.contains(&INVITATION)
    {
        return false;
    }
    let done = |task| v.rpg.completed_objectives.contains(&(INVITATION, task));
    let status = |name| get_quest_var(v.esm, v.rpg, DIALOGUE, name);
    if q.objectives.iter().any(|o| active(v, INVITATION, o.index)) {
        return false;
    }
    (done(25) && status("BoomerQuest") == Some(3.) && status("WGSQuest") == Some(0.))
        || ((done(55) || done(60))
            && status("WGSQuest") == Some(3.)
            && status("BoSQuest") == Some(0.))
}

pub(super) fn returning_to_caesar(v: &View<'_>, q: &QuestRecord) -> bool {
    if q.form_id != INVITATION
        || v.rpg.dead_actors.contains(&CAESAR)
        || v.rpg.failed_quests.contains(&INVITATION)
        || v.rpg.stopped_quests.contains(&INVITATION)
    {
        return false;
    }
    let live = |task| active(v, INVITATION, task);
    live(15)
        || live(25)
        || live(55)
        || live(60)
        || live(75)
        || live(85)
        || (live(90) && v.rpg.item_count(super::caesar::SURGICAL_TOOLS) > 0)
        || (live(100) && v.quest_done("VMQ03b"))
        || live(110)
        || (live(120) && !v.rpg.said_infos.contains(&0x0016_3c01))
}

impl Visit {
    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
    ) -> Result<Option<(u32, Goal)>, String> {
        let in_fort_ext = v.world.is_some_and(|w| {
            !w.scene.is_interior && w.world_edid == "WastelandNV" && travel::arrived_at_fort(v)
        });
        if !in_fort_ext {
            self.approach = 0;
            self.camp = 0;
        }
        let initial = meeting(v, q);
        let briefing = next_briefing(v, q);
        let returning = returning_to_caesar(v, q);
        if !initial && !briefing && !returning {
            return Ok(None);
        }
        let w = v.world.ok_or("Missing world at the Fort")?;
        let rid = if w.world_edid == "TheFortWorld" {
            if !initial && !briefing {
                return Ok(None);
            }
            CAESAR
        } else if in_fort_ext {
            let inside = get_quest_var(v.esm, v.rpg, FORT, "bPlayerInside")
                .ok_or("Missing main camp gate status")?
                == 1.;
            // Wait at the dock for the forced conversation and inventory
            // script to finish on the initial arrival.
            if initial
                && !inside
                && get_quest_var(v.esm, v.rpg, STORAGE, "bFortEquipmentStored") != Some(1.)
            {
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
    if quest.form_id == INVITATION {
        // These are offered responses only. Mortimer has several results on
        // the same topic, only two of which allow reporting a refusal.
        let live = |task| active(v, INVITATION, task);
        match (speaker, info) {
            (CAESAR, 0x144c17)
                if live(20) && get_quest_var(v.esm, v.rpg, DIALOGUE, "BoomerQuest") == Some(1.) =>
            {
                return 28
            }
            (MARJORIE, 0x140e2c) if live(40) => return 28,
            (MORTIMER, 0x125ad9 | 0x125ada) if live(41) => return 28,
            (CAESAR, 0x16458c) if live(60) => return 24,
            (CAESAR, 0x164581 | 0x16459b)
                if v.rpg.completed_objectives.contains(&(INVITATION, 60))
                    && get_quest_var(v.esm, v.rpg, INVITATION, "ResolvedWGS") == Some(1.)
                    && !v.rpg.displayed_objectives.contains(&(INVITATION, 70)) =>
            {
                return 28
            }
            (CAESAR, 0x144626) if live(75) && v.rpg.get_global(v.esm, 0x132f36) == 2. => return 28,
            (CAESAR, 0x1529d4 | 0x1529c7)
                if live(60)
                    && get_quest_var(v.esm, v.rpg, WHITE_GLOVE, "bCanReportWGSRejection")
                        == Some(1.) =>
            {
                return 28
            }
            _ => {}
        }
    }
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
    for (quest, field) in [
        (FORT, "bPlayerInside"),
        (STORAGE, "bFortEquipmentStored"),
        (DIALOGUE, "BoomerQuest"),
        (DIALOGUE, "WGSQuest"),
        (DIALOGUE, "BoSQuest"),
        (INVITATION, "ResolvedWGS"),
        (WHITE_GLOVE, "bCanReportWGSRejection"),
    ] {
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
    for (index, speaker) in [
        (2, CAESAR),
        (3, CAESAR),
        (15, CAESAR),
        (25, CAESAR),
        (40, MARJORIE),
        (41, MORTIMER),
        (55, CAESAR),
        (60, CAESAR),
        (75, CAESAR),
    ] {
        assert!(esm.quests[&INVITATION]
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&speaker)));
    }
    let db = esm.dialogue();
    use openbryo_world::script::{FN_SET_OBJECTIVE_COMPLETED as COMPLETE, FN_SET_STAGE as STAGE};
    for (id, speaker, command, number) in [
        (0x152a17, CAESAR, COMPLETE, 15),
        (0x132f57, CAESAR, STAGE, 20),
        (0x144c17, CAESAR, STAGE, 20),
        (0x144609, CAESAR, COMPLETE, 25),
        (0x1529c9, CAESAR, COMPLETE, 25),
        (0x140e2c, MARJORIE, COMPLETE, 40),
        (0x125ad9, MORTIMER, COMPLETE, 41),
        (0x125ada, MORTIMER, COMPLETE, 41),
        (0x1529d4, CAESAR, COMPLETE, 60),
        (0x1529c7, CAESAR, COMPLETE, 60),
        (0x16459b, CAESAR, STAGE, 70),
        (0x144626, CAESAR, COMPLETE, 75),
    ] {
        let info = db.infos.iter().find(|i| i.form_id == id).unwrap();
        assert_eq!(
            info.speaker_id,
            Some(esm.persistent_actors[&speaker].base_id)
        );
        let mut found = false;
        for script in info.result_scripts.iter().chain(&info.end_scripts) {
            super::dialogue::effects(script, |op, q, n| {
                found |= (op, q, n) == (command, INVITATION, Some(number));
            });
        }
        assert!(found, "unexpected report result {id:08X}");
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
