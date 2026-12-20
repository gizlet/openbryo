//! Versioned newline-delimited JSON. `[first,count]` denotes a run of idle
//! samples. Pad rows are `[frame,lx,ly,rx,ry,lt,rt,buttons]`. Checkpoints refer
//! to the state AFTER that frame. The final trailer also covers short sessions.
use super::{live::Live, InputFrame, View};
use crate::{CliArgs, RuntimeDiagTracker};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

pub(super) fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// FNV-1a for a stable cross-process diagnostic fingerprint.
const OFFSET: u64 = 0xcbf29ce484222325;
fn mix(h: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(h, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}
pub(super) fn fingerprint(path: &Path) -> Result<u64, String> {
    let mut src = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hash = OFFSET;
    let mut buf = [0u8; 65536];
    loop {
        let n = src.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(hash);
        }
        hash = mix(hash, &buf[..n]);
    }
}

pub(super) fn state_hash(v: &View<'_>) -> u64 {
    let r = v.rpg;
    let mut quests = r
        .quests
        .iter()
        .map(|q| (q.quest_id, q.stage, q.completed))
        .collect::<Vec<_>>();
    quests.sort_unstable();
    let mut shown: Vec<_> = r.displayed_objectives.iter().copied().collect();
    shown.sort_unstable();
    let mut done: Vec<_> = r.completed_objectives.iter().copied().collect();
    done.sort_unstable();
    let mut dead: Vec<_> = r.dead_actors.iter().copied().collect();
    dead.sort_unstable();
    let mut destroyed: Vec<_> = r.destroyed_refs.iter().copied().collect();
    destroyed.sort_unstable();
    let mut failed: Vec<_> = r.failed_quests.iter().copied().collect();
    failed.sort_unstable();
    let mut stages: Vec<_> = r.completed_stages.iter().copied().collect();
    stages.sort_unstable();
    let mut globals: Vec<_> = r.globals.iter().map(|(&k, &v)| (k, v.to_bits())).collect();
    globals.sort_unstable();
    let mut inventory: Vec<_> = r
        .inventory
        .iter()
        .map(|it| (it.form_id, it.count))
        .collect();
    inventory.sort_unstable();
    let mut clips: Vec<_> = r.ammo_in_clip.iter().collect();
    clips.sort_unstable();
    let line = v
        .world
        .and_then(|w| w.director.current_scene_line.as_ref())
        .map(|l| (l.topic_id, l.info_form_id, l.response_num));
    let location = v.world.map(|w| {
        let f = w.player.foot_pos;
        (
            &w.current_cell,
            [
                f.x.round() as i32,
                f.y.round() as i32,
                f.z.round() as i32,
                w.player.yaw_deg.round() as i32,
                w.player.pitch_deg.round() as i32,
            ],
            w.player.is_seated,
        )
    });
    let overlay = RuntimeDiagTracker::overlay_tag(v.overlay);
    let detail = match v.overlay {
        crate::AppOverlay::Dialogue(s) => {
            format!("{:?}/{}/{}", s.current_info_id, s.current_page, s.selected)
        }
        crate::AppOverlay::CharGen(c) => format!(
            "{:?}/{}/{:?}/{}",
            c.special, c.special_selected, c.tag_skills, c.skill_selected
        ),
        _ => String::new(),
    };
    mix(
        OFFSET,
        format!(
            "{quests:?}{shown:?}{done:?}{location:?}{overlay}{detail}{dead:?}{destroyed:?}{failed:?}{stages:?}{globals:?}{line:?}{inventory:?}{clips:?}{:?}{:?}{:?}{}",
            r.special,r.tag_skills,
            r.equipped_weapon,
            r.hp.round()
        )
        .as_bytes(),
    )
}

pub(super) fn pad_row(n: u64, f: InputFrame) -> String {
    format!(
        "[{n},{},{},{},{},{},{},{}]",
        f.lx, f.ly, f.rx, f.ry, f.lt, f.rt, f.buttons
    )
}

fn parse_frame(values: &[&str]) -> Result<InputFrame, String> {
    if values.len() != 8 {
        return Err("Invalid pad sample length".into());
    }
    let axis = |i: usize, low: f32| {
        values[i]
            .parse::<f32>()
            .ok()
            .filter(|n| (low..=1.0).contains(n))
            .ok_or("Invalid or non-finite controller axis")
    };
    let buttons = values[7]
        .parse::<u32>()
        .map_err(|_| "Invalid controller buttons")?;
    if buttons >= 1 << 15
        || buttons & (1 << crate::CONTROLLER_BUTTON_START) != 0
            && buttons & (1 << crate::CONTROLLER_BUTTON_BACK) != 0
    {
        return Err("Unsupported controller chord".into());
    }
    Ok(InputFrame {
        lx: axis(1, -1.0)?,
        ly: axis(2, -1.0)?,
        rx: axis(3, -1.0)?,
        ry: axis(4, -1.0)?,
        lt: axis(5, 0.0)?,
        rt: axis(6, 0.0)?,
        buttons,
    })
}

