//! Choose a visible regulator only on the Legion's active bunker assignment.
//! Movement, weapon selection, trigger pulls and the game scripts are independent.
use super::{active, Goal, InputFrame, Vec3, View};
use crate::camera_from_player;
use openbryo_formats::esm::QuestRecord;
use openbryo_world::script::get_quest_var;

const VAULT: u32 = 0x12428e;
const LEGION: u32 = 0x129d14;
const DEVICES: [u32; 3] = [0x1344e6, 0x1344ed, 0x1344c8];
const RANGE: f32 = 520.;

fn clear(v: &View<'_>, id: u32, direction: Vec3) -> bool {
    let Some(w) = v.world else { return false };
    let eye = w.player.eye_pos();
    let Some(hit) = w.scene.collider.raycast_surface(eye, direction, RANGE) else {
        return false;
    };
    hit.reference == Some(id)
        && !w.runtimes.iter().any(|a| {
            a.is_alive_active()
                && a.world_aabb
                    .expanded(6.)
                    .intersects_ray(eye, direction, hit.distance)
                    .is_some()
        })
}

pub(super) fn goal(v: &View<'_>, q: &QuestRecord) -> Result<Option<(u32, Goal)>, String> {
    let Some(w) = v.world else { return Ok(None) };
    if q.form_id != LEGION || !active(v, LEGION, 5) || w.scene.cell_form_id != Some(VAULT) {
        return Ok(None);
    }
    let count = get_quest_var(v.esm, v.rpg, LEGION, "RegulatorsDestroyed")
        .ok_or("Missing regulator counter")?;
    if count == DEVICES.len() as f32 {
        // The vault's own timed script performs the transition.
        return Ok(Some((LEGION, Goal::Reach(w.player.foot_pos))));
    }
    let obj = q
        .objectives
        .iter()
        .find(|o| o.index == 5)
        .ok_or("Missing vault objective")?;
    let eligible = v
        .rpg
        .eligible_quest_targets(v.esm, obj, w.scene.cell_form_id);
    let eye = w.player.eye_pos();
    let mut targets = w
        .scene
        .activators
        .iter()
        .filter(|a| {
            DEVICES.contains(&a.form_id)
                && eligible.contains(&a.form_id)
                && !v.rpg.destroyed_refs.contains(&a.form_id)
                && v.rpg.is_ref_enabled(v.esm, a.form_id)
        })
        .map(|a| (a, a.aabb.center().sub(eye).length_sq()))
        .collect::<Vec<_>>();
    targets.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.form_id.cmp(&b.0.form_id)));
    let Some((next, _)) = targets.first() else {
        return Err(format!(
            "No intact eligible regulator with {count} destroyed, offered {eligible:X?}"
        ));
    };
    if v.esm.destruction_profile(next.base_id).is_none() {
        return Err("No damage profile for vault controls in this installation".into());
    }
    for (unit, _) in &targets {
        let center = unit.aabb.center();
        if clear(v, unit.form_id, center.sub(eye).normalize_or_z()) {
            return Ok(Some((unit.form_id, Goal::Shoot(center))));
        }
    }
    Ok(Some((next.form_id, Goal::Reach(next.pos))))
}

/// Do not press RT if the reticle has moved to another object or actor.
pub(super) fn aim(v: &View<'_>, id: u32, target: Vec3, dt: f32) -> Option<InputFrame> {
    if !DEVICES.contains(&id) {
        return None;
    }
    let w = v.world?;
    let mut pad = InputFrame::default();
    let (yaw, pitch) = super::super::super::nav::aim(&mut pad, w, target, dt);
    pad.lt = 1.;
    if yaw.abs() < 1.
        && pitch.abs() < 1.
        && clear(
            v,
            id,
            camera_from_player(&w.player, &w.scene, 70.).forward(),
        )
    {
        pad.rt = 1.;
    }
    Some(pad)
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let objective = esm.quests[&LEGION]
        .objectives
        .iter()
        .find(|o| o.index == 5)
        .unwrap();
    assert!(super::super::variable(esm, LEGION, "RegulatorsDestroyed").is_ok());
    for id in DEVICES {
        assert!(objective.target_refs.contains(&id));
    }
    let db = esm.dialogue();
    let offer = db.infos.iter().find(|i| i.form_id == 0x1588d3).unwrap();
    // The mobile speaker is the second of two GetIsID alternatives, with
    // a separate world-state guard that must remain in force for both.
    let rpg = openbryo_world::rpg::RpgState::new_game(esm);
    assert_eq!(offer.speaker_id, Some(0x16a21d));
    for base in [0x16a21d, 0x1164f9, 0x121fef] {
        let valid = base != 0x121fef;
        assert_eq!(offer.allows_speaker(base), valid);
        let mut ctx = rpg.build_condition_context_for_actor(esm, base, None, true, Some(0x10e429));
        ctx.speaker_ref_id = 0x1164fa;
        assert_eq!(offer.conditions_pass(&ctx, esm), valid);
    }
    let mut stricter = offer.clone();
    stricter.conditions[0].operator &= !1;
    let ctx = rpg.build_condition_context_for_actor(esm, 0x1164f9, None, true, Some(0x10e429));
    assert!(!stricter.conditions_pass(&ctx, esm));
    stricter.conditions[1].run_on = 1;
    assert!(!stricter.allows_speaker(0x1164f9));
    assert!(db
        .infos
        .iter()
        .any(|i| i.form_id == 0x1588d4 && i.linked_topics.contains(&offer.dial_id)));
    let mut shown = false;
    for script in offer.result_scripts.iter().chain(&offer.end_scripts) {
        super::dialogue::effects(script, |op, q, n| {
            shown |= op == openbryo_world::script::FN_SET_OBJECTIVE_DISPLAYED
                && q == 0x16a161
                && n == Some(40)
        });
    }
    assert!(shown);
}
