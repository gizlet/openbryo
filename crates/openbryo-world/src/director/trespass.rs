//! A trespass encounter belongs to one witness and one set of cell access rules.
use super::*;
use openbryo_formats::factions::ConditionFrame;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Access {
    cell: u32,
    public: bool,
    owner: Option<u32>,
    authorized: bool,
}

impl Access {
    fn restricted_owner(self) -> Option<u32> {
        self.owner.filter(|_| !self.public && !self.authorized)
    }
}

/// Public cells may contain individually owned objects. Theft is evaluated separately.
fn access(scene: &Scene, esm: &EsmIndex, rpg: &RpgState) -> Option<Access> {
    if !scene.is_interior {
        return None;
    }
    let id = scene.cell_form_id?;
    let cell = esm.interior_cells.iter().find(|c| c.form_id == id)?;
    let public = rpg
        .cell_public_overrides
        .get(&id)
        .copied()
        .unwrap_or(cell.flags & 0x20 != 0);
    let owner = rpg
        .cell_ownership_overrides
        .get(&id)
        .copied()
        .unwrap_or(cell.owner_id.or(scene.cell_owner_id))
        .filter(|&id| id != 0);
    let rank = cell.owner_rank.unwrap_or(0).max(0);
    let authorized = owner.is_some_and(|owner| {
        matches!(owner, PLAYER_REF_ID | crate::polish::PLAYER_BASE_ID)
            || (!public
                && crate::combat::player_factions_with_disguise(rpg)
                    .iter()
                    .any(|&(f, r)| f == owner && i32::from(r) >= rank))
    });
    Some(Access {
        cell: id,
        public,
        owner,
        authorized,
    })
}

#[derive(Clone, Debug, Default)]
pub(super) struct Warning {
    access: Option<Access>,
    issued: u32,
    wait: f32,
    escalated: bool,
    topic: Option<u32>,
}

fn can_warn(rt: &ActorRuntime, esm: &EsmIndex, rpg: &RpgState) -> bool {
    rt.is_alive_active()
        && rt.unconscious_timer <= 0.0
        && rt.knocked_state() == 0
        && !rt.following_player
        && !crate::combat::is_player_side(rpg, rt.form_id)
        && rpg.is_ref_enabled(esm, rt.form_id)
        && rt.state != ActorAiState::Sleep
        && !rpg
            .script_locals
            .get(&(rt.form_id, 0xFF22))
            .is_some_and(|v| *v != 0.0)
        && !rpg
            .world_snapshot
            .actors
            .get(&rt.form_id)
            .is_some_and(|a| a.sleeping)
}

impl ScriptDirector {
    pub(super) fn sample_trespass(
        &self,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        frame: &mut ConditionFrame,
    ) {
        let area = access(scene, esm, rpg);
        frame.player_trespassing = area.map(|a| a.restricted_owner().is_some());
        for (&id, warning) in &self.trespass {
            if warning.access == area && !warning.escalated {
                if let Some(level) = warning.issued.checked_sub(1) {
                    frame.trespass_warnings.insert(id, level);
                }
            }
        }
    }

    pub(super) fn advance_trespass(
        &mut self,
        dt: f32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        runtimes: &[ActorRuntime],
    ) {
        if self.trespass.is_empty() {
            return;
        }
        let area = access(scene, esm, rpg);
        self.trespass.retain(|&id, warning| {
            if warning.access != area
                || !runtimes
                    .iter()
                    .any(|rt| rt.form_id == id && can_warn(rt, esm, rpg))
            {
                self.scene_queue
                    .retain(|line| line.speaker_ref_id != id || Some(line.topic_id) != warning.topic);
                return false;
            }
            warning.wait = (warning.wait - dt).max(0.0);
            true
        });
    }

