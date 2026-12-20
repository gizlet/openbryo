//! Generic dynamic `MUSC` exploration / town / dungeon / combat music director.
//!
//! Priority stack (highest to lowest):
//! 1. **Pip-Boy Radio active** -> mutes ambient `MUSC` (`duck_multiplier = 0.0`, `mute_ambient = true`).
//! 2. **Scripted `PlayMusic` override** -> plays with crossfade and pops cleanly when finished.
//! 3. **Combat** (`any_hostile_in_combat` or `in_danger`) -> selects `BTTL/` tracks scaled by threat
//!    intensity (`1Low` / `2Mid` / `3High`), holding a **6.0 s** post-combat cooldown before
//!    crossfading back to exploration.
//! 4. **Title / Main Menu** -> `Music/Special/MainTitle.mp3` when present.
//! 5. **Cell `XCMO` / World `ZNAM` / Context** -> resolves `MUSC::FNAM` (respecting `1NoMusic` silence),
//!    else `DNGN/` for dungeon/cave/vault interiors, or `LOC/*` matched to location + Day/Night
//!    from `game_hour`.
//! 6. **Dialogue ducking** -> smoothly ducks ambient music multiplier to `~0.35x` while an NPC
//!    voice line is actively playing.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use openbryo_formats::esm::{
    eval_conditions_with_esm, strip_dialogue_stage_tags, EsmIndex, MsetRecord, QuestRecord,
    RadioTransmitter, CTDA_GET_IS_ID,
};

use crate::rpg::RpgState;

/// Post-combat hysteresis cooldown (seconds) before transitioning back to exploration music.
pub const COMBAT_MUSIC_COOLDOWN_SECS: f32 = 6.0;
/// Dialogue voice ducking multiplier.
pub const DIALOGUE_MUSIC_DUCK: f32 = 0.35;

/// High-level active music priority state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicCategory {
    Silence,
    Title,
    Radio,
    ScriptOverride,
    Combat { intensity: u8 },
    Dungeon,
    ExploreTown,
    ExploreDesert,
    ExploreLoc,
    CellCustom,
}

/// Time-of-day bucket derived from `game_hour`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicTimeOfDay {
    Day,
    Night,
}

impl MusicTimeOfDay {
    pub fn from_hour(hour: f32) -> Self {
        let h = hour.rem_euclid(24.0);
        if (6.0..=19.5).contains(&h) {
            Self::Day
        } else {
            Self::Night
        }
    }
}

#[derive(Clone, Debug)]
struct CatalogTrack {
    path: PathBuf,
    /// Lowercase relative path beneath `Music/` using `/` separators.
    rel_lower: String,
    is_day: bool,
    is_night: bool,
    /// `1` = Low/Perc, `2` = Mid/Full, `3` = High/Evil/Full.
    intensity: u8,
    is_city: bool,
    is_rural: bool,
    is_perc: bool,
    is_full: bool,
}

/// Indexed catalog of loose music tracks discovered beneath `<data_dir>/Music/`.
#[derive(Clone, Debug, Default)]
pub struct MusicCatalog {
    title: Option<PathBuf>,
    battle: Vec<CatalogTrack>,
    dungeon: Vec<CatalogTrack>,
    locations: HashMap<String, Vec<CatalogTrack>>,
    explore_legacy: Vec<CatalogTrack>,
    base_legacy: Vec<CatalogTrack>,
    by_rel_lower: HashMap<String, PathBuf>,
}

impl MusicCatalog {
    /// Recursively scan `<data_dir>/Music/` (case-insensitive) for `.mp3` and `.ogg` tracks.
    /// Returns an empty catalog cleanly when `Music/` does not exist (e.g. minimal Pack v13).
    pub fn scan(data_dir: &Path) -> Self {
        Self::scan_dirs(&[data_dir])
    }

