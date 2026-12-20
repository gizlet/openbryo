//! Game Front-End state machines & asset pickers:
//! Main Title Screen, 5-Slide Opening Story Intro, Fallout `LSCR` Loading Screen selector,
//! Multi-Slot Save/Load controller, Settings controller, and Death Screen controller.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_gfx::hud::{
    DeathAction, DeathUiState, EndingAction, EndingUiState, IntroCinematicUiState, LoadingUiState,
    MainMenuAction, MainMenuUiState, SaveLoadMode, SaveLoadUiState, SaveSlotUiRow, SettingsRow,
    SettingsUiState,
};
use openbryo_gfx::i18n::UiLang;
use openbryo_pack::obtex::TexturePack;
use openbryo_pack::obvid::{ObvidAudioKind, ObvidReader};
use openbryo_world::save::{
    format_play_time, SaveManager, SaveSlotId, SaveSlotSummary, UserSettings,
};

pub const MAIN_BACKDROP_PRIMARY: &str = "textures\\interface\\main\\main_background.dds";
pub const MAIN_BACKDROP_FALLBACK: &str = "textures\\interface\\loading\\loading_desktop01.dds";

pub const LOADING_BACKDROPS: &[&str] = &[
    "textures\\interface\\loading\\loading_desktop01.dds",
    "textures\\interface\\loading\\loading_desktop02.dds",
    "textures\\interface\\loading\\loading_desktop03.dds",
    "textures\\interface\\loading\\loading_desktop04.dds",
    "textures\\interface\\loading\\loading_desktop05.dds",
    "textures\\interface\\loading\\loading_desktop06.dds",
];

#[derive(Clone, Copy, Debug)]
pub struct IntroSlideDef {
    pub artwork: &'static str,
    pub title_en: &'static str,
    pub body_en: &'static str,
    pub title_zh: &'static str,
    pub body_zh: &'static str,
}

pub const INTRO_SLIDES: [IntroSlideDef; 5] = [
    IntroSlideDef {
        artwork: "textures\\interface\\loading\\loading_desktop01.dds",
        title_en: "War... War never changes.",
        body_en: "In 2077, nuclear fire erased the old world in two hours. Amid the ashes, only the Mojave Desert and the neon skyline of New Vegas endured.",
        title_zh: "战争……战争从未改变。",
        body_zh: "2077 年的核战在两小时内摧毁了旧世界，唯有莫哈韦沙漠与新维加斯在废墟中依然闪烁着霓虹。",
    },
    IntroSlideDef {
        artwork: "textures\\interface\\loading\\loading_desktop02.dds",
        title_en: "A Mojave Powder Keg",
        body_en: "The New California Republic (NCR), Caesar's Legion, and the enigmatic Mr. House stand locked in a tense struggle for Hoover Dam.",
        title_zh: "莫哈韦的权力博弈",
        body_zh: "新加州共和国（NCR）、凯撒军团与神秘的豪斯先生正围绕胡佛大坝剑拔弩张，大战一触即发。",
    },
    IntroSlideDef {
        artwork: "textures\\interface\\loading\\loading_desktop03.dds",
        title_en: "Courier Six & The Platinum Chip",
        body_en: "You are a Mojave Express courier, hired to carry a mysterious package — the Platinum Chip — safely across the wasteland to the Strip.",
        title_zh: "六号信使与白金筹码",
        body_zh: "你是一名莫哈韦快递信使，受雇穿越危机四伏的废土，护送一枚神秘的「白金筹码」前往新维加斯大道。",
    },
    IntroSlideDef {
        artwork: "textures\\interface\\loading\\loading_desktop04.dds",
        title_en: "Ambush at Goodsprings Cemetery",
        body_en: "Along the road, a checkered-suit stranger and the Great Khans ambushed you, took the chip, shot you in the head, and left you in a shallow grave.",
        title_zh: "清泉镇墓地的伏击",
        body_zh: "途中，一名穿格子西装的男子与大汗帮劫杀了你，夺走筹码，一枪击中你的头部并将你埋进浅坑。",
    },
    IntroSlideDef {
        artwork: "textures\\interface\\loading\\loading_desktop05.dds",
        title_en: "Back From the Grave",
        body_en: "A friendly Securitron named Victor dug you out and carried you to Doc Mitchell's clinic in Goodsprings... Your Mojave journey begins now.",
        title_zh: "大难不死",
        body_zh: "友善的保安机器人「维克多」将你挖了出来，送到了清泉镇米切尔医生的诊室里……你的莫哈韦传奇就此开始。",
    },
];

pub const BILINGUAL_GAMEPLAY_TIPS: &[(&str, &str)] = &[
    (
        "Tip: Press [B / Tab] to open your Pip-Boy and tune into Mojave Music Radio, or press [R1 / V] to enter V.A.T.S. and aim for weak points.",
        "提示：按 [B / Tab] 打开哔哔小子调台收听莫哈韦音乐电台，按 [R1 / V] 进入 V.A.T.S. 瞄准弱点。",
    ),
    (
        "Tip: Press [D-Pad Up / 3] to inject a Stimpak quickly, and [D-Pad Left/Right] to switch equipped weapons on the fly.",
        "提示：按 [十字键 上 / 3] 快速使用治疗针回血，按 [十字键 左/右] 快速切换当前武器。",
    ),
    (
        "Tip: Tap [X / R] to reload your magazine, or hold [X / R] to holster and draw your weapon. Press [Start / Esc] to save or adjust settings.",
        "提示：短按 [X / R] 装填弹药，长按 [X / R] 收枪或拔枪；按 [Start / Esc] 可随时多槽位存档或调整设置。",
    ),
    (
        "Tip: Use the Vit-o-matic Vigor Tester in Doc Mitchell's Clinic to customize your S.P.E.C.I.A.L. stats and 3 Tag Skills for dialogue checks.",
        "提示：在米切尔医生诊室使用活力测试机分配 S.P.E.C.I.A.L. 属性与 3 项专长技能，可在废土对话中解锁技能检定。",
    ),
];