    pub(super) fn stop_trespass(&mut self, id: u32, rpg: &mut RpgState) {
        let all = id == PLAYER_REF_ID;
        self.trespass.retain(|&speaker, warning| {
            if !all && speaker != id {
                return true;
            }
            self.scene_queue
                .retain(|line| line.speaker_ref_id != speaker || Some(line.topic_id) != warning.topic);
            false
        });
        if rpg
            .world_snapshot
            .condition_frame()
            .is_some_and(|f| !f.trespass_warnings.is_empty())
        {
            let frame = std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut();
            frame
                .trespass_warnings
                .retain(|&speaker, _| !all && speaker != id);
        }
    }

    /// Only a detecting owner can initiate a warning without an explicit script alarm.
    pub(super) fn trespass_witness(
        &self,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        runtimes: &[ActorRuntime],
    ) -> Option<u32> {
        if self.current_scene_line.is_some()
            || !self.scene_queue.is_empty()
            || rpg.world_snapshot.condition_frame()?.player_trespassing != Some(true)
        {
            return None;
        }
        let owner = access(scene, esm, rpg)?.restricted_owner()?;
        let id = scene.actors.iter().zip(runtimes).find_map(|(actor, rt)| {
            let s = rpg.world_snapshot.actors.get(&actor.form_id)?;
            if actor.is_creature
                || rt.hostile
                || rt.combat_target.is_some()
                || !can_warn(rt, esm, rpg)
                || !s.detects_player
                || !s.los_to_player
                || s.dead
                || rt
                    .pos
                    .sub(Vec3::from_array(rpg.world_snapshot.player_pos))
                    .length()
                    > crate::polish::WITNESS_ALERT_RADIUS
            {
                return None;
            }
            let owns = owner == actor.form_id
                || owner == actor.base_id
                || s.factions.iter().any(|&(f, rank)| f == owner && rank >= 0);
            owns.then_some(actor.form_id)
        })?;
        // Keep one speaker for this encounter instead of cycling through guards during grace.
        (!self
            .trespass
            .get(&id)
            .is_some_and(|w| w.wait > 0.0 || w.escalated))
        .then_some(id)
    }