    /// Recursively scan `<root>/Music/` (case-insensitive) across multiple data roots
    /// (e.g. primary `Data/` plus split-mount `.gzla` shards), deduplicating by relative path.
    pub fn scan_dirs<P: AsRef<Path>>(roots: &[P]) -> Self {
        let mut pairs = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // On case-insensitive filesystems (macOS APFS, Linux exFAT), `<Data>/Music` aliases the
        // `<Data>/music` split-mount shard directory itself. Note Linux exFAT preserves caller
        // casing in `fs::canonicalize`, so compare `(dev, ino)` in addition to path equality so
        // tracks are scanned only once relative to `<Data>/music/Music/`.
        let canon_roots: Vec<PathBuf> = roots
            .iter()
            .map(|r| fs::canonicalize(r.as_ref()).unwrap_or_else(|_| r.as_ref().to_path_buf()))
            .collect();
        for (ri, root) in roots.iter().enumerate() {
            let Some(music_root) = find_dir_ci(root.as_ref(), "Music") else {
                continue;
            };
            let music_canon =
                fs::canonicalize(&music_root).unwrap_or_else(|_| music_root.clone());
            if canon_roots
                .iter()
                .enumerate()
                .any(|(oi, cr)| oi != ri && same_dir(cr, &music_canon))
            {
                continue;
            }
            let mut stack = vec![(music_root, String::new())];
            while let Some((dir, prefix)) = stack.pop() {
                let Ok(rd) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let p = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    let rel = if prefix.is_empty() {
                        name
                    } else {
                        format!("{prefix}/{name}")
                    };
                    if p.is_dir() {
                        stack.push((p, rel));
                    } else if p.is_file() {
                        let is_audio = p
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("ogg"))
                            .unwrap_or(false);
                        if is_audio && seen.insert(rel.to_ascii_lowercase()) {
                            pairs.push((p, rel));
                        }
                    }
                }
            }
        }
        Self::from_entries(pairs)
    }

    /// Build a deterministic catalog from relative paths beneath `Music/` (useful for tests).
    pub fn from_rel_paths<I, S>(root: &Path, rels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let pairs = rels.into_iter().map(|r| {
            let s = r.as_ref().replace('\\', "/");
            let p = root.join("Music").join(&s);
            (p, s)
        });
        Self::from_entries(pairs)
    }

    fn from_entries<I>(entries: I) -> Self
    where
        I: IntoIterator<Item = (PathBuf, String)>,
    {
        let mut cat = Self::default();
        for (path, rel) in entries {
            let rel_norm = rel.replace('\\', "/").trim_start_matches('/').to_string();
            let rel_lower = rel_norm.to_ascii_lowercase();
            cat.by_rel_lower.insert(rel_lower.clone(), path.clone());
            if let Some(fname) = rel_lower.rsplit('/').next() {
                if fname == "maintitle.mp3" || fname == "maintitle.ogg" {
                    cat.title = Some(path.clone());
                }
            }
            let trk = classify_track(path, rel_lower);
            if trk.rel_lower.starts_with("bttl/") || trk.rel_lower.starts_with("battle/") {
                cat.battle.push(trk);
            } else if trk.rel_lower.starts_with("dngn/")
                || trk.rel_lower.starts_with("dungeon/")
                || trk.rel_lower.contains("dungeon")
            {
                cat.dungeon.push(trk);
            } else if let Some(rest) = trk.rel_lower.strip_prefix("loc/") {
                let folder = rest.split('/').next().unwrap_or("misc").to_string();
                cat.locations.entry(folder).or_default().push(trk);
            } else if trk.rel_lower.starts_with("explore/") || trk.rel_lower.contains("explore") {
                cat.explore_legacy.push(trk);
            } else if trk.rel_lower.starts_with("base/") || trk.rel_lower.contains("_base") {
                cat.base_legacy.push(trk);
            }
        }
        cat.battle.sort_by(|a, b| a.rel_lower.cmp(&b.rel_lower));
        cat.dungeon.sort_by(|a, b| a.rel_lower.cmp(&b.rel_lower));
        cat.explore_legacy
            .sort_by(|a, b| a.rel_lower.cmp(&b.rel_lower));
        cat.base_legacy.sort_by(|a, b| a.rel_lower.cmp(&b.rel_lower));
        for list in cat.locations.values_mut() {
            list.sort_by(|a, b| a.rel_lower.cmp(&b.rel_lower));
        }
        cat
    }

    pub fn is_empty(&self) -> bool {
        self.by_rel_lower.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_rel_lower.len()
    }

    pub fn title_track(&self) -> Option<&Path> {
        self.title.as_deref()
    }

    /// Resolve a Bethesda `MUSC::FNAM` file path (with or without leading `music\` / `data\music\`).
    pub fn resolve_file(&self, fnam: &str) -> Option<PathBuf> {
        let mut s = fnam.trim().replace('\\', "/").to_ascii_lowercase();
        while let Some(rest) = s.strip_prefix('/') {
            s = rest.to_string();
        }
        if let Some(rest) = s.strip_prefix("data/") {
            s = rest.to_string();
        }
        if let Some(rest) = s.strip_prefix("music/") {
            s = rest.to_string();
        }
        if s.is_empty() || s.ends_with('/') {
            return None;
        }
        self.by_rel_lower.get(&s).cloned()
    }

    pub fn pick_battle(&self, intensity: u8, is_urban: bool, seed: usize) -> Option<PathBuf> {
        if self.battle.is_empty() {
            return None;
        }
        let target_int = intensity.clamp(1, 3);
        // Score every battle track so real `1Low`/`2Mid`/`3High` and FNV `Perc`/`Full` + `City`/`Rural`
        // tracks both rank cleanly by intensity and urban/rural context.
        let mut scored: Vec<(i32, usize)> = self
            .battle
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut score = 0i32;
                let diff = (t.intensity as i32 - target_int as i32).abs();
                score += (3 - diff) * 12;
                if is_urban && t.is_city {
                    score += 8;
                } else if !is_urban && t.is_rural {
                    score += 8;
                }
                match target_int {
                    1 => {
                        if t.is_perc {
                            score += 10;
                        }
                        if t.rel_lower.contains("good") {
                            score += 3;
                        }
                    }
                    2 => {
                        if t.is_full {
                            score += 10;
                        }
                    }
                    _ => {
                        if t.is_full {
                            score += 8;
                        }
                        if t.rel_lower.contains("evil") || t.rel_lower.contains("3high") {
                            score += 10;
                        }
                    }
                }
                (score, i)
            })
            .collect();
        let best_score = scored.iter().map(|(s, _)| *s).max().unwrap_or(0);
        scored.retain(|(s, _)| *s == best_score);
        let (_, idx) = scored[seed % scored.len()];
        Some(self.battle[idx].path.clone())
    }

    pub fn pick_dungeon(&self, intensity: u8, seed: usize) -> Option<PathBuf> {
        if self.dungeon.is_empty() {
            return None;
        }
        let target_int = intensity.clamp(1, 3);
        let matches: Vec<&CatalogTrack> = self
            .dungeon
            .iter()
            .filter(|t| t.intensity == target_int)
            .collect();
        let pool = if matches.is_empty() {
            &self.dungeon[..]
        } else {
            return Some(matches[seed % matches.len()].path.clone());
        };
        Some(pool[seed % pool.len()].path.clone())
    }

    pub fn pick_location(
        &self,
        folder_key: &str,
        tod: MusicTimeOfDay,
        intensity: u8,
        seed: usize,
    ) -> Option<PathBuf> {
        let list = self.locations.get(folder_key)?;
        if list.is_empty() {
            return None;
        }
        let target_int = intensity.clamp(1, 3);
        let want_day = tod == MusicTimeOfDay::Day;
        let mut best_score = i32::MIN;
        let mut best: Vec<&CatalogTrack> = Vec::new();
        for t in list {
            let mut score = 0i32;
            if want_day && t.is_day {
                score += 20;
            } else if !want_day && t.is_night {
                score += 20;
            } else if !t.is_day && !t.is_night {
                score += 5;
            }
            let diff = (t.intensity as i32 - target_int as i32).abs();
            score += (3 - diff) * 6;
            if !t.rel_lower.contains("(alt") {
                score += 1;
            }
            if score > best_score {
                best_score = score;
                best.clear();
                best.push(t);
            } else if score == best_score {
                best.push(t);
            }
        }
        best.get(seed % best.len()).map(|t| t.path.clone())
    }

    pub fn pick_any_explore(&self, tod: MusicTimeOfDay, intensity: u8, seed: usize) -> Option<PathBuf> {
        self.pick_location("desertexploration", tod, intensity, seed)
            .or_else(|| self.pick_location("desertsettlement", tod, intensity, seed))
            .or_else(|| self.pick_location("largertown", tod, intensity, seed))
            .or_else(|| {
                if !self.explore_legacy.is_empty() {
                    Some(self.explore_legacy[seed % self.explore_legacy.len()].path.clone())
                } else {
                    None
                }
            })
            .or_else(|| {
                let mut keys: Vec<&String> = self.locations.keys().collect();
                keys.sort();
                keys.first()
                    .and_then(|k| self.pick_location(k, tod, intensity, seed))
            })
    }
}

fn classify_track(path: PathBuf, rel_lower: String) -> CatalogTrack {
    let is_day = rel_lower.contains("_day_") || rel_lower.contains("day_");
    let is_night = rel_lower.contains("_night_") || rel_lower.contains("night_");
    let is_city = rel_lower.contains("_city_") || rel_lower.contains("city");
    let is_rural = rel_lower.contains("_rural_") || rel_lower.contains("rural");
    let is_perc = rel_lower.contains("_perc");
    let is_full = rel_lower.contains("_full");
    let intensity = if rel_lower.contains("3high") || rel_lower.contains("_high") {
        3
    } else if rel_lower.contains("2mid") || rel_lower.contains("_mid") {
        2
    } else if rel_lower.contains("1low") || rel_lower.contains("_low") {
        1
    } else if is_perc {
        1
    } else if is_full && rel_lower.contains("evil") {
        3
    } else if is_full {
        2
    } else {
        1
    };
    CatalogTrack {
        path,
        rel_lower,
        is_day,
        is_night,
        intensity,
        is_city,
        is_rural,
        is_perc,
        is_full,
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
    }
    false
}

fn find_dir_ci(root: &Path, name: &str) -> Option<PathBuf> {
    let direct = root.join(name);
    if direct.is_dir() {
        return Some(direct);
    }
    fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(name))
                    .unwrap_or(false)
        })
}

/// Snapshot of runtime gameplay context fed into [`MusicDirector::update`].
#[derive(Clone, Debug, Default)]
pub struct MusicContext {
    pub in_title: bool,
    pub radio_active: bool,
    pub any_hostile_in_combat: bool,
    pub in_danger: bool,
    pub hostile_count: usize,
    pub hostile_total_hp: f32,
    pub voice_playing: bool,
    pub is_interior: bool,
    pub cell_edid: String,
    pub cell_music_type_id: Option<u32>,
    pub world_music_type_id: Option<u32>,
    pub is_settlement: bool,
    pub is_urban: bool,
    pub game_hour: f32,
    /// Optional ambient threat tier override (`0` = auto `1Low`).
    pub explore_intensity: u8,
    /// Set to `true` when `AudioEngine::is_music_finished()` reports the active one-shot stinger ended.
    pub track_finished: bool,
}

/// Director output telling the audio engine what background track and ducking to apply.
#[derive(Clone, Debug, PartialEq)]
pub struct MusicDecision {
    pub category: MusicCategory,
    pub track: Option<PathBuf>,
    pub gain: f32,
    pub crossfade_secs: f32,
    pub looping: bool,
    /// Combined ducking multiplier (`0.0` when radio mutes ambient, `~0.35` during dialogue voice, `1.0` normal).
    pub duck_multiplier: f32,
    pub mute_ambient: bool,
    /// Remaining post-combat cooldown seconds (`0.0` when outside combat).
    pub combat_cooldown_remaining: f32,
}

#[derive(Clone, Debug)]
struct ScriptMusicOverride {
    track: PathBuf,
    remaining_secs: f32,
    looping: bool,
}

/// Stateful generic dynamic music director with priority stack, hysteresis cooldown, and ducking.
#[derive(Clone, Debug)]
pub struct MusicDirector {
    catalog: MusicCatalog,
    combat_cooldown: f32,
    last_combat_intensity: u8,
    duck_current: f32,
    script_override: Option<ScriptMusicOverride>,
    current_category: MusicCategory,
    current_track: Option<PathBuf>,
    rotation_seed: usize,
}