/// Origin menu to return to when backing out of `SaveLoad` or `Settings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayOrigin {
    MainMenu,
    Pause,
    Death,
    Ending,
}

pub fn has_texture_available(path: &str, vfs: &Vfs, tex_pack: Option<&TexturePack>) -> bool {
    let norm = openbryo_formats::normalize_vfs_path(path);
    if let Some(tp) = tex_pack {
        if tp.get_meta(&norm).is_some() {
            return true;
        }
    }
    vfs.exists(&norm)
}

pub fn resolve_main_backdrop_path(vfs: &Vfs, tex_pack: Option<&TexturePack>) -> &'static str {
    if has_texture_available(MAIN_BACKDROP_PRIMARY, vfs, tex_pack) {
        MAIN_BACKDROP_PRIMARY
    } else {
        MAIN_BACKDROP_FALLBACK
    }
}

/// Case-insensitive lookup for `Data/Music/Special/<filename>` (`MainTitle.mp3`, `mus_endgameslideshow.mp3`).
pub fn find_special_music_mp3(data_dir: &Path, filename: &str) -> Option<PathBuf> {
    find_special_music_mp3_in_roots(&[data_dir], filename)
}

/// Case-insensitive lookup for `Music/Special/<filename>` across multiple data roots
/// (primary `Data/` plus split-mount `.gzla` shard directories).
pub fn find_special_music_mp3_in_roots<P: AsRef<Path>>(
    roots: &[P],
    filename: &str,
) -> Option<PathBuf> {
    for root in roots {
        let data_dir = root.as_ref();
        let direct = data_dir.join("Music/Special").join(filename);
        if direct.is_file() {
            return Some(direct);
        }
        let Some(music_dir) = find_dir_ci(data_dir, "Music/Special") else {
            continue;
        };
        if let Some(found) = std::fs::read_dir(&music_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.eq_ignore_ascii_case(filename))
                        .unwrap_or(false)
            })
        {
            return Some(found);
        }
    }
    None
}

fn find_dir_ci(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() {
            continue;
        }
        let direct = cur.join(seg);
        if direct.is_dir() {
            cur = direct;
            continue;
        }
        cur = std::fs::read_dir(&cur)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.eq_ignore_ascii_case(seg))
                        .unwrap_or(false)
            })?;
    }
    Some(cur)
}

pub fn summary_to_ui_row(s: &SaveSlotSummary, lang: UiLang) -> SaveSlotUiRow {
    SaveSlotUiRow {
        slot_label: match lang {
            UiLang::En => s.slot.label_en().to_string(),
            UiLang::Zh => s.slot.label_zh().to_string(),
        },
        occupied: s.occupied,
        writable: s.slot.is_manual_writable() && !s.is_unreadable(),
        courier_name: s.courier_name.clone(),
        traits: s.traits.clone(),
        location_name: if s.is_unreadable() {
            lang.pick("Unreadable save", "存档无法读取").into()
        } else {
            localized_location_name(&s.location_name, lang)
        },
        quest_title: localized_quest_title(&s.quest_title, lang),
        level: s.level,
        hp: s.hp,
        max_hp: s.max_hp,
        caps: s.caps,
        play_time_str: format_play_time(s.play_time_secs),
        timestamp_str: s.timestamp_str.clone(),
    }
}

pub fn localized_quest_title(raw: &str, lang: UiLang) -> String {
    if !lang.is_zh() || openbryo_world::identity::has_non_ascii(raw) {
        return raw.to_string();
    }
    let low = raw.to_ascii_lowercase();
    if low.contains("ghost town gunfight") {
        "鬼镇枪战 (Ghost Town Gunfight)".to_string()
    } else if low.contains("campfire") {
        "篝火求生 (By a Campfire on the Trail)".to_string()
    } else if low.contains("back in the saddle") {
        "重整旗鼓 (Back in the Saddle)".to_string()
    } else if low.contains("kick in the head") {
        "当头一棒 (Ain't That a Kick in the Head)".to_string()
    } else if low.contains("went that-a-way") {
        "莫哈韦之旅 (They Went That-a-Way)".to_string()
    } else if low.contains("explore") {
        "莫哈韦自由探索".to_string()
    } else {
        raw.to_string()
    }
}

