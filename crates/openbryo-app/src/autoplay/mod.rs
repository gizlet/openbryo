//! Fixed-step input testing. The driver only receives a shared view of the state
//! the player saw after the preceding frame and returns ordinary gamepad input.
mod campaign;
mod combat;
mod goals;
pub mod input;
mod invariants;
mod live;
mod nav;
mod progress;
mod report;
mod tape;
mod ui;
use crate::{ActiveWorld, AppOverlay, CliArgs, EsmIndex, RpgState, RuntimeDiagTracker};
use input::{InputFrame, InputHub};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct Options {
    pub ch1: bool,
    campaign: Option<String>,
    pub seed: Option<u64>,
    pub step: Option<f64>,
    pub timeout: Option<f64>,
    pub present: u64,
    pub report: Option<PathBuf>,
    pub record: Option<PathBuf>,
    pub replay: Option<PathBuf>,
}

impl Options {
    pub(crate) fn select_route(&mut self, name: &str) -> Result<(), String> {
        if self.ch1 {
            return Err("Multiple --autoplay routes".into());
        }
        if name != "ch1" {
            campaign::validate(name)?;
            self.campaign = Some(name.to_owned());
        }
        self.ch1 = true;
        Ok(())
    }

    fn route(&self) -> &str {
        self.campaign
            .as_deref()
            .unwrap_or(if self.ch1 { "ch1" } else { "live" })
    }
}

pub(crate) fn prepare(args: &mut CliArgs) -> Result<Option<Driver>, String> {
    let opts = &args.autoplay;
    if !opts.ch1 && opts.replay.is_none() && opts.record.is_none() {
        if opts.seed.is_some()
            || opts.timeout.is_some()
            || opts.report.is_some()
            || opts.step.is_some()
            || opts.present > 0
        {
            return Err("input test flags require --autoplay <ROUTE> or --replay".into());
        }
        return Ok(None);
    }
    if opts.replay.is_some() && opts.record.is_some() {
        return Err("Cannot record and replay at once".into());
    }
    if opts.report.is_some() && (opts.report == opts.record || opts.report == opts.replay) {
        return Err("Report and input paths must differ".into());
    }
    if args.is_cli_only()
        || args.screenshot.is_some()
        || args.cheats
        || args.quick_start
        || args.no_intro
        || !args.walk_mode
        || args.cam_override.is_some()
        || args.aim_actor.is_some()
        || !args.cell.is_empty()
        || !args.world.is_empty()
        || args.weapon_override.is_some()
        || args.save_path.is_some()
    {
        return Err("autoplay requires unmodified New Game settings".into());
    }
    if opts.step.is_some_and(|s| !(0.0001..=0.05).contains(&s))
        || opts.timeout.is_some_and(|t| !t.is_finite() || t <= 0.0)
    {
        return Err("invalid fixed step (0.0001..=0.05) or timeout".into());
    }
    if opts.replay.is_none() {
        args.autoplay.step.get_or_insert(1.0 / 30.0);
        args.autoplay.seed.get_or_insert(0x5EED_0042_D1CE_0001);
    }
    let tape = tape::Tape::open(args)?;
    let step = args.autoplay.step.ok_or("Missing replay dt")?;
    if !(0.0001..=0.05).contains(&step) {
        return Err("Invalid replay step".into());
    }
    args.title_screen = true;
    if !tape.human || args.autoplay.replay.is_some() {
        args.enable_audio = false;
    }
    let root = args.save_dir.take().unwrap_or_else(std::env::temp_dir);
    let dir = root.join(format!(
        "openbryo-{}-{}",
        std::process::id(),
        crate::now_unix_secs()
    ));
    std::fs::create_dir_all(&root)
        .and_then(|_| std::fs::create_dir(&dir))
        .map_err(|e| format!("isolating autoplay saves: {e}"))?;
    args.save_path = Some(dir.join("quick.json"));
    args.save_dir = Some(dir);
    Ok(Some(Driver {
        tape,
        ..Driver::default()
    }))
}

pub(crate) struct View<'a> {
    pub world: Option<&'a ActiveWorld>,
    pub overlay: &'a AppOverlay,
    pub esm: &'a EsmIndex,
    pub rpg: &'a RpgState,
    pub wakeup: bool,
    pub dialogue_camera: bool,
}

