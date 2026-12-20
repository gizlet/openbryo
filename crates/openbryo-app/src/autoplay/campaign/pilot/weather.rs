//! The Fort's weather station and bunker. The chip opens a hatch and later
//! installs an upgrade, through two different offers on physical consoles.
use super::{active, dist, row, target, AppOverlay, Goal, InputFrame, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

mod defenses;
pub(super) use defenses::play_words;

const HOUSE_TWO: u32 = 0x147886;
const ARMY: u32 = 0x16a161;
const CAESAR: u32 = 0x129d14;
const FORT: u32 = 0x11f9cf;
const CHIP: u32 = 0x1164fb;
const UPGRADE: u32 = 0x132f3c;
const HOUSE_OFFLINE: u32 = 0x136fce;
const STATION: u32 = 0x12428f;
const ENTRY: u32 = 0x125216;
const STOOP: u32 = 0x1630ed;
const EXIT: u32 = 0x125215;
const GUARD: u32 = 0x156fb0;
const STATION_CONSOLE: u32 = 0x125217;
const STATION_MENU: u32 = 0x1252b3;
const HATCH: u32 = 0x125214;
const DOWN: u32 = 0x156fb6;
const VAULT: u32 = 0x12428e;
const UP: u32 = 0x136b5f;
const ENTRANCE_TRIGGER: u32 = 0x16ac6f;
const MONITOR_TRIGGER: u32 = 0x133cd5;
const MONITOR: u32 = 0x14b0ea;
const SECURITY_DOOR: u32 = 0x12af42;
const GALLERY_TRIGGER: u32 = 0x16ac72;
const MAIN_CONSOLE: u32 = 0x12a410;
const CONSOLE_DOOR: u32 = 0x12a92e;
const UPGRADE_MENU: u32 = 0x12af2a;

// Caesar's invitation can send several factions here. Require a live task
// for this route before following any marker or choosing the upgrade.
fn requested(quest: &str, visible: impl Fn(u32, i32) -> bool) -> bool {
    match quest {
        "VMQHouse1" => (visible(0x147885, 10) || visible(0x147885, 20)) && visible(CAESAR, 5),
        "VMQHouse2" => [30, 31, 32, 33].into_iter().any(|i| visible(HOUSE_TWO, i)),
        "VMQYesMan01" => [40, 43, 45].into_iter().any(|i| visible(ARMY, i)),
        _ => false,
    }
}

fn entering(v: &View<'_>, q: &QuestRecord) -> bool {
    (requested(&q.edid, |id, index| active(v, id, index))
        || (q.form_id == CAESAR && active(v, CAESAR, 5)))
        && v.rpg.item_count(CHIP) > 0
        && v.rpg.get_global(v.esm, UPGRADE) == 0.
}

fn returning(v: &View<'_>, q: &QuestRecord) -> bool {
    if q.form_id == CAESAR {
        return active(v, CAESAR, 7) && v.rpg.get_global(v.esm, UPGRADE) == 2.;
    }
    matches!(q.edid.as_str(), "VMQHouse1" | "VMQHouse2" | "VMQYesMan01")
        && v.rpg.destroyed_refs.contains(&MAIN_CONSOLE)
        && v.rpg.get_global(v.esm, UPGRADE) == 1.
}

pub(super) fn goal(v: &View<'_>, q: &QuestRecord) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    let leaving = returning(v, q);
    if !leaving && !entering(v, q) {
        return Ok(None);
    }
    let rid = match w.scene.cell_form_id {
        Some(STATION) => {
            // Accept the guard's offered equipment return on the way in and
            // deposit on the way out. His own quest owns the inventory.
            let custody = super::super::variable(v.esm, FORT, "bEquipmentConfiscated")?;
            let stored = v
                .rpg
                .script_locals
                .get(&custody)
                .copied()
                .unwrap_or_default()
                != 0.;
            if stored != leaving
                && matches!(target(v, GUARD, false, false), Some((Goal::Actor(_), _)))
            {
                GUARD
            } else if leaving {
                EXIT
            } else if !v.rpg.destroyed_refs.contains(&STATION_CONSOLE) {
                STATION_CONSOLE
            } else if w
                .scene
                .swing_doors
                .iter()
                .any(|d| d.refr_form_id == HATCH && d.is_open)
            {
                DOWN
            } else {
                return Err("Weather station accepted the chip but the hatch did not open".into());
            }
        }
        Some(VAULT) if leaving => {
            // A diagonal from the main console runs into the east jamb of
            // the open doorway above the stairs. Line up on the room side
            // before taking the normal route back to the elevator.
            if q.form_id != CAESAR {
                if let Some(door) = w
                    .scene
                    .swing_doors
                    .iter()
                    .find(|d| d.refr_form_id == CONSOLE_DOOR)
                {
                    let foot = w.player.foot_pos;
                    if foot.y > door.pos.y
                        && foot.x > door.pos.x + 84.
                        && dist(foot, door.pos) < 500.
                    {
                        let mut point = door.pos;
                        point.x += 44.;
                        point.y += 170.;
                        return Ok(Some((CONSOLE_DOOR, Goal::Reach(point))));
                    }
                }
            }
            UP
        }
        Some(VAULT) => {
            let locked = w
                .scene
                .swing_doors
                .iter()
                .find(|d| d.refr_form_id == SECURITY_DOOR)
                .ok_or("Missing bunker security door")?
                .lock;
            if q.edid == "VMQYesMan01" && active(v, ARMY, 40) {
                ENTRANCE_TRIGGER
            } else if v.rpg.effective_lock(SECURITY_DOOR, locked).is_some() {
                // The entrance trigger opens the door if House is offline
                // or has already sent us. Otherwise ask the live monitor.
                if active(v, HOUSE_TWO, 31) || v.rpg.get_global(v.esm, HOUSE_OFFLINE) > 0. {
                    MONITOR_TRIGGER
                } else {
                    MONITOR
                }
            } else if let Some(terminal) = defenses::next(v) {
                terminal
            } else if q.form_id == CAESAR {
                // Leave the Legion's own objective to its route after the
                // monitor grants access. Never use the upgrade console here.
                return Ok(None);
            } else if q.edid == "VMQYesMan01" && active(v, ARMY, 43) {
                GALLERY_TRIGGER
            } else {
                MAIN_CONSOLE
            }
        }
        _ if leaving => return Ok(None),
        _ if !w.scene.is_interior && w.world_edid == "TheFortWorld" => 0x13d4a3,
        _ if !w.scene.is_interior
            && w.world_edid == "WastelandNV"
            && super::travel::arrived_at_fort(v) =>
        {
            // The guard stands just east of the station door. Step onto
            // the stoop from the south before aiming at the real door.
            if let Some(stoop) = w.scene.triggers.iter().find(|t| t.form_id == STOOP) {
                let mut point = stoop.pos;
                let foot = w.player.foot_pos;
                if dist(foot, point) < 750. && foot.x > point.x + 36. {
                    point.z = foot.z;
                    return Ok(Some((STOOP, Goal::Reach(point))));
                }
            }
            ENTRY
        }
        _ => return Ok(None),
    };
    let (goal, _) = target(v, rid, false, false)
        .ok_or_else(|| format!("No weather station path to {rid:08X}"))?;
    if matches!(goal, Goal::Shoot(_)) {
        return Err(format!("Weather station contact {rid:08X} unavailable"));
    }
    Ok(Some((rid, goal)))
}

// Called only for rows already offered and checked for the current speaker.
pub(super) fn priority(v: &View<'_>, q: &QuestRecord, speaker: u32, info: u32) -> u8 {
    match (speaker, info) {
        (GUARD, 0x15bca1 | 0x165712) if entering(v, q) => 25,
        (GUARD, 0x156fab) if returning(v, q) => 25,
        (MONITOR, 0x1550f5 | 0x14b64b) if entering(v, q) => 25,
        (MONITOR, 0x14b65b) if entering(v, q) => 24,
        (MONITOR, 0x14b654 | 0x14b658) if q.form_id == CAESAR && entering(v, q) => 26,
        (MONITOR, 0x14b657 | 0x14b64a) if q.form_id != CAESAR && entering(v, q) => 26,
        _ => 0,
    }
}

pub(super) fn prompt(
    v: &View<'_>,
    q: &QuestRecord,
    goal: Option<(u32, i32, u32)>,
) -> Result<Option<InputFrame>, String> {
    if let (AppOverlay::Terminal(term), Some((qid, _, rid))) = (v.overlay, goal) {
        if qid == q.form_id && entering(v, q) {
            return defenses::controls(v, rid, term);
        }
    }
    let (AppOverlay::MessageBox(m), Some((qid, _, rid))) = (v.overlay, goal) else {
        return Ok(None);
    };
    let message = match rid {
        STATION_CONSOLE => STATION_MENU,
        MAIN_CONSOLE if q.form_id != CAESAR => UPGRADE_MENU,
        _ => return Ok(None),
    };
    if qid != q.form_id || !entering(v, q) {
        return Ok(None);
    }
    let record = v.esm.messages.get(&message).ok_or("Missing chip prompt")?;
    if m.body != record.cleaned_desc() {
        return Ok(None);
    }
    let index = m
        .button_indices
        .iter()
        .position(|&id| id == 1)
        .filter(|&i| {
            m.buttons
                .get(i)
                .is_some_and(|text| record.buttons.get(1) == Some(text))
        })
        .ok_or_else(|| {
            format!(
                "Chip option unavailable at {rid:08X}, offered {:?}",
                m.button_indices
            )
        })?;
    if m.selected == index {
        println!("[route] weather console={rid:08X} message={message:08X} ITXT=1 row={index}");
    }
    Ok(Some(row(m.selected, index, CONTROLLER_BUTTON_A)))
}

#[test]
fn bunker_upgrade_requires_a_live_request_for_the_current_route() {
    let visible = |id, i| matches!((id, i), (0x147885, 20) | (CAESAR, 5));
    assert!(requested("VMQHouse1", visible));
    assert!(!requested("VMQHouse1", |id, i| id == CAESAR && i == 5));
    assert!(!requested("VMQHouse1", |id, i| id == 0x147885 && i == 12));
    assert!(requested("VMQHouse2", |id, i| id == HOUSE_TWO && i == 31));
    assert!(!requested("VMQ02", |_, _| true));
    assert!(!requested("VMQYesMan01", visible));
    assert!(requested("VMQYesMan01", |id, i| id == ARMY && i == 45));
    assert!(!requested("VMQYesMan01", |id, i| id == ARMY && i == 48));
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    defenses::check(esm);
    let has_target = |quest: u32, index, target| {
        esm.quests[&quest]
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&target))
    };
    assert!(has_target(HOUSE_TWO, 30, STATION_CONSOLE));
    assert!(has_target(HOUSE_TWO, 31, DOWN));
    assert!(has_target(HOUSE_TWO, 32, MAIN_CONSOLE));
    assert!(has_target(ARMY, 45, MAIN_CONSOLE));
    assert!(super::super::variable(esm, FORT, "bEquipmentConfiscated").is_ok());
    for message in [STATION_MENU, UPGRADE_MENU] {
        assert!(esm.messages[&message]
            .buttons
            .get(1)
            .is_some_and(|s| !s.trim().is_empty()));
    }
    for (actor, answers) in [
        (GUARD, &[0x15bca1, 0x165712, 0x156fab][..]),
        (
            MONITOR,
            &[
                0x1550f5, 0x14b64b, 0x14b657, 0x14b64a, 0x14b65b, 0x14b654, 0x14b658,
            ][..],
        ),
    ] {
        let base = esm.persistent_actors[&actor].base_id;
        for &reply in answers {
            assert!(
                esm.dialogue()
                    .infos
                    .iter()
                    .any(|i| i.form_id == reply && i.speaker_id == Some(base)),
                "missing station reply {reply:08X}"
            );
        }
    }
}