impl MusicDirector {
    pub fn new(catalog: MusicCatalog) -> Self {
        Self {
            catalog,
            combat_cooldown: 0.0,
            last_combat_intensity: 1,
            duck_current: 1.0,
            script_override: None,
            current_category: MusicCategory::Silence,
            current_track: None,
            rotation_seed: 0,
        }
    }

    pub fn from_data_dir(data_dir: &Path) -> Self {
        Self::new(MusicCatalog::scan(data_dir))
    }

    pub fn from_data_dirs<P: AsRef<Path>>(roots: &[P]) -> Self {
        Self::new(MusicCatalog::scan_dirs(roots))
    }

    pub fn catalog(&self) -> &MusicCatalog {
        &self.catalog
    }

    pub fn current_category(&self) -> MusicCategory {
        self.current_category
    }

    pub fn current_track(&self) -> Option<&Path> {
        self.current_track.as_deref()
    }

    pub fn has_script_override(&self) -> bool {
        self.script_override.is_some()
    }

    /// Push a scripted `PlayMusic` override (e.g. `VCG00` opening, stinger `MUSC` EDID, or file path).
    /// Returns `true` if a playable track was resolved.
    pub fn push_script_music(
        &mut self,
        musc_or_path: &str,
        esm: Option<&EsmIndex>,
        fallback_duration_secs: f32,
    ) -> bool {
        let trimmed = musc_or_path.trim();
        if trimmed.is_empty() {
            return false;
        }
        let mut resolved = self.catalog.resolve_file(trimmed);
        let mut is_stinger = trimmed.to_ascii_lowercase().contains("stinger");
        if resolved.is_none() {
            if let Some(idx) = esm {
                if let Some(rec) = idx.find_musc_by_edid(trimmed) {
                    if rec.filename.to_ascii_lowercase().contains("stinger") {
                        is_stinger = true;
                    }
                    resolved = self.catalog.resolve_file(&rec.filename);
                }
            }
        }
        let Some(track) = resolved else {
            return false;
        };
        let dur = if fallback_duration_secs > 0.1 {
            fallback_duration_secs
        } else if is_stinger {
            10.0
        } else {
            120.0
        };
        self.script_override = Some(ScriptMusicOverride {
            track,
            remaining_secs: dur,
            looping: false,
        });
        true
    }

    pub fn clear_script_override(&mut self) {
        self.script_override = None;
    }

    /// Advance the next deterministic track slot (e.g. when a cell/track cycles).
    pub fn advance_seed(&mut self) {
        self.rotation_seed = self.rotation_seed.wrapping_add(1);
    }

    /// Step timers, hysteresis, and ducking by `dt` seconds and return the active [`MusicDecision`].
    pub fn update(&mut self, dt: f32, ctx: &MusicContext, esm: Option<&EsmIndex>) -> MusicDecision {
        let dt = dt.clamp(0.0, 1.0);

        // Smooth dialogue voice ducking (`~0.35x` while speaking, `1.0x` otherwise).
        let target_duck = if ctx.voice_playing {
            DIALOGUE_MUSIC_DUCK
        } else {
            1.0
        };
        let slew = (dt * 12.0).clamp(0.0, 1.0);
        self.duck_current += (target_duck - self.duck_current) * slew;

        // Tick active scripted `PlayMusic` override.
        if let Some(ov) = &mut self.script_override {
            ov.remaining_secs -= dt;
            if ov.remaining_secs <= 0.0
                || (ctx.track_finished && self.current_category == MusicCategory::ScriptOverride)
            {
                self.script_override = None;
            }
        }

        // Update combat hysteresis & intensity (`1Low` / `2Mid` / `3High`).
        let in_combat_now = ctx.any_hostile_in_combat || ctx.in_danger;
        if in_combat_now {
            self.combat_cooldown = COMBAT_MUSIC_COOLDOWN_SECS;
            self.last_combat_intensity =
                compute_combat_intensity(ctx.hostile_count, ctx.hostile_total_hp);
        } else if self.combat_cooldown > 0.0 {
            self.combat_cooldown = (self.combat_cooldown - dt).max(0.0);
        }

        // 1. Pip-Boy Radio active -> mute ambient `MUSC` completely.
        if ctx.radio_active && !ctx.in_title {
            self.current_category = MusicCategory::Radio;
            return MusicDecision {
                category: MusicCategory::Radio,
                track: None,
                gain: 0.0,
                crossfade_secs: 0.5,
                looping: true,
                duck_multiplier: 0.0,
                mute_ambient: true,
                combat_cooldown_remaining: self.combat_cooldown,
            };
        }

        // 2. Scripted `PlayMusic` override.
        if let Some(ov) = &self.script_override {
            let track = ov.track.clone();
            let looping = ov.looping;
            self.current_category = MusicCategory::ScriptOverride;
            self.current_track = Some(track.clone());
            return MusicDecision {
                category: MusicCategory::ScriptOverride,
                track: Some(track),
                gain: 0.34,
                crossfade_secs: 0.9,
                looping,
                duck_multiplier: self.duck_current,
                mute_ambient: false,
                combat_cooldown_remaining: self.combat_cooldown,
            };
        }

        // 3. Combat (with 6-second post-combat cooldown hysteresis).
        if !ctx.in_title && (in_combat_now || self.combat_cooldown > 0.0) {
            let intensity = self.last_combat_intensity.clamp(1, 3);
            let cat = MusicCategory::Combat { intensity };
            let track = if self.current_category == cat && self.current_track.is_some() {
                self.current_track.clone()
            } else {
                esm.and_then(|idx| {
                    self.resolve_aloc_track(
                        idx,
                        &ctx.cell_edid,
                        true,
                        false,
                        MusicTimeOfDay::from_hour(ctx.game_hour),
                        intensity,
                    )
                    .map(|(_, p)| p)
                })
                .or_else(|| {
                    self.catalog
                        .pick_battle(intensity, ctx.is_urban, self.rotation_seed)
                })
            };
            self.current_category = cat;
            self.current_track = track.clone();
            return MusicDecision {
                category: cat,
                track,
                gain: 0.32,
                crossfade_secs: if in_combat_now { 0.85 } else { 1.8 },
                looping: true,
                duck_multiplier: self.duck_current,
                mute_ambient: false,
                combat_cooldown_remaining: self.combat_cooldown,
            };
        }

        // 4. Title / Main Menu.
        if ctx.in_title {
            let track = self.catalog.title_track().map(Path::to_path_buf);
            self.current_category = MusicCategory::Title;
            self.current_track = track.clone();
            return MusicDecision {
                category: MusicCategory::Title,
                track,
                gain: 0.36,
                crossfade_secs: 1.0,
                looping: true,
                duck_multiplier: 1.0,
                mute_ambient: false,
                combat_cooldown_remaining: 0.0,
            };
        }

        // 5. Cell `XCMO` / World `ZNAM` / Context resolution.
        let tod = MusicTimeOfDay::from_hour(ctx.game_hour);
        let exp_int = ctx.explore_intensity.clamp(1, 3);
        let (cat, track) = self.resolve_context_music(ctx, esm, tod, exp_int);
        let crossfade = match self.current_category {
            MusicCategory::Combat { .. } => 2.2,
            c if c != cat => 1.6,
            _ => 1.2,
        };
        self.current_category = cat;
        self.current_track = track.clone();
        MusicDecision {
            category: cat,
            track,
            gain: 0.24,
            crossfade_secs: crossfade,
            looping: true,
            duck_multiplier: self.duck_current,
            mute_ambient: false,
            combat_cooldown_remaining: 0.0,
        }
    }