    /// Scripts can alarm a specific guard even in a public cell, e.g. for a drawn weapon.
    pub(super) fn trespass_escalates(
        &mut self,
        witness: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        runtimes: &[ActorRuntime],
    ) -> bool {
        if !runtimes
            .iter()
            .any(|rt| rt.form_id == witness && can_warn(rt, esm, rpg))
        {
            return false;
        }
        let area = access(scene, esm, rpg);
        if self.trespass.get(&witness).is_some_and(|w| w.access != area) {
            self.stop_trespass(witness, rpg);
        }
        let warning = self.trespass.entry(witness).or_insert_with(|| Warning {
            access: area,
            ..Default::default()
        });
        if warning.wait > 0.0 || warning.escalated {
            return false;
        }
        if warning.issued >= esm.gmst_int("iGuardWarnings", 2).max(0) as u32 {
            warning.escalated = true;
            std::sync::Arc::make_mut(&mut rpg.world_snapshot)
                .condition_frame_mut()
                .trespass_warnings
                .remove(&witness);
            return true;
        }
        let level = warning.issued;
        warning.issued += 1;
        warning.wait = esm.gmst_float("fWarningTimer", 5.0).max(0.0);
        std::sync::Arc::make_mut(&mut rpg.world_snapshot)
            .condition_frame_mut()
            .trespass_warnings
            .insert(witness, level);
        warning.topic = esm
            .dialogue()
            .topics
            .values()
            .filter(|t| t.edid.eq_ignore_ascii_case("GuardTrespass"))
            .map(|t| t.form_id)
            .min();
        if let Some(topic_id) = warning.topic {
            self.enqueue_say_request(
                SayRequest {
                    kind: SayKind::SayTo,
                    speaker_ref_id: witness,
                    target_ref_id: Some(PLAYER_REF_ID),
                    topic_id,
                },
                scene,
                esm,
                rpg,
            );
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{
        eval_condition_with_esm, Condition, DialogueDatabase, DialogueInfo, DialogueTopic, GmstValue,
        CTDA_GET_TRESPASS_WARNING_LEVEL, CTDA_IS_TRESPASSING,
    };

    fn room() -> (Scene, EsmIndex, RpgState, Vec<ActorRuntime>) {
        let mut db = DialogueDatabase::default();
        db.topics.insert(
            810,
            DialogueTopic {
                form_id: 810,
                edid: "GuardTrespass".into(),
                full_name: String::new(),
                dialogue_type: 2,
                flags: 0,
            },
        );
        for level in 0..2 {
            db.infos.push(DialogueInfo {
                form_id: 811 + level,
                dial_id: 810,
                quest_id: 0,
                flags: 0,
                prev_info_id: None,
                prompt_override: None,
                responses: vec![format!("Warning {level}")],
                response_numbers: vec![1],
                response_sound_id: None,
                conditions: vec![Condition {
                    operator: 0,
                    comp_val: level as f32,
                    func_id: CTDA_GET_TRESPASS_WARNING_LEVEL,
                    param1: 0,
                    param2: 0,
                    run_on: 0,
                    reference: 0,
                }],
                linked_topics: vec![],
                follow_up_infos: vec![],
                add_topics: vec![],
                speaker_id: None,
                result_scripts: vec![],
                end_scripts: vec![],
            });
        }
        db.topic_infos.insert(810, vec![0, 1]);
        let mut esm = crate::rpg::test_dialogue_esm(db);
        esm.interior_cells = crate::portal::make_two_interior_esm().interior_cells;
        esm.interior_cells[0].owner_id = Some(500);
        esm.gmst_by_name
            .insert("iguardwarnings".into(), GmstValue::Int(2));
        esm.gmst_by_name
            .insert("fwarningtimer".into(), GmstValue::Float(0.5));
        let mut scene = crate::radiant::test_room_for_guards();
        scene.cell_form_id = Some(esm.interior_cells[0].form_id);
        let rpg = RpgState::default();
        let live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        (scene, esm, rpg, live)
    }

    #[test]
    fn private_access_uses_rank_disguise_and_cell_overrides() {
        let (mut scene, mut esm, mut rpg, _) = room();
        let id = scene.cell_form_id.unwrap();
        let check = |esm: &EsmIndex, rpg: &RpgState| access(&scene, esm, rpg).unwrap().restricted_owner();
        esm.interior_cells[0].flags = 0x21;
        assert_eq!(check(&esm, &rpg), None);
        rpg.cell_public_overrides.insert(id, false);
        assert_eq!(check(&esm, &rpg), Some(500));
        rpg.active_disguise_faction_id = Some(500);
        assert_eq!(check(&esm, &rpg), None);
        rpg.disguise_blown = true;
        assert_eq!(check(&esm, &rpg), Some(500));
        esm.interior_cells[0].owner_rank = Some(2);
        rpg.faction_runtime.set_membership(PLAYER_REF_ID, 500, Some(1));
        assert_eq!(check(&esm, &rpg), Some(500));
        rpg.faction_runtime.set_membership(PLAYER_REF_ID, 500, Some(2));
        assert_eq!(check(&esm, &rpg), None);
        rpg.cell_ownership_overrides.insert(id, Some(PLAYER_REF_ID));
        assert_eq!(check(&esm, &rpg), None);
        scene.cell_form_id = None;
        assert_eq!(access(&scene, &esm, &rpg), None);
    }

    #[test]
    fn private_warning_requires_the_owners_own_detection() {
        let (scene, esm, mut rpg, mut live) = room();
        let radiant = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();
        let id = live[0].form_id;
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &live, Vec3::X, true);
        let mut ctx = rpg.build_condition_context(500, None, false, scene.cell_form_id);
        ctx.speaker_ref_id = id;
        assert_eq!(
            eval_condition_with_esm(&esm.dialogue().infos[0].conditions[0], &ctx, &esm),
            None
        );
        let is_trespassing = Condition {
            operator: 0,
            comp_val: 1.0,
            func_id: CTDA_IS_TRESPASSING,
            param1: 0,
            param2: 0,
            run_on: 2,
            reference: PLAYER_REF_ID,
        };
        assert_eq!(eval_condition_with_esm(&is_trespassing, &ctx, &esm), Some(true));
        assert_eq!(dir.trespass_witness(&scene, &esm, &rpg, &live), Some(id));
        std::sync::Arc::make_mut(&mut rpg.world_snapshot)
            .actors
            .get_mut(&id)
            .unwrap()
            .los_to_player = false;
        assert_eq!(dir.trespass_witness(&scene, &esm, &rpg, &live), None);
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &live, Vec3::X, true);
        rpg.player_teammates.insert(id);
        assert_eq!(dir.trespass_witness(&scene, &esm, &rpg, &live), None);
        rpg.player_teammates.remove(&id);
        live[0].unconscious_timer = 2.0;
        assert_eq!(dir.trespass_witness(&scene, &esm, &rpg, &live), None);
        live[0].unconscious_timer = 0.0;
        assert!(!dir.trespass_escalates(id, &scene, &esm, &mut rpg, &live));
        assert_eq!(dir.scene_queue[0].info_form_id, 811);
        rpg.cell_public_overrides
            .insert(scene.cell_form_id.unwrap(), true);
        dir.advance_trespass(0.25, &scene, &esm, &rpg, &live);
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &live, Vec3::X, true);
        assert!(dir.trespass.is_empty() && dir.scene_queue.is_empty());
        assert_eq!(
            rpg.world_snapshot.condition_frame().unwrap().player_trespassing,
            Some(false)
        );
        assert_eq!(dir.trespass_witness(&scene, &esm, &rpg, &live), None);
        assert!(!dir.trespass_escalates(id, &scene, &esm, &mut rpg, &live));
        dir.advance_trespass(0.25, &scene, &esm, &rpg, &live[1..]);
        assert!(dir.trespass.is_empty() && dir.scene_queue.is_empty());
    }

    #[test]
    fn scripted_alarm_warns_twice_then_escalates_locally_and_can_be_stopped() {
        let (scene, esm, mut rpg, mut live) = room();
        let id = live[0].form_id;
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();
        rpg.cell_public_overrides
            .insert(scene.cell_form_id.unwrap(), true);
        rpg.faction_runtime.set_membership(live[1].form_id, 700, Some(0));
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &live, Vec3::X, true);
        let mut alarm = ScriptExecReport::default();
        alarm.trespass_alarms.push((id, PLAYER_REF_ID, 700));
        for (dt, expected) in [
            (0.0, Some(811)),
            (0.25, None),
            (0.25, Some(812)),
            (0.25, None),
            (0.25, None),
        ] {
            dir.advance_trespass(dt, &scene, &esm, &rpg, &live);
            dir.ingest_external_report(
                alarm.clone(),
                &scene,
                &esm,
                &mut rpg,
                &mut radiant,
                &mut live,
                Vec3::X,
                9.0,
            );
            assert_eq!(dir.scene_queue.pop_front().map(|l| l.info_form_id), expected);
            assert!(!rpg.pc_enemy_factions.contains(&700));
            if !dir.trespass[&id].escalated {
                assert!(live.iter().all(|rt| !rt.hostile));
            }
        }
        assert!(live
            .iter()
            .all(|rt| rt.hostile && rt.combat_target == Some(PLAYER_REF_ID)));
        let mut stop = ScriptExecReport::default();
        stop.stop_combat_alarms.push(PLAYER_REF_ID);
        dir.ingest_external_report(
            stop,
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut live,
            Vec3::X,
            9.0,
        );
        assert!(dir.trespass.is_empty() && live.iter().all(|rt| !rt.hostile));
        dir.ingest_external_report(
            alarm,
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut live,
            Vec3::X,
            9.0,
        );
        assert_eq!(dir.scene_queue[0].info_form_id, 811);
        dir.stop_trespass(id, &mut rpg);
        assert!(
            dir.scene_queue.is_empty()
                && rpg
                    .world_snapshot
                    .condition_frame()
                    .unwrap()
                    .trespass_warnings
                    .is_empty()
        );
    }
}
