use super::{
    nav::{dist, Goal},
    View,
};
use crate::{DoorCellTarget, WaypointTargetKind};
use openbryo_formats::esm::{PACK_TYPE_ACCOMPANY, PACK_TYPE_ESCORT, PACK_TYPE_FOLLOW};

fn exterior(v: &View<'_>) -> Option<Goal> {
    let w = v.world?;
    let f = w.player.foot_pos;
    w.scene
        .doors
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            matches!(d.dest_target, Some(DoorCellTarget::Exterior { .. }))
                && v.rpg.is_ref_enabled(v.esm, d.form_id)
                && v.rpg.effective_lock(d.form_id, d.lock).is_none()
        })
        .min_by(|(_, a), (_, b)| dist(f, a.pos).total_cmp(&dist(f, b.pos)))
        .map(|(i, _)| Goal::Door(i))
}

pub(super) fn objective(v: &View<'_>) -> Option<Goal> {
    let w = v.world?;
    let s = &w.scene;
    let p = &w.player;
    if let Some(q) = v
        .esm
        .find_quest_by_edid("VCG02")
        .filter(|_| !v.quest_done("VCG02"))
    {
        let done = |i| v.rpg.completed_objectives.contains(&(q.form_id, i));
        let active = |i| v.rpg.displayed_objectives.contains(&(q.form_id, i)) && !done(i);
        let actor = |index| {
            let ids = &q.objectives.iter().find(|o| o.index == index)?.target_refs;
            s.actors
                .iter()
                .enumerate()
                .position(|(i, a)| ids.contains(&a.form_id) && w.runtimes[i].is_alive_active())
        };
        // Meet the guide outside. An actor still walking to the exit can also
        // be the compass target, so choose an unlocked door to the same world.
        if active(5) {
            if s.is_interior {
                return exterior(v);
            }
            if let Some(i) = actor(5) {
                return Some(Goal::Reach(w.runtimes[i].pos));
            }
        }
        // This objective has no QSTA. The player sees enabled shooting targets.
        if active(10) {
            return s
                .target_bottles
                .iter()
                .filter(|b| {
                    !v.rpg.destroyed_refs.contains(&b.form_id)
                        && v.rpg.is_ref_enabled(v.esm, b.form_id)
                })
                .min_by(|a, b| dist(p.foot_pos, a.pos).total_cmp(&dist(p.foot_pos, b.pos)))
                .map(|b| Goal::Shoot(b.aabb.center()));
        }
        if done(10) && !v.rpg.displayed_objectives.contains(&(q.form_id, 20)) {
            return actor(5).map(Goal::Actor);
        }
        if active(20) {
            return actor(20).map(Goal::Follow);
        }
        if done(20) && v.stage("VCG02") < 40 {
            // Keep pace until the scripted sneak approach reaches its marker.
            return actor(20).map(Goal::Follow);
        }
        if done(20) && !done(30) {
            // Some quests display the kill objective on the first death. Only
            // approach actors explicitly referenced by the upcoming objective.
            let refs = &q.objectives.iter().find(|o| o.index == 30)?.target_refs;
            let enemy = refs
                .iter()
                .filter(|id| !v.rpg.dead_actors.contains(id))
                .filter_map(|id| {
                    if let Some((i, a)) =
                        s.actors.iter().enumerate().find(|(_, a)| a.form_id == *id)
                    {
                        let runtime = &w.runtimes[i];
                        if a.is_creature && runtime.is_alive_active() {
                            let target = runtime.world_aabb.center();
                            return Some((dist(p.foot_pos, target), Goal::Shoot(target)));
                        }
                        return None;
                    }
                    let target = crate::Vec3::from_array(*v.esm.persistent_positions.get(id)?);
                    Some((dist(p.foot_pos, target), Goal::Reach(target)))
                })
                .min_by(|(a, _), (b, _)| a.total_cmp(b));
            if let Some((_, goal)) = enemy {
                return Some(goal);
            }
        }
        if active(40) || active(60) {
            return actor(20).map(Goal::Actor);
        }
        if active(70) {
            return super::campaign::travel_goal(v, q, 70);
        }
        if active(50) {
            if let Some((_, rt)) = s
                .actors
                .iter()
                .zip(&w.runtimes)
                .filter(|(a, rt)| {
                    // Follow the active quest's locations and identify the opponents
                    // whose death scripts report back to this quest.
                    a.is_creature
                        && rt.is_alive_active()
                        && v.esm
                            .resolve_object_script(a.base_id)
                            .and_then(|sid| v.esm.scripts.get(&sid))
                            .is_some_and(|sc| sc.refs.contains(&q.form_id))
                })
                .min_by(|(_, a), (_, b)| {
                    dist(a.pos, p.foot_pos).total_cmp(&dist(b.pos, p.foot_pos))
                })
            {
                return Some(Goal::Shoot(rt.world_aabb.center()));
            }
        }
    }
    let wp = v
        .rpg
        .resolve_quest_waypoint(v.esm, p.foot_pos, p.yaw_deg, s, &w.runtimes);
    let pos = wp.world_pos?;
    match wp.target_kind {
        WaypointTargetKind::Actor => {
            let i = w
                .runtimes
                .iter()
                .position(|a| a.is_alive_active() && dist(a.pos, pos) < 1.0)?;
            if w.runtimes[i].hostile {
                return Some(Goal::Shoot(w.runtimes[i].world_aabb.center()));
            }
            if w.radiant.actor_snapshot(i).is_some_and(|a| {
                matches!(
                    a.active_pack_type,
                    PACK_TYPE_ESCORT | PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY
                )
            }) {
                return Some(Goal::Follow(i));
            }
            Some(Goal::Actor(i))
        }
        WaypointTargetKind::Door => Some(
            s.doors
                .iter()
                .position(|d| dist(d.aabb.center(), pos) < 1.0)
                .map(Goal::Door)
                .unwrap_or(Goal::Reach(pos)),
        ),
        WaypointTargetKind::Location => Some(
            s.activators
                .iter()
                .position(|a| dist(a.pos, pos) < 1.0)
                .map(Goal::Activator)
                .or_else(|| {
                    s.furniture
                        .iter()
                        .position(|f| dist(f.pos, pos) < 1.0)
                        .map(Goal::Furniture)
                })
                .unwrap_or(Goal::Reach(pos)),
        ),
        WaypointTargetKind::None => None,
    }
}