    fn resolve_context_music(
        &self,
        ctx: &MusicContext,
        esm: Option<&EsmIndex>,
        tod: MusicTimeOfDay,
        intensity: u8,
    ) -> (MusicCategory, Option<PathBuf>) {
        // 5a. Explicit `CELL::XCMO` (or `WRLD::ZNAM`) `MUSC` record.
        let musc_id = ctx.cell_music_type_id.or(ctx.world_music_type_id);
        if let (Some(mid), Some(idx)) = (musc_id, esm) {
            if let Some(rec) = idx.musics.get(&mid) {
                let edid_low = rec.edid.to_ascii_lowercase();
                let fnam_low = rec.filename.trim().replace('\\', "/").to_ascii_lowercase();
                if edid_low == "1nomusic" || (fnam_low.is_empty() && edid_low.contains("nomusic")) {
                    return (MusicCategory::Silence, None);
                }
                if let Some(exact) = self.catalog.resolve_file(&rec.filename) {
                    return (MusicCategory::CellCustom, Some(exact));
                }
                let token = fnam_low.trim_end_matches('/');
                if token == "dungeon" || edid_low.contains("dungeon") {
                    return (
                        MusicCategory::Dungeon,
                        self.catalog.pick_dungeon(intensity, self.rotation_seed),
                    );
                }
                if token == "battle" || edid_low.contains("battle") {
                    return (
                        MusicCategory::Combat { intensity },
                        self.catalog
                            .pick_battle(intensity, ctx.is_urban, self.rotation_seed),
                    );
                }
                if token == "public" || edid_low.contains("public") {
                    let trk = self
                        .catalog
                        .pick_location("largertown", tod, intensity, self.rotation_seed)
                        .or_else(|| {
                            self.catalog.pick_location(
                                "desertsettlement",
                                tod,
                                intensity,
                                self.rotation_seed,
                            )
                        })
                        .or_else(|| self.catalog.pick_any_explore(tod, intensity, self.rotation_seed));
                    return (MusicCategory::ExploreTown, trk);
                }
                if token == "base" || edid_low.contains("base") {
                    let trk = if !self.catalog.base_legacy.is_empty() {
                        Some(
                            self.catalog.base_legacy[self.rotation_seed % self.catalog.base_legacy.len()]
                                .path
                                .clone(),
                        )
                    } else {
                        self.catalog.pick_location(
                            "newcaliforniarepublic",
                            tod,
                            intensity,
                            self.rotation_seed,
                        )
                    };
                    if trk.is_some() {
                        return (MusicCategory::ExploreLoc, trk);
                    }
                }
                if token == "explore" || edid_low.contains("explore") {
                    return (
                        MusicCategory::ExploreDesert,
                        self.catalog.pick_any_explore(tod, intensity, self.rotation_seed),
                    );
                }
            }
        }

        // 5a-bis. Milestone M11: ESM `ALOC` (Media Location Controller) -> `MSET` (Media Set) resolution.
        if let Some(idx) = esm {
            let edid_low_aloc = ctx.cell_edid.to_ascii_lowercase();
            let is_dngn_hint = ctx.is_interior
                && (edid_low_aloc.contains("vault")
                    || edid_low_aloc.contains("cave")
                    || edid_low_aloc.contains("dungeon")
                    || edid_low_aloc.contains("sewer")
                    || edid_low_aloc.contains("mine")
                    || edid_low_aloc.contains("bunker"));
            if let Some((mset_id, trk)) = self.resolve_aloc_track(
                idx,
                &ctx.cell_edid,
                false,
                is_dngn_hint,
                tod,
                intensity,
            ) {
                let mset_type = idx.media_sets.get(&mset_id).map(|m| m.set_type).unwrap_or(1);
                let cat = match mset_type {
                    0 => MusicCategory::Combat { intensity },
                    2 => MusicCategory::Dungeon,
                    _ => MusicCategory::ExploreLoc,
                };
                return (cat, Some(trk));
            }
        }

        let edid_low = ctx.cell_edid.to_ascii_lowercase();
        // 5b. Interior dungeons / caves / vaults / bunkers / sewers.
        if ctx.is_interior {
            let is_dungeon = edid_low.contains("vault")
                || edid_low.contains("cave")
                || edid_low.contains("dungeon")
                || edid_low.contains("sewer")
                || edid_low.contains("mine")
                || edid_low.contains("bunker")
                || edid_low.contains("crypt")
                || edid_low.contains("tomb")
                || edid_low.contains("ruin")
                || edid_low.contains("silo");
            if is_dungeon {
                return (
                    MusicCategory::Dungeon,
                    self.catalog.pick_dungeon(intensity, self.rotation_seed),
                );
            }
            let trk = self
                .catalog
                .pick_location("desertsettlement", tod, intensity, self.rotation_seed)
                .or_else(|| self.catalog.pick_any_explore(tod, intensity, self.rotation_seed));
            return (MusicCategory::ExploreTown, trk);
        }

        // 5c. Exterior `LOC/*` location-specific matching + Day/Night selection.
        let loc_hint = if edid_low.contains("freeside") || edid_low.contains("strip") {
            Some("freeside")
        } else if edid_low.contains("jacobstown") {
            Some("jacobstown")
        } else if edid_low.contains("hoover") {
            Some("hooverdam")
        } else if edid_low.contains("caesar")
            || edid_low.contains("legion")
            || edid_low.contains("thefort")
        {
            Some("caesarslegion")
        } else if edid_low.contains("ncr")
            || edid_low.contains("mccarran")
            || edid_low.contains("mojaveoutpost")
            || edid_low.contains("forlorn")
        {
            Some("newcaliforniarepublic")
        } else if edid_low.contains("mountain") || edid_low.contains("blackmtn") {
            Some("mountain")
        } else if edid_low.contains("industrial") || edid_low.contains("quarry") {
            Some("industrialcity")
        } else if edid_low.contains("ruin") || edid_low.contains("repconn") {
            Some("corporateruins")
        } else {
            None
        };
        if let Some(folder) = loc_hint {
            if let Some(trk) = self
                .catalog
                .pick_location(folder, tod, intensity, self.rotation_seed)
            {
                return (MusicCategory::ExploreLoc, Some(trk));
            }
        }

        if ctx.is_urban {
            if let Some(trk) = self
                .catalog
                .pick_location("largertown", tod, intensity, self.rotation_seed)
            {
                return (MusicCategory::ExploreTown, Some(trk));
            }
        }
        if ctx.is_settlement {
            let trk = self
                .catalog
                .pick_location("desertsettlement", tod, intensity, self.rotation_seed)
                .or_else(|| {
                    self.catalog
                        .pick_location("largertown", tod, intensity, self.rotation_seed)
                })
                .or_else(|| self.catalog.pick_any_explore(tod, intensity, self.rotation_seed));
            return (MusicCategory::ExploreTown, trk);
        }

        (
            MusicCategory::ExploreDesert,
            self.catalog.pick_any_explore(tod, intensity, self.rotation_seed),
        )
    }

    /// Milestone M11: resolve a concrete track path from an ESM `MSET` Media Set record.
    pub fn resolve_mset_track(
        &self,
        mset: &MsetRecord,
        tod: MusicTimeOfDay,
        intensity: u8,
    ) -> Option<PathBuf> {
        let idx = (intensity.clamp(1, 3) - 1) as usize;
        let preferred_slots: [usize; 6] = match mset.set_type {
            0 => [idx, (idx + 3) % 6, 0, 1, 2, 3],
            _ => match tod {
                MusicTimeOfDay::Day => [idx, 0, 1, 2, idx + 3, 3],
                MusicTimeOfDay::Night => [idx + 3, 3, 4, 5, idx, 0],
            },
        };
        for slot in preferred_slots {
            if let Some(path_str) = mset.tracks.get(slot).and_then(|o| o.as_deref()) {
                if let Some(resolved) = self.catalog.resolve_file(path_str) {
                    return Some(resolved);
                }
            }
        }
        None
    }