fn number<'a>(s: &'a str, key: &str) -> Result<&'a str, String> {
    s.split_once(&format!("\"{key}\":"))
        .and_then(|(_, b)| b.split([',', '}']).next())
        .ok_or_else(|| format!("Missing {key} in recorded input"))
}
fn recorded_route(header: &str) -> Result<&str, String> {
    // The original v1 header had no route, only a human flag, or neither.
    // An explicit route is required for a campaign, and must agree with the
    // source. Free-form argv is never used to certify a route.
    let human = match number(header, "human").unwrap_or("false") {
        "true" => true,
        "false" => false,
        _ => return Err("Invalid recording source".into()),
    };
    if header.matches(r#""human":"#).count() > 1 || header.matches(r#""route":"#).count() > 1 {
        return Err("Duplicate recording source or route".into());
    }
    let Ok(value) = number(header, "route") else {
        return Ok(if human { "live" } else { "ch1" });
    };
    let name = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or("Invalid replay route")?;
    if human != (name == "live") {
        return Err("Recording source and route disagree".into());
    }
    if !human && name != "ch1" {
        super::campaign::validate(name)?;
    }
    Ok(name)
}

fn bind_route(header: &str, opts: &mut super::Options) -> Result<bool, String> {
    let route = recorded_route(header)?;
    if opts.ch1 && opts.route() != route {
        return Err(format!(
            "Replay route {route} differs from requested {}",
            opts.route()
        ));
    }
    if !opts.ch1 && route != "live" {
        opts.select_route(route)?;
    }
    Ok(route == "live")
}

fn integer(s: &str, key: &str) -> Result<u64, String> {
    number(s, key)?
        .parse()
        .map_err(|_| format!("Invalid {key} in recorded input"))
}

#[derive(Default)]
pub(super) struct Tape {
    writer: Option<BufWriter<File>>,
    idle: u64,
    frames: BTreeMap<u64, InputFrame>,
    human_frames: BTreeMap<u64, Live>,
    pub human: bool,
    checkpoints: BTreeMap<u64, u64>,
    pub length: Option<u64>,
    pub outcome: Option<i32>,
}

