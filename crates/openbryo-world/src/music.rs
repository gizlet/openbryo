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

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use openbryo_formats::esm::EsmIndex;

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
        let Some(music_root) = find_dir_ci(data_dir, "Music") else {
            return Self::default();
        };
        let mut pairs = Vec::new();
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
                    if is_audio {
                        pairs.push((p, rel));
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
                self.catalog
                    .pick_battle(intensity, ctx.is_urban, self.rotation_seed)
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

#[cfg(test)]
mod tests {
    use super::*;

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