pub fn localized_location_name(raw: &str, lang: UiLang) -> String {
    if !lang.is_zh() || openbryo_world::identity::has_non_ascii(raw) {
        return raw.to_string();
    }
    let low = raw.to_ascii_lowercase();
    if low.contains("doc mitchell") || low.contains("gsdocmitchellhouse") {
        "米切尔医生的家 (Doc Mitchell's House)".to_string()
    } else if low.contains("prospector saloon") || low.contains("gsprospectorsaloon") {
        "探矿者酒馆 (Prospector Saloon)".to_string()
    } else if low.contains("general store") || low.contains("gsgeneralstore") {
        "清泉镇杂货铺 (Goodsprings General Store)".to_string()
    } else if low.contains("gas station") || low.contains("gsgasstation") {
        "清泉加油站 (Goodsprings Gas Station)".to_string()
    } else if low.contains("schoolhouse") || low.contains("gsschoolhouse") {
        "清泉小学 (Goodsprings Schoolhouse)".to_string()
    } else if low.contains("victor") || low.contains("gsshackvictor") {
        "维克多的小屋 (Victor's Shack)".to_string()
    } else if low.contains("goodsprings source") || low == "-16,-5" {
        "清泉镇水源地 (Goodsprings Source)".to_string()
    } else if low == "goodsprings" || low.contains("goodsprings") {
        "清泉镇 (Goodsprings)".to_string()
    } else {
        raw.to_string()
    }
}

#[derive(Clone, Debug)]
pub struct MainMenuState {
    pub items: Vec<MainMenuAction>,
    pub selected: usize,
    pub latest_save: Option<SaveSlotSummary>,
    pub status: String,
}

impl MainMenuState {
    pub fn open(save_dir: &Path) -> Self {
        let mut s = Self {
            items: Vec::new(),
            selected: 0,
            latest_save: None,
            status: String::new(),
        };
        s.refresh(save_dir);
        s
    }