impl View<'_> {
    fn stage(&self, edid: &str) -> u16 {
        self.esm
            .find_quest_by_edid(edid)
            .map_or(0, |q| self.rpg.quest_stage(q.form_id))
    }
    fn quest_done(&self, edid: &str) -> bool {
        self.rpg
            .quests
            .iter()
            .any(|q| q.edid.eq_ignore_ascii_case(edid) && q.completed)
    }
    fn snapshot(&self) -> String {
        let tag = RuntimeDiagTracker::overlay_tag(self.overlay);
        let Some(w) = self.world else {
            return tag;
        };
        let p = &w.player;
        let wp =
            self.rpg
                .resolve_quest_waypoint(self.esm, p.foot_pos, p.yaw_deg, &w.scene, &w.runtimes);
        format!("{} [{:.1},{:.1},{:.1}] yaw={:.1} pitch={:.1} seated={} {} quest={}/{}/{}/{} {:?} {:?} {} controls={:?} imad={:?} fg={:?} mesg={:?} subtitle={:?}",w.current_cell,p.foot_pos.x,p.foot_pos.y,p.foot_pos.z,p.yaw_deg,p.pitch_deg,p.is_seated,tag,self.stage("VCG00"),self.stage("VCG01"),self.stage("VCG02"),self.stage("VCG03"),wp.target_kind,wp.world_pos,wp.label,w.director.player_controls,w.director.imad_state.active_ids(),w.director.pending_force_greets,w.director.pending_mesg_queue,w.director.active_subtitle())
    }
}

#[derive(Default)]
pub(crate) struct Driver {
    frame: u64,
    sampled: Option<std::time::Instant>,
    tape: tape::Tape,
    history: std::collections::VecDeque<(u64, InputFrame)>,
    ui: ui::Menus,
    nav: nav::Nav,
    progress: progress::Progress,
    campaign: campaign::Campaign,
    combat: combat::Combat,
    watch: invariants::Watch,
    delay: f32,
    last_goal: Option<nav::Goal>,
    last_overlay: String,
    last_cell: String,
    previous: InputFrame,
}

impl Driver {
    pub(crate) fn recording_live(&self) -> bool {
        self.tape.human && self.tape.length.is_none()
    }

    pub(crate) fn advance(
        &mut self,
        config: &Options,
        input: &mut InputHub,
        window: &crate::SdlWindow,
        view: View<'_>,
    ) -> Result<Option<bool>, String> {
        let dt = config.step.unwrap_or(1.0 / 30.0);
        let elapsed = dt * self.frame as f64;
        let tag = RuntimeDiagTracker::overlay_tag(view.overlay);
        if tag != self.last_overlay || self.frame % 150 == 0 {
            self.last_overlay = tag;
            println!("[play] f={} t={elapsed:.2} {}", self.frame, view.snapshot());
        }
        self.tape.verify(self.frame, &view)?;
        if self.tape.human {
            if self.tape.length == Some(self.frame) {
                return if self.tape.outcome == Some(0) {
                    Ok(None)
                } else {
                    Err("Unsuccessful recorded session".into())
                };
            }
            if config.timeout.is_some_and(|limit| elapsed >= limit) {
                return Err("Timeout".into());
            }
            let live = self.recording_live();
            let n = self.frame + 1;
            let (pad, mut events) = if live {
                if let Some(sampled) = self.sampled {
                    let remaining =
                        std::time::Duration::from_secs_f64(dt).saturating_sub(sampled.elapsed());
                    window.delay_ms(remaining.as_millis() as u32);
                }
                self.sampled = Some(std::time::Instant::now());
                live::Live::capture(window)
            } else {
                (self.tape.take(n), self.tape.take_human(n))
            };
            if pad.held(crate::CONTROLLER_BUTTON_BACK) && pad.held(crate::CONTROLLER_BUTTON_START)
                || events.events.contains(&crate::SdlEvent::Quit)
            {
                return if live {
                    Ok(None)
                } else {
                    Err("Premature quit in recording".into())
                };
            }
            if !live {
                events.events.retain(|e| {
                    !matches!(
                        e,
                        crate::SdlEvent::ControllerAdded { .. }
                            | crate::SdlEvent::ControllerRemoved { .. }
                    )
                });
            }
            self.tape.record(n, pad, Some(&events))?;
            input.set_human(pad, events, live);
            self.frame = n;
            input.sim_time = Some(n as f64 * dt);
            return Ok(Some(live || config.present > 0 && n % config.present == 0));
        }
        self.watch.check(&view, self.previous, dt as f32)?;
        let chapter_done = self
            .progress
            .observe(&view, self.previous, self.frame, elapsed)?;
        let done = if let Some(name) = config.campaign.as_deref() {
            self.campaign
                .observe(name, &view, self.frame, self.previous, chapter_done)?;
            self.campaign.complete(name, &view)
        } else {
            chapter_done
        };
        if done {
            if self.tape.length.is_some_and(|n| n != self.frame)
                || self.tape.outcome.is_some_and(|c| c != 0)
            {
                return Err("Replay completion differs from recording".into());
            }
            return Ok(None);
        }
        let limit = if config.campaign.is_some() {
            21600.0
        } else {
            2400.0
        };
        if elapsed >= config.timeout.unwrap_or(limit) {
            return Err(if config.campaign.is_some() {
                format!(
                    "Timeout {} awaiting {}",
                    config.route(),
                    self.campaign.checkpoint()
                )
            } else {
                "Timeout".into()
            });
        }
        if self.tape.length == Some(self.frame) {
            return Err(if self.tape.outcome == Some(2) {
                "Timeout at end of recording"
            } else {
                "Replay ended before completion"
            }
            .into());
        }
        let next = if self.tape.length.is_some() {
            self.tape.take(self.frame + 1)
        } else {
            if let Some(name) = config.campaign.as_deref() {
                if self.previous.buttons != 0 {
                    InputFrame::default()
                } else if let Some(pad) = self.campaign.decide(name, &view, dt as f32)? {
                    pad
                } else {
                    self.decide(&view, dt as f32)?
                }
            } else {
                self.decide(&view, dt as f32)?
            }
        };
        self.tape.record(self.frame + 1, next, None)?;
        self.frame += 1;
        self.previous = next;
        if self.history.len() == 300 {
            self.history.pop_front();
        }
        self.history.push_back((self.frame, next));
        input.set_frame(next);
        input.sim_time = Some(self.frame as f64 * dt);
        Ok(Some(config.present > 0 && self.frame % config.present == 0))
    }

