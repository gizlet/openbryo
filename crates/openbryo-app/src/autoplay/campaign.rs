//! Read-only QA for continuous controller runs. The chapter runner owns the
//! opening. Keep watching from the title screen through the last credits line,
//! including button-release and replay frames.
mod evidence;
mod pilot;
mod returns;
mod town;

use super::{InputFrame, View};
use crate::{AppOverlay, EsmIndex, MainMenuAction};
use evidence::{Evidence, Narration, Route, Sample, ENDINGS};
use openbryo_formats::esm::{QuestRecord, QUEST_STAGE_COMPLETE};
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;

pub(super) fn validate(route: &str) -> Result<(), String> {
    Route::parse(route).map(|_| ())
}

struct Plan {
    route: Route,
    quests: Vec<u32>,
    battles: Vec<(Route, u32)>,
    story: u32,
    slideshow: (u32, u16),
    narrator: u32,
}

fn variable(esm: &EsmIndex, qid: u32, name: &str) -> Result<(u32, u16), String> {
    let index = esm
        .quests
        .get(&qid)
        .and_then(|q| q.script_id)
        .and_then(|sid| esm.scripts.get(&sid))
        .and_then(|s| s.find_var_index(name))
        .ok_or_else(|| format!("Missing quest variable {qid:08X}.{name}"))?;
    Ok((qid, index))
}

impl Plan {
    fn load(esm: &EsmIndex, route: Route) -> Result<Self, String> {
        let id = |name: &str| {
            esm.find_quest_by_edid(name)
                .map(|q| q.form_id)
                .ok_or_else(|| format!("Missing route quest {name}"))
        };
        let mut quests = Vec::new();
        for &name in route.quests() {
            let qid = id(name)?;
            let q = &esm.quests[&qid];
            if q.objectives.is_empty() || !q.stages.iter().any(|s| s.has_flag(QUEST_STAGE_COMPLETE))
            {
                return Err(format!("{name} has no objectives or successful QSDT stage"));
            }
            if name == route.finale() {
                for &index in route.battle().iter().copied().flatten() {
                    if !q.objectives.iter().any(|o| o.index == index) {
                        return Err(format!("Missing battle QOBJ {name} {index}"));
                    }
                }
            }
            quests.push(qid);
        }
        let mut battles = Vec::new();
        for r in ENDINGS {
            battles.push((r, id(r.finale())?));
        }
        Ok(Self {
            route,
            quests,
            battles,
            story: esm
                .find_global_by_edid("VStoryState")
                .ok_or("Missing VStoryState")?
                .form_id,
            slideshow: variable(esm, id("VEnding")?, "bStartSlideShow")?,
            narrator: esm
                .find_npc_by_edid("Narrator")
                .ok_or("Missing Narrator")?
                .form_id,
        })
    }
}

fn active(view: &View<'_>, quest: u32, objective: i32) -> bool {
    view.rpg.displayed_objectives.contains(&(quest, objective))
        && !view.rpg.completed_objectives.contains(&(quest, objective))
}

fn live_objective(v: &View<'_>, q: &QuestRecord) -> Option<i32> {
    evidence::preferred_live(
        &q.edid,
        q.objectives
            .iter()
            .map(|o| o.index)
            .filter(|&index| active(v, q.form_id, index)),
    )
}

/// A displayed objective can point at someone in an unloaded interior.
/// Use the same physical door path for the idle watchdog and the pilot, even
/// during replay when the pilot is not generating inputs.
pub(super) fn travel_goal(
    view: &View<'_>,
    q: &QuestRecord,
    index: i32,
) -> Option<super::nav::Goal> {
    let objective = q.objectives.iter().find(|o| o.index == index)?;
    view.rpg
        .eligible_quest_targets(view.esm, objective, view.world?.scene.cell_form_id)
        .into_iter()
        .find_map(|id| pilot::target(view, id, false, false).map(|(goal, _)| goal))
}

