use super::{
    tape::{self, quote},
    Driver, Options, View,
};
use crate::{camera_from_player, combined_hidden_refs, RenderParams, Renderer, ViewmodelAnim};
use std::path::Path;

fn quests(v: &View<'_>) -> String {
    ["VCG00","VCG01","VCG02","VCG03"].into_iter().map(|id|{
        let q=v.esm.find_quest_by_edid(id).map(|r|r.form_id);
        let indices=|set:&std::collections::HashSet<(u32,i32)>|{
            let mut rows:Vec<_>=set.iter().filter_map(|&(k,i)|(Some(k)==q).then_some(i)).collect();rows.sort_unstable();rows
        };
        format!(r#""{id}":{{"stage":{},"completed":{},"displayed":{:?},"completed_objectives":{:?}}}"#,v.stage(id),v.quest_done(id),indices(&v.rpg.displayed_objectives),indices(&v.rpg.completed_objectives))
    }).collect::<Vec<_>>().join(",")
}

// Render the last observed world without advancing a single additional tick.
fn capture(
    v: &View<'_>,
    renderer: &mut Renderer,
    path: &Path,
    hour: f32,
    time_sec: f32,
) -> Result<(), String> {
    let w = v.world.ok_or("No world to capture")?;
    let cam = camera_from_player(&w.player, &w.scene, 70.0);
    let hidden = combined_hidden_refs(v.rpg, v.esm, &w.scene);
    let poses = w
        .runtimes
        .iter()
        .map(|rt| rt.to_render_pose())
        .collect::<Vec<_>>();
    let params = RenderParams {
        hour,
        time_sec,
        draw_dist_scale: 1.0,
        render_scale: 1.0,
        actor_poses: &poses,
        actor_efsh: &[],
        player_efsh: None,
        hidden_refs: &hidden,
        swing_door_progress: &[],
        viewmodel: ViewmodelAnim::default(),
        vfx: None,
        hud: None,
        weather_env: None,
        post_fx: None,
        pipboy_light_on: false,
        dynamic_props: &[],
    };
    renderer
        .render_to_ppm(&cam, 640, 480, &params, path)
        .map(|_| ())
}

impl Driver {
    pub(crate) fn on_quit(
        &mut self,
        config: &Options,
        v: View<'_>,
        renderer: &mut Renderer,
        hour: f32,
    ) -> i32 {
        let err = if self.recording_live() {
            None
        } else if self.tape.human
            && self.tape.length == Some(self.frame)
            && self.tape.outcome == Some(0)
        {
            self.tape.verify(self.frame, &v).err()
        } else {
            Some("Interrupted before completion".to_owned())
        };
        self.finish(config, err.as_deref(), v, renderer, hour)
    }

    pub(crate) fn finish(
        &mut self,
        config: &Options,
        reason: Option<&str>,
        v: View<'_>,
        renderer: &mut Renderer,
        hour: f32,
    ) -> i32 {
        let code = match reason {
            None => 0,
            Some(s) if s.starts_with("Timeout") => 2,
            _ => 1,
        };
        let result = ["PASS", "FAIL", "TIMEOUT"][code as usize];
        let hash = tape::state_hash(&v);
        let frame = self.frame;
        let dt = config.step.unwrap();
        let seconds = frame as f64 * dt;
        let snapshot = v.snapshot();
        println!(
            "[autoplay] {result} f={frame} t={seconds:.3} state_hash={hash:016x} {} {snapshot}",
            reason.unwrap_or("")
        );
        if let Err(e) = self.tape.finish(frame, hash, code) {
            eprintln!("Cannot finish input log: {e}");
            return 1;
        }
        let mut ppm = "null".to_owned();
        let mut recent = String::new();
        if code != 0 {
            if let Some(report) = &config.report {
                if v.world.is_some() {
                    let path = report.with_extension("failure.ppm");
                    match capture(&v, renderer, &path, hour, seconds as f32) {
                        Ok(()) => ppm = quote(&path.to_string_lossy()),
                        Err(e) => eprintln!("Failure capture unavailable: {e}"),
                    }
                }
            }
            recent = self
                .history
                .iter()
                .map(|(n, f)| tape::pad_row(*n, *f))
                .collect::<Vec<_>>()
                .join(",");
        }
        let input = config.record.as_ref().or(config.replay.as_ref());
        let input_hash = if let Some(path) = input {
            match tape::fingerprint(path) {
                Ok(h) => format!("\"{h:016x}\""),
                Err(e) => {
                    eprintln!("Cannot fingerprint input: {e}");
                    return 1;
                }
            }
        } else {
            "null".into()
        };
        let input_path = input.map_or_else(|| "null".into(), |p| quote(&p.to_string_lossy()));
        let mode = if config.replay.is_some() {
            "replay"
        } else if self.tape.human {
            "record"
        } else {
            "autoplay"
        };
        let route = if self.tape.human { "live" } else { "ch1" };
        let report=format!(concat!(
            "{{\"version\":1,\"route\":\"{}\",\"mode\":\"{}\",\"pass\":{},\"result\":\"{}\",",
            "\"frame\":{},\"sim_t\":{},\"seed\":{},\"fixed_dt\":{},\"reason\":{},\"state_hash\":\"{:016x}\",",
            "{},\"quests\":{{{}}},\"maxima\":{},\"nav\":{{\"distance\":{},\"repaths\":{},\"recoveries\":{}}},",
            "\"input_path\":{},\"input_hash\":{},\"snapshot\":{},\"last_300_inputs\":[{}],\"ppm\":{}}}\n"
        ),route,mode,code==0,result,frame,seconds,config.seed.unwrap(),dt,reason.map_or_else(||"null".into(),quote),hash,self.progress.evidence(),quests(&v),self.watch.maxima(),self.progress.distance,self.nav.repaths,self.nav.recoveries,input_path,input_hash,quote(&snapshot),recent,ppm);
        if let Some(path) = &config.report {
            if let Err(e) = std::fs::write(path, report) {
                eprintln!("Cannot write {}: {e}", path.display());
                return 1;
            }
        }
        code
    }
}