    pub fn refresh(&mut self, save_dir: &Path) {
        self.latest_save = SaveManager::latest_slot(save_dir);
        let mut items = Vec::with_capacity(5);
        if self.latest_save.is_some() {
            items.push(MainMenuAction::Continue);
        }
        items.push(MainMenuAction::NewGame);
        items.push(MainMenuAction::LoadGame);
        items.push(MainMenuAction::Settings);
        items.push(MainMenuAction::Quit);
        self.items = items;
        if self.selected >= self.items.len() {
            self.selected = 0;
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.items.is_empty() {
            return;
        }
        let n = self.items.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
        self.status.clear();
    }

    pub fn current_action(&self) -> MainMenuAction {
        self.items
            .get(self.selected)
            .copied()
            .unwrap_or(MainMenuAction::NewGame)
    }

    pub fn to_ui(&self, lang: UiLang) -> MainMenuUiState {
        MainMenuUiState {
            items: self.items.clone(),
            selected: self.selected,
            latest_save: self.latest_save.as_ref().map(|s| summary_to_ui_row(s, lang)),
            status_line: self.status.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct IntroCinematicState {
    pub slide_idx: usize,
    pub slide_elapsed: f32,
    pub total_elapsed: f32,
    pub finished: bool,
}

impl IntroCinematicState {
    pub const SLIDE_DURATION_SECS: f32 = 7.0;
    pub const FADE_SECS: f32 = 0.55;

    pub fn new() -> Self {
        Self {
            slide_idx: 0,
            slide_elapsed: 0.0,
            total_elapsed: 0.0,
            finished: false,
        }
    }

    pub fn at_slide(idx: usize) -> Self {
        Self {
            slide_idx: idx.min(INTRO_SLIDES.len() - 1),
            slide_elapsed: 1.8,
            total_elapsed: 1.8,
            finished: false,
        }
    }

    /// Advance cinematic clock by `dt`; returns `true` once all 5 slides complete.
    pub fn tick(&mut self, dt: f32) -> bool {
        if self.finished {
            return true;
        }
        self.slide_elapsed += dt;
        self.total_elapsed += dt;
        if self.slide_elapsed >= Self::SLIDE_DURATION_SECS {
            self.advance_slide();
        }
        self.finished
    }

    /// Immediately jump to next slide (or complete on the last slide). Returns `true` if finished.
    pub fn advance_slide(&mut self) -> bool {
        if self.slide_idx + 1 >= INTRO_SLIDES.len() {
            self.finished = true;
            return true;
        }
        self.slide_idx += 1;
        self.slide_elapsed = 0.0;
        false
    }

    pub fn skip(&mut self) {
        self.finished = true;
    }

    pub fn current_artwork(&self) -> &'static str {
        INTRO_SLIDES
            .get(self.slide_idx)
            .map(|s| s.artwork)
            .unwrap_or(MAIN_BACKDROP_FALLBACK)
    }

    pub fn fade_alpha(&self) -> f32 {
        if self.slide_elapsed < Self::FADE_SECS {
            1.0 - (self.slide_elapsed / Self::FADE_SECS).clamp(0.0, 1.0)
        } else if self.slide_elapsed > Self::SLIDE_DURATION_SECS - Self::FADE_SECS {
            ((self.slide_elapsed - (Self::SLIDE_DURATION_SECS - Self::FADE_SECS)) / Self::FADE_SECS)
                .clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn to_ui(&self, lang: UiLang) -> IntroCinematicUiState {
        let def = INTRO_SLIDES
            .get(self.slide_idx)
            .copied()
            .unwrap_or(INTRO_SLIDES[0]);
        IntroCinematicUiState {
            slide_idx: self.slide_idx,
            slide_count: INTRO_SLIDES.len(),
            title: match lang {
                UiLang::En => def.title_en.to_string(),
                UiLang::Zh => def.title_zh.to_string(),
            },
            body: match lang {
                UiLang::En => def.body_en.to_string(),
                UiLang::Zh => def.body_zh.to_string(),
            },
            slide_progress: (self.slide_elapsed / Self::SLIDE_DURATION_SECS).clamp(0.0, 1.0),
            fade_alpha: self.fade_alpha(),
            is_video_mode: false,
            interruptible: true,
            title_label: String::new(),
            skip_label_override: None,
            subtitle: None,
        }
    }
}

/// Parse a SubRip (`.srt`) subtitle file into `(start_secs, end_secs, text)` tuples.
pub fn parse_srt(text: &str) -> Vec<(f32, f32, String)> {
    fn parse_ts(raw: &str) -> Option<f32> {
        let s = raw.trim().replace(',', ".");
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() != 3 {
            return None;
        }
        let h: f32 = parts[0].trim().parse().ok()?;
        let m: f32 = parts[1].trim().parse().ok()?;
        let sec: f32 = parts[2].trim().parse().ok()?;
        Some(h * 3600.0 + m * 60.0 + sec)
    }

    let mut out = Vec::new();
    let cleaned = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    for block in cleaned.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let mut ts_parts = lines[ts_idx].split("-->");
        let (Some(a), Some(b)) = (ts_parts.next(), ts_parts.next()) else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_ts(a), parse_ts(b.split_whitespace().next().unwrap_or(b))) else {
            continue;
        };
        if end <= start || ts_idx + 1 >= lines.len() {
            continue;
        }
        let body = lines[ts_idx + 1..].join(" ");
        if !body.is_empty() {
            out.push((start, end, body));
        }
    }
    out
}

/// Streaming pure-Rust `.obvid` cutscene/intro video playback state.
pub struct IntroVideoState {
    path: PathBuf,
    reader: ObvidReader<BufReader<File>>,
    pub elapsed: f32,
    last_frame_idx: Option<usize>,
    rgba_buf: Vec<u8>,
    pub finished: bool,
    pub interruptible: bool,
    pub title_label: String,
    pub skip_label_override: Option<String>,
    pub subtitles: Vec<(f32, f32, String)>,
    pub mute_audio: bool,
    pub pause_audio: bool,
    pub is_ingame: bool,
}

impl IntroVideoState {
    pub fn try_open(path: &Path) -> Option<Self> {
        let reader = ObvidReader::open(path).ok()?;
        if reader.frame_count() == 0 {
            return None;
        }
        let subtitles = load_sidecar_srt(path, true);
        Some(Self {
            path: path.to_path_buf(),
            reader,
            elapsed: 0.0,
            last_frame_idx: None,
            rgba_buf: Vec::new(),
            finished: false,
            interruptible: true,
            title_label: String::new(),
            skip_label_override: None,
            subtitles,
            mute_audio: false,
            pause_audio: true,
            is_ingame: false,
        })
    }

    pub fn try_open_with_lang(path: &Path, prefer_zh: bool) -> Option<Self> {
        let mut s = Self::try_open(path)?;
        s.subtitles = load_sidecar_srt(path, prefer_zh);
        Some(s)
    }

    pub fn file_path(&self) -> &Path {
        &self.path
    }

    pub fn audio_kind(&self) -> ObvidAudioKind {
        self.reader.header().audio_kind
    }

    pub fn audio_path(&self) -> &str {
        &self.reader.header().audio_path
    }

    pub fn frame_count(&self) -> usize {
        self.reader.frame_count()
    }

    pub fn duration_secs(&self) -> f32 {
        self.reader.duration_secs()
    }

    pub fn current_frame_index(&self) -> usize {
        let total = self.reader.frame_count();
        if total == 0 {
            return 0;
        }
        ((self.elapsed.max(0.0) * self.reader.fps()).floor() as usize).min(total - 1)
    }

    pub fn read_embedded_audio(&mut self) -> Option<Vec<u8>> {
        self.reader.read_embedded_audio().ok().flatten()
    }

    /// Request skipping playback; returns `false` when `interruptible == false`.
    pub fn try_skip(&mut self) -> bool {
        if !self.interruptible {
            return false;
        }
        self.finished = true;
        true
    }

    /// Advance playback tracking the streaming audio clock when available (preventing A/V drift
    /// on slow CPUs), falling back to wall-clock `dt` when `audio_elapsed` is `None`.
    pub fn advance_with_audio_clock(&mut self, dt: f32, audio_elapsed: Option<f32>) -> bool {
        if self.finished {
            return true;
        }
        // The exclusive voice channel may still be playing dialogue when a silent
        // movie starts. Only an embedded soundtrack owns that channel's clock.
        let embedded = matches!(
            self.audio_kind(),
            ObvidAudioKind::EmbeddedOgg | ObvidAudioKind::EmbeddedWav
        );
        if let Some(ae) =
            audio_elapsed.filter(|t| embedded && !self.mute_audio && t.is_finite() && *t >= 0.0)
        {
            self.elapsed = self.elapsed.max(ae);
        } else {
            self.elapsed += dt.max(0.0);
        }
        if self.elapsed >= self.reader.duration_secs() {
            self.finished = true;
        }
        self.finished
    }

    pub fn active_subtitle(&self) -> Option<&str> {
        let t = self.elapsed;
        self.subtitles
            .iter()
            .find(|(s, e, _)| t >= *s && t <= *e)
            .map(|(_, _, txt)| txt.as_str())
    }

    pub fn current_frame_rgba(&mut self) -> Option<(&[u8], u32, u32)> {
        let total = self.reader.frame_count();
        if total == 0 {
            return None;
        }
        let idx = self.current_frame_index();
        if self.last_frame_idx != Some(idx) {
            if self.reader.decode_frame_rgba(idx, &mut self.rgba_buf).is_ok() {
                self.last_frame_idx = Some(idx);
            } else {
                return None;
            }
        }
        let hdr = self.reader.header();
        Some((&self.rgba_buf, hdr.width as u32, hdr.height as u32))
    }

    pub fn to_ui(&self) -> IntroCinematicUiState {
        let dur = self.reader.duration_secs().max(0.1);
        IntroCinematicUiState {
            slide_idx: 0,
            slide_count: 1,
            title: String::new(),
            body: String::new(),
            slide_progress: (self.elapsed / dur).clamp(0.0, 1.0),
            fade_alpha: 0.0,
            is_video_mode: true,
            interruptible: self.interruptible,
            title_label: self.title_label.clone(),
            skip_label_override: self.skip_label_override.clone(),
            subtitle: self.active_subtitle().map(ToString::to_string),
        }
    }
}

fn load_sidecar_srt(video_path: &Path, prefer_zh: bool) -> Vec<(f32, f32, String)> {
    let Some(parent) = video_path.parent() else {
        return Vec::new();
    };
    let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    let candidates = if prefer_zh {
        vec![format!("{stem}.zh.srt"), format!("{stem}.srt")]
    } else {
        vec![format!("{stem}.en.srt"), format!("{stem}.srt")]
    };
    for cand in candidates {
        if let Some(found) = openbryo_pack::runtime::find_file_case_insensitive(&[parent], &cand) {
            if let Ok(raw) = std::fs::read(&found) {
                let text = openbryo_formats::esm::decode_esm_text(&raw);
                let parsed = parse_srt(&text);
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }
    Vec::new()
}

#[derive(Clone, Debug)]
pub struct SaveLoadOverlayState {
    pub mode: SaveLoadMode,
    pub origin: OverlayOrigin,
    pub slots: Vec<SaveSlotSummary>,
    pub selected: usize,
    pub confirm_delete: bool,
    pub status: String,
}

impl SaveLoadOverlayState {
    pub fn open(mode: SaveLoadMode, origin: OverlayOrigin, save_dir: &Path) -> Self {
        let (slots, latest) = SaveManager::scan_slots(save_dir);
        let selected = match mode {
            SaveLoadMode::Save => {
                // Default to first empty manual slot, or Slot 1 (`index 2`)
                slots
                    .iter()
                    .position(|s| matches!(s.slot, SaveSlotId::Manual(_)) && !s.occupied)
                    .or_else(|| slots.iter().position(|s| s.slot == SaveSlotId::Manual(1)))
                    .unwrap_or(1)
            }
            SaveLoadMode::Load => latest.unwrap_or(0),
        };
        Self {
            mode,
            origin,
            slots,
            selected,
            confirm_delete: false,
            status: String::new(),
        }
    }

    pub fn refresh(&mut self, save_dir: &Path) {
        self.slots = SaveManager::list_slots(save_dir);
        if self.selected >= self.slots.len() && !self.slots.is_empty() {
            self.selected = self.slots.len() - 1;
        }
        self.confirm_delete = false;
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.slots.is_empty() {
            return;
        }
        let n = self.slots.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
        self.confirm_delete = false;
        self.status.clear();
    }

    pub fn selected_slot(&self) -> Option<&SaveSlotSummary> {
        self.slots.get(self.selected)
    }

    pub fn to_ui(&self, lang: UiLang) -> SaveLoadUiState {
        SaveLoadUiState {
            mode: self.mode,
            slots: self.slots.iter().map(|s| summary_to_ui_row(s, lang)).collect(),
            selected: self.selected,
            confirm_delete: self.confirm_delete,
            status_line: self.status.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsOverlayState {
    pub origin: OverlayOrigin,
    pub selected: usize,
    pub show_controls: bool,
    pub status: String,
}

impl SettingsOverlayState {
    pub fn open(origin: OverlayOrigin) -> Self {
        Self {
            origin,
            selected: 0,
            show_controls: false,
            status: String::new(),
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        let n = SettingsRow::ALL.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
        self.status.clear();
    }

    pub fn current_row(&self) -> SettingsRow {
        SettingsRow::ALL
            .get(self.selected)
            .copied()
            .unwrap_or(SettingsRow::Language)
    }

    pub fn to_ui(&self, settings: &UserSettings, hardcore_mode: bool) -> SettingsUiState {
        SettingsUiState {
            selected: self.selected,
            master_volume: settings.master_volume,
            music_volume: settings.music_volume,
            sfx_volume: settings.sfx_volume,
            voice_volume: settings.voice_volume,
            radio_volume: settings.radio_volume,
            look_sensitivity: settings.look_sensitivity,
            render_scale: settings.render_scale,
            graphics_tier: settings.graphics_tier,
            kill_cam_enabled: settings.kill_cam_enabled,
            hardcore_mode,
            show_controls: self.show_controls,
            status_line: self.status.clone(),
        }
    }
}

/// Engine fallback for the `fPlayerDeathReloadTime` game setting (seconds from death to the
/// automatic reload) when the loaded ESM does not override it.
pub const DEFAULT_PLAYER_DEATH_RELOAD_SECS: f32 = 10.0;

/// FNV death flow: the death screen shows, then after `fPlayerDeathReloadTime` the most recent
/// save (autosave / quicksave / manual, newest by time) loads by itself; with no save the game
/// returns to the main menu. There is no in-place respawn.
#[derive(Clone, Debug)]
pub struct DeathOverlayState {
    pub selected: usize,
    pub latest_save: Option<SaveSlotSummary>,
    pub location: String,
    /// Remaining seconds before the automatic continue; `None` once the player navigates.
    pub auto_continue_secs: Option<f32>,
}

impl DeathOverlayState {
    pub fn open(save_dir: &Path, location: impl Into<String>) -> Self {
        Self::open_with_delay(save_dir, location, DEFAULT_PLAYER_DEATH_RELOAD_SECS)
    }

    /// Open with the reload delay from the ESM (`esm.gmst_float("fPlayerDeathReloadTime", ..)`).
    pub fn open_with_delay(save_dir: &Path, location: impl Into<String>, reload_secs: f32) -> Self {
        let latest_save = SaveManager::latest_slot(save_dir);
        let default_action = if latest_save.is_some() {
            DeathAction::LoadLatest
        } else {
            DeathAction::MainMenu
        };
        let selected = DeathAction::ALL
            .iter()
            .position(|&a| a == default_action)
            .unwrap_or(0);
        Self {
            selected,
            latest_save,
            location: location.into(),
            auto_continue_secs: Some(reload_secs.max(0.0)),
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        let n = DeathAction::ALL.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
        // The player took over the menu: stop the automatic continue.
        self.auto_continue_secs = None;
    }

    pub fn current_action(&self) -> DeathAction {
        DeathAction::ALL
            .get(self.selected)
            .copied()
            .unwrap_or(DeathAction::MainMenu)
    }

    /// The action the automatic continue takes: latest save if any, else the main menu.
    pub fn auto_action(&self) -> DeathAction {
        if self.latest_save.is_some() {
            DeathAction::LoadLatest
        } else {
            DeathAction::MainMenu
        }
    }

    /// Advance the reload timer; returns the automatic action once it elapses (exactly once).
    pub fn tick(&mut self, dt: f32) -> Option<DeathAction> {
        let left = self.auto_continue_secs.as_mut()?;
        *left -= dt.max(0.0);
        if *left <= 0.0 {
            self.auto_continue_secs = None;
            Some(self.auto_action())
        } else {
            None
        }
    }

    pub fn to_ui(&self, lang: UiLang) -> DeathUiState {
        let hint = self.latest_save.as_ref().map(|s| {
            let lbl = match lang {
                UiLang::En => s.slot.label_en(),
                UiLang::Zh => s.slot.label_zh(),
            };
            format!("{} · {}", lbl, localized_location_name(&s.location_name, lang))
        });
        DeathUiState {
            selected: self.selected,
            has_any_save: self.latest_save.is_some(),
            latest_save_hint: hint,
            location: localized_location_name(&self.location, lang),
            auto_continue_secs: self.auto_continue_secs,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EndingOverlayState {
    pub selected: usize,
    pub courier_name: String,
    pub level: u32,
    pub play_time_secs: u64,
    pub completed_quests: usize,
    pub ending_quest_title: Option<String>,
    pub show_credits: bool,
    pub credits_loaded: bool,
    pub credits_lines: Vec<String>,
    pub credits_scroll: usize,
    pub credits_scroll_accum: f32,
}

impl EndingOverlayState {
    pub fn open(
        courier_name: impl Into<String>,
        level: u32,
        play_time_secs: u64,
        completed_quests: usize,
        ending_quest_title: Option<String>,
    ) -> Self {
        Self {
            selected: 0,
            courier_name: courier_name.into(),
            level,
            play_time_secs,
            completed_quests,
            ending_quest_title,
            show_credits: false,
            credits_loaded: false,
            credits_lines: Vec::new(),
            credits_scroll: 0,
            credits_scroll_accum: 0.0,
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        let n = EndingAction::ALL.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn current_action(&self) -> EndingAction {
        EndingAction::ALL
            .get(self.selected)
            .copied()
            .unwrap_or(EndingAction::ReturnToMainMenu)
    }

    pub fn scroll_credits(&mut self, delta: i32) {
        if self.credits_lines.is_empty() {
            return;
        }
        let max_s = self.credits_lines.len().saturating_sub(1) as i32;
        self.credits_scroll = (self.credits_scroll as i32 + delta).clamp(0, max_s) as usize;
        self.credits_scroll_accum = 0.0;
    }

    pub fn tick_credits(&mut self, dt: f32) {
        if !self.show_credits || self.credits_lines.is_empty() {
            return;
        }
        self.credits_scroll_accum += dt.max(0.0);
        if self.credits_scroll_accum >= 0.45 {
            self.credits_scroll_accum -= 0.45;
            if self.credits_scroll + 1 < self.credits_lines.len() {
                self.credits_scroll += 1;
            }
        }
    }

    pub fn load_credits_if_needed(&mut self, roots: &[&Path]) {
        if self.credits_loaded {
            return;
        }
        self.credits_loaded = true;
        if let Some(path) = openbryo_pack::runtime::find_file_case_insensitive(roots, "Credits.txt")
        {
            if let Ok(raw) = std::fs::read(&path) {
                let text = openbryo_formats::esm::decode_esm_text(&raw);
                self.credits_lines = text.lines().map(|l| l.replace('\t', "  ")).collect();
            }
        }
    }

    pub fn to_ui(&self) -> EndingUiState {
        EndingUiState {
            selected: self.selected,
            courier_name: self.courier_name.clone(),
            level: self.level,
            play_time_str: format_play_time(self.play_time_secs),
            completed_quests: self.completed_quests,
            ending_quest_title: self.ending_quest_title.clone(),
            show_credits: self.show_credits,
            credits_lines: if self.show_credits {
                self.credits_lines.clone()
            } else {
                Vec::new()
            },
            credits_scroll: self.credits_scroll,
        }
    }
}

/// Cycles original Fallout artwork + rotating bilingual gameplay tips & `FalloutNV.esm` `LSCR` lore.
#[derive(Clone, Debug, Default)]
pub struct LoadingScreenPicker {
    counter: usize,
}

impl LoadingScreenPicker {
    pub fn next_screen(
        &mut self,
        esm: &EsmIndex,
        lang: UiLang,
        dest_name: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
    ) -> (String, LoadingUiState) {
        let idx = self.counter;
        self.counter = self.counter.wrapping_add(1);

        let loc_disp = localized_location_name(dest_name, lang);
        let destination = match lang {
            UiLang::En => format!("LOADING: {}", loc_disp.to_ascii_uppercase()),
            UiLang::Zh => format!("正在前往：{loc_disp}"),
        };

        // Pick an available Fallout loading backdrop cycling through loading_desktop01..06
        let mut tex_path = LOADING_BACKDROPS[idx % LOADING_BACKDROPS.len()].to_string();

        // Alternate helpful bilingual gameplay tips with authentic FalloutNV.esm LSCR lore records
        let use_lscr = !esm.loading_screens.is_empty() && (idx % 2 == 1 || !lang.is_zh());
        let (lore_tag, tip) = if use_lscr {
            let valid_lscr: Vec<_> = esm
                .loading_screens
                .iter()
                .filter(|r| !r.desc.is_empty())
                .collect();
            if !valid_lscr.is_empty() {
                let rec = valid_lscr[(idx * 7) % valid_lscr.len()];
                if !rec.icon.is_empty() && has_texture_available(&rec.icon, vfs, tex_pack) {
                    tex_path = rec.icon.clone();
                }
                let tag = match lang {
                    UiLang::En => "MOJAVE ARCHIVES · WASTELAND LORE".to_string(),
                    UiLang::Zh => "莫哈韦档案 · 废土见闻 (LSCR)".to_string(),
                };
                (tag, rec.desc.clone())
            } else {
                let (en, zh) = BILINGUAL_GAMEPLAY_TIPS[idx % BILINGUAL_GAMEPLAY_TIPS.len()];
                (
                    lang.pick("WASTELAND TIP", "废土生存提示").to_string(),
                    lang.pick(en, zh).to_string(),
                )
            }
        } else {
            let (en, zh) = BILINGUAL_GAMEPLAY_TIPS[(idx / 2) % BILINGUAL_GAMEPLAY_TIPS.len()];
            (
                lang.pick("WASTELAND TIP", "废土生存提示").to_string(),
                lang.pick(en, zh).to_string(),
            )
        };

        let ui = LoadingUiState {
            destination,
            tip,
            lore_tag,
            progress: 0.68,
            spinner_phase: (idx as f32) * 0.95 + 0.6,
        };
        (tex_path, ui)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::LoadingScreenRecord;
    use openbryo_world::rpg::RpgState;
    use openbryo_world::save::SaveData;

    #[test]
    fn intro_cinematic_progresses_five_slides_and_supports_skip() {
        let mut intro = IntroCinematicState::new();
        assert_eq!(intro.slide_idx, 0);
        assert!(!intro.finished);
        assert_eq!(intro.current_artwork(), INTRO_SLIDES[0].artwork);

        // Auto-advance via tick across 1 slide duration
        assert!(!intro.tick(7.1));
        assert_eq!(intro.slide_idx, 1);

        // Manual advance through slides 2, 3, 4 -> finishes on slide 5
        assert!(!intro.advance_slide()); // -> 2
        assert!(!intro.advance_slide()); // -> 3
        assert!(!intro.advance_slide()); // -> 4
        let ui = intro.to_ui(UiLang::Zh);
        assert_eq!(ui.slide_idx, 4);
        assert_eq!(ui.slide_count, 5);
        assert!(ui.title.contains("大难不死"));
        assert!(intro.advance_slide()); // finishes!
        assert!(intro.finished);

        // Skip from slide 0 finishes immediately
        let mut intro2 = IntroCinematicState::new();
        intro2.skip();
        assert!(intro2.finished);
    }

    #[test]
    fn main_menu_death_and_saveload_navigation_react_to_saves() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_frontend_unit_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        // Empty save dir: MainMenu omits Continue and starts on NewGame
        let mm_empty = MainMenuState::open(&dir);
        assert_eq!(mm_empty.current_action(), MainMenuAction::NewGame);
        assert!(!mm_empty.items.contains(&MainMenuAction::Continue));

        // Death screen with no saves: no respawn option exists; it defaults to (and after the
        // reload delay automatically takes) Main Menu.
        assert!(!DeathAction::ALL.iter().any(|a| format!("{a:?}").contains("Respawn")));
        let mut death_empty = DeathOverlayState::open_with_delay(&dir, "Goodsprings Source", 1.0);
        assert_eq!(death_empty.current_action(), DeathAction::MainMenu);
        assert_eq!(death_empty.tick(0.6), None);
        assert_eq!(death_empty.tick(0.6), Some(DeathAction::MainMenu));
        assert_eq!(death_empty.tick(5.0), None, "auto-continue fires exactly once");

        // Write a real autosave
        let rpg = RpgState::default();
        let sd = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            true,
            15.5,
            &rpg,
        )
        .with_metadata("AUTOSAVE", "Goodsprings", "Back in the Saddle", 125, 1_700_000_500);
        SaveManager::save_to_slot(&dir, SaveSlotId::Autosave, &sd).unwrap();

        // Now MainMenu includes & auto-selects Continue!
        let mut mm = MainMenuState::open(&dir);
        assert_eq!(mm.current_action(), MainMenuAction::Continue);
        mm.move_selection(1);
        assert_eq!(mm.current_action(), MainMenuAction::NewGame);

        // Death screen now auto-selects LoadLatest and, after the delay, loads it by itself.
        let death = DeathOverlayState::open(&dir, "Goodsprings Source");
        assert_eq!(death.current_action(), DeathAction::LoadLatest);
        let mut death_auto = DeathOverlayState::open_with_delay(&dir, "Goodsprings Source", 2.0);
        assert_eq!(death_auto.tick(1.0), None);
        assert_eq!(death_auto.tick(1.5), Some(DeathAction::LoadLatest));
        assert_eq!(
            death_auto.latest_save.as_ref().map(|s| s.slot),
            Some(SaveSlotId::Autosave),
            "auto-continue targets the newest save"
        );
        // Navigating hands control to the player and cancels the automatic continue.
        let mut death_nav = DeathOverlayState::open_with_delay(&dir, "Goodsprings Source", 0.5);
        death_nav.move_selection(1);
        assert_eq!(death_nav.current_action(), DeathAction::LoadMenu);
        assert_eq!(death_nav.tick(10.0), None);

        // SaveLoad defaults: Load mode selects latest occupied (Autosave), Save mode selects Slot 1
        let mut sl_load = SaveLoadOverlayState::open(SaveLoadMode::Load, OverlayOrigin::MainMenu, &dir);
        assert_eq!(sl_load.selected_slot().unwrap().slot, SaveSlotId::Autosave);
        sl_load.confirm_delete = true;
        sl_load.move_selection(1);
        assert!(!sl_load.confirm_delete);

        let sl_save = SaveLoadOverlayState::open(SaveLoadMode::Save, OverlayOrigin::Pause, &dir);
        assert_eq!(sl_save.selected_slot().unwrap().slot, SaveSlotId::Manual(1));

        // A damaged file can be deleted, but is neither a free slot nor a Continue target.
        let bad = SaveManager::slot_path(&dir, SaveSlotId::Manual(1));
        std::fs::write(&bad, "{}").unwrap();
        let save = SaveLoadOverlayState::open(SaveLoadMode::Save, OverlayOrigin::Pause, &dir);
        assert_eq!(save.selected_slot().unwrap().slot, SaveSlotId::Manual(2));
        let row = summary_to_ui_row(&save.slots[2], UiLang::En);
        assert!(row.occupied && !row.writable);
        assert_eq!(row.location_name, "Unreadable save");
        assert_eq!(MainMenuState::open(&dir).latest_save.unwrap().slot, SaveSlotId::Autosave);
        SaveManager::delete_slot(&dir, SaveSlotId::Manual(1)).unwrap();

        // A legacy --save copy may have only a backup after an interrupted replacement.
        let explicit = dir.join("explicit.json");
        sd.write_to_file(&explicit).unwrap();
        let mut newer = sd.clone();
        newer.caps += 5;
        newer.write_to_file(&explicit).unwrap();
        std::fs::remove_file(&explicit).unwrap();
        assert_eq!(SaveData::read_from_file(&explicit).unwrap(), sd);

        // LoadingScreenPicker cycles tips and picks LSCR records when available
        let esm = EsmIndex::from_parts(
            PathBuf::new(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Vec::new(),
            Vec::new(),
            Default::default(),
            None,
            None,
        )
        .with_loading_screens(vec![LoadingScreenRecord {
            form_id: 1,
            edid: "TestLSCR".into(),
            icon: "textures\\interface\\loading\\loading_desktop02.dds".into(),
            desc: "Real Fallout New Vegas loading tip.".into(),
        }]);
        let vfs = Vfs::open(&dir).unwrap();
        let mut picker = LoadingScreenPicker::default();
        let (_, l0) = picker.next_screen(&esm, UiLang::Zh, "GSDocMitchellHouse", &vfs, None);
        let (_, l1) = picker.next_screen(&esm, UiLang::Zh, "Goodsprings", &vfs, None);
        assert!(l0.destination.contains("米切尔医生"));
        assert!(l0.tip.contains("提示"));
        assert!(l1.tip.contains("Real Fallout New Vegas"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