fn successful(view: &View<'_>, q: &QuestRecord) -> bool {
    !view.rpg.failed_quests.contains(&q.form_id)
        && view
            .rpg
            .quests
            .iter()
            .any(|p| p.quest_id == q.form_id && p.completed)
        && q.stages.iter().any(|s| {
            s.has_flag(QUEST_STAGE_COMPLETE)
                && view.rpg.completed_stages.contains(&(q.form_id, s.index))
        })
}

#[derive(Default)]
struct Continuity {
    next_frame: u64,
    new_game_selected: bool,
    started: bool,
    entered: bool,
}

impl Continuity {
    fn check(
        &mut self,
        frame: u64,
        previous_a: bool,
        selected: bool,
        world: bool,
    ) -> Result<(), String> {
        if frame != self.next_frame {
            return Err(format!(
                "Discontinuous route, expected frame {}, got {frame}",
                self.next_frame
            ));
        }
        self.next_frame += 1;
        if self.new_game_selected && previous_a {
            if self.started {
                return Err("Repeated New Game during route".into());
            }
            self.started = true;
        }
        self.new_game_selected = selected;
        if world && !self.started {
            return Err("Route did not begin with New Game on the controller".into());
        }
        if self.entered && !world {
            return Err("World closed during continuous route".into());
        }
        self.entered |= world;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Campaign {
    plan: Option<Plan>,
    continuity: Continuity,
    evidence: Evidence,
    town: Option<town::Town>,
    pilot: pilot::Pilot,
    last_target: Option<(usize, u16, Option<i32>)>,
    last_hp: Option<f32>,
    last_exchange: Option<(u16, bool, bool, bool)>,
    tops_experience: Option<(u32, u32)>,
    museum_sample: Option<(Option<u32>, Option<(u32, u8)>)>,
    checks: Vec<String>,
    battle_frame: Option<u64>,
    faction_line: Option<(String, u64, u32)>,
    conclusion_frame: Option<u64>,
    screen_frame: Option<u64>,
}

impl Campaign {
    pub(super) fn check_input(
        &mut self,
        v: &View<'_>,
        previous: InputFrame,
        next: InputFrame,
        frame: u64,
    ) -> Result<(), String> {
        self.pilot.returns.check_input(v, previous, next, frame)
    }

    pub(super) fn checkpoint(&self) -> &'static str {
        self.plan
            .as_ref()
            .map_or("New Game", |plan| self.evidence.checkpoint(plan.route))
    }

    pub(super) fn observe(
        &mut self,
        name: &str,
        view: &View<'_>,
        frame: u64,
        previous: InputFrame,
        chapter_done: bool,
    ) -> Result<(), String> {
        let route = Route::parse(name)?;
        if self.plan.is_none() {
            let plan = Plan::load(view.esm, route)?;
            if route.local() {
                self.town = Some(town::Town::load(view.esm, route, plan.quests[0])?);
            }
            self.plan = Some(plan);
        }
        let plan = self.plan.as_ref().unwrap();
        if plan.route != route {
            return Err("Route changed during play".into());
        }
        if matches!(view.overlay, AppOverlay::Death(_) | AppOverlay::SaveLoad(_))
            || view.rpg.god_mode
        {
            return Err("Death, save/load menu or god mode during continuous route".into());
        }
        let selected = matches!(view.overlay, AppOverlay::MainMenu(m) if matches!(m.current_action(), MainMenuAction::NewGame));
        self.continuity.check(
            frame,
            previous.held(CONTROLLER_BUTTON_A),
            selected,
            view.world.is_some(),
        )?;
        self.pilot.returns.observe(view, frame)?;
        if matches!(route, Route::House | Route::YesMan | Route::Legion) {
            self.pilot.custody.observe(view, frame)?;
        }
        if route == Route::Legion {
            self.pilot.observe_regulators(view, frame, previous)?;
        }
        let Some(w) = view.world else { return Ok(()) };
        let r = view.rpg;
        let done = |id| r.quests.iter().any(|q| q.quest_id == id && q.completed);
        let e = &mut self.evidence;
        if e.chapter && self.last_hp.is_none_or(|hp| (hp - r.hp).abs() >= 10.) {
            let eye = w.player.eye_pos();
            let nearest = w
                .runtimes
                .iter()
                .filter(|a| a.hostile && a.is_alive_active())
                .min_by(|a, b| {
                    a.pos
                        .sub(w.player.foot_pos)
                        .length()
                        .total_cmp(&b.pos.sub(w.player.foot_pos).length())
                });
            let visible = w
                .runtimes
                .iter()
                .filter(|a| {
                    a.hostile
                        && a.is_alive_active()
                        && openbryo_world::combat::has_los(
                            &w.scene.collider,
                            eye,
                            a.world_aabb.center(),
                        )
                })
                .min_by(|a, b| {
                    a.pos
                        .sub(w.player.foot_pos)
                        .length()
                        .total_cmp(&b.pos.sub(w.player.foot_pos).length())
                });
            println!(
                "[route-hp] f={frame} hp={:.0}/{:.0} dt={:.1} ammo={:?} vis={:?} near={:?}",
                r.hp,
                r.max_hp,
                r.player_dt(view.esm),
                r.equipped_weapon_ammo_status(view.esm),
                visible.map(|rt| (rt.form_id, rt.pos.sub(w.player.foot_pos).length())),
                nearest.map(|rt| (rt.form_id, rt.pos.sub(w.player.foot_pos).length()))
            );
            self.last_hp = Some(r.hp);
        }
        if !e.chapter && chapter_done {
            if !view.quest_done("VCG01")
                || !view.quest_done("VCG02")
                || !r.has_pipboy
                || !r.char_created
            {
                return Err("Incomplete chapter at campaign handoff".into());
            }
            e.chapter = true;
            println!("[route] {name} f={frame} chapter complete");
        }
        for (i, &id) in plan.quests.iter().enumerate() {
            let q = &view.esm.quests[&id];
            if r.failed_quests.contains(&id) || (i < e.index && (!done(id) || !successful(view, q)))
            {
                return Err(format!(
                    "{} failed or lost completion during {}",
                    q.edid,
                    e.checkpoint(route)
                ));
            }
            if i > e.index && done(id) {
                return Err(format!(
                    "{} completed out of order before {}",
                    q.edid,
                    e.checkpoint(route)
                ));
            }
            // An offered objective can disappear before its quest becomes the
            // pilot's next destination. Watch those live quests on replay too.
            if e.chapter && i > e.index && i + 1 < plan.quests.len() && e.observed(i).is_none() {
                if let Some(index) = live_objective(view, q) {
                    e.record_live(route, i, frame, index);
                    println!("[route] f={frame} concurrent {} objective={index}", q.edid);
                }
            }
        }
        if let Some(&id) = plan.quests.get(e.index) {
            let q = &view.esm.quests[&id];
            let completed = done(id);
            if matches!(q.edid.as_str(), "VMQ05" | "VMQHouse6" | "VMQYesMan03") {
                self.pilot.observe_protection(view, frame)?;
            }
            self.pilot.observe_valley(view, q, frame)?;
            self.pilot.observe_power(view, q, frame, previous)?;
            self.pilot.observe_substation(view, q, frame, previous)?;
            if q.edid == "VMQYesMan01" {
                self.pilot.observe_gallery(view, frame)?;
            }
            let boomer_mission = q.edid == "VMS23" || pilot::recruiting(view, q);
            if boomer_mission {
                self.pilot.observe_lake(view, frame, previous)?;
            } else if q.edid == "VMQHouse4" {
                self.pilot.observe_omertas(view, frame)?;
            } else if q.edid == "VMS29" {
                self.pilot.observe_kings(view, q, frame);
            } else if matches!(q.edid.as_str(), "VMQTops" | "VMQ05") {
                self.pilot.observe_water(view, frame);
                if q.edid == "VMQ05" {
                    self.pilot.observe_khans(view, frame)?;
                }
            }
            if boomer_mission && w.current_cell == "NellisMuseum" {
                // Proximity to a marker alone is not a spoken line. Keep
                // both observations, including on idle and replay frames.
                if let Some((i, actor)) = w
                    .runtimes
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.form_id == 0x000f_f26c && a.is_alive_active())
                {
                    let nearby = w
                        .scene
                        .markers
                        .iter()
                        .filter(|m| m.is_patrol_point)
                        .find(|m| super::nav::dist(m.pos, actor.pos) <= 48.)
                        .map(|m| m.form_id);
                    let spoken = w
                        .director
                        .current_scene_line
                        .as_ref()
                        .filter(|l| l.started && l.speaker_ref_id == actor.form_id)
                        .map(|l| (l.topic_id, l.response_num));
                    let current = (nearby, spoken);
                    if self.museum_sample != Some(current) {
                        let ai = w.radiant.actor_snapshot(i).and_then(|s| s.active_pack_id);
                        println!("[museum] f={frame} pack={ai:X?} marker={nearby:X?} speech={spoken:X?} actor={:?} state={:?}",actor.pos,actor.state);
                        self.museum_sample = Some(current);
                    }
                }
            }
            if q.edid == "VMQTops" || boomer_mission {
                let sample = (r.level, r.xp);
                if self.tops_experience != Some(sample) {
                    println!(
                        "[route-xp] f={frame} quest={} level={} xp={}/{}",
                        q.edid, r.level, r.xp, r.xp_next
                    );
                    self.tops_experience = Some(sample);
                }
            }
            if q.edid == "VMQTops" {
                if let Some(exchange) = view.esm.find_quest_by_edid("VMS20") {
                    let qid = exchange.form_id;
                    let state = (
                        r.quest_stage(qid),
                        active(view, qid, 15),
                        active(view, qid, 70),
                        done(qid),
                    );
                    if self.last_exchange != Some(state) {
                        println!("[route] VMS20 f={frame} stage={} negotiate={} return={} done={} level={} xp={}/{} speech={} science={}",
                            state.0,state.1,state.2,state.3,r.level,r.xp,r.xp_next,r.skill(crate::Skill::Speech),r.skill(crate::Skill::Science));
                        self.last_exchange = Some(state);
                    }
                }
            }
            if q.edid == "VMQTops" && r.quest_stage(id) == 20 && frame % 150 == 0 {
                if let Some(trigger) = w
                    .scene
                    .triggers
                    .iter()
                    .find(|t| t.edid == "VTopsAmbushTriggerREF")
                {
                    let script = view.esm.scripts.get(&trigger.script_id);
                    let local = |name| {
                        script
                            .and_then(|s| s.find_var_index(name))
                            .and_then(|i| r.script_locals.get(&(trigger.form_id, i)))
                            .copied()
                    };
                    let flag = |name| {
                        variable(view.esm, id, name)
                            .ok()
                            .and_then(|k| r.script_locals.get(&k))
                            .copied()
                    };
                    println!("[route] suite f={frame} running={:?} timer={:?} ambush={:?} lift_disabled={:?}",
                        local("bRunTimer"), local("fTimer"), flag("BennyAmbush"), flag("bElevatorDisabled"));
                }
            }
            let objective = live_objective(view, q);
            let target = (e.index, r.quest_stage(id), objective);
            if self.last_target != Some(target) || completed {
                println!(
                    "[route] {name} f={frame} {} stage={} active={objective:?} done={completed}",
                    q.edid, target.1
                );
                self.last_target = Some(target);
            }
            if e.chapter && e.index + 1 == plan.quests.len() {
                e.battle(route, frame, |index| active(view, id, index), completed)?;
            }
            let seen = e.observed(e.index);
            e.quest(
                route,
                frame,
                Sample {
                    active_objective: objective,
                    completed,
                    completion_stage: completed && successful(view, q),
                    stage: r.quest_stage(id),
                    failed: r.failed_quests.contains(&id),
                },
            )?;
            if completed {
                let (seen, objective_frame) = seen.ok_or("Missing observed objective")?;
                let edid = route.quests()[e.index - 1];
                let (first, first_frame) = e
                    .first_observed(e.index - 1)
                    .ok_or("Missing first live objective")?;
                let pledge = e
                    .pledge(e.index - 1)
                    .map_or_else(String::new, |(index, at)| {
                        format!(r#","pledge_objective":{index},"pledge_frame":{at}"#)
                    });
                let stage = r.quest_stage(id);
                if !route.local() && e.index == plan.quests.len() {
                    self.battle_frame = Some(frame);
                }
                self.checks.push(format!(
                    r#"{{"edid":"{edid}","first_objective":{first},"first_objective_frame":{first_frame},"objective":{seen},"objective_frame":{objective_frame}{pledge},"stage":{stage},"frame":{frame}}}"#
                ));
            }
        }
        let screen = matches!(view.overlay, AppOverlay::Ending(_));
        let started = r
            .script_locals
            .get(&plan.slideshow)
            .copied()
            .unwrap_or_default()
            == 1.0;
        let winners: Vec<_> = plan
            .battles
            .iter()
            .filter_map(|&(f, id)| done(id).then_some(f))
            .collect();
        if let Some(town) = &mut self.town {
            if screen || started || !winners.is_empty() {
                return Err("Unexpected campaign ending during town route".into());
            }
            town.observe(view, previous, frame, e.index == plan.quests.len())?;
            e.done = e.chapter && e.index == plan.quests.len();
        } else {
            let line = w.director.current_scene_line.as_ref().filter(|line| {
                line.started
                    && line.speaker_base_id == plan.narrator
                    && line.quest_edid.eq_ignore_ascii_case("VEnding")
            });
            let topic = line
                .and_then(|l| view.esm.dialogue().topics.get(&l.topic_id))
                .map(|t| t.edid.as_str());
            let narration = topic.and_then(Narration::topic);
            let story = r.get_global(view.esm, plan.story);
            let before = e.checkpoint(route);
            if narration.is_some() && self.battle_frame.is_none_or(|f| f >= frame) {
                return Err("Narration before a prior frame with the correct battle result".into());
            }
            if screen && self.conclusion_frame.is_none_or(|f| f >= frame) {
                return Err("Credits before an observed conclusion".into());
            }
            if self
                .faction_line
                .as_ref()
                .is_some_and(|(_, _, value)| story != *value as f32)
            {
                return Err("VStoryState changed during narration".into());
            }
            e.ending(route, &winners, story, started, narration, screen)?;
            if let (Some(Narration::Faction(_)), Some(topic)) = (narration, topic) {
                self.faction_line
                    .get_or_insert_with(|| (topic.to_owned(), frame, story as u32));
            }
            if e.conclusion {
                self.conclusion_frame.get_or_insert(frame);
            }
            if e.done {
                self.screen_frame = Some(frame);
            }
            if e.checkpoint(route) != before || e.done {
                println!("[route] {name} f={frame} VStoryState={story} narration={narration:?} screen={screen}");
            }
        }
        if e.done {
            self.pilot.returns.finish()?;
            println!(
                "[route] {name} complete f={frame} quests={:?}",
                route.quests()
            );
        }
        Ok(())
    }

    /// Only validated route constants, matched narration topic IDs and observed
    /// numbers are interpolated. Missing evidence remains JSON null on failure.
    pub(super) fn report(&self, view: &View<'_>) -> String {
        let Some(plan) = &self.plan else {
            return "null".into();
        };
        let number = |n: Option<u64>| n.map_or_else(|| "null".into(), |value| value.to_string());
        let pending = if self.evidence.chapter {
            plan.quests.get(self.evidence.index).map(|&id| {
                let quest = &view.esm.quests[&id];
                let active: Vec<_> = quest.objectives.iter().filter(|o| active(view,id,o.index)).map(|o| o.index).collect();
                let target = self.pilot.goal.filter(|(q,_,_)| *q == id).map_or_else(|| "null".into(), |(_,objective,rid)| {
                    format!(r#"{{"objective":{objective},"ref_id":{rid}}}"#)
                });
                format!(r#"{{"edid":"{}","stage":{},"active_objectives":{active:?},"target":{target}}}"#, plan.route.quests()[self.evidence.index],view.rpg.quest_stage(id))
            })
        } else { None }.unwrap_or_else(|| "null".into());
        let ending = match &self.faction_line {
            Some((topic, faction, story)) => format!(
                r#"{{"battle":"{}","story_state":{story},"topic":"{topic}","faction_frame":{faction},"conclusion_frame":{},"screen_frame":{}}}"#,
                plan.route.finale(),
                number(self.conclusion_frame),
                number(self.screen_frame)
            ),
            None => "null".into(),
        };
        let town = self.town.as_ref().map_or_else(
            || "null".into(),
            |t| {
                let recruits = t
                    .recruits
                    .iter()
                    .map(|(index, frame)| format!(r#""{index}":{frame}"#))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    r#"{{"recruits":{{{recruits}}},"dynamite_frame":{},"raid_frame":{}}}"#,
                    number(t.award_frame),
                    number(t.raid_frame)
                )
            },
        );
        let battle = self
            .evidence
            .battle
            .iter()
            .map(|(objective, frame)| format!(r#"{{"objective":{objective},"frame":{frame}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"complete":{},"checkpoint":"{}","quests":[{}],"pending":{pending},"battle_objectives":[{battle}],"ending":{ending},"town":{town}}}"#,
            self.evidence.done && self.pilot.returns.finish().is_ok(),
            self.checkpoint(),
            self.checks.join(",")
        )
    }

    pub(super) fn complete(&self, name: &str, view: &View<'_>) -> bool {
        self.evidence.done
            && self.pilot.returns.finish().is_ok()
            && self.plan.as_ref().is_some_and(|p| {
                Route::parse(name) == Ok(p.route)
                    && (p.route.local() || matches!(view.overlay, AppOverlay::Ending(_)))
            })
    }

    pub(super) fn decide(
        &mut self,
        name: &str,
        view: &View<'_>,
        dt: f32,
    ) -> Result<Option<InputFrame>, String> {
        let plan = self
            .plan
            .as_ref()
            .ok_or("Campaign started before observation")?;
        if plan.route != Route::parse(name)? {
            return Err("Route mismatch".into());
        }
        self.pilot.decide(plan, &self.evidence, view, dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_game_requires_an_accept_on_the_selected_row_and_contiguous_frames() {
        assert!(Continuity::default().check(0, true, false, true).is_err());
        let mut c = Continuity::default();
        c.check(0, false, true, false).unwrap();
        assert!(c.check(1, false, false, true).is_err());
        let mut c = Continuity::default();
        c.check(0, false, true, false).unwrap();
        c.check(1, true, false, false).unwrap();
        c.check(2, false, false, true).unwrap();
        assert!(c.check(4, false, false, true).is_err());
        assert!(c.check(3, false, false, false).is_err());
    }

    #[test]
    #[ignore = "requires raw or standalone OPENBRYO_DATA with current campaign metadata"]
    fn route_metadata_resolves_in_the_user_data() {
        let path =
            std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").expect("set OPENBRYO_DATA"));
        if let Some(dataset) = openbryo_pack::runtime::PackedDataset::try_open(&path).unwrap() {
            let esm = dataset.load_esm_index().unwrap();
            verify_source_tables(&esm);
            verify_routes(&esm);
            return;
        }
        let plugin = path.join("FalloutNV.esm");
        let esm = EsmIndex::open(&plugin).unwrap();
        verify_source_tables(&esm);
        verify_routes(&esm);
        // Exercise paths, INFO conditions, scripts and quest records in the
        // packed representation too. This is a metadata check only.
        let bytes = openbryo_pack::obidx::encode_esm_index(&esm);
        drop(esm);
        let decoded = openbryo_pack::obidx::decode_esm_index(&bytes, plugin).unwrap();
        verify_routes(&decoded);
    }

    // Standalone v35 stores these in separate files. An OBIDX round trip
    // alone cannot prove that a particular installation contains them.
    fn verify_source_tables(esm: &EsmIndex) {
        assert_eq!(esm.door_bases.len(), esm.door_portals.len());
        assert_eq!(esm.door_bases.get(&0x12858d), Some(&0x1287e7));
        assert_eq!(esm.door_bases.get(&0x116a5b), Some(&0x112069));
        assert_eq!(esm.door_bases.get(&0x13bb17), Some(&0x119fbd));
        assert!(!esm.door_bases.contains_key(&0x118e76)); // NCR's exterior swing leaf
        for id in [0x10d6ac, 0x10d6ae, 0x10da76, 0x10ddb4] {
            assert_eq!(esm.door_bases.get(&id), Some(&0x10ddbc));
        }
        assert!(!esm.door_bases.contains_key(&0x116a56)); // upper leaf has no XTEL
        assert_eq!(esm.package_dialogues[&0x156420].topic, Some(0x1563ed));
        let dialogue = esm.dialogue();
        assert!(dialogue.shared_infos()[&0x11a0ec]
            .iter()
            .any(|entry| entry.info_id == 0x120f26));
        let index = dialogue.topic_infos[&0x11a0ec][0];
        assert_eq!(dialogue.infos[index].form_id, 0x120f26);
        assert_eq!(dialogue.infos[index].dial_id, 0xc8);
        use super::super::invariants::topic_member;
        for (topic, id) in [(0x14ea7e, 0x11d0c5), (0x11a0ec, 0x120f26)] {
            let idx = dialogue.topic_infos[&topic]
                .iter()
                .copied()
                .find(|&i| dialogue.infos[i].form_id == id)
                .unwrap();
            let owner = dialogue.infos[idx].dial_id;
            assert_ne!(topic, owner);
            assert!(topic_member(esm, owner, idx, Some(id)));
            assert!(topic_member(esm, topic, idx, Some(id)));
            assert!(!topic_member(esm, 0, idx, Some(id)));
            assert!(!topic_member(esm, topic, idx, Some(id + 1)));
            assert!(!topic_member(esm, topic, usize::MAX, Some(id)));
            assert!(!topic_member(esm, topic, idx, None));
        }
        assert_eq!(esm.patrol.repeatable.get(&0x107db9), Some(&false));
        for (marker, topic) in [
            (0x107daf, 0x107470),
            (0x107db0, 0x10746f),
            (0x107db3, 0x10746c),
            (0x107db6, 0x107469),
        ] {
            let script = esm.patrol.actions[&marker].script.as_ref().unwrap();
            assert!(!script.bytecode.is_empty());
            assert_eq!(script.refs, [0xff26c, 0x14, topic]);
        }
    }

    fn verify_routes(esm: &EsmIndex) {
        pilot::check_route_metadata(esm);
        for route in ENDINGS
            .into_iter()
            .chain([Route::Goodsprings, Route::Powder])
        {
            let plan = Plan::load(esm, route).unwrap();
            if route.local() {
                town::Town::load(esm, route, plan.quests[0]).unwrap();
            }
        }
        for route in ENDINGS {
            assert!(esm
                .dialogue()
                .topics
                .values()
                .any(|d| Narration::topic(&d.edid) == Some(Narration::Faction(route))));
        }
        assert!(esm
            .dialogue()
            .topics
            .values()
            .any(|d| Narration::topic(&d.edid) == Some(Narration::Conclusion)));
    }
}