    fn decide(&mut self, view: &View<'_>, dt: f32) -> Result<InputFrame, String> {
        let elapsed = self.frame as f64 * dt as f64;
        if let Some(w) = view.world {
            if self.last_cell != w.current_cell {
                self.last_cell = w.current_cell.clone();
                if let Some(q) = view.esm.find_quest_by_edid("VCG02") {
                    for o in q
                        .objectives
                        .iter()
                        .filter(|o| [20, 30, 50].contains(&o.index))
                    {
                        for id in &o.target_refs {
                            let rt = w.runtimes.iter().find(|a| a.form_id == *id);
                            let placement = view.rpg.world_actors.get(*id).map(|p| p.pos);
                            let original = view.esm.persistent_positions.get(id);
                            println!("[stream] f={} cell={} p={:?} objective={} ref={:08X} rt={:?} placement={placement:?} original={original:?}",self.frame,w.current_cell,w.player.foot_pos,o.index,id,rt.map(|a|(a.pos,a.state)));
                        }
                    }
                }
            }
        }
        if self.frame % 150 == 0 && view.stage("VCG02") > 0 {
            if let (Some(w), Some(q)) = (view.world, view.esm.find_quest_by_edid("VCG02")) {
                if let Some((i, a)) = w
                    .scene
                    .actors
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.edid.eq_ignore_ascii_case("GSSunnySmiles"))
                {
                    let snap = w.radiant.actor_snapshot(i);
                    let dest = snap
                        .as_ref()
                        .and_then(|s| s.active_pack_id)
                        .and_then(|id| view.esm.packages.get(&id))
                        .map(|pack| (pack.target, pack.location));
                    println!(
                        "[guide] f={} pos={:?} runtime={:?} {snap:?} {dest:?}",
                        self.frame, w.runtimes[i].pos, w.runtimes[i].state
                    );
                    if view.stage("VCG02") == 25 && self.frame % 600 == 0 {
                        let mut ctx = view.rpg.build_condition_context_for_actor(
                            view.esm,
                            a.base_id,
                            a.race_id,
                            a.is_creature,
                            w.scene.cell_form_id,
                        );
                        ctx.speaker_ref_id = a.form_id;
                        for id in view.esm.resolve_actor_packages(a.base_id, a.is_creature) {
                            if let Some(pkg) = view.esm.packages.get(&id) {
                                let eligible = openbryo_formats::esm::eval_conditions_with_esm(
                                    &pkg.conditions,
                                    &ctx,
                                    view.esm,
                                );
                                let target = pkg
                                    .location
                                    .and_then(|l| view.esm.persistent_positions.get(&l.loc_id));
                                let loaded = pkg.location.is_some_and(|l| {
                                    w.scene.markers.iter().any(|m| m.form_id == l.loc_id)
                                });
                                println!("[pack] id={id} {} type={} {:?} eligible={eligible} loaded={loaded} target={target:?}",pkg.edid,pkg.package_type,pkg.location);
                                if eligible {
                                    println!("[eligible] {} cond={:?}", pkg.edid, pkg.conditions);
                                }
                            }
                        }
                    }
                }
                let active: Vec<_> = q
                    .objectives
                    .iter()
                    .filter(|o| {
                        view.rpg
                            .displayed_objectives
                            .contains(&(q.form_id, o.index))
                            && !view
                                .rpg
                                .completed_objectives
                                .contains(&(q.form_id, o.index))
                    })
                    .map(|o| (o.index, &o.target_refs))
                    .collect();
                let vars: Vec<_> = q
                    .script_id
                    .and_then(|id| view.esm.scripts.get(&id))
                    .into_iter()
                    .flat_map(|s| s.vars.iter())
                    .filter_map(|x| {
                        view.rpg
                            .script_locals
                            .get(&(q.form_id, x.index as u16))
                            .map(|v| (&x.name, *v))
                    })
                    .collect();
                println!(
                    "[tutorial] t={elapsed} {active:?} {vars:?} targets={} hp={} ammo={:?}",
                    w.scene.target_bottles.len(),
                    view.rpg.hp,
                    view.rpg.equipped_weapon_ammo_status(view.esm)
                );
            }
        }
        self.delay -= dt as f32;
        let next =
            if self.previous.buttons != 0 {
                InputFrame::default()
            } else if !matches!(view.overlay, AppOverlay::None) {
                self.ui.select(&view)?
            } else if view.wakeup {
                InputFrame::press(crate::CONTROLLER_BUTTON_A)
            } else if self.delay > 0.0 || view.dialogue_camera {
                InputFrame::default()
            } else if let Some(w) = view.world {
                let goal = goals::objective(&view);
                if goal != self.last_goal {
                    println!("[goal] f={} {goal:?} {}", self.frame, view.snapshot());
                    self.last_goal = goal;
                    if !w.scene.is_interior && view.stage("VCG02") >= 10 {
                        for b in &w.scene.target_bottles {
                            println!(
                                "[bottle] {} {:?} enabled={} destroyed={}",
                                b.form_id,
                                b.aabb.center(),
                                view.rpg.is_ref_enabled(view.esm, b.form_id),
                                view.rpg.destroyed_refs.contains(&b.form_id)
                            );
                        }
                        for t in w.scene.triggers.iter().filter(|t| {
                            t.base_edid.starts_with("VCG02") || t.edid.starts_with("VCG02")
                        }) {
                            println!(
                                "[trigger] {} {} {:?} {:?}",
                                t.edid, t.base_edid, t.pos, t.half_extents
                            );
                        }
                    }
                    if w.scene.is_interior {
                        for (i, d) in w.scene.doors.iter().enumerate() {
                            println!(
                                "[door {i}] {} {:?} {:?} lock={:?}",
                                d.name, d.aabb, d.dest_target, d.lock
                            );
                        }
                    }
                    for (i, a) in w
                        .scene
                        .actors
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| a.edid.to_ascii_lowercase().contains("sunny"))
                    {
                        println!(
                            "[actor {i}] {} {:?} {:?}",
                            a.edid,
                            w.runtimes[i].pos,
                            w.radiant.actor_snapshot(i)
                        );
                    }
                }
                if w.director.player_controls.movement_disabled {
                    InputFrame::default()
                } else if w.player.is_seated {
                    if view.rpg.char_created {
                        InputFrame::press(crate::CONTROLLER_BUTTON_A)
                    } else {
                        InputFrame::default()
                    }
                } else if let Some(goal) = goal {
                    let pad = self.nav.approach(&view, goal, dt as f32)?;
                    let pad = if matches!(goal, nav::Goal::Shoot(_)) {
                        self.combat.engage(&view, pad, dt as f32)?
                    } else {
                        pad
                    };
                    if pad.held(crate::CONTROLLER_BUTTON_A) {
                        self.delay = 0.65;
                    }
                    pad
                } else {
                    InputFrame::default()
                }
            } else {
                return Err("No active world or menu".into());
            };
        Ok(next)
    }
}