    /// Milestone M11: resolve an `ALOC` Media Location Controller + `MSET` track for the current cell.
    pub fn resolve_aloc_track(
        &self,
        esm: &EsmIndex,
        cell_edid: &str,
        is_battle: bool,
        is_dungeon: bool,
        tod: MusicTimeOfDay,
        intensity: u8,
    ) -> Option<(u32, PathBuf)> {
        if esm.media_sets.is_empty() {
            return None;
        }
        let cell_low = cell_edid.trim().to_ascii_lowercase();
        let mut candidates: Vec<(i32, u32)> = Vec::new();
        for (&aloc_id, aloc) in &esm.media_location_controllers {
            let mut score = 0i32;
            let ed = aloc.edid.to_ascii_lowercase();
            let stripped = ed
                .trim_start_matches("mlc")
                .trim_start_matches("aloc")
                .trim_start_matches("loc")
                .trim_start_matches("nv")
                .trim_start_matches('_');
            if !cell_low.is_empty() {
                if !stripped.is_empty() && stripped.len() >= 4 && cell_low.contains(stripped) {
                    score += 40 + stripped.len() as i32;
                } else if !aloc.full_name.is_empty() {
                    let fl = aloc.full_name.to_ascii_lowercase();
                    if fl.len() >= 4 && cell_low.contains(&fl) {
                        score += 35 + fl.len() as i32;
                    }
                }
            }
            if score > 0 {
                candidates.push((score, aloc_id));
            }
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, aloc_id) in candidates {
            let Some(aloc) = esm.media_location_controllers.get(&aloc_id) else {
                continue;
            };
            let set_lists: [&[u32]; 3] = if is_battle {
                [&aloc.battle_sets, &aloc.enemy_sets, &[]]
            } else if is_dungeon {
                [&aloc.location_sets, &aloc.neutral_sets, &aloc.enemy_sets]
            } else {
                [&aloc.location_sets, &aloc.neutral_sets, &aloc.ally_sets]
            };
            for list in set_lists {
                if list.is_empty() {
                    continue;
                }
                let start = self.rotation_seed % list.len();
                for off in 0..list.len() {
                    let mset_id = list[(start + off) % list.len()];
                    if let Some(mset) = esm.media_sets.get(&mset_id) {
                        if is_dungeon && mset.set_type == 0 {
                            continue;
                        }
                        if let Some(trk) = self.resolve_mset_track(mset, tod, intensity) {
                            return Some((mset_id, trk));
                        }
                    }
                }
            }
        }
        // Fallback: direct `MSET` match when cell EDID matches a specific `MSET` (e.g. dungeon/location sets).
        if !cell_low.is_empty() {
            let mut mset_ids: Vec<u32> = esm.media_sets.keys().copied().collect();
            mset_ids.sort_unstable();
            for mset_id in mset_ids {
                let mset = &esm.media_sets[&mset_id];
                let want_type = if is_battle {
                    0
                } else if is_dungeon {
                    2
                } else {
                    1
                };
                if mset.set_type != want_type {
                    continue;
                }
                let ed = mset.edid.to_ascii_lowercase();
                let stripped = ed
                    .trim_start_matches("mus")
                    .trim_start_matches("mset")
                    .trim_start_matches("loc")
                    .trim_start_matches("dngn")
                    .trim_start_matches("bttl")
                    .trim_start_matches('_');
                if stripped.len() >= 4 && cell_low.contains(stripped) {
                    if let Some(trk) = self.resolve_mset_track(mset, tod, intensity) {
                        return Some((mset_id, trk));
                    }
                }
            }
        }
        None
    }
}

/// Compute generic combat music intensity (`1 = Low`, `2 = Mid`, `3 = High`) from hostile count & HP.
pub fn compute_combat_intensity(hostile_count: usize, hostile_total_hp: f32) -> u8 {
    if hostile_count >= 4 || hostile_total_hp >= 520.0 {
        3
    } else if hostile_count >= 2 || hostile_total_hp >= 200.0 {
        2
    } else {
        1
    }
}

/// Infer whether the player's current cell/world/region is an urban environment (for `BTTL/*_City_*`
/// and `LOC/LargerTown` music selection).
pub fn is_urban_context(cell_edid: &str, world_edid: &str, region_edids: &[&str]) -> bool {
    let check = |s: &str| {
        let low = s.to_ascii_lowercase();
        low.contains("strip")
            || low.contains("freeside")
            || low.contains("newvegas")
            || low.contains("westside")
            || low.contains("northvegas")
            || low.contains("vegas")
            || low.contains("mccarran")
            || low.contains("boulder")
            || low.contains("urban")
            || low.contains("city")
            || low.contains("casino")
            || low.contains("lucky38")
            || low.contains("gomorrah")
            || low.contains("ultraluxe")
            || low.contains("thetops")
    };
    check(cell_edid) || check(world_edid) || region_edids.iter().any(|r| check(r))
}

/// Compute generic exploration intensity (`1..=3`) from interior/dungeon/region context.
pub fn compute_explore_intensity(
    is_interior: bool,
    cell_edid: &str,
    region_edids: &[&str],
    nearby_hostiles: usize,
) -> u8 {
    if nearby_hostiles >= 3 {
        return 3;
    }
    let is_high = |s: &str| {
        let low = s.to_ascii_lowercase();
        low.contains("quarry")
            || low.contains("deathclaw")
            || low.contains("vault34")
            || low.contains("vault11")
            || low.contains("vault22")
            || low.contains("blackmountain")
            || low.contains("cottonwood")
            || low.contains("fort")
            || low.contains("deadwind")
            || low.contains("searchlight")
            || low.contains("hooverdam")
            || low.contains("nellis")
    };
    if is_high(cell_edid) || region_edids.iter().any(|r| is_high(r)) {
        return 3;
    }
    if is_interior {
        let low = cell_edid.to_ascii_lowercase();
        if low.contains("vault")
            || low.contains("cave")
            || low.contains("sewer")
            || low.contains("mine")
            || low.contains("bunker")
            || low.contains("ruin")
            || low.contains("silo")
            || low.contains("repconn")
        {
            return 2;
        }
    }
    if nearby_hostiles >= 1 {
        2
    } else {
        1
    }
}

/// Discovered data-driven radio broadcast station (from `TACT` + `REFR::XRDO` + radio `QUST`).
#[derive(Clone, Debug)]
pub struct RadioStationInfo {
    /// Talking Activator base FormID (e.g. `0x14DF02` Radio New Vegas, `0x16B46F` Mojave Music Radio).
    pub base_id: u32,
    pub edid: String,
    pub name: String,
    pub voice_type_id: Option<u32>,
    pub voice_type_edid: Option<String>,
    /// Linked radio `QUST` FormID (owning `dialogue_type == 7` `RadioHello`/news/song `INFO`s).
    pub quest_id: Option<u32>,
    pub quest_edid: String,
    /// Persistent transmitter refs (`XRDO`) carrying this station.
    pub transmitters: Vec<RadioTransmitter>,
    /// Resolved on-disk song paths referenced by this station's `INFO` `TRDT` `SOUN` entries.
    pub tracks: Vec<PathBuf>,
    /// Count of non-song DJ/news `INFO` entries in this station's radio quest.
    pub dj_info_count: usize,
}

/// Selected DJ / quest-reactive news line ready to play between radio songs.
#[derive(Clone, Debug)]
pub struct RadioDjLine {
    pub info_id: u32,
    pub response_num: u8,
    pub voice_type_edid: String,
    pub quest_edid: String,
    pub topic_edid: String,
    pub text: String,
    pub is_news: bool,
}

/// Data-driven multi-station radio manager supporting `XRDO` range/enable state, `broadcast_states`,
/// per-station song playlists, and CTDA-evaluated quest-reactive DJ commentary.
#[derive(Clone, Debug, Default)]
pub struct RadioManager {
    stations: Vec<RadioStationInfo>,
    fallback_tracks: Vec<PathBuf>,
    track_cursor: HashMap<u32, usize>,
    recent_dj_infos: VecDeque<u32>,
    dj_rng: u64,
    songs_since_dj: u32,
}

/// A stage direction can precede a recorded line. Apply the same text rule when
/// cataloging a station and choosing one of its eligible responses.
fn radio_dj_text(raw: &str) -> Option<String> {
    let text = strip_dialogue_stage_tags(raw);
    (!text.is_empty() && !text.starts_with('<')).then_some(text)
}