impl Tape {
    pub(super) fn open(args: &mut CliArgs) -> Result<Self, String> {
        let opts = &mut args.autoplay;
        if opts.record.is_none() && opts.replay.is_none() {
            return Ok(Self::default());
        }
        let packed = args.data_dir.join(".openbryo");
        let manifest = packed.join("pack.json");
        let pack_hash = if manifest.is_file() {
            fingerprint(&manifest)?
        } else {
            0
        };
        let idx = if pack_hash != 0 {
            packed.join("index.obidx")
        } else {
            args.esm_override
                .clone()
                .unwrap_or_else(|| args.data_dir.join("FalloutNV.esm"))
        };
        let mut data_hash = fingerprint(&idx)?;
        for plugin in &args.plugins {
            data_hash = mix(data_hash, &fingerprint(plugin)?.to_le_bytes());
        }
        if let Some(path) = &opts.replay {
            let mut lines = BufReader::new(File::open(path).map_err(|e| e.to_string())?).lines();
            let head = lines
                .next()
                .ok_or("Empty replay")?
                .map_err(|e| e.to_string())?;
            if integer(&head, "version")? != 1
                || integer(&head, "pack_manifest_hash")? != pack_hash
                || integer(&head, "esm_hash")? != data_hash
            {
                return Err("Replay version or game data differs".into());
            }
            let human = bind_route(&head, opts)?;
            let step = number(&head, "fixed_dt")?
                .parse::<f64>()
                .map_err(|_| "Invalid recorded step")?;
            let seed = integer(&head, "seed")?;
            if opts.step.is_some_and(|s| s != step) || opts.seed.is_some_and(|s| s != seed) {
                return Err("Replay seed or fixed step differs".into());
            }
            opts.step = Some(step);
            opts.seed = Some(seed);
            return Self::decode(lines, human);
        }
        let mut tape = Self::default();
        if let Some(path) = &opts.record {
            tape.human = !opts.ch1;
            let mut writer = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
            let ver = option_env!("GIT_SHA")
                .or(option_env!("GITHUB_SHA"))
                .unwrap_or("unknown");
            let argv = std::env::args()
                .skip(1)
                .map(|s| quote(&s))
                .collect::<Vec<_>>()
                .join(",");
            writeln!(writer,r#"{{"version":1,"route":{},"git_sha":{},"pack_manifest_hash":{pack_hash},"esm_hash":{data_hash},"seed":{},"fixed_dt":{},"human":{},"args":[{argv}]}}"#,quote(opts.route()),quote(ver),opts.seed.unwrap(),opts.step.unwrap(),tape.human).map_err(|e|e.to_string())?;
            tape.writer = Some(writer);
        }
        Ok(tape)
    }

    fn decode(
        lines: impl Iterator<Item = std::io::Result<String>>,
        human: bool,
    ) -> Result<Self, String> {
        let mut tape = Self {
            human,
            ..Self::default()
        };
        let mut count = 0u64;
        for line in lines {
            let row = line.map_err(|e| e.to_string())?;
            if tape.length.is_some() {
                return Err("Input after replay trailer".into());
            }
            if row.starts_with('{') {
                let n = integer(&row, "frame")?;
                if n != count {
                    return Err(format!("Misplaced replay checkpoint at frame {n}"));
                }
                let hash = integer(&row, "state_hash")?;
                if row.contains("\"exit\":") {
                    tape.length = Some(n);
                    tape.outcome = Some(match integer(&row, "exit")? {
                        0 => 0,
                        1 => 1,
                        2 => 2,
                        _ => return Err("Invalid recorded outcome".into()),
                    });
                }
                if tape.checkpoints.insert(n, hash).is_some_and(|h| h != hash) {
                    return Err("Conflicting replay checksums".into());
                }
                continue;
            }
            let v = row
                .strip_prefix('[')
                .and_then(|r| r.strip_suffix(']'))
                .ok_or("Malformed replay sample")?
                .split(',')
                .collect::<Vec<_>>();
            let n = v[0].parse::<u64>().map_err(|_| "Invalid frame number")?;
            if count.checked_add(1) != Some(n) {
                return Err(format!("Non-contiguous replay at frame {n}"));
            }
            if v.len() == 2 {
                let idle = v[1].parse::<u64>().map_err(|_| "Invalid idle length")?;
                if idle == 0 || idle > 300 {
                    return Err("Invalid idle run".into());
                }
                count = count.checked_add(idle).ok_or("Replay length overflow")?;
            } else {
                if v.len() > 8 && human {
                    let events = Live::decode(&v[8..]).ok_or("Malformed SDL input")?;
                    tape.human_frames.insert(n, events);
                    tape.frames.insert(n, parse_frame(&v[..8])?);
                } else {
                    tape.frames.insert(n, parse_frame(&v)?);
                }
                count = n;
            }
        }
        if tape.length.is_none() {
            return Err("Replay is truncated".into());
        }
        for n in (300..count).step_by(300) {
            if !tape.checkpoints.contains_key(&n) {
                return Err(format!("Missing checkpoint at frame {n}"));
            }
        }
        Ok(tape)
    }
    pub(super) fn take(&mut self, n: u64) -> InputFrame {
        self.frames.remove(&n).unwrap_or_default()
    }
    pub(super) fn take_human(&mut self, n: u64) -> Live {
        self.human_frames.remove(&n).unwrap_or_default()
    }
    pub(super) fn record(
        &mut self,
        n: u64,
        pad: InputFrame,
        events: Option<&Live>,
    ) -> Result<(), String> {
        if self.writer.is_none() {
            return Ok(());
        }
        let extra = events.filter(|e| !e.events.is_empty() || !e.keys.is_empty());
        if pad == InputFrame::default() && extra.is_none() {
            self.idle += 1;
            return Ok(());
        }
        self.flush_idle(n - 1)?;
        let mut row = pad_row(n, pad);
        if let Some(extra) = extra {
            row.pop();
            row.push(',');
            row.push_str(&extra.encode());
            row.push(']');
        }
        writeln!(self.writer.as_mut().unwrap(), "{row}").map_err(|e| e.to_string())
    }
    fn flush_idle(&mut self, n: u64) -> Result<(), String> {
        if let Some(out) = &mut self.writer {
            if self.idle > 0 {
                writeln!(out, "[{},{}]", n + 1 - self.idle, self.idle)
                    .map_err(|e| e.to_string())?;
                self.idle = 0;
            }
        }
        Ok(())
    }
    pub(super) fn verify(&mut self, n: u64, v: &View<'_>) -> Result<(), String> {
        if n == 0 || (n % 300 != 0 && self.length != Some(n)) {
            return Ok(());
        }
        let hash = state_hash(v);
        if let Some(&expected) = self.checkpoints.get(&n) {
            if hash != expected {
                return Err(format!(
                    "Replay diverged at frame {n}: expected {expected:016x}, got {hash:016x}"
                ));
            }
        }
        self.flush_idle(n)?;
        if let Some(out) = &mut self.writer {
            writeln!(out, r#"{{"frame":{n},"state_hash":{hash}}}"#)
                .and_then(|_| out.flush())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(super) fn finish(&mut self, n: u64, hash: u64, code: i32) -> Result<(), String> {
        self.flush_idle(n)?;
        if let Some(mut out) = self.writer.take() {
            writeln!(out, r#"{{"frame":{n},"state_hash":{hash},"exit":{code}}}"#)
                .and_then(|_| out.flush())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(s: &str) -> Result<Tape, String> {
        Tape::decode(s.lines().map(|s| Ok(s.into())), false)
    }
    #[test]
    fn replay_route_is_an_explicit_validated_header_field() {
        assert_eq!(
            recorded_route(r#"{"version":1,"args":["--autoplay","ncr"]}"#).unwrap(),
            "ch1"
        );
        assert_eq!(
            recorded_route(r#"{"version":1,"route":"legion"}"#).unwrap(),
            "legion"
        );
        for invalid in [
            r#"{"route":"skip"}"#,
            r#"{"route":1}"#,
            r#"{"route":"ncr","route":"house"}"#,
        ] {
            assert!(recorded_route(invalid).is_err());
        }
        let mut opts = super::super::Options::default();
        opts.select_route("ncr").unwrap();
        assert!(opts.select_route("house").is_err());
        assert_eq!(opts.route(), "ncr");
    }

    #[test]
    fn human_tapes_and_other_routes_cannot_certify_a_campaign() {
        let live = r#"{"route":"live","human":true}"#;
        let mut opts = super::super::Options::default();
        assert!(bind_route(live, &mut opts).unwrap());
        assert_eq!(opts.route(), "live");
        assert!(bind_route(r#"{"human":true}"#, &mut opts).unwrap());
        assert!(recorded_route(r#"{"human":false,"route":"live"}"#).is_err());
        assert!(recorded_route(r#"{"human":true,"route":"ncr"}"#).is_err());
        assert!(!bind_route(r#"{"human":false,"route":"ncr"}"#, &mut opts).unwrap());
        assert_eq!(opts.route(), "ncr");
        assert!(bind_route(live, &mut opts).is_err());
        assert!(bind_route(r#"{"route":"house"}"#, &mut opts).is_err());
        assert!(bind_route(r#"{"version":1}"#, &mut opts).is_err());
    }

    #[test]
    fn controller_samples_and_idle_runs_round_trip() {
        let pad = InputFrame {
            lx: 0.9475,
            ry: -0.234,
            lt: 0.85,
            rt: 1.0,
            buttons: 1 << crate::CONTROLLER_BUTTON_DPAD_LEFT,
            ..InputFrame::default()
        };
        let log=format!("[1,299]\n{}\n{{\"frame\":300,\"state_hash\":999}}\n[301,7]\n{{\"frame\":307,\"state_hash\":555,\"exit\":2}}",pad_row(300,pad));
        let mut tape = decode(&log).unwrap();
        assert_eq!(tape.take(3), InputFrame::default());
        assert_eq!(tape.take(300), pad);
        assert_eq!(tape.take(307), InputFrame::default());
        assert_eq!(tape.checkpoints[&300], 999);
        assert_eq!(tape.length, Some(307));
        assert_eq!(tape.outcome, Some(2));
    }
    #[test]
    fn truncated_gapped_and_impossible_inputs_are_rejected() {
        for log in [
            "[1,20]",
            "[2,3]",
            "[1,0]",
            "[1,301]",
            "[1,NaN,0,0,0,0,0,0]",
            "[1,0,0,0,0,-1,0,0]",
            "[1,0,0,0,0,0,0,80]",
        ] {
            let log = format!("{log}\n{{\"frame\":1,\"state_hash\":123,\"exit\":0}}");
            assert!(decode(&log).is_err(), "accepted {log}");
        }
        assert!(decode("[1,1]").is_err());
        assert!(decode("[1,300]\n[301,1]\n{\"frame\":301,\"state_hash\":1,\"exit\":0}").is_err());
    }
    #[test]
    fn json_evidence_escapes_control_chars() {
        assert_eq!(
            quote("\"\n\r\t\\\u{4}中文"),
            "\"\\\"\\n\\r\\t\\\\\\u0004中文\""
        );
    }
}