/// Bind the station to an authored subject, never to a target, global, negated
/// guard or alternative in an OR group. A nontrivial quest predicate cannot be
/// decided statically. Only unguarded legacy entries use exact editor ID aliases.
fn station_quest<'a>(
    base_id: u32,
    edid: &str,
    radio_quests: &[&'a QuestRecord],
) -> Option<&'a QuestRecord> {
    let stem = edid.trim_end_matches("TA").trim_end_matches("Ref");
    let legacy_quest = format!("{stem}Quest");
    let legacy_qst = format!("{stem}Qst");
    let mut best = None;
    let mut rank = 0;
    for &quest in radio_quests {
        let score = match quest.conditions.as_slice() {
            [guard]
                if base_id != 0
                    && guard.func_id == CTDA_GET_IS_ID
                    && guard.run_on == 0
                    && guard.operator == 0
                    && guard.comp_val == 1.0
                    && guard.param1 == base_id =>
            {
                3
            }
            [] if !stem.is_empty() && quest.edid.eq_ignore_ascii_case(stem) => 2,
            [] if !stem.is_empty()
                && (quest.edid.eq_ignore_ascii_case(&legacy_quest)
                    || quest.edid.eq_ignore_ascii_case(&legacy_qst)) =>
            {
                1
            }
            _ => continue,
        };
        if score > rank {
            best = Some(quest);
            rank = score;
        } else if score == rank {
            // Conflicting claims must not depend on HashMap iteration order.
            best = None;
        }
    }
    best
}

impl RadioManager {
    const MAX_RECENT_DJ: usize = 32;

    /// Discover all radio broadcast stations from `esm.radio_transmitters` / `esm.talking_activators`
    /// and link them to their radio `QUST` + resolved on-disk song tracks from `available_tracks`.
    pub fn from_esm(esm: &EsmIndex, available_tracks: &[PathBuf]) -> Self {
        let mut by_stem: HashMap<String, PathBuf> = HashMap::new();
        for p in available_tracks {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                let low = stem.to_ascii_lowercase();
                let is_mono = low.ends_with("_mono");
                let base_stem = low.strip_suffix("_mono").unwrap_or(&low).to_string();
                by_stem
                    .entry(low)
                    .or_insert_with(|| p.clone());
                if is_mono || !by_stem.contains_key(&base_stem) {
                    by_stem.insert(base_stem, p.clone());
                }
            }
        }

        // Index radio-type INFOs (dialogue_type == 7) by quest_id -> (song SOUN ids, dj info count)
        let dlg = esm.dialogue();
        let mut quest_songs: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut quest_dj_count: HashMap<u32, usize> = HashMap::new();
        for info in &dlg.infos {
            let is_radio_topic = dlg
                .topics
                .get(&info.dial_id)
                .map(|t| t.dialogue_type == 7)
                .unwrap_or(false);
            if !is_radio_topic || info.quest_id == 0 {
                continue;
            }
            if let Some(sid) = info.response_sound_id {
                let list = quest_songs.entry(info.quest_id).or_default();
                if !list.contains(&sid) {
                    list.push(sid);
                }
            } else if info.responses.first().and_then(|text| radio_dj_text(text)).is_some() {
                *quest_dj_count.entry(info.quest_id).or_insert(0) += 1;
            }
        }

        let radio_quests: Vec<_> = esm
            .quests
            .values()
            .filter(|q| {
                quest_songs.contains_key(&q.form_id) || quest_dj_count.contains_key(&q.form_id)
            })
            .collect();

        // Group transmitters by base_id
        let mut grouped: HashMap<u32, Vec<RadioTransmitter>> = HashMap::new();
        for tx in &esm.radio_transmitters {
            grouped.entry(tx.base_id).or_default().push(tx.clone());
        }

        // Fallback for older packs lacking `radio_transmitters`: seed from `talking_activators`
        if grouped.is_empty() {
            for (&fid, tact) in &esm.talking_activators {
                let low = tact.edid.to_ascii_lowercase();
                if low.contains("radio") && !tact.name.is_empty() {
                    grouped.entry(fid).or_default().push(RadioTransmitter {
                        refr_id: fid,
                        base_id: fid,
                        world_or_cell_id: 0,
                        pos: [0.0; 3],
                        radius: 0.0,
                        broadcast_type: 1,
                        static_pct: 0.0,
                        name: tact.name.clone(),
                        voice_type_id: tact.voice_type_id,
                        initially_disabled: false,
                    });
                }
            }
        }

        let mut stations = Vec::new();
        for (base_id, txs) in grouped {
            let tact = esm.talking_activators.get(&base_id);
            let edid = tact
                .map(|t| t.edid.clone())
                .or_else(|| esm.base_objects.get(&base_id).map(|b| b.edid.clone()))
                .unwrap_or_default();
            let name = tact
                .map(|t| t.name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| txs.first().map(|t| t.name.clone()).filter(|n| !n.is_empty()))
                .unwrap_or_else(|| edid.clone());
            if name.trim().is_empty() {
                continue;
            }
            let voice_type_id = tact
                .and_then(|t| t.voice_type_id)
                .or_else(|| txs.first().and_then(|t| t.voice_type_id));
            let voice_type_edid = voice_type_id.and_then(|vid| esm.voice_types.get(&vid).cloned());

            let matched = station_quest(base_id, &edid, &radio_quests);
            let quest_id = matched.map(|q| q.form_id);
            let quest_edid = matched.map(|q| q.edid.clone()).unwrap_or_default();
            let dj_info_count = quest_id
                .and_then(|qid| quest_dj_count.get(&qid).copied())
                .unwrap_or(0);

            let mut tracks = Vec::new();
            let mut seen_paths = std::collections::HashSet::new();
            if let Some(qid) = quest_id {
                if let Some(sids) = quest_songs.get(&qid) {
                    for &sid in sids {
                        if let Some(soun) = esm.sounds.get(&sid) {
                            let fname = soun.filename.replace('\\', "/");
                            if let Some(stem) = Path::new(&fname)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .map(str::to_ascii_lowercase)
                            {
                                let mono_key = format!("{stem}_mono");
                                let resolved = by_stem
                                    .get(&mono_key)
                                    .or_else(|| by_stem.get(&stem));
                                if let Some(p) = resolved {
                                    if seen_paths.insert(p.clone()) {
                                        tracks.push(p.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Skip internal-only PA speakers lacking radio keywords, songs, and DJ lines.
            let name_low = name.to_ascii_lowercase();
            let edid_low = edid.to_ascii_lowercase();
            let is_radio_named = name_low.contains("radio")
                || name_low.contains("broadcast")
                || name_low.contains("beacon")
                || name_low.contains("电台")
                || name_low.contains("广播")
                || edid_low.contains("radio");
            if !is_radio_named && tracks.is_empty() && dj_info_count == 0 {
                continue;
            }
            // Exclude purely interior lounge loops with zero songs on disk and zero DJ unless explicitly radio-named with Everywhere broadcast
            let has_global_or_radius = txs
                .iter()
                .any(|t| t.broadcast_type == 0 || t.broadcast_type == 1 || t.broadcast_type == 2);
            if !has_global_or_radius && tracks.is_empty() && dj_info_count == 0 {
                continue;
            }

            stations.push(RadioStationInfo {
                base_id,
                edid,
                name,
                voice_type_id,
                voice_type_edid,
                quest_id,
                quest_edid,
                transmitters: txs,
                tracks,
                dj_info_count,
            });
        }

        // Sort so full music/DJ wasteland stations come first deterministically.
        stations.sort_by(|a, b| {
            let a_score = (usize::from(a.dj_info_count > 0) * 1000)
                + a.tracks.len() * 10
                + usize::from(a.quest_id.is_some()) * 50;
            let b_score = (usize::from(b.dj_info_count > 0) * 1000)
                + b.tracks.len() * 10
                + usize::from(b.quest_id.is_some()) * 50;
            b_score
                .cmp(&a_score)
                .then_with(|| a.base_id.cmp(&b.base_id))
        });

        Self {
            stations,
            fallback_tracks: available_tracks.to_vec(),
            track_cursor: HashMap::new(),
            recent_dj_infos: VecDeque::with_capacity(Self::MAX_RECENT_DJ),
            dj_rng: 0xD1B5_4A32_D192_ED03,
            songs_since_dj: 0,
        }
    }

    pub fn all_stations(&self) -> &[RadioStationInfo] {
        &self.stations
    }

    pub fn station(&self, base_id: u32) -> Option<&RadioStationInfo> {
        self.stations.iter().find(|s| s.base_id == base_id)
    }

    /// Resolve a `PipBoyRadio` script command target (by ref ID, base ID, EDID, or display name).
    pub fn resolve_station_id(&self, ref_or_base: Option<u32>, query: &str) -> Option<u32> {
        if let Some(id) = ref_or_base {
            if let Some(st) = self
                .stations
                .iter()
                .find(|s| s.base_id == id || s.transmitters.iter().any(|t| t.refr_id == id))
            {
                return Some(st.base_id);
            }
        }
        let q = query.trim().to_ascii_lowercase();
        if !q.is_empty() && q != "1" && q != "on" {
            if let Some(st) = self.stations.iter().find(|s| {
                s.edid.eq_ignore_ascii_case(&q)
                    || s.name.eq_ignore_ascii_case(&q)
                    || s.edid.to_ascii_lowercase().contains(&q)
                    || s.name.to_ascii_lowercase().contains(&q)
                    || s.quest_edid.eq_ignore_ascii_case(&q)
            }) {
                return Some(st.base_id);
            }
        }
        self.stations.first().map(|s| s.base_id)
    }

    /// True if `station` is currently broadcasting and reachable from `player_pos` in `world_or_cell_id`.
    pub fn is_station_receivable(
        &self,
        station: &RadioStationInfo,
        esm: &EsmIndex,
        rpg: &RpgState,
        world_or_cell_id: Option<u32>,
        player_pos: [f32; 3],
    ) -> bool {
        if let Some(&explicit) = rpg.broadcast_states.get(&station.base_id) {
            if !explicit {
                return false;
            }
        }
        for tx in &station.transmitters {
            let ref_override = rpg.broadcast_states.get(&tx.refr_id).copied();
            let base_override = rpg.broadcast_states.get(&tx.base_id).copied();
            let enabled = match ref_override.or(base_override) {
                Some(v) => v,
                None => esm.is_ref_enabled_with_overrides(
                    tx.refr_id,
                    &rpg.enabled_refs,
                    &rpg.disabled_refs,
                ),
            };
            if !enabled {
                continue;
            }
            let in_range = match tx.broadcast_type {
                1 => true, // Everywhere
                0 => {
                    // Radius (when radius <= 0, treat as everywhere)
                    if tx.radius <= 0.0 {
                        true
                    } else {
                        let dx = player_pos[0] - tx.pos[0];
                        let dy = player_pos[1] - tx.pos[1];
                        let dz = player_pos[2] - tx.pos[2];
                        (dx * dx + dy * dy + dz * dz).sqrt() <= tx.radius
                    }
                }
                2 | 3 => true, // Worldspace / Linked Interiors
                4 => world_or_cell_id
                    .map(|cid| cid == tx.world_or_cell_id)
                    .unwrap_or(false),
                _ => true,
            };
            if in_range {
                return true;
            }
        }
        false
    }

    /// Return all stations currently receivable at `(world_or_cell_id, player_pos)`.
    pub fn available_stations(
        &self,
        esm: &EsmIndex,
        rpg: &RpgState,
        world_or_cell_id: Option<u32>,
        player_pos: [f32; 3],
    ) -> Vec<&RadioStationInfo> {
        self.stations
            .iter()
            .filter(|s| self.is_station_receivable(s, esm, rpg, world_or_cell_id, player_pos))
            .collect()
    }

    /// Return playable track list for `station_base_id` (falling back to discovered `radionv` tracks
    /// when a station has no resolved song files on disk, e.g. compact packs).
    pub fn tracks_for_station(&self, station_base_id: u32) -> &[PathBuf] {
        if let Some(st) = self.station(station_base_id) {
            if !st.tracks.is_empty() {
                return &st.tracks;
            }
        }
        &self.fallback_tracks
    }

    /// Advance and return the next track path for `station_base_id`.
    pub fn next_track_for_station(&mut self, station_base_id: u32) -> Option<PathBuf> {
        let len = self.tracks_for_station(station_base_id).len();
        if len == 0 {
            return None;
        }
        let cursor = self.track_cursor.entry(station_base_id).or_insert(0);
        let idx = *cursor % len;
        *cursor = (*cursor + 1) % len;
        self.songs_since_dj = self.songs_since_dj.wrapping_add(1);
        self.tracks_for_station(station_base_id).get(idx).cloned()
    }

    pub fn songs_since_dj(&self) -> u32 {
        self.songs_since_dj
    }

    pub fn reset_dj_counter(&mut self) {
        self.songs_since_dj = 0;
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = self.dj_rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.dj_rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Pick an eligible DJ commentary / quest-reactive news `INFO` line for `station_base_id`
    /// evaluating live `CTDA` conditions against `rpg` and avoiding recently played `INFO` IDs.
    pub fn select_dj_line(
        &mut self,
        station_base_id: u32,
        esm: &EsmIndex,
        rpg: &RpgState,
        current_cell_id: Option<u32>,
    ) -> Option<RadioDjLine> {
        let st = self.station(station_base_id)?;
        let quest_id = st.quest_id?;
        let vt_edid = st.voice_type_edid.clone()?;
        // Skip stations with generic placeholder voice types and no DJ lines
        if st.dj_info_count == 0 {
            return None;
        }
        // The subject is the transmitting TACT. Its voice type can be shared
        // with a creature or a person and does not change the subject's type.
        let mut ctx = rpg.build_condition_context_for_actor(
            esm, st.base_id, None, false, current_cell_id,
        );
        ctx.speaker_voice_type_id = st.voice_type_id;
        let dlg = esm.dialogue();
        let mut news_pool: Vec<RadioDjLine> = Vec::new();
        let mut chatter_pool: Vec<RadioDjLine> = Vec::new();

        for info in &dlg.infos {
            if info.quest_id != quest_id || info.response_sound_id.is_some() {
                continue;
            }
            if self.recent_dj_infos.contains(&info.form_id) {
                continue;
            }
            let Some(topic) = dlg.topics.get(&info.dial_id) else {
                continue;
            };
            if topic.dialogue_type != 7 {
                continue;
            }
            let Some(text) = info.responses.first().and_then(|text| radio_dj_text(text)) else {
                continue;
            };
            // Evaluate CTDAs strictly for quest-stage/global/faction conditions (`unknown_default = false`
            // for conditioned news so uncompleted-quest spoilers never leak!).
            let has_quest_cond = info.conditions.iter().any(|c| {
                matches!(c.func_id, 56 | 58 | 59 | 60 | 74 | 84 | 312 | 313 | 474 | 540)
            });
            let ok = if info.conditions.is_empty() {
                true
            } else {
                eval_conditions_with_esm(&info.conditions, &ctx, esm)
            };
            if !ok {
                continue;
            }
            let rnum = info
                .response_numbers
                .first()
                .copied()
                .filter(|&n| n > 0)
                .unwrap_or(1);
            let line = RadioDjLine {
                info_id: info.form_id,
                response_num: rnum,
                voice_type_edid: vt_edid.clone(),
                quest_edid: st.quest_edid.clone(),
                topic_edid: topic.edid.clone(),
                text,
                is_news: has_quest_cond,
            };
            if has_quest_cond {
                news_pool.push(line);
            } else {
                chatter_pool.push(line);
            }
        }

        // Prefer quest-reactive news ~60% of the time when eligible news exists!
        let r = self.next_rand() as usize;
        let pick_news = !news_pool.is_empty() && (chatter_pool.is_empty() || (r % 5) < 3);
        let pool = if pick_news { &news_pool } else { &chatter_pool };
        if pool.is_empty() {
            return None;
        }
        let chosen = pool[(r / 5) % pool.len()].clone();
        if self.recent_dj_infos.len() >= Self::MAX_RECENT_DJ {
            self.recent_dj_infos.pop_front();
        }
        self.recent_dj_infos.push_back(chosen.info_id);
        self.songs_since_dj = 0;
        Some(chosen)
    }

    pub fn clear_recent_dj(&mut self) {
        self.recent_dj_infos.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radio_quest(
        id: u32,
        edid: &str,
        conditions: Vec<openbryo_formats::esm::Condition>,
    ) -> QuestRecord {
        QuestRecord {
            form_id: id,
            edid: edid.into(),
            full_name: String::new(),
            flags: 0,
            priority: 0,
            script_id: None,
            conditions,
            stages: vec![],
            objectives: vec![],
        }
    }

    #[test]
    fn exact_subject_guard_wins_over_names_and_ties_are_not_guessed() {
        use openbryo_formats::esm::Condition;
        let guard = Condition {
            operator: 0,
            comp_val: 1.0,
            func_id: CTDA_GET_IS_ID,
            param1: 0x0200_0123,
            param2: 0,
            run_on: 0,
            reference: 0,
        };
        let station = guard.param1;
        let owner = radio_quest(10, "UnrelatedName", vec![guard]);
        let named = radio_quest(11, "Relay", vec![]);
        let conflict = radio_quest(12, "RelayQuest", vec![guard]);
        for quests in [[&owner, &named], [&named, &owner]] {
            assert_eq!(
                station_quest(station, "RelayTA", &quests).unwrap().form_id,
                10
            );
        }
        assert!(station_quest(station, "RelayTA", &[&owner, &named, &conflict]).is_none());
        assert_eq!(station_quest(station, "", &[&owner]).unwrap().form_id, 10);
        assert!(station_quest(0x123, "UnrelatedName", &[&owner]).is_none());
        for conditions in [
            vec![Condition { run_on: 1, ..guard }],
            vec![Condition {
                run_on: 2,
                reference: station,
                ..guard
            }],
            vec![Condition {
                operator: 2,
                ..guard
            }],
            vec![Condition {
                operator: 4,
                ..guard
            }],
            vec![Condition {
                operator: 32,
                ..guard
            }],
            vec![Condition {
                comp_val: 0.0,
                ..guard
            }],
            vec![
                Condition {
                    operator: 1,
                    ..guard
                },
                guard,
            ],
            vec![
                guard,
                Condition {
                    param1: station + 1,
                    ..guard
                },
            ],
        ] {
            let bad = radio_quest(13, "Relay", conditions);
            assert!(station_quest(station, "RelayTA", &[&bad]).is_none());
        }
    }

    #[test]
    fn radio_directions_can_precede_a_real_spoken_line() {
        assert_eq!(radio_dj_text("{quiet} Signal").as_deref(), Some("Signal"));
        assert_eq!(radio_dj_text("｛低声｝好").as_deref(), Some("好"));
        assert_eq!(radio_dj_text("{quiet}  "), None);
        assert_eq!(radio_dj_text("{direction} <cue>"), None);
    }

    #[test]
    fn legacy_radio_aliases_require_an_exact_unambiguous_editor_id() {
        let a = radio_quest(10, "RelayQuest", vec![]);
        let b = radio_quest(11, "RelayQst", vec![]);
        assert_eq!(station_quest(90, "relayTA", &[&a]).unwrap().form_id, 10);
        assert!(station_quest(90, "RelayRef", &[&a, &b]).is_none());
        assert!(station_quest(90, "Rel", &[&a]).is_none());
        assert!(station_quest(90, "", &[&a]).is_none());
    }

    fn sample_catalog() -> MusicCatalog {
        MusicCatalog::from_rel_paths(
            Path::new("/game/Data"),
            [
                "Special/MainTitle.mp3",
                "BTTL/Good1/mus_BTTL_Lp_Good1_Rural_Perc.mp3",
                "BTTL/Good1/mus_BTTL_Lp_Good1_Rural_Full.mp3",
                "BTTL/Evil1/mus_BTTL_Lp_Evil1_Rural_Full.mp3",
                "BTTL/Good1/mus_BTTL_Lp_Good1_City_Full.mp3",
                "DNGN/Dungeon1/mus_DNGN_One_1Low.mp3",
                "DNGN/Dungeon1/mus_DNGN_One_3High.mp3",
                "LOC/DesertSettlement/mus_LOC_DesSttl_Day_1Low.mp3",
                "LOC/DesertSettlement/mus_LOC_DesSttl_Night_1Low.mp3",
                "LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3",
                "LOC/DesertExploration/mus_LOC_DesExpl_Night_1Low.mp3",
                "LOC/CorporateRuins/mus_LOC_CorpRuins_Day_3High.mp3",
                "SCR/mus_SCR_GoodspringsStinger.mp3",
            ],
        )
    }

    #[test]
    fn priority_stack_cooldown_day_night_radio_and_ducking() {
        let mut dir = MusicDirector::new(sample_catalog());
        let mut ctx = MusicContext {
            in_title: true,
            game_hour: 12.0,
            ..Default::default()
        };
        let d_title = dir.update(0.1, &ctx, None);
        assert_eq!(d_title.category, MusicCategory::Title);
        assert!(d_title.track.unwrap().ends_with("MainTitle.mp3"));

        // Town Day vs Night
        ctx.in_title = false;
        ctx.is_settlement = true;
        ctx.game_hour = 13.0;
        let d_day = dir.update(0.1, &ctx, None);
        assert_eq!(d_day.category, MusicCategory::ExploreTown);
        assert!(d_day.track.as_ref().unwrap().to_string_lossy().contains("Day"));

        ctx.game_hour = 23.0;
        let d_night = dir.update(0.1, &ctx, None);
        assert!(d_night.track.as_ref().unwrap().to_string_lossy().contains("Night"));

        // Combat intensity scaling 1 -> 2 -> 3
        ctx.any_hostile_in_combat = true;
        ctx.hostile_count = 1;
        ctx.hostile_total_hp = 80.0;
        let c1 = dir.update(0.1, &ctx, None);
        assert_eq!(c1.category, MusicCategory::Combat { intensity: 1 });

        ctx.hostile_count = 5;
        ctx.hostile_total_hp = 650.0;
        let c3 = dir.update(0.1, &ctx, None);
        assert_eq!(c3.category, MusicCategory::Combat { intensity: 3 });
        assert_ne!(c1.track, c3.track);

        // 6-second post-combat cooldown hysteresis
        ctx.any_hostile_in_combat = false;
        let mid_cd = dir.update(1.0, &ctx, None);
        assert_eq!(mid_cd.category, MusicCategory::Combat { intensity: 3 });
        assert!(mid_cd.combat_cooldown_remaining > 4.5);
        for _ in 0..6 {
            dir.update(1.0, &ctx, None);
        }
        let after_cd = dir.update(0.1, &ctx, None);
        assert_eq!(after_cd.category, MusicCategory::ExploreTown);

        // Radio active mutes ambient
        ctx.radio_active = true;
        let d_radio = dir.update(0.1, &ctx, None);
        assert_eq!(d_radio.category, MusicCategory::Radio);
        assert!(d_radio.mute_ambient);
        assert_eq!(d_radio.duck_multiplier, 0.0);
        assert!(d_radio.track.is_none());
        ctx.radio_active = false;

        // Dialogue ducking converges to ~0.35
        ctx.voice_playing = true;
        let mut d_duck = dir.update(0.1, &ctx, None);
        for _ in 0..15 {
            d_duck = dir.update(0.05, &ctx, None);
        }
        assert!(
            (d_duck.duck_multiplier - DIALOGUE_MUSIC_DUCK).abs() < 0.05,
            "duck={}",
            d_duck.duck_multiplier
        );
        ctx.voice_playing = false;

        // Scripted PlayMusic override pops cleanly when finished
        assert!(dir.push_script_music("scr\\mus_scr_goodspringsstinger.mp3", None, 5.0));
        let d_scr = dir.update(0.1, &ctx, None);
        assert_eq!(d_scr.category, MusicCategory::ScriptOverride);
        ctx.track_finished = true;
        let d_pop = dir.update(0.1, &ctx, None);
        assert_ne!(d_pop.category, MusicCategory::ScriptOverride);
    }

    #[test]
    fn empty_catalog_degrades_gracefully() {
        let mut dir = MusicDirector::new(MusicCatalog::default());
        let ctx = MusicContext {
            game_hour: 10.0,
            is_settlement: true,
            ..Default::default()
        };
        let d = dir.update(0.1, &ctx, None);
        assert!(d.track.is_none());
    }
}
