//! Crisp built-in 2D Fallout-amber HUD & RPG overlay renderer (zero external fonts, single draw call).
//! Supports in-game HUD (HP/AP/Ammo/Enemy Bar/Crosshair/Hitmarker/Damage Flash),
//! Dialogue Tree Overlay, Pip-Boy 3000 (STATS/ITEMS/DATA), Loot Overlay, and Loading Splash,
//! scaled responsively for both 640x480 handhelds and 1280x720+ desktops.

use std::mem::size_of;
use std::os::raw::c_void;

use crate::gl::*;
use crate::shader::HudProgram;

const ATLAS_W: usize = 128;
const ATLAS_H: usize = 48;

const COL_BG: [u8; 4] = [16, 12, 8, 208];
const COL_BG_MODAL: [u8; 4] = [14, 10, 6, 238];
const COL_DIM: [u8; 4] = [6, 5, 4, 155];
const COL_AMBER: [u8; 4] = [255, 184, 64, 240];
const COL_AMBER_BRIGHT: [u8; 4] = [255, 224, 132, 255];
const COL_AMBER_DIM: [u8; 4] = [175, 126, 46, 220];
const COL_BAR_TRACK: [u8; 4] = [44, 32, 16, 220];
const COL_RED: [u8; 4] = [235, 72, 58, 245];
const COL_RED_BRIGHT: [u8; 4] = [255, 118, 102, 255];
const COL_GREEN: [u8; 4] = [120, 255, 148, 250];
const COL_GREEN_TEXT: [u8; 4] = [184, 255, 198, 255];
const COL_SHADOW: [u8; 4] = [8, 6, 3, 230];
const COL_DARK_TEXT: [u8; 4] = [18, 12, 6, 255];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrosshairTarget {
    None,
    Door,
    Actor,
    Hostile,
    Item,
    Container,
}

#[derive(Clone, Debug)]
pub struct EnemyBarState {
    pub name: String,
    pub hp: f32,
    pub max_hp: f32,
    pub hostile: bool,
}

#[derive(Clone, Debug)]
pub struct HitMarkerState {
    pub label: String,
    pub headshot: bool,
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct DialogueUiState {
    pub speaker: String,
    pub text: String,
    pub page_label: Option<String>,
    pub has_more_pages: bool,
    pub choices: Vec<String>,
    pub selected: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipBoyTab {
    Stats,
    Items,
    Data,
}

#[derive(Clone, Debug)]
pub struct PipBoyItemRow {
    pub name: String,
    pub count: u32,
    pub equipped: bool,
    pub stats_short: String,
    pub detail_lines: Vec<String>,
    pub action_hint: String,
}

#[derive(Clone, Debug)]
pub struct PipBoyQuestRow {
    pub title: String,
    pub objective: String,
    pub completed: bool,
}

#[derive(Clone, Debug)]
pub struct PipBoyUiState {
    pub tab: PipBoyTab,
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub xp: u32,
    pub xp_next: u32,
    pub caps: u32,
    pub dt: f32,
    pub weight: f32,
    pub max_weight: f32,
    pub special: [u8; 7],
    pub item_category_idx: usize,
    pub items: Vec<PipBoyItemRow>,
    pub item_selected: usize,
    pub quests: Vec<PipBoyQuestRow>,
    pub data_actions: Vec<String>,
    pub data_selected: usize,
}

#[derive(Clone, Debug)]
pub struct LootItemRow {
    pub name: String,
    pub count: u32,
    pub weight: f32,
    pub value: i32,
}

#[derive(Clone, Debug)]
pub struct LootUiState {
    pub title: String,
    pub items: Vec<LootItemRow>,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub struct VatsPartRow {
    pub label: String,
    pub hit_chance: u8,
    pub damage: f32,
    pub mult_label: String,
    pub queued_count: usize,
}

#[derive(Clone, Debug)]
pub struct VatsUiState {
    pub target_name: String,
    pub target_idx: usize,
    pub target_count: usize,
    pub distance: f32,
    pub target_hp: f32,
    pub target_max_hp: f32,
    pub projected_damage: f32,
    pub parts: Vec<VatsPartRow>,
    pub selected_part: usize,
    pub queued_labels: Vec<String>,
    pub executing_idx: Option<usize>,
    pub ap_current: f32,
    pub ap_remaining: f32,
    pub ap_max: f32,
    pub ap_cost: f32,
    pub weapon_name: String,
    pub ammo_label: String,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct BarterRow {
    pub name: String,
    pub count: u32,
    pub price: u32,
    pub weight: f32,
    pub affordable: bool,
}

#[derive(Clone, Debug)]
pub struct BarterUiState {
    pub merchant_name: String,
    pub discount_pct: i32,
    pub player_caps: u32,
    pub merchant_caps: u32,
    /// `0` = Player (SELL), `1` = Merchant (BUY).
    pub active_pane: u8,
    pub player_rows: Vec<BarterRow>,
    pub player_selected: usize,
    pub merchant_rows: Vec<BarterRow>,
    pub merchant_selected: usize,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct LockpickUiState {
    pub target_name: String,
    pub difficulty_label: String,
    pub lock_level: u8,
    pub player_skill: u8,
    pub bobby_pins: u32,
    pub pin_angle_deg: f32,
    pub cylinder_turn: f32,
    pub pin_stress: f32,
    pub binding: bool,
    pub unlocked: bool,
    pub status_line: String,
}

#[derive(Clone, Debug, Default)]
pub struct CompassState {
    /// Player look yaw in degrees (`0 = N`, `90 = E`, `180 = S`, `270 = W`).
    pub player_yaw_deg: f32,
    /// Relative bearing to the active quest waypoint in `(-180, 180]` (`0` = ahead).
    pub waypoint_rel_deg: Option<f32>,
    /// True when the waypoint points to an interior/exterior door transition (hollow chevron).
    pub waypoint_is_door: bool,
    /// Relative bearings in `(-180, 180]` for nearby living hostile enemies.
    pub hostile_rel_degs: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseAction {
    Resume,
    QuickSave,
    QuickLoad,
    Controls,
    ToggleFreeFly,
    Quit,
}

impl PauseAction {
    pub const ALL: [Self; 6] = [
        Self::Resume,
        Self::QuickSave,
        Self::QuickLoad,
        Self::Controls,
        Self::ToggleFreeFly,
        Self::Quit,
    ];
}

#[derive(Clone, Debug, Default)]
pub struct PauseMenuState {
    pub selected: usize,
    pub show_controls: bool,
    pub status: String,
}

impl PauseMenuState {
    pub fn move_selection(&mut self, delta: i32) {
        let n = PauseAction::ALL.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn current_action(&self) -> PauseAction {
        PauseAction::ALL
            .get(self.selected)
            .copied()
            .unwrap_or(PauseAction::Resume)
    }
}

#[derive(Clone, Debug)]
pub struct PauseUiState {
    pub location: String,
    pub selected: usize,
    pub show_controls: bool,
    pub walk_mode: bool,
    pub quest_title: String,
    pub quest_objective: String,
    pub status_line: String,
}

#[derive(Clone, Debug, Default)]
pub enum UiOverlay {
    #[default]
    None,
    Dialogue(DialogueUiState),
    PipBoy(PipBoyUiState),
    Loot(LootUiState),
    Vats(VatsUiState),
    Barter(BarterUiState),
    Lockpick(LockpickUiState),
    Pause(PauseUiState),
    Loading(String),
}

#[derive(Clone, Debug)]
pub struct HudState {
    pub telemetry: String,
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub caps: u32,
    pub weapon_name: String,
    pub weapon_holstered: bool,
    pub stance_tag: Option<String>,
    pub ammo_clip: Option<u32>,
    pub ammo_reserve: Option<u32>,
    pub compass: CompassState,
    pub objective_banner: Option<String>,
    pub control_hint: Option<String>,
    /// Optional intro title card `(title, subtitle, fade_alpha 0..1)` during clinic opening.
    pub intro_banner: Option<(String, String, f32)>,
    pub prompt: Option<String>,
    pub target: CrosshairTarget,
    pub enemy_bar: Option<EnemyBarState>,
    pub hitmarker: Option<HitMarkerState>,
    pub damage_flash: f32,
    pub toast: Option<String>,
    pub overlay: UiOverlay,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            telemetry: String::new(),
            hp: 120.0,
            max_hp: 120.0,
            ap: 85.0,
            max_ap: 85.0,
            level: 1,
            caps: 50,
            weapon_name: "Unarmed".to_string(),
            weapon_holstered: false,
            stance_tag: None,
            ammo_clip: None,
            ammo_reserve: None,
            compass: CompassState::default(),
            objective_banner: None,
            control_hint: None,
            intro_banner: None,
            prompt: None,
            target: CrosshairTarget::None,
            enemy_bar: None,
            hitmarker: None,
            damage_flash: 0.0,
            toast: None,
            overlay: UiOverlay::None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HudVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
}

pub struct HudRenderer {
    program: HudProgram,
    atlas_tex: GLuint,
    vao: GLuint,
    vbo: GLuint,
}

impl HudRenderer {
    pub fn new(gl: &Gl) -> Result<Self, String> {
        let program = HudProgram::build(gl)?;
        let atlas_rgba = build_font_atlas_rgba();

        let mut atlas_tex = 0;
        let mut vao = 0;
        let mut vbo = 0;
        let stride = size_of::<HudVertex>() as GLsizei;

        unsafe {
            (gl.GenTextures)(1, &mut atlas_tex);
            (gl.BindTexture)(GL_TEXTURE_2D, atlas_tex);
            (gl.PixelStorei)(GL_UNPACK_ALIGNMENT, 1);
            (gl.TexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                ATLAS_W as GLsizei,
                ATLAS_H as GLsizei,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                atlas_rgba.as_ptr() as *const c_void,
            );
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            (gl.GenVertexArrays)(1, &mut vao);
            (gl.BindVertexArray)(vao);
            (gl.GenBuffers)(1, &mut vbo);
            (gl.BindBuffer)(GL_ARRAY_BUFFER, vbo);

            (gl.EnableVertexAttribArray)(0);
            (gl.VertexAttribPointer)(0, 2, GL_FLOAT, GL_FALSE, stride, std::ptr::null());
            (gl.EnableVertexAttribArray)(1);
            (gl.VertexAttribPointer)(1, 2, GL_FLOAT, GL_FALSE, stride, 8 as *const c_void);
            (gl.EnableVertexAttribArray)(2);
            (gl.VertexAttribPointer)(
                2,
                4,
                GL_UNSIGNED_BYTE,
                GL_TRUE,
                stride,
                16 as *const c_void,
            );

            (gl.BindVertexArray)(0);
        }

        Ok(Self {
            program,
            atlas_tex,
            vao,
            vbo,
        })
    }

    pub fn draw(&self, gl: &Gl, width: i32, height: i32, state: &HudState) {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let s = if h >= 640.0 && w >= 1000.0 { 2.0 } else { 1.0 };

        let mut verts: Vec<HudVertex> = Vec::with_capacity(4096);

        // If full-screen loading splash, draw it exclusively.
        if let UiOverlay::Loading(msg) = &state.overlay {
            draw_loading_overlay(&mut verts, w, h, s, msg);
            self.flush(gl, w, h, &verts);
            return;
        }

        // Red damage vignette flash along viewport edges
        if state.damage_flash > 0.01 {
            let a = (state.damage_flash.clamp(0.0, 1.0) * 145.0) as u8;
            let edge = 18.0 * s;
            let vc = [220, 28, 22, a];
            push_rect(&mut verts, 0.0, 0.0, w, edge, vc);
            push_rect(&mut verts, 0.0, h - edge, w, edge, vc);
            push_rect(&mut verts, 0.0, edge, edge, (h - 2.0 * edge).max(0.0), vc);
            push_rect(
                &mut verts,
                w - edge,
                edge,
                edge,
                (h - 2.0 * edge).max(0.0),
                vc,
            );
        }

        let modal_open = !matches!(state.overlay, UiOverlay::None);

        // 1. Top-left compact telemetry bar (hidden behind full-frame Pip-Boy, Barter & Pause terminals)
        let mut telemetry_right = 0.0f32;
        let mut telemetry_bottom = 8.0 * s;
        if !state.telemetry.is_empty()
            && !matches!(
                state.overlay,
                UiOverlay::PipBoy(_) | UiOverlay::Barter(_) | UiOverlay::Pause(_)
            )
        {
            let pad_x = 8.0 * s;
            let pad_y = 5.0 * s;
            let max_chars = (((w - 24.0 * s) / (8.0 * s)) as usize).max(12);
            let txt = truncate_str(&state.telemetry, max_chars);
            let tw = measure_text(&txt, s);
            let th = 8.0 * s;
            let bx = 10.0 * s;
            let by = 8.0 * s;
            let bw = tw + pad_x * 2.0;
            let bh = th + pad_y * 2.0;
            push_panel(&mut verts, bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER);
            push_text_shadow(&mut verts, bx + pad_x, by + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
            telemetry_right = bx + bw;
            telemetry_bottom = by + bh;
        }

        // 2. Active Objective Banner (top-right, stacks cleanly under telemetry on narrow screens)
        let mut right_stack_bottom = 8.0 * s;
        if !modal_open {
            if let Some(obj) = state.objective_banner.as_deref() {
                if !obj.is_empty() {
                    let pad_x = 8.0 * s;
                    let pad_y = 5.0 * s;
                    let max_chars = (((w - 24.0 * s) / (8.0 * s)) as usize).max(14);
                    let txt = truncate_str(obj, max_chars);
                    let tw = measure_text(&txt, s);
                    let th = 8.0 * s;
                    let bw = tw + pad_x * 2.0;
                    let bh = th + pad_y * 2.0;
                    let bx = (w - bw - 10.0 * s).max(10.0 * s);
                    let by = if bx < telemetry_right + 8.0 * s && telemetry_right > 0.0 {
                        telemetry_bottom + 5.0 * s
                    } else {
                        8.0 * s
                    };
                    push_panel(&mut verts, bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER);
                    push_text_shadow(
                        &mut verts,
                        bx + pad_x,
                        by + pad_y,
                        s,
                        &txt,
                        COL_AMBER_BRIGHT,
                        COL_SHADOW,
                    );
                    right_stack_bottom = by + bh;
                }
            }
        }

        // 3. Active in-game HUD elements (suppressed while modal overlays are open)
        if !modal_open {
            let top_clear_y = telemetry_bottom.max(right_stack_bottom);
            draw_ingame_hud(&mut verts, w, h, s, state, top_clear_y);
        }

        // 4. Optional notification toast (top-right, stacked cleanly below objective/telemetry)
        if let Some(toast) = state.toast.as_deref() {
            if !toast.is_empty() {
                let pad_x = 8.0 * s;
                let pad_y = 5.0 * s;
                let max_chars = (((w - 24.0 * s) / (8.0 * s)) as usize).max(12);
                let txt = truncate_str(toast, max_chars);
                let tw = measure_text(&txt, s);
                let th = 8.0 * s;
                let bw = tw + pad_x * 2.0;
                let bh = th + pad_y * 2.0;
                let bx = (w - bw - 10.0 * s).max(10.0 * s);
                let by = if right_stack_bottom > 10.0 * s {
                    right_stack_bottom + 5.0 * s
                } else if bx < telemetry_right + 8.0 * s
                    && !matches!(state.overlay, UiOverlay::PipBoy(_) | UiOverlay::Pause(_))
                {
                    telemetry_bottom + 6.0 * s
                } else {
                    8.0 * s
                };
                push_panel(&mut verts, bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER_BRIGHT);
                push_text_shadow(&mut verts, bx + pad_x, by + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
            }
        }

        // 5. Modal overlays (Dialogue / Pip-Boy 3000 / Loot / V.A.T.S. / Barter / Lockpick / Pause)
        match &state.overlay {
            UiOverlay::None | UiOverlay::Loading(_) => {}
            UiOverlay::Dialogue(dlg) => draw_dialogue_overlay(&mut verts, w, h, s, dlg),
            UiOverlay::PipBoy(pb) => draw_pipboy_overlay(&mut verts, w, h, s, pb),
            UiOverlay::Loot(loot) => draw_loot_overlay(&mut verts, w, h, s, loot),
            UiOverlay::Vats(vats) => draw_vats_overlay(&mut verts, w, h, s, vats, telemetry_bottom),
            UiOverlay::Barter(barter) => draw_barter_overlay(&mut verts, w, h, s, barter),
            UiOverlay::Lockpick(lp) => draw_lockpick_overlay(&mut verts, w, h, s, lp),
            UiOverlay::Pause(pause) => draw_pause_overlay(&mut verts, w, h, s, pause),
        }

        self.flush(gl, w, h, &verts);
    }

    fn flush(&self, gl: &Gl, w: f32, h: f32, verts: &[HudVertex]) {
        if verts.is_empty() {
            return;
        }
        unsafe {
            (gl.Disable)(GL_DEPTH_TEST);
            (gl.DepthMask)(GL_FALSE);
            (gl.Disable)(GL_CULL_FACE);
            (gl.Enable)(GL_BLEND);
            (gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

            (gl.UseProgram)(self.program.program);
            (gl.Uniform2f)(self.program.u_screen_size, w, h);
            (gl.Uniform1i)(self.program.u_atlas, 0);
            (gl.ActiveTexture)(GL_TEXTURE0);
            (gl.BindTexture)(GL_TEXTURE_2D, self.atlas_tex);

            (gl.BindVertexArray)(self.vao);
            (gl.BindBuffer)(GL_ARRAY_BUFFER, self.vbo);
            (gl.BufferData)(
                GL_ARRAY_BUFFER,
                (verts.len() * size_of::<HudVertex>()) as GLsizeiptr,
                verts.as_ptr() as *const c_void,
                GL_DYNAMIC_DRAW,
            );
            (gl.DrawArrays)(GL_TRIANGLES, 0, verts.len() as GLsizei);

            (gl.BindVertexArray)(0);
            (gl.Disable)(GL_BLEND);
            (gl.DepthMask)(GL_TRUE);
            (gl.Enable)(GL_DEPTH_TEST);
        }
    }

    pub fn destroy(&mut self, gl: &Gl) {
        unsafe {
            (gl.DeleteBuffers)(1, &self.vbo);
            (gl.DeleteVertexArrays)(1, &self.vao);
            (gl.DeleteTextures)(1, &self.atlas_tex);
            (gl.DeleteProgram)(self.program.program);
        }
    }
}

fn draw_ingame_hud(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    state: &HudState,
    telemetry_bottom: f32,
) {
    // 1. Center crosshair reticle
    let cx = (w * 0.5).floor();
    let cy = (h * 0.5).floor();
    let (ret_col, arm_len, gap) = match state.target {
        CrosshairTarget::None => ([255, 210, 110, 230], 7.0 * s, 4.0 * s),
        CrosshairTarget::Door => (COL_GREEN, 9.0 * s, 5.0 * s),
        CrosshairTarget::Actor | CrosshairTarget::Item | CrosshairTarget::Container => {
            (COL_AMBER_BRIGHT, 9.0 * s, 4.0 * s)
        }
        CrosshairTarget::Hostile => (COL_RED_BRIGHT, 10.0 * s, 5.0 * s),
    };
    let thick = (1.5 * s).max(2.0);
    let out_col = [12, 9, 5, 200];
    push_rect(verts, cx - gap - arm_len - 1.0, cy - thick * 0.5 - 1.0, arm_len + 2.0, thick + 2.0, out_col);
    push_rect(verts, cx + gap - 1.0, cy - thick * 0.5 - 1.0, arm_len + 2.0, thick + 2.0, out_col);
    push_rect(verts, cx - thick * 0.5 - 1.0, cy - gap - arm_len - 1.0, thick + 2.0, arm_len + 2.0, out_col);
    push_rect(verts, cx - thick * 0.5 - 1.0, cy + gap - 1.0, thick + 2.0, arm_len + 2.0, out_col);

    push_rect(verts, cx - gap - arm_len, cy - thick * 0.5, arm_len, thick, ret_col);
    push_rect(verts, cx + gap, cy - thick * 0.5, arm_len, thick, ret_col);
    push_rect(verts, cx - thick * 0.5, cy - gap - arm_len, thick, arm_len, ret_col);
    push_rect(verts, cx - thick * 0.5, cy + gap, thick, arm_len, ret_col);
    if state.target != CrosshairTarget::None {
        push_rect(verts, cx - 1.0, cy - 1.0, 2.0, 2.0, ret_col);
    }

    // 2. Hitmarker flash & floating damage number
    if let Some(hm) = &state.hitmarker {
        if hm.alpha > 0.02 {
            let a = (hm.alpha.clamp(0.0, 1.0) * 255.0) as u8;
            let hc = if hm.headshot {
                [255, 88, 72, a]
            } else {
                [255, 232, 130, a]
            };
            // Crisp corner ticks around center
            let d = 5.0 * s;
            let t = 4.0 * s;
            push_rect(verts, cx - d - t, cy - d - t, t, 2.0, hc);
            push_rect(verts, cx + d, cy - d - t, t, 2.0, hc);
            push_rect(verts, cx - d - t, cy + d + t - 2.0, t, 2.0, hc);
            push_rect(verts, cx + d, cy + d + t - 2.0, t, 2.0, hc);

            let tw = measure_text(&hm.label, s);
            push_text_shadow(
                verts,
                (cx - tw * 0.5).floor(),
                (cy - 22.0 * s).floor(),
                s,
                &hm.label,
                hc,
                [8, 6, 3, a],
            );
        }
    }

    // 3. Top-center Enemy HP Bar when targeting hostile/damaged actor
    if let Some(eb) = &state.enemy_bar {
        let bw = (220.0 * s).min(w - 32.0 * s);
        let bh = 28.0 * s;
        let bx = ((w - bw) * 0.5).floor();
        let by = (telemetry_bottom + 8.0 * s).floor();
        let border = if eb.hostile { COL_RED } else { COL_AMBER };
        let title_col = if eb.hostile { COL_RED_BRIGHT } else { COL_AMBER_BRIGHT };
        push_panel(verts, bx, by, bw, bh, 1.5 * s, COL_BG, border);

        let hp_label = format!("{}  {:.0}/{:.0}", eb.name, eb.hp.ceil().max(0.0), eb.max_hp.max(1.0));
        let max_ch = (((bw - 14.0 * s) / (8.0 * s)) as usize).max(8);
        let title = truncate_str(&hp_label, max_ch);
        let tw = measure_text(&title, s);
        push_text_shadow(
            verts,
            (bx + (bw - tw) * 0.5).floor(),
            by + 5.0 * s,
            s,
            &title,
            title_col,
            COL_SHADOW,
        );
        let frac = (eb.hp / eb.max_hp.max(1.0)).clamp(0.0, 1.0);
        push_bar(
            verts,
            bx + 8.0 * s,
            by + 17.0 * s,
            bw - 16.0 * s,
            6.0 * s,
            frac,
            if eb.hostile { COL_RED } else { COL_AMBER },
        );
    }

    // 4. Bottom-left HP + Fallout Compass Bar panel
    let bl_w = (206.0 * s).min(w * 0.45);
    let bl_h = 56.0 * s;
    let bl_x = 10.0 * s;
    let bl_y = (h - bl_h - 10.0 * s).floor();
    let hp_frac = (state.hp / state.max_hp.max(1.0)).clamp(0.0, 1.0);
    let hp_col = if hp_frac < 0.30 { COL_RED } else { COL_AMBER };
    push_panel(verts, bl_x, bl_y, bl_w, bl_h, 1.5 * s, COL_BG, hp_col);
    let hp_txt = format!("HP {:>3.0}/{:.0}", state.hp.ceil().max(0.0), state.max_hp);
    push_text_shadow(verts, bl_x + 8.0 * s, bl_y + 5.0 * s, s, &hp_txt, COL_AMBER_BRIGHT, COL_SHADOW);
    let lvl_txt = format!("L{} {}c", state.level, state.caps);
    let lvl_w = measure_text(&lvl_txt, s);
    if bl_x + bl_w - 8.0 * s - lvl_w > bl_x + 8.0 * s + measure_text(&hp_txt, s) + 4.0 * s {
        push_text_shadow(
            verts,
            (bl_x + bl_w - 8.0 * s - lvl_w).floor(),
            bl_y + 5.0 * s,
            s,
            &lvl_txt,
            COL_AMBER,
            COL_SHADOW,
        );
    }
    push_bar(
        verts,
        bl_x + 8.0 * s,
        bl_y + 16.0 * s,
        bl_w - 16.0 * s,
        6.0 * s,
        hp_frac,
        hp_col,
    );

    // Authentic Fallout Compass Bar directly beneath the HP bar
    draw_compass_bar(
        verts,
        bl_x + 8.0 * s,
        bl_y + 25.0 * s,
        bl_w - 16.0 * s,
        s,
        &state.compass,
    );

    // 5. Bottom-right AP + Equipped Weapon & Ammo panel
    let br_w = (206.0 * s).min(w * 0.45);
    let br_h = 46.0 * s;
    let br_x = (w - br_w - 10.0 * s).floor();
    let br_y = (h - br_h - 10.0 * s).floor();
    let ap_frac = (state.ap / state.max_ap.max(1.0)).clamp(0.0, 1.0);
    push_panel(verts, br_x, br_y, br_w, br_h, 1.5 * s, COL_BG, COL_AMBER);
    let ap_txt = format!("AP {:>3.0}/{:.0}", state.ap.ceil().max(0.0), state.max_ap);
    push_text_shadow(verts, br_x + 8.0 * s, br_y + 6.0 * s, s, &ap_txt, COL_AMBER_BRIGHT, COL_SHADOW);
    if let Some(tag) = state.stance_tag.as_deref() {
        let tw = measure_text(tag, s);
        let tcol = if tag.contains("SNEAK") {
            COL_GREEN_TEXT
        } else {
            COL_AMBER_BRIGHT
        };
        push_text_shadow(
            verts,
            (br_x + br_w - 8.0 * s - tw).floor(),
            br_y + 6.0 * s,
            s,
            tag,
            tcol,
            COL_SHADOW,
        );
    }
    push_bar(
        verts,
        br_x + 8.0 * s,
        br_y + 18.0 * s,
        br_w - 16.0 * s,
        6.5 * s,
        ap_frac,
        COL_AMBER,
    );
    let ammo_str = if state.weapon_holstered && state.weapon_name != "Unarmed" {
        "HOLSTER".to_string()
    } else {
        match (state.ammo_clip, state.ammo_reserve) {
            (Some(clip), Some(res)) => format!("{clip}/{res}"),
            _ => "MELEE".to_string(),
        }
    };
    let max_total_ch = (((br_w - 16.0 * s) / (8.0 * s)) as usize).max(10);
    let max_weap_ch = max_total_ch.saturating_sub(ammo_str.len() + 2).max(4);
    let weap_short = truncate_str(&state.weapon_name, max_weap_ch);
    let weap_col = if state.weapon_holstered {
        COL_AMBER_DIM
    } else {
        COL_AMBER
    };
    push_text_shadow(
        verts,
        br_x + 8.0 * s,
        br_y + 30.0 * s,
        s,
        &weap_short,
        weap_col,
        COL_SHADOW,
    );
    let ammo_w = measure_text(&ammo_str, s);
    push_text_shadow(
        verts,
        (br_x + br_w - 8.0 * s - ammo_w).floor(),
        br_y + 30.0 * s,
        s,
        &ammo_str,
        if state.weapon_holstered {
            COL_AMBER_DIM
        } else {
            COL_AMBER_BRIGHT
        },
        COL_SHADOW,
    );

    // 6. Optional subtle first-time control hint strip (above bottom panels, fades out automatically)
    let mut bottom_center_top = (h - bl_h - 14.0 * s).floor();
    if let Some(hint) = state.control_hint.as_deref() {
        if !hint.is_empty() {
            let pad_x = 8.0 * s;
            let pad_y = 4.0 * s;
            let max_ch = (((w - 28.0 * s) / (8.0 * s)) as usize).max(16);
            let txt = truncate_str(hint, max_ch);
            let tw = measure_text(&txt, s);
            let bw = tw + pad_x * 2.0;
            let bh = 8.0 * s + pad_y * 2.0;
            let bx = ((w - bw) * 0.5).floor();
            let by = (bottom_center_top - bh - 4.0 * s).floor();
            push_panel(
                verts,
                bx,
                by,
                bw,
                bh,
                1.0 * s,
                [14, 10, 6, 178],
                COL_AMBER_DIM,
            );
            push_text_shadow(verts, bx + pad_x, by + pad_y, s, &txt, COL_AMBER, COL_SHADOW);
            bottom_center_top = by;
        }
    }

    // 7. Bottom-center interact prompt (always stacked cleanly above hint strip & HP/AP corners)
    if let Some(prompt) = state.prompt.as_deref() {
        if !prompt.is_empty() {
            let (p_border, p_text) = match state.target {
                CrosshairTarget::Door => (COL_GREEN, COL_GREEN_TEXT),
                CrosshairTarget::Hostile => (COL_RED, COL_RED_BRIGHT),
                _ => (COL_AMBER, COL_AMBER_BRIGHT),
            };
            let pad_x = 12.0 * s;
            let pad_y = 6.0 * s;
            let max_ch = (((w - 32.0 * s) / (8.0 * s)) as usize).max(14);
            let txt = truncate_str(prompt, max_ch);
            let tw = measure_text(&txt, s);
            let th = 8.0 * s;
            let bw = tw + pad_x * 2.0;
            let bh = th + pad_y * 2.0;
            let bx = ((w - bw) * 0.5).floor();
            let by = (bottom_center_top - bh - 6.0 * s).floor();
            push_panel(verts, bx, by, bw, bh, 1.5 * s, COL_BG, p_border);
            push_text_shadow(verts, bx + pad_x, by + pad_y, s, &txt, p_text, COL_SHADOW);
        }
    }

    // 8. Optional new-game warm fade-in & opening welcome card ("AIN'T THAT A KICK IN THE HEAD")
    if let Some((title, subtitle, alpha)) = &state.intro_banner {
        let a = alpha.clamp(0.0, 1.0);
        if a > 0.01 {
            let fade_scrim = (a * 140.0) as u8;
            push_rect(verts, 0.0, 0.0, w, h, [14, 10, 5, fade_scrim]);
            let max_ch = (((w - 48.0 * s) / (8.0 * s)) as usize).max(18);
            let t_txt = truncate_str(title, max_ch);
            let s_txt = truncate_str(subtitle, max_ch);
            let tw = measure_text(&t_txt, s).max(measure_text(&s_txt, s));
            let bw = (tw + 28.0 * s).min(w - 24.0 * s);
            let bh = 42.0 * s;
            let bx = ((w - bw) * 0.5).floor();
            let by = (telemetry_bottom + 24.0 * s).min(h * 0.24).floor();
            push_double_panel(verts, bx, by, bw, bh, s, COL_BG_MODAL, COL_AMBER_BRIGHT);
            let t_w = measure_text(&t_txt, s);
            push_text_shadow(
                verts,
                (bx + (bw - t_w) * 0.5).floor(),
                by + 10.0 * s,
                s,
                &t_txt,
                COL_AMBER_BRIGHT,
                COL_SHADOW,
            );
            let s_w = measure_text(&s_txt, s);
            push_text_shadow(
                verts,
                (bx + (bw - s_w) * 0.5).floor(),
                by + 24.0 * s,
                s,
                &s_txt,
                COL_AMBER,
                COL_SHADOW,
            );
        }
    }
}

const COMPASS_HALF_SPAN_DEG: f32 = 85.0;

#[inline]
fn wrap_compass_deg(deg: f32) -> f32 {
    let mut a = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

fn draw_compass_bar(
    verts: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
    compass: &CompassState,
) {
    let mid_x = x + w * 0.5;
    let half_w = w * 0.5;
    let rule_y = (y + 10.0 * s).floor();
    let rule_h = (1.5 * s).max(1.0);

    // Compass baseline ruler + crisp left/right end caps
    push_rect(verts, x, rule_y, w, rule_h, COL_AMBER);
    push_rect(verts, x, rule_y - 3.0 * s, rule_h, 7.0 * s, COL_AMBER);
    push_rect(verts, x + w - rule_h, rule_y - 3.0 * s, rule_h, 7.0 * s, COL_AMBER);

    // Degree tick marks every 15 degrees
    for deg in (0..360).step_by(15) {
        let rel = wrap_compass_deg(deg as f32 - compass.player_yaw_deg);
        if rel.abs() > COMPASS_HALF_SPAN_DEG - 4.0 {
            continue;
        }
        let tx = (mid_x + (rel / COMPASS_HALF_SPAN_DEG) * half_w).floor();
        if deg % 45 == 0 {
            push_rect(verts, tx, rule_y - 2.5 * s, (1.5 * s).max(1.0), 5.5 * s, COL_AMBER);
        } else {
            push_rect(verts, tx, rule_y, (1.0 * s).max(1.0), 3.0 * s, COL_AMBER_DIM);
        }
    }

    // Center heading pip
    push_rect(
        verts,
        (mid_x - 1.0 * s).floor(),
        rule_y - 2.0 * s,
        (2.0 * s).max(2.0),
        5.0 * s,
        COL_AMBER_BRIGHT,
    );

    // Scrolling cardinal ticks (N, NE, E, SE, S, SW, W, NW)
    const CARDINALS: [(f32, &str, bool); 8] = [
        (0.0, "N", true),
        (45.0, "NE", false),
        (90.0, "E", true),
        (135.0, "SE", false),
        (180.0, "S", true),
        (225.0, "SW", false),
        (270.0, "W", true),
        (315.0, "NW", false),
    ];
    let label_y = (rule_y + 5.0 * s).floor();
    for &(deg, lbl, primary) in &CARDINALS {
        let rel = wrap_compass_deg(deg - compass.player_yaw_deg);
        let lw = measure_text(lbl, s);
        let lx = (mid_x + (rel / COMPASS_HALF_SPAN_DEG) * half_w - lw * 0.5).floor();
        if lx >= x + 1.0 && lx + lw <= x + w - 1.0 {
            let col = if primary {
                COL_AMBER_BRIGHT
            } else {
                COL_AMBER_DIM
            };
            push_text_shadow(verts, lx, label_y, s, lbl, col, COL_SHADOW);
        }
    }

    // Red hostile enemy ticks on the compass track
    for &hrel in &compass.hostile_rel_degs {
        let u = (hrel / COMPASS_HALF_SPAN_DEG).clamp(-0.96, 0.96);
        let hx = (mid_x + u * half_w).floor();
        let tw = (3.0 * s).max(2.0);
        let th = (7.0 * s).max(6.0);
        push_rect(verts, hx - tw * 0.5 - 1.0, rule_y - th + 1.0, tw + 2.0, th + 1.0, COL_SHADOW);
        push_rect(verts, hx - tw * 0.5, rule_y - th + 2.0, tw, th - 1.0, COL_RED_BRIGHT);
    }

    // Active Quest Waypoint Marker (downward amber chevron 'v', clamps smoothly at edges if behind)
    if let Some(wrel) = compass.waypoint_rel_deg {
        let behind_left = wrel < -COMPASS_HALF_SPAN_DEG;
        let behind_right = wrel > COMPASS_HALF_SPAN_DEG;
        let u = (wrel / COMPASS_HALF_SPAN_DEG).clamp(-0.95, 0.95);
        let wx = (mid_x + u * half_w).floor();
        let tip_y = rule_y - 1.5 * s;

        if behind_left {
            push_text_shadow(verts, x + 1.0 * s, y + 0.5 * s, s, "<", COL_AMBER_BRIGHT, COL_SHADOW);
        } else if behind_right {
            push_text_shadow(
                verts,
                (x + w - 9.0 * s).floor(),
                y + 0.5 * s,
                s,
                ">",
                COL_AMBER_BRIGHT,
                COL_SHADOW,
            );
        } else if compass.waypoint_is_door {
            // Hollow amber downward chevron (authentic Fallout door/cell-transition marker)
            let hh = 7.0 * s;
            let hw = 4.5 * s;
            let top_y = tip_y - hh;
            push_thick_line(verts, wx - hw, top_y, wx + hw, top_y, (1.5 * s).max(1.5), COL_AMBER_BRIGHT);
            push_thick_line(verts, wx - hw, top_y, wx, tip_y, (1.5 * s).max(1.5), COL_AMBER_BRIGHT);
            push_thick_line(verts, wx + hw, top_y, wx, tip_y, (1.5 * s).max(1.5), COL_AMBER_BRIGHT);
        } else {
            // Solid amber downward triangle (same-cell live target marker)
            let steps = 5;
            for i in 0..steps {
                let frac = 1.0 - (i as f32) / (steps as f32);
                let rw = (9.0 * s * frac).max(2.0 * s);
                let ry = tip_y - (steps - i) as f32 * (1.4 * s);
                push_rect(
                    verts,
                    (wx - rw * 0.5).floor(),
                    ry.floor(),
                    rw.ceil(),
                    (1.6 * s).ceil(),
                    COL_AMBER_BRIGHT,
                );
            }
        }
    }
}

fn draw_dialogue_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    dlg: &DialogueUiState,
) {
    // Subtle dark scrim so subtitle & choices pop clearly over interior/exterior scenes
    push_rect(verts, 0.0, 0.0, w, h, COL_DIM);

    let box_w = (w - 28.0 * s).min(580.0 * s);
    let box_x = ((w - box_w) * 0.5).floor();
    let line_h = 11.5 * s;
    let pad_x = 12.0 * s;
    let max_chars = (((box_w - pad_x * 2.0) / (8.0 * s)) as usize).max(20);

    // Top panel: Speaker name + wrapped response text
    let wrapped = wrap_text(&dlg.text, max_chars);
    let vis_lines = wrapped.len().clamp(2, 7);
    let top_h = 26.0 * s + (vis_lines as f32) * line_h + 14.0 * s;
    let top_y = (36.0 * s).min(h * 0.10).floor();
    push_double_panel(verts, box_x, top_y, box_w, top_h, s, COL_BG_MODAL, COL_AMBER);

    // Speaker title + optional page tag
    let spk_title = truncate_str(&dlg.speaker.to_ascii_uppercase(), max_chars.saturating_sub(10));
    push_text_shadow(
        verts,
        box_x + pad_x,
        top_y + 8.0 * s,
        s,
        &spk_title,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    if let Some(pl) = dlg.page_label.as_deref() {
        let pw = measure_text(pl, s);
        push_text_shadow(
            verts,
            box_x + box_w - pad_x - pw,
            top_y + 8.0 * s,
            s,
            pl,
            COL_AMBER_DIM,
            COL_SHADOW,
        );
    }
    push_rect(
        verts,
        box_x + pad_x,
        top_y + 20.0 * s,
        box_w - pad_x * 2.0,
        (1.0 * s).max(1.0),
        COL_AMBER_DIM,
    );

    for (i, line) in wrapped.iter().take(vis_lines).enumerate() {
        push_text_shadow(
            verts,
            box_x + pad_x,
            top_y + 26.0 * s + (i as f32) * line_h,
            s,
            line,
            COL_AMBER_BRIGHT,
            COL_SHADOW,
        );
    }

    // Bottom panel: Selectable player topics (or Continue prompt when multi-page)
    let row_h = 14.0 * s;
    let max_rows = if h < 520.0 { 6 } else { 7 };
    let choice_count = if dlg.has_more_pages {
        1
    } else {
        dlg.choices.len().min(max_rows).max(1)
    };
    let bot_h = 12.0 * s + (choice_count as f32) * row_h + 22.0 * s;
    let bot_y = (h - bot_h - 14.0 * s).max(top_y + top_h + 8.0 * s).floor();
    push_double_panel(verts, box_x, bot_y, box_w, bot_h, s, COL_BG_MODAL, COL_AMBER);

    if dlg.has_more_pages {
        let ry = bot_y + 9.0 * s;
        push_rect(verts, box_x + 8.0 * s, ry - 2.0 * s, box_w - 16.0 * s, row_h - 1.0 * s, COL_AMBER);
        push_text(
            verts,
            box_x + pad_x,
            ry + 1.0 * s,
            s,
            "> [Continue]",
            COL_DARK_TEXT,
        );
    } else {
        let total = dlg.choices.len();
        let scroll = if dlg.selected >= max_rows {
            dlg.selected + 1 - max_rows
        } else {
            0
        };
        for (vi, idx) in (scroll..(scroll + max_rows).min(total)).enumerate() {
            let ry = bot_y + 8.0 * s + (vi as f32) * row_h;
            let is_sel = idx == dlg.selected;
            let prefix = if is_sel { "> " } else { "  " };
            let label = format!("{prefix}{}", dlg.choices[idx]);
            let clipped = truncate_str(&label, max_chars);
            if is_sel {
                push_rect(
                    verts,
                    box_x + 8.0 * s,
                    ry - 1.5 * s,
                    box_w - 16.0 * s,
                    row_h - 1.0 * s,
                    COL_AMBER,
                );
                push_text(verts, box_x + pad_x, ry + 1.5 * s, s, &clipped, COL_DARK_TEXT);
            } else {
                push_text_shadow(
                    verts,
                    box_x + pad_x,
                    ry + 1.5 * s,
                    s,
                    &clipped,
                    COL_AMBER_BRIGHT,
                    COL_SHADOW,
                );
            }
        }
    }

    // Footer hint
    let hint = if dlg.has_more_pages {
        "[A/Enter/E] Continue   [B/Esc] Exit"
    } else {
        "[D-Pad/Stick] Select   [A/Enter/E] Choose   [B/Esc] Goodbye"
    };
    let hint_clipped = truncate_str(hint, max_chars);
    push_text_shadow(
        verts,
        box_x + pad_x,
        bot_y + bot_h - 14.0 * s,
        s,
        &hint_clipped,
        COL_AMBER_DIM,
        COL_SHADOW,
    );
}

fn draw_pipboy_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    pb: &PipBoyUiState,
) {
    push_rect(verts, 0.0, 0.0, w, h, COL_DIM);

    let pw = (w - 20.0 * s).min(600.0 * s);
    let ph = (h - 20.0 * s).min(340.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    push_double_panel(verts, px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    // Header strip: PIP-BOY 3000 + tabs
    let pad_x = 12.0 * s;
    let hdr_y = py + 9.0 * s;
    push_text_shadow(verts, px + pad_x, hdr_y, s, "PIP-BOY 3000", COL_AMBER_BRIGHT, COL_SHADOW);

    let tabs = [
        (PipBoyTab::Stats, "[1] STATS"),
        (PipBoyTab::Items, "[2] ITEMS"),
        (PipBoyTab::Data, "[3] DATA"),
    ];
    let mut tx = px + pw - pad_x;
    for (tab, label) in tabs.iter().rev() {
        let tw = measure_text(label, s) + 10.0 * s;
        tx -= tw + 4.0 * s;
        let active = pb.tab == *tab;
        if active {
            push_rect(verts, tx, hdr_y - 3.0 * s, tw, 14.0 * s, COL_AMBER);
            push_text(verts, tx + 5.0 * s, hdr_y, s, label, COL_DARK_TEXT);
        } else {
            push_panel(verts, tx, hdr_y - 3.0 * s, tw, 14.0 * s, 1.0 * s, COL_BG, COL_AMBER_DIM);
            push_text_shadow(verts, tx + 5.0 * s, hdr_y, s, label, COL_AMBER, COL_SHADOW);
        }
    }

    // Divider below header
    let content_top = py + 26.0 * s;
    let footer_y = py + ph - 17.0 * s;
    push_rect(verts, px + 8.0 * s, content_top - 3.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    push_rect(verts, px + 8.0 * s, footer_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let content_h = (footer_y - content_top - 6.0 * s).max(40.0 * s);

    match pb.tab {
        PipBoyTab::Stats => {
            let left_w = (pw - pad_x * 3.0) * 0.48;
            let right_x = px + pad_x * 2.0 + left_w;
            let right_w = pw - (right_x - px) - pad_x;

            // Left column: Vitals
            let mut y = content_top + 6.0 * s;
            let step = 16.0 * s;
            push_text_shadow(verts, px + pad_x, y, s, "COURIER STATUS", COL_AMBER_BRIGHT, COL_SHADOW);
            y += step;

            let hp_line = format!("HP: {:>3.0} / {:.0}", pb.hp.ceil(), pb.max_hp);
            push_text_shadow(verts, px + pad_x, y, s, &hp_line, COL_AMBER_BRIGHT, COL_SHADOW);
            push_bar(verts, px + pad_x, y + 10.0 * s, left_w, 6.0 * s, (pb.hp / pb.max_hp.max(1.0)).clamp(0.0, 1.0), COL_AMBER);
            y += 22.0 * s;

            let ap_line = format!("AP: {:>3.0} / {:.0}", pb.ap.ceil(), pb.max_ap);
            push_text_shadow(verts, px + pad_x, y, s, &ap_line, COL_AMBER_BRIGHT, COL_SHADOW);
            push_bar(verts, px + pad_x, y + 10.0 * s, left_w, 6.0 * s, (pb.ap / pb.max_ap.max(1.0)).clamp(0.0, 1.0), COL_AMBER);
            y += 24.0 * s;

            let rows = [
                format!("LEVEL:  {}", pb.level),
                format!("XP:     {} / {}", pb.xp, pb.xp_next),
                format!("DT:     {:.1}", pb.dt),
                format!("CAPS:   {}", pb.caps),
                format!("WEIGHT: {:.1} / {:.0}", pb.weight, pb.max_weight),
            ];
            for r in &rows {
                push_text_shadow(verts, px + pad_x, y, s, r, COL_AMBER, COL_SHADOW);
                y += 15.0 * s;
            }

            // Right column: S.P.E.C.I.A.L.
            let mut sy = content_top + 6.0 * s;
            push_text_shadow(verts, right_x, sy, s, "S.P.E.C.I.A.L.", COL_AMBER_BRIGHT, COL_SHADOW);
            sy += step;
            const LABELS: [&str; 7] = [
                "STR", "PER", "END", "CHA", "INT", "AGI", "LCK",
            ];
            for (i, name) in LABELS.iter().enumerate() {
                let v = pb.special[i];
                let line = format!("{name} {:>2}", v);
                push_text_shadow(verts, right_x, sy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
                let bar_x = right_x + 56.0 * s;
                let bar_w = (right_w - 58.0 * s).max(40.0 * s);
                push_bar(verts, bar_x, sy + 1.0 * s, bar_w, 7.0 * s, (v as f32 / 10.0).clamp(0.0, 1.0), COL_AMBER);
                sy += 17.0 * s;
            }
        }
        PipBoyTab::Items => {
            // Sub-category bar
            let cats = ["ALL", "WEAP", "ARMO", "AID", "AMMO", "MISC"];
            let mut cx = px + pad_x;
            let cat_y = content_top + 3.0 * s;
            for (i, label) in cats.iter().enumerate() {
                let cw = measure_text(label, s) + 8.0 * s;
                if i == pb.item_category_idx {
                    push_rect(verts, cx, cat_y - 2.0 * s, cw, 12.0 * s, COL_AMBER);
                    push_text(verts, cx + 4.0 * s, cat_y, s, label, COL_DARK_TEXT);
                } else {
                    push_text_shadow(verts, cx + 4.0 * s, cat_y, s, label, COL_AMBER_DIM, COL_SHADOW);
                }
                cx += cw + 4.0 * s;
            }
            let wg_str = format!("WG {:.0}/{:.0}  CAPS {}", pb.weight, pb.max_weight, pb.caps);
            let wg_w = measure_text(&wg_str, s);
            if px + pw - pad_x - wg_w > cx + 6.0 * s {
                push_text_shadow(verts, px + pw - pad_x - wg_w, cat_y, s, &wg_str, COL_AMBER, COL_SHADOW);
            }

            let list_y = cat_y + 15.0 * s;
            let list_h = (footer_y - list_y - 8.0 * s).max(40.0 * s);
            let left_w = (pw - pad_x * 3.0) * 0.56;
            let right_x = px + pad_x * 2.0 + left_w;
            let right_w = pw - (right_x - px) - pad_x;

            // Vertical divider between list and detail card
            push_rect(verts, right_x - 6.0 * s, list_y, (1.0 * s).max(1.0), list_h, COL_AMBER_DIM);

            let row_h = 14.0 * s;
            let max_rows = ((list_h / row_h).floor() as usize).clamp(4, 15);
            let max_ch = ((left_w / (8.0 * s)) as usize).max(14);

            if pb.items.is_empty() {
                push_text_shadow(verts, px + pad_x, list_y + 6.0 * s, s, "(No items in category)", COL_AMBER_DIM, COL_SHADOW);
            } else {
                let scroll = if pb.item_selected >= max_rows {
                    pb.item_selected + 1 - max_rows
                } else {
                    0
                };
                for (vi, idx) in (scroll..(scroll + max_rows).min(pb.items.len())).enumerate() {
                    let item = &pb.items[idx];
                    let ry = list_y + (vi as f32) * row_h;
                    let is_sel = idx == pb.item_selected;
                    let eq = if item.equipped { "[E] " } else { "    " };
                    let qty = if item.count > 1 {
                        format!(" ({})", item.count)
                    } else {
                        String::new()
                    };
                    let label = format!("{eq}{}{qty}", item.name);
                    let clipped = truncate_str(&label, max_ch);
                    if is_sel {
                        push_rect(verts, px + pad_x - 2.0 * s, ry - 1.5 * s, left_w + 2.0 * s, row_h - 1.0 * s, COL_AMBER);
                        push_text(verts, px + pad_x, ry + 1.5 * s, s, &clipped, COL_DARK_TEXT);
                    } else {
                        let col = if item.equipped { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
                        push_text_shadow(verts, px + pad_x, ry + 1.5 * s, s, &clipped, col, COL_SHADOW);
                    }
                }
            }

            // Right detail card for selected item
            if let Some(sel) = pb.items.get(pb.item_selected) {
                let d_chars = ((right_w / (8.0 * s)) as usize).max(12);
                let mut dy = list_y + 2.0 * s;
                for line in wrap_text(&sel.name, d_chars).into_iter().take(2) {
                    push_text_shadow(verts, right_x, dy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
                    dy += 12.0 * s;
                }
                if sel.equipped {
                    push_text_shadow(verts, right_x, dy, s, "[EQUIPPED]", COL_GREEN_TEXT, COL_SHADOW);
                    dy += 12.0 * s;
                }
                push_rect(verts, right_x, dy, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                dy += 6.0 * s;
                for line in &sel.detail_lines {
                    let clipped = truncate_str(line, d_chars);
                    push_text_shadow(verts, right_x, dy, s, &clipped, COL_AMBER, COL_SHADOW);
                    dy += 13.0 * s;
                }
                if !sel.action_hint.is_empty() {
                    let hint = truncate_str(&sel.action_hint, d_chars);
                    push_text_shadow(
                        verts,
                        right_x,
                        list_y + list_h - 12.0 * s,
                        s,
                        &hint,
                        COL_AMBER_BRIGHT,
                        COL_SHADOW,
                    );
                }
            }
        }
        PipBoyTab::Data => {
            let max_ch = (((pw - pad_x * 2.0) / (8.0 * s)) as usize).max(20);
            let mut y = content_top + 4.0 * s;
            push_text_shadow(verts, px + pad_x, y, s, "ACTIVE QUESTS", COL_AMBER_BRIGHT, COL_SHADOW);
            y += 13.0 * s;

            let max_q = if content_h > 220.0 * s { 3 } else { 2 };
            for q in pb.quests.iter().take(max_q) {
                let tag = if q.completed { "[DONE] " } else { "[*] " };
                let title = truncate_str(&format!("{tag}{}", q.title), max_ch);
                let tcol = if q.completed { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
                push_text_shadow(verts, px + pad_x, y, s, &title, tcol, COL_SHADOW);
                y += 11.0 * s;
                let obj = truncate_str(&format!("    {}", q.objective), max_ch);
                push_text_shadow(verts, px + pad_x, y, s, &obj, COL_AMBER, COL_SHADOW);
                y += 13.0 * s;
            }

            y += 3.0 * s;
            push_rect(verts, px + pad_x, y, pw - pad_x * 2.0, (1.0 * s).max(1.0), COL_AMBER_DIM);
            y += 6.0 * s;
            push_text_shadow(verts, px + pad_x, y, s, "SAVE / LOAD & FAST TRAVEL", COL_AMBER_BRIGHT, COL_SHADOW);
            y += 13.0 * s;

            let row_h = 13.5 * s;
            let avail_rows = (((footer_y - y - 6.0 * s) / row_h).floor() as usize).clamp(3, 8);
            let scroll = if pb.data_selected >= avail_rows {
                pb.data_selected + 1 - avail_rows
            } else {
                0
            };
            for (vi, idx) in (scroll..(scroll + avail_rows).min(pb.data_actions.len())).enumerate() {
                let ry = y + (vi as f32) * row_h;
                let is_sel = idx == pb.data_selected;
                let prefix = if is_sel { "> " } else { "  " };
                let label = truncate_str(&format!("{prefix}{}", pb.data_actions[idx]), max_ch);
                if is_sel {
                    push_rect(verts, px + pad_x - 2.0 * s, ry - 1.5 * s, pw - pad_x * 2.0 + 4.0 * s, row_h - 1.0 * s, COL_AMBER);
                    push_text(verts, px + pad_x, ry + 1.0 * s, s, &label, COL_DARK_TEXT);
                } else {
                    push_text_shadow(verts, px + pad_x, ry + 1.0 * s, s, &label, COL_AMBER_BRIGHT, COL_SHADOW);
                }
            }
        }
    }

    // Bottom legend (fits comfortably within both 1280x720 and 640x480 panels)
    let legend = match pb.tab {
        PipBoyTab::Items => "[L1/R1/1-3] Tab  [L/R] Cat  [UP/DN] Move  [A/Enter] Use  [B/Tab] Close",
        PipBoyTab::Data => "[L1/R1/1-3] Tab  [UP/DN] Select  [A/Enter] Activate  [B/Tab] Close",
        PipBoyTab::Stats => "[L1/R1/1-3] Tab  [F5] Quick Save  [F9] Quick Load  [B/Tab] Close",
    };
    let max_leg = (((pw - pad_x * 2.0) / (8.0 * s)) as usize).max(16);
    let clipped = truncate_str(legend, max_leg);
    push_text_shadow(verts, px + pad_x, footer_y, s, &clipped, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_loot_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    loot: &LootUiState,
) {
    push_rect(verts, 0.0, 0.0, w, h, COL_DIM);

    let pw = (w - 32.0 * s).min(430.0 * s);
    let ph = (h - 32.0 * s).min(260.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    push_double_panel(verts, px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad_x = 12.0 * s;
    let max_ch = (((pw - pad_x * 2.0) / (8.0 * s)) as usize).max(18);
    let title = truncate_str(&loot.title.to_ascii_uppercase(), max_ch);
    push_text_shadow(verts, px + pad_x, py + 9.0 * s, s, &title, COL_AMBER_BRIGHT, COL_SHADOW);
    push_rect(verts, px + 8.0 * s, py + 22.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);

    let list_y = py + 28.0 * s;
    let footer_y = py + ph - 17.0 * s;
    let list_h = (footer_y - list_y - 6.0 * s).max(30.0 * s);
    let row_h = 14.0 * s;
    let max_rows = ((list_h / row_h).floor() as usize).clamp(3, 12);

    if loot.items.is_empty() {
        push_text_shadow(verts, px + pad_x, list_y + 8.0 * s, s, "(Empty)", COL_AMBER_DIM, COL_SHADOW);
    } else {
        let scroll = if loot.selected >= max_rows {
            loot.selected + 1 - max_rows
        } else {
            0
        };
        for (vi, idx) in (scroll..(scroll + max_rows).min(loot.items.len())).enumerate() {
            let it = &loot.items[idx];
            let ry = list_y + (vi as f32) * row_h;
            let is_sel = idx == loot.selected;
            let qty = if it.count > 1 {
                format!(" x{}", it.count)
            } else {
                String::new()
            };
            let right = format!("WT {:.1} VAL {}", it.weight, it.value);
            let left_max = max_ch.saturating_sub(right.len() + 2).max(6);
            let left = truncate_str(&format!("{}{qty}", it.name), left_max);
            if is_sel {
                push_rect(verts, px + 8.0 * s, ry - 1.5 * s, pw - 16.0 * s, row_h - 1.0 * s, COL_AMBER);
                push_text(verts, px + pad_x, ry + 1.5 * s, s, &left, COL_DARK_TEXT);
                let rw = measure_text(&right, s);
                push_text(verts, px + pw - pad_x - rw, ry + 1.5 * s, s, &right, COL_DARK_TEXT);
            } else {
                push_text_shadow(verts, px + pad_x, ry + 1.5 * s, s, &left, COL_AMBER_BRIGHT, COL_SHADOW);
                let rw = measure_text(&right, s);
                push_text_shadow(verts, px + pw - pad_x - rw, ry + 1.5 * s, s, &right, COL_AMBER, COL_SHADOW);
            }
        }
    }

    push_rect(verts, px + 8.0 * s, footer_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
    let hint = truncate_str("[A/Enter/E] Take   [X/R] Take All   [B/Esc] Close", max_ch);
    push_text_shadow(verts, px + pad_x, footer_y, s, &hint, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_vats_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    vats: &VatsUiState,
    telemetry_bottom: f32,
) {
    // Subtle Vault-Tec green/amber outer targeting frame (keeps the 3D target brightly visible)
    let edge = (2.0 * s).max(2.0);
    let frame_col = [110, 230, 130, 170];
    let brk = 18.0 * s;
    let m = 6.0 * s;
    // 4 outer targeting corner brackets
    push_rect(verts, m, m, brk, edge, frame_col);
    push_rect(verts, m, m, edge, brk, frame_col);
    push_rect(verts, w - m - brk, m, brk, edge, frame_col);
    push_rect(verts, w - m - edge, m, edge, brk, frame_col);
    push_rect(verts, m, h - m - edge, brk, edge, frame_col);
    push_rect(verts, m, h - m - brk, edge, brk, frame_col);
    push_rect(verts, w - m - brk, h - m - edge, brk, edge, frame_col);
    push_rect(verts, w - m - edge, h - m - brk, edge, brk, frame_col);

    // Center targeting reticle brackets framed squarely on the aimed target
    let cx = (w * 0.50).floor();
    let cy = (h * 0.50).floor();
    let r = 34.0 * s;
    let bl = 10.0 * s;
    let rcol = if vats.executing_idx.is_some() {
        COL_RED_BRIGHT
    } else {
        COL_GREEN
    };
    push_rect(verts, cx - r, cy - r, bl, edge, rcol);
    push_rect(verts, cx - r, cy - r, edge, bl, rcol);
    push_rect(verts, cx + r - bl, cy - r, bl, edge, rcol);
    push_rect(verts, cx + r - edge, cy - r, edge, bl, rcol);
    push_rect(verts, cx - r, cy + r - edge, bl, edge, rcol);
    push_rect(verts, cx - r, cy + r - bl, edge, bl, rcol);
    push_rect(verts, cx + r - bl, cy + r - edge, bl, edge, rcol);
    push_rect(verts, cx + r - edge, cy + r - bl, edge, bl, rcol);

    // Top-center Target Header + HP Bar with projected damage preview
    let hdr_w = (320.0 * s).min(w - 28.0 * s);
    let hdr_h = 38.0 * s;
    let hdr_x = ((w - hdr_w) * 0.5).floor();
    let hdr_y = (telemetry_bottom + 6.0 * s).floor();
    push_double_panel(verts, hdr_x, hdr_y, hdr_w, hdr_h, s, COL_BG_MODAL, COL_GREEN);

    let idx_tag = if vats.target_count > 1 {
        format!(" [{}/{}]", vats.target_idx + 1, vats.target_count)
    } else {
        String::new()
    };
    let left_hdr = format!("V.A.T.S. {}{}", vats.target_name.to_ascii_uppercase(), idx_tag);
    let right_hdr = format!("{:.0}u", vats.distance);
    let max_hdr_ch = (((hdr_w - 16.0 * s) / (8.0 * s)) as usize).max(12);
    let left_clip = truncate_str(&left_hdr, max_hdr_ch.saturating_sub(right_hdr.len() + 2).max(8));
    push_text_shadow(verts, hdr_x + 8.0 * s, hdr_y + 7.0 * s, s, &left_clip, COL_GREEN_TEXT, COL_SHADOW);
    let rw = measure_text(&right_hdr, s);
    push_text_shadow(verts, hdr_x + hdr_w - 8.0 * s - rw, hdr_y + 7.0 * s, s, &right_hdr, COL_AMBER_BRIGHT, COL_SHADOW);

    // HP bar with projected queued-shot damage highlighted in bright amber
    let hp_x = hdr_x + 8.0 * s;
    let hp_y = hdr_y + 20.0 * s;
    let hp_max = vats.target_max_hp.max(1.0);
    let cur_frac = (vats.target_hp / hp_max).clamp(0.0, 1.0);
    let after_hp = (vats.target_hp - vats.projected_damage).max(0.0);
    let after_frac = (after_hp / hp_max).clamp(0.0, 1.0);
    let dmg_tag = if vats.projected_damage > 0.5 {
        if after_hp <= 0.01 {
            format!(" -{:.0} KILL!", vats.projected_damage)
        } else {
            format!(" -{:.0} DMG", vats.projected_damage)
        }
    } else {
        format!(" {:.0}/{:.0}", vats.target_hp.ceil(), hp_max)
    };
    let dmg_w = measure_text(&dmg_tag, s);
    let bar_w = (hdr_w - 18.0 * s - dmg_w).max(60.0 * s);
    push_rect(verts, hp_x, hp_y + 1.0 * s, bar_w, 8.0 * s, COL_BAR_TRACK);
    let cur_w = (bar_w * cur_frac).floor();
    let aft_w = (bar_w * after_frac).floor();
    if cur_w > aft_w {
        push_rect(verts, hp_x + aft_w, hp_y + 1.0 * s, cur_w - aft_w, 8.0 * s, COL_AMBER_BRIGHT);
    }
    if aft_w > 0.5 {
        push_rect(verts, hp_x, hp_y + 1.0 * s, aft_w, 8.0 * s, COL_RED);
    }
    let tag_col = if vats.projected_damage > 0.5 && after_hp <= 0.01 {
        COL_GREEN_TEXT
    } else {
        COL_AMBER_BRIGHT
    };
    push_text_shadow(verts, hp_x + bar_w + 2.0 * s, hp_y + 1.0 * s, s, &dmg_tag, tag_col, COL_SHADOW);

    // Right-side Body Part Targeting Panel
    let bp_w = (224.0 * s).min(w * 0.44);
    let bp_h = 138.0 * s;
    let bp_x = (w - bp_w - 12.0 * s).floor();
    let bp_y = (hdr_y + hdr_h + 10.0 * s).floor();
    push_double_panel(verts, bp_x, bp_y, bp_w, bp_h, s, COL_BG_MODAL, COL_AMBER);

    let pad = 9.0 * s;
    push_text_shadow(verts, bp_x + pad, bp_y + 7.0 * s, s, "BODY PARTS", COL_GREEN_TEXT, COL_SHADOW);
    let cost_s = format!("{:.0} AP/SHOT", vats.ap_cost);
    let cw = measure_text(&cost_s, s);
    push_text_shadow(verts, bp_x + bp_w - pad - cw, bp_y + 7.0 * s, s, &cost_s, COL_AMBER, COL_SHADOW);
    push_rect(verts, bp_x + 7.0 * s, bp_y + 19.0 * s, bp_w - 14.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let row_h = 17.0 * s;
    let row_y0 = bp_y + 24.0 * s;
    let bp_max_ch = (((bp_w - pad * 2.0) / (8.0 * s)) as usize).max(14);
    for (i, part) in vats.parts.iter().take(5).enumerate() {
        let ry = row_y0 + (i as f32) * row_h;
        let is_sel = i == vats.selected_part;
        let qtag = if part.queued_count > 0 {
            format!(" x{}", part.queued_count)
        } else {
            String::new()
        };
        let left = format!("{}{}", part.label, qtag);
        let right = format!("{:>2}% {}", part.hit_chance, part.mult_label);
        let left_clip = truncate_str(&left, bp_max_ch.saturating_sub(right.len() + 1).max(6));
        let rw = measure_text(&right, s);
        if is_sel {
            push_rect(verts, bp_x + 7.0 * s, ry - 1.5 * s, bp_w - 14.0 * s, row_h - 1.5 * s, COL_AMBER);
            push_text(verts, bp_x + pad, ry + 2.0 * s, s, &left_clip, COL_DARK_TEXT);
            push_text(verts, bp_x + bp_w - pad - rw, ry + 2.0 * s, s, &right, COL_DARK_TEXT);
        } else {
            let pct_col = if part.hit_chance >= 70 {
                COL_GREEN_TEXT
            } else if part.hit_chance >= 40 {
                COL_AMBER_BRIGHT
            } else {
                COL_RED_BRIGHT
            };
            push_text_shadow(verts, bp_x + pad, ry + 2.0 * s, s, &left_clip, COL_AMBER_BRIGHT, COL_SHADOW);
            push_text_shadow(verts, bp_x + bp_w - pad - rw, ry + 2.0 * s, s, &right, pct_col, COL_SHADOW);
        }
    }

    // Selected body part detail footer inside panel
    if let Some(sel) = vats.parts.get(vats.selected_part) {
        let dy = bp_y + bp_h - 18.0 * s;
        push_rect(verts, bp_x + 7.0 * s, dy - 4.0 * s, bp_w - 14.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
        let det = format!("EST DMG {:.0}   HIT {}%", sel.damage, sel.hit_chance);
        let det_clip = truncate_str(&det, bp_max_ch);
        push_text_shadow(verts, bp_x + pad, dy, s, &det_clip, COL_AMBER_BRIGHT, COL_SHADOW);
    }

    // Bottom bar area: left = Queued Shots strip, right = AP & Weapon status
    let foot_h = 18.0 * s;
    let foot_y = (h - foot_h - 6.0 * s).floor();
    let bot_h = 46.0 * s;
    let bot_y = (foot_y - bot_h - 6.0 * s).floor();

    // Bottom-left Queued Shots panel
    let q_w = ((w - 30.0 * s) * 0.56).floor();
    let q_x = 12.0 * s;
    push_panel(verts, q_x, bot_y, q_w, bot_h, 1.5 * s, COL_BG_MODAL, COL_GREEN);
    let q_max_ch = (((q_w - 16.0 * s) / (8.0 * s)) as usize).max(14);
    let q_hdr = if let Some(ei) = vats.executing_idx {
        format!("EXECUTING V.A.T.S. SHOT {}/{}", ei + 1, vats.queued_labels.len())
    } else if !vats.status_line.is_empty() {
        vats.status_line.clone()
    } else {
        format!("QUEUED SHOTS ({})", vats.queued_labels.len())
    };
    let q_hdr_clip = truncate_str(&q_hdr, q_max_ch);
    push_text_shadow(verts, q_x + 8.0 * s, bot_y + 7.0 * s, s, &q_hdr_clip, COL_GREEN_TEXT, COL_SHADOW);

    if vats.queued_labels.is_empty() {
        let empty = truncate_str("Press [Enter/A] to queue shots", q_max_ch);
        push_text_shadow(verts, q_x + 8.0 * s, bot_y + 23.0 * s, s, &empty, COL_AMBER_DIM, COL_SHADOW);
    } else {
        let mut chip_x = q_x + 8.0 * s;
        let chip_y = bot_y + 22.0 * s;
        let chip_limit = q_x + q_w - 8.0 * s;
        for (i, lbl) in vats.queued_labels.iter().enumerate() {
            let chip = format!("[{}:{}]", i + 1, lbl);
            let cw = measure_text(&chip, s) + 6.0 * s;
            if chip_x + cw > chip_limit {
                break;
            }
            let active = vats.executing_idx == Some(i);
            let bg = if active { COL_GREEN } else { COL_AMBER };
            push_rect(verts, chip_x, chip_y - 2.0 * s, cw, 13.0 * s, bg);
            push_text(verts, chip_x + 3.0 * s, chip_y + 0.5 * s, s, &chip, COL_DARK_TEXT);
            chip_x += cw + 4.0 * s;
        }
    }

    // Bottom-right AP & Weapon panel
    let ap_w = (w - q_x - q_w - 18.0 * s).max(140.0 * s);
    let ap_x = q_x + q_w + 6.0 * s;
    push_panel(verts, ap_x, bot_y, ap_w, bot_h, 1.5 * s, COL_BG_MODAL, COL_AMBER);
    let ap_max_ch = (((ap_w - 16.0 * s) / (8.0 * s)) as usize).max(12);
    let committed = (vats.ap_current - vats.ap_remaining).max(0.0);
    let ap_hdr = if committed > 0.5 {
        format!("AP {:.0}/{:.0} (-{:.0})", vats.ap_remaining.floor(), vats.ap_max, committed.ceil())
    } else {
        format!("AP {:.0}/{:.0}", vats.ap_current.floor(), vats.ap_max)
    };
    push_text_shadow(
        verts,
        ap_x + 8.0 * s,
        bot_y + 6.0 * s,
        s,
        &truncate_str(&ap_hdr, ap_max_ch),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    // Dual-layer AP bar (green = free after queue, amber = committed, dark = empty)
    let ap_bar_w = ap_w - 16.0 * s;
    let ap_max = vats.ap_max.max(1.0);
    let cur_ap_w = (ap_bar_w * (vats.ap_current / ap_max).clamp(0.0, 1.0)).floor();
    let rem_ap_w = (ap_bar_w * (vats.ap_remaining / ap_max).clamp(0.0, 1.0)).floor();
    push_rect(verts, ap_x + 8.0 * s, bot_y + 18.0 * s, ap_bar_w, 7.0 * s, COL_BAR_TRACK);
    if cur_ap_w > rem_ap_w {
        push_rect(verts, ap_x + 8.0 * s + rem_ap_w, bot_y + 18.0 * s, cur_ap_w - rem_ap_w, 7.0 * s, COL_AMBER_BRIGHT);
    }
    if rem_ap_w > 0.5 {
        push_rect(verts, ap_x + 8.0 * s, bot_y + 18.0 * s, rem_ap_w, 7.0 * s, COL_GREEN);
    }
    let weap_line = format!("{}  {}", vats.weapon_name, vats.ammo_label);
    push_text_shadow(
        verts,
        ap_x + 8.0 * s,
        bot_y + 30.0 * s,
        s,
        &truncate_str(&weap_line, ap_max_ch),
        COL_AMBER,
        COL_SHADOW,
    );

    // Bottom full-width controls bar
    let foot_w = w - 24.0 * s;
    push_panel(verts, 12.0 * s, foot_y, foot_w, foot_h, 1.0 * s, COL_BG_MODAL, COL_AMBER_DIM);
    let foot_ch = (((foot_w - 12.0 * s) / (8.0 * s)) as usize).max(20);
    let hint = if vats.executing_idx.is_some() {
        "Executing V.A.T.S. sequence..."
    } else {
        "[UP/DN] Part  [L/R/L1/R1] Target  [A/Enter] Queue  [X/R2/E] Fire  [B] Back"
    };
    let hclip = truncate_str(hint, foot_ch);
    let hw = measure_text(&hclip, s);
    push_text_shadow(
        verts,
        ((w - hw) * 0.5).floor(),
        foot_y + 5.0 * s,
        s,
        &hclip,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
}

fn draw_barter_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    barter: &BarterUiState,
) {
    push_rect(verts, 0.0, 0.0, w, h, COL_DIM);

    let pw = (w - 20.0 * s).min(612.0 * s);
    let ph = (h - 24.0 * s).min(326.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    push_double_panel(verts, px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 10.0 * s;
    let hdr_y = py + 8.0 * s;
    let disc_tag = if barter.discount_pct > 0 {
        format!(" (-{}%)", barter.discount_pct)
    } else {
        String::new()
    };
    let title = format!("BARTER: {}{}", barter.merchant_name.to_ascii_uppercase(), disc_tag);
    let caps_str = format!("YOU {}c  |  VENDOR {}c", barter.player_caps, barter.merchant_caps);
    let max_hdr = (((pw - pad * 2.0) / (8.0 * s)) as usize).max(20);
    let title_clip = truncate_str(&title, max_hdr.saturating_sub(caps_str.len() + 2).max(10));
    push_text_shadow(verts, px + pad, hdr_y, s, &title_clip, COL_AMBER_BRIGHT, COL_SHADOW);
    let cw = measure_text(&caps_str, s);
    push_text_shadow(verts, px + pw - pad - cw, hdr_y, s, &caps_str, COL_GREEN_TEXT, COL_SHADOW);

    let div_y = py + 22.0 * s;
    push_rect(verts, px + 8.0 * s, div_y, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);

    let footer_y = py + ph - 16.0 * s;
    let status_y = footer_y - 16.0 * s;
    push_rect(verts, px + 8.0 * s, status_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    // Dual panes
    let gap = 10.0 * s;
    let pane_w = ((pw - pad * 2.0 - gap) * 0.5).floor();
    let left_x = px + pad;
    let right_x = left_x + pane_w + gap;
    let tab_y = div_y + 5.0 * s;
    let list_y = tab_y + 16.0 * s;
    let list_h = (status_y - list_y - 8.0 * s).max(40.0 * s);

    // Center vertical divider
    push_rect(verts, left_x + pane_w + gap * 0.5, div_y + 3.0 * s, (1.0 * s).max(1.0), status_y - div_y - 8.0 * s, COL_AMBER_DIM);

    let draw_pane = |verts: &mut Vec<HudVertex>,
                     x: f32,
                     header: &str,
                     rows: &[BarterRow],
                     selected: usize,
                     active: bool,
                     empty_msg: &str| {
        let max_ch = ((pane_w / (8.0 * s)) as usize).max(12);
        let hclip = truncate_str(header, max_ch);
        if active {
            push_rect(verts, x, tab_y - 2.0 * s, pane_w, 13.0 * s, COL_AMBER);
            push_text(verts, x + 4.0 * s, tab_y + 0.5 * s, s, &hclip, COL_DARK_TEXT);
        } else {
            push_panel(verts, x, tab_y - 2.0 * s, pane_w, 13.0 * s, 1.0 * s, COL_BG, COL_AMBER_DIM);
            push_text_shadow(verts, x + 4.0 * s, tab_y + 0.5 * s, s, &hclip, COL_AMBER_DIM, COL_SHADOW);
        }

        let row_h = 14.0 * s;
        let max_rows = ((list_h / row_h).floor() as usize).clamp(3, 14);
        if rows.is_empty() {
            push_text_shadow(verts, x + 4.0 * s, list_y + 6.0 * s, s, empty_msg, COL_AMBER_DIM, COL_SHADOW);
            return;
        }
        let scroll = if selected >= max_rows {
            selected + 1 - max_rows
        } else {
            0
        };
        for (vi, idx) in (scroll..(scroll + max_rows).min(rows.len())).enumerate() {
            let row = &rows[idx];
            let ry = list_y + (vi as f32) * row_h;
            let is_sel = active && idx == selected;
            let qty = if row.count > 1 {
                format!(" ({})", row.count)
            } else {
                String::new()
            };
            let price = format!("{}c", row.price);
            let name_max = max_ch.saturating_sub(price.len() + 2).max(5);
            let left = truncate_str(&format!("{}{}", row.name, qty), name_max);
            let pr_w = measure_text(&price, s);
            if is_sel {
                push_rect(verts, x, ry - 1.5 * s, pane_w, row_h - 1.0 * s, COL_AMBER);
                push_text(verts, x + 3.0 * s, ry + 1.5 * s, s, &left, COL_DARK_TEXT);
                push_text(verts, x + pane_w - 3.0 * s - pr_w, ry + 1.5 * s, s, &price, COL_DARK_TEXT);
            } else {
                let ncol = if active { COL_AMBER_BRIGHT } else { COL_AMBER };
                let pcol = if row.affordable { COL_GREEN_TEXT } else { COL_RED_BRIGHT };
                push_text_shadow(verts, x + 3.0 * s, ry + 1.5 * s, s, &left, ncol, COL_SHADOW);
                push_text_shadow(verts, x + pane_w - 3.0 * s - pr_w, ry + 1.5 * s, s, &price, pcol, COL_SHADOW);
            }
        }
    };

    draw_pane(
        verts,
        left_x,
        "YOUR ITEMS (SELL)",
        &barter.player_rows,
        barter.player_selected,
        barter.active_pane == 0,
        "(No sellable items)",
    );
    draw_pane(
        verts,
        right_x,
        "MERCHANT STOCK (BUY)",
        &barter.merchant_rows,
        barter.merchant_selected,
        barter.active_pane == 1,
        "(Out of stock)",
    );

    // Status & footer
    let st_clip = truncate_str(&barter.status_line, max_hdr);
    push_text_shadow(verts, px + pad, status_y, s, &st_clip, COL_AMBER_BRIGHT, COL_SHADOW);
    let hint = truncate_str("[L/R/L1/R1] Pane  [UP/DN] Select  [Enter/A] Trade  [Esc/B] Close", max_hdr);
    push_text_shadow(verts, px + pad, footer_y, s, &hint, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_lockpick_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    lp: &LockpickUiState,
) {
    push_rect(verts, 0.0, 0.0, w, h, COL_DIM);

    let pw = (w - 28.0 * s).min(450.0 * s);
    let ph = (h - 28.0 * s).min(276.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    push_double_panel(verts, px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 12.0 * s;
    let max_ch = (((pw - pad * 2.0) / (8.0 * s)) as usize).max(20);
    let diff = format!("[{}]", lp.difficulty_label.to_ascii_uppercase());
    let title = format!("LOCKPICK: {}", lp.target_name.to_ascii_uppercase());
    let tclip = truncate_str(&title, max_ch.saturating_sub(diff.len() + 2).max(10));
    push_text_shadow(verts, px + pad, py + 9.0 * s, s, &tclip, COL_AMBER_BRIGHT, COL_SHADOW);
    let dw = measure_text(&diff, s);
    let diff_col = if lp.unlocked { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
    push_text_shadow(verts, px + pw - pad - dw, py + 9.0 * s, s, &diff, diff_col, COL_SHADOW);
    push_rect(verts, px + 8.0 * s, py + 23.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);

    // Left visual lock cylinder
    let cx = px + pw * 0.30;
    let cy = py + ph * 0.54;
    let outer_r = 66.0 * s;
    let inner_r = 42.0 * s;
    let ring_col = if lp.unlocked {
        COL_GREEN
    } else if lp.binding {
        COL_RED_BRIGHT
    } else {
        COL_AMBER
    };
    push_circle_ring(verts, cx, cy, outer_r, 3.0 * s, 32, ring_col);
    push_circle_ring(verts, cx, cy, inner_r, 2.0 * s, 28, COL_AMBER_DIM);

    // Angle tick marks around the top semi-circle (-90..+90 deg)
    for deg in (-90..=90).step_by(30) {
        let rad = (deg as f32).to_radians();
        let dir_x = rad.sin();
        let dir_y = -rad.cos();
        let r0 = outer_r - 7.0 * s;
        let r1 = outer_r - 1.5 * s;
        push_thick_line(
            verts,
            cx + dir_x * r0,
            cy + dir_y * r0,
            cx + dir_x * r1,
            cy + dir_y * r1,
            (1.5 * s).max(1.5),
            COL_AMBER_DIM,
        );
    }

    // Rotating keyhole slot inside inner cylinder (rotates 0..90 deg clockwise as cylinder_turn 0..1)
    let turn_rad = (lp.cylinder_turn.clamp(0.0, 1.0) * 90.0).to_radians();
    let kx = turn_rad.sin();
    let ky = -turn_rad.cos();
    push_thick_line(
        verts,
        cx - kx * 18.0 * s,
        cy - ky * 18.0 * s,
        cx + kx * 22.0 * s,
        cy + ky * 22.0 * s,
        5.5 * s,
        COL_BAR_TRACK,
    );
    push_thick_line(
        verts,
        cx - kx * 16.0 * s,
        cy - ky * 16.0 * s,
        cx + kx * 20.0 * s,
        cy + ky * 20.0 * s,
        2.5 * s,
        ring_col,
    );

    // Tension wrench blade extending downward-right from keyhole bottom
    let wx0 = cx - kx * 14.0 * s;
    let wy0 = cy - ky * 14.0 * s;
    let w_rad = turn_rad + 145.0_f32.to_radians();
    push_thick_line(
        verts,
        wx0,
        wy0,
        wx0 + w_rad.sin() * 44.0 * s,
        wy0 - w_rad.cos() * 44.0 * s,
        3.0 * s,
        COL_AMBER_DIM,
    );

    // Bobby-pin needle pointing at `pin_angle_deg` (with slight vibration when binding!)
    let jitter = if lp.binding {
        ((lp.pin_stress * 37.0).sin()) * 3.0
    } else {
        0.0
    };
    let pin_rad = (lp.pin_angle_deg + jitter).to_radians();
    let px_dir = pin_rad.sin();
    let py_dir = -pin_rad.cos();
    let pin_col = if lp.binding {
        COL_RED_BRIGHT
    } else if lp.unlocked {
        COL_GREEN_TEXT
    } else {
        COL_AMBER_BRIGHT
    };
    push_thick_line(
        verts,
        cx,
        cy,
        cx + px_dir * (outer_r + 6.0 * s),
        cy + py_dir * (outer_r + 6.0 * s),
        2.5 * s,
        pin_col,
    );
    // Pin tip cap
    push_rect(
        verts,
        cx + px_dir * (outer_r + 6.0 * s) - 2.5 * s,
        cy + py_dir * (outer_r + 6.0 * s) - 2.5 * s,
        5.0 * s,
        5.0 * s,
        pin_col,
    );

    // Right info column
    let rx = px + pw * 0.56;
    let rw = px + pw - pad - rx;
    let rch = ((rw / (8.0 * s)) as usize).max(12);
    let mut y = py + 34.0 * s;
    let lines = [
        format!("LOCK LVL:  {}", lp.lock_level),
        format!("SKILL:     {}", lp.player_skill),
        format!("BOBBY PIN: {}", lp.bobby_pins),
        format!("PIN ANGLE: {:+.0} DEG", lp.pin_angle_deg),
    ];
    for line in &lines {
        push_text_shadow(verts, rx, y, s, &truncate_str(line, rch), COL_AMBER_BRIGHT, COL_SHADOW);
        y += 15.0 * s;
    }

    y += 6.0 * s;
    let turn_pct = (lp.cylinder_turn * 100.0).round() as u32;
    let turn_lbl = format!("CYLINDER TURN: {turn_pct}%");
    push_text_shadow(verts, rx, y, s, &truncate_str(&turn_lbl, rch), COL_AMBER, COL_SHADOW);
    push_bar(
        verts,
        rx,
        y + 11.0 * s,
        rw,
        8.0 * s,
        lp.cylinder_turn,
        if lp.unlocked || lp.cylinder_turn > 0.85 {
            COL_GREEN
        } else {
            COL_AMBER
        },
    );
    y += 28.0 * s;

    let stress_lbl = if lp.binding {
        "PIN STRESS: BINDING!"
    } else {
        "PIN STRESS"
    };
    let scol = if lp.binding { COL_RED_BRIGHT } else { COL_AMBER_DIM };
    push_text_shadow(verts, rx, y, s, &truncate_str(stress_lbl, rch), scol, COL_SHADOW);
    push_bar(verts, rx, y + 11.0 * s, rw, 7.0 * s, lp.pin_stress, COL_RED);
    y += 26.0 * s;

    for sline in wrap_text(&lp.status_line, rch).into_iter().take(2) {
        let col = if lp.unlocked {
            COL_GREEN_TEXT
        } else if lp.binding {
            COL_RED_BRIGHT
        } else {
            COL_AMBER_BRIGHT
        };
        push_text_shadow(verts, rx, y, s, &sline, col, COL_SHADOW);
        y += 11.0 * s;
    }

    // Footer hint
    let footer_y = py + ph - 17.0 * s;
    push_rect(verts, px + 8.0 * s, footer_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
    let hint = truncate_str("[A/D] Pin Angle  [W/Space/R2] Turn  [Esc/B] Exit", max_ch);
    push_text_shadow(verts, px + pad, footer_y, s, &hint, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_pause_overlay(
    verts: &mut Vec<HudVertex>,
    w: f32,
    h: f32,
    s: f32,
    pause: &PauseUiState,
) {
    push_rect(verts, 0.0, 0.0, w, h, COL_DIM);

    let (pw, ph) = if pause.show_controls {
        ((w - 20.0 * s).min(616.0 * s), (h - 24.0 * s).min(344.0 * s))
    } else {
        ((w - 32.0 * s).min(340.0 * s), (h - 32.0 * s).min(238.0 * s))
    };
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    push_double_panel(verts, px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 12.0 * s;
    let max_hdr_ch = (((pw - pad * 2.0) / (8.0 * s)) as usize).max(18);
    let hdr_y = py + 9.0 * s;
    push_text_shadow(verts, px + pad, hdr_y, s, "PAUSED", COL_AMBER_BRIGHT, COL_SHADOW);
    let loc_max = max_hdr_ch.saturating_sub(9).max(8);
    let loc_txt = truncate_str(&pause.location.to_ascii_uppercase(), loc_max);
    let loc_w = measure_text(&loc_txt, s);
    push_text_shadow(
        verts,
        (px + pw - pad - loc_w).floor(),
        hdr_y,
        s,
        &loc_txt,
        COL_AMBER,
        COL_SHADOW,
    );

    let content_top = py + 26.0 * s;
    let footer_y = py + ph - 17.0 * s;
    push_rect(verts, px + 8.0 * s, content_top - 3.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    push_rect(verts, px + 8.0 * s, footer_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let debug_label = if pause.walk_mode {
        "DEBUG: WALK"
    } else {
        "DEBUG: FREE-FLY"
    };
    let controls_label = if pause.show_controls {
        "CONTROLS [ON]"
    } else {
        "CONTROLS"
    };
    let items: [&str; 6] = [
        "RESUME",
        "QUICK SAVE",
        "QUICK LOAD",
        controls_label,
        debug_label,
        "QUIT TO DESKTOP",
    ];

    let left_x = px + pad;
    let left_w = if pause.show_controls {
        (188.0 * s).min(pw * 0.34)
    } else {
        pw - pad * 2.0
    };
    let left_ch = ((left_w / (8.0 * s)) as usize).max(14);
    let mut y = content_top + 6.0 * s;

    if pause.show_controls {
        push_text_shadow(verts, left_x, y, s, "SYSTEM MENU", COL_AMBER_DIM, COL_SHADOW);
        y += 14.0 * s;
    }

    let row_h = 18.0 * s;
    for (i, label) in items.iter().enumerate() {
        let ry = y + (i as f32) * row_h;
        let is_sel = i == pause.selected;
        let prefix = if is_sel { "> " } else { "  " };
        let line = truncate_str(&format!("{prefix}{label}"), left_ch);
        if is_sel {
            push_rect(verts, left_x - 2.0 * s, ry - 2.0 * s, left_w + 2.0 * s, row_h - 2.0 * s, COL_AMBER);
            push_text(verts, left_x, ry + 2.0 * s, s, &line, COL_DARK_TEXT);
        } else {
            let col = if i == 5 { COL_RED_BRIGHT } else { COL_AMBER_BRIGHT };
            push_text_shadow(verts, left_x, ry + 2.0 * s, s, &line, col, COL_SHADOW);
        }
    }

    // Active quest reminder & status inside left pane below menu items
    let mut qy = y + (items.len() as f32) * row_h + 8.0 * s;
    if qy + 26.0 * s < footer_y - 6.0 * s {
        push_rect(verts, left_x, qy - 3.0 * s, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        qy += 3.0 * s;
        for line in wrap_text(&pause.quest_title, left_ch).into_iter().take(2) {
            if qy + 10.0 * s >= footer_y - 6.0 * s {
                break;
            }
            push_text_shadow(verts, left_x, qy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
            qy += 11.5 * s;
        }
        qy += 2.0 * s;
        for line in wrap_text(&pause.quest_objective, left_ch).into_iter().take(3) {
            if qy + 10.0 * s >= footer_y - 6.0 * s {
                break;
            }
            push_text_shadow(verts, left_x, qy, s, &line, COL_AMBER, COL_SHADOW);
            qy += 11.0 * s;
        }
    }
    if !pause.status_line.is_empty() {
        let sy = (footer_y - 16.0 * s).max(qy + 2.0 * s);
        let st = truncate_str(&pause.status_line, left_ch);
        push_text_shadow(verts, left_x, sy, s, &st, COL_GREEN_TEXT, COL_SHADOW);
    }

    // Right pane: crisp Handheld & Keyboard Controls Guide (zero clipping at 640x480!)
    if pause.show_controls {
        let div_x = (left_x + left_w + 8.0 * s).floor();
        push_rect(
            verts,
            div_x,
            content_top + 2.0 * s,
            (1.0 * s).max(1.0),
            footer_y - content_top - 10.0 * s,
            COL_AMBER_DIM,
        );
        let rx = div_x + 9.0 * s;
        let rw = (px + pw - pad - rx).max(120.0 * s);
        let rch = ((rw / (8.0 * s)) as usize).max(20);
        let mut cy = content_top + 5.0 * s;

        let guide_hdr = truncate_str("CONTROLS GUIDE (HANDHELD / KEYBOARD)", rch);
        push_text_shadow(verts, rx, cy, s, &guide_hdr, COL_AMBER_BRIGHT, COL_SHADOW);
        cy += 11.0 * s;
        push_rect(verts, rx, cy, rw, (1.0 * s).max(1.0), COL_AMBER_DIM);
        cy += 6.0 * s;

        const ROWS: [(&str, &str); 14] = [
            ("Move / Look", "L-Stick,WASD / R-Stick,Mouse"),
            ("Interact", "A / E (Talk,Door,Loot,Pick)"),
            ("Pip-Boy 3000", "B / Tab, P (Menus: Back)"),
            ("Jump", "Y / Space"),
            ("Reload / Draw", "X / R (Hold: Holster)"),
            ("Fire / Aim", "R2, LMB / L2, RMB"),
            ("V.A.T.S.", "R1 / V (X or R2: Fire)"),
            ("Sprint", "L1 / Shift"),
            ("Crouch/Sneak", "L3 / C, Ctrl (Toggle)"),
            ("Stimpak", "D-Pad Up"),
            ("Cycle Weapon", "D-Pad Left / Right"),
            ("Objective", "D-Pad Down | HUD: Select/H"),
            ("Menus", "D-Pad,L-Stick | L1/R1 Tabs"),
            ("Pause / Quit", "Start,Esc | Select+Start"),
        ];

        let avail_h = (footer_y - cy - 6.0 * s).max(80.0 * s);
        let c_row_h = (avail_h / ROWS.len() as f32).clamp(11.5 * s, 19.0 * s);
        let val_x = rx + (14.0 * 8.0 * s).min(rw * 0.36);
        let val_ch = (((rx + rw - val_x) / (8.0 * s)) as usize).max(12);

        for (i, &(action, bind)) in ROWS.iter().enumerate() {
            let ry = (cy + (i as f32) * c_row_h).floor();
            if i % 2 == 0 {
                push_rect(verts, rx - 2.0 * s, ry - 1.5 * s, rw + 4.0 * s, c_row_h - 1.0 * s, [26, 19, 11, 140]);
            }
            push_text_shadow(verts, rx, ry + 1.0 * s, s, action, COL_AMBER_BRIGHT, COL_SHADOW);
            let bclip = truncate_str(bind, val_ch);
            push_text_shadow(verts, val_x, ry + 1.0 * s, s, &bclip, COL_AMBER, COL_SHADOW);
        }
    }

    let foot = if pause.show_controls {
        "[D-Pad/Stick] Move   [A/Enter] Activate   [B/Start/Esc] Resume"
    } else {
        "[UP/DN] Move  [A/Enter] Select  [B/Start] Resume"
    };
    let fclip = truncate_str(foot, max_hdr_ch);
    push_text_shadow(verts, px + pad, footer_y, s, &fclip, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_loading_overlay(verts: &mut Vec<HudVertex>, w: f32, h: f32, s: f32, msg: &str) {
    push_rect(verts, 0.0, 0.0, w, h, [12, 9, 6, 240]);
    let pad_x = 18.0 * s;
    let pad_y = 14.0 * s;
    let max_ch = (((w - 48.0 * s) / (8.0 * s)) as usize).max(16);
    let txt = truncate_str(msg, max_ch);
    let tw = measure_text(&txt, s);
    let bw = (tw + pad_x * 2.0).max(200.0 * s);
    let bh = 28.0 * s + pad_y * 2.0;
    let bx = ((w - bw) * 0.5).floor();
    let by = ((h - bh) * 0.5).floor();
    push_double_panel(verts, bx, by, bw, bh, s, COL_BG_MODAL, COL_AMBER);
    push_text_shadow(
        verts,
        (bx + (bw - tw) * 0.5).floor(),
        by + pad_y,
        s,
        &txt,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    push_bar(verts, bx + pad_x, by + pad_y + 16.0 * s, bw - pad_x * 2.0, 6.0 * s, 0.65, COL_AMBER);
}

fn measure_text(s: &str, scale: f32) -> f32 {
    s.chars().count() as f32 * 8.0 * scale
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if max_chars <= 3 {
        return s.chars().take(max_chars).collect();
    }
    let mut out: String = s.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

pub fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(8);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let wlen = word.chars().count();
            let clen = cur.chars().count();
            if cur.is_empty() {
                if wlen <= limit {
                    cur.push_str(word);
                } else {
                    cur.push_str(&truncate_str(word, limit));
                }
            } else if clen + 1 + wlen <= limit {
                cur.push(' ');
                cur.push_str(word);
            } else {
                lines.push(cur);
                cur = if wlen <= limit {
                    word.to_string()
                } else {
                    truncate_str(word, limit)
                };
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn push_bar(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    frac: f32,
    fill: [u8; 4],
) {
    push_rect(out, x, y, w, h, COL_BAR_TRACK);
    let fw = (w * frac.clamp(0.0, 1.0)).floor();
    if fw > 0.5 {
        push_rect(out, x, y, fw, h, fill);
    }
}

fn push_double_panel(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    bg: [u8; 4],
    edge: [u8; 4],
) {
    push_panel(out, x, y, w, h, (1.5 * s).max(1.5), bg, edge);
    let ins = 3.5 * s;
    if w > ins * 2.0 + 4.0 && h > ins * 2.0 + 4.0 {
        let b = (1.0 * s).max(1.0);
        push_rect(out, x + ins, y + ins, w - ins * 2.0, b, COL_AMBER_DIM);
        push_rect(out, x + ins, y + h - ins - b, w - ins * 2.0, b, COL_AMBER_DIM);
        push_rect(out, x + ins, y + ins, b, h - ins * 2.0, COL_AMBER_DIM);
        push_rect(out, x + w - ins - b, y + ins, b, h - ins * 2.0, COL_AMBER_DIM);
    }
}

fn push_panel(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    border: f32,
    bg: [u8; 4],
    edge: [u8; 4],
) {
    push_rect(out, x, y, w, h, bg);
    push_rect(out, x, y, w, border, edge);
    push_rect(out, x, y + h - border, w, border, edge);
    push_rect(out, x, y, border, h, edge);
    push_rect(out, x + w - border, y, border, h, edge);
}

fn push_rect(out: &mut Vec<HudVertex>, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
    let u = 124.0 / ATLAS_W as f32;
    let v = 44.0 / ATLAS_H as f32;
    push_quad(out, x, y, x + w, y + h, u, v, u, v, color);
}

fn push_thick_line(
    out: &mut Vec<HudVertex>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    color: [u8; 4],
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 0.25 {
        return;
    }
    let half = thickness * 0.5;
    let nx = -dy / len * half;
    let ny = dx / len * half;
    let u = 124.0 / ATLAS_W as f32;
    let v = 44.0 / ATLAS_H as f32;
    let p0 = HudVertex { pos: [x0 + nx, y0 + ny], uv: [u, v], color };
    let p1 = HudVertex { pos: [x1 + nx, y1 + ny], uv: [u, v], color };
    let p2 = HudVertex { pos: [x1 - nx, y1 - ny], uv: [u, v], color };
    let p3 = HudVertex { pos: [x0 - nx, y0 - ny], uv: [u, v], color };
    out.extend_from_slice(&[p0, p1, p2, p0, p2, p3]);
}

fn push_circle_ring(
    out: &mut Vec<HudVertex>,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    segments: usize,
    color: [u8; 4],
) {
    let n = segments.max(8);
    let step = std::f32::consts::TAU / (n as f32);
    for i in 0..n {
        let a0 = (i as f32) * step;
        let a1 = ((i + 1) as f32) * step;
        push_thick_line(
            out,
            cx + a0.cos() * radius,
            cy + a0.sin() * radius,
            cx + a1.cos() * radius,
            cy + a1.sin() * radius,
            thickness,
            color,
        );
    }
}

fn push_text_shadow(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [u8; 4],
    shadow: [u8; 4],
) {
    if scale > 1.05 {
        let off = (scale * 0.75).max(1.0).round();
        push_text(out, x + off, y + off, scale, text, shadow);
    }
    push_text(out, x, y, scale, text, color);
}

fn push_text(
    out: &mut Vec<HudVertex>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [u8; 4],
) {
    let step = (8.0 * scale).round();
    let mut cx = x.round();
    let py = y.round();
    for ch in text.chars() {
        let code = ch as u32;
        let idx = if (0x20..=0x7E).contains(&code) {
            (code - 0x20) as usize
        } else {
            (b'?' - 0x20) as usize
        };
        if idx != 0 {
            let col = idx % 16;
            let row = idx / 16;
            let u0 = (col * 8) as f32 / ATLAS_W as f32;
            let v0 = (row * 8) as f32 / ATLAS_H as f32;
            let u1 = ((col + 1) * 8) as f32 / ATLAS_W as f32;
            let v1 = ((row + 1) * 8) as f32 / ATLAS_H as f32;
            push_quad(out, cx, py, cx + step, py + step, u0, v0, u1, v1, color);
        }
        cx += step;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_quad(
    out: &mut Vec<HudVertex>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    color: [u8; 4],
) {
    let tl = HudVertex { pos: [x0, y0], uv: [u0, v0], color };
    let tr = HudVertex { pos: [x1, y0], uv: [u1, v0], color };
    let br = HudVertex { pos: [x1, y1], uv: [u1, v1], color };
    let bl = HudVertex { pos: [x0, y1], uv: [u0, v1], color };
    out.extend_from_slice(&[tl, tr, br, tl, br, bl]);
}

/// Build the 128x48 RGBA8 font atlas from the embedded 8x8 ASCII bitmap table.
fn build_font_atlas_rgba() -> Vec<u8> {
    let mut rgba = vec![0u8; ATLAS_W * ATLAS_H * 4];
    for (idx, glyph) in FONT_8X8.iter().enumerate() {
        let col = idx % 16;
        let row = idx / 16;
        for gy in 0..8usize {
            let bits = glyph[gy];
            for gx in 0..8usize {
                if (bits & (0x80 >> gx)) != 0 {
                    let px = col * 8 + gx;
                    let py = row * 8 + gy;
                    let o = (py * ATLAS_W + px) * 4;
                    rgba[o] = 255;
                    rgba[o + 1] = 255;
                    rgba[o + 2] = 255;
                    rgba[o + 3] = 255;
                }
            }
        }
    }
    // Cell 95 (col=15, row=5): solid white block for rectangles/reticle
    for py in 40..48usize {
        for px in 120..128usize {
            let o = (py * ATLAS_W + px) * 4;
            rgba[o] = 255;
            rgba[o + 1] = 255;
            rgba[o + 2] = 255;
            rgba[o + 3] = 255;
        }
    }
    rgba
}

/// Clean-room 8x8 monochrome ASCII bitmap font covering 0x20 (' ') through 0x7E ('~').
/// Bit 7 (0x80) is leftmost pixel; bit 0 (0x01) is rightmost pixel.
const FONT_8X8: [[u8; 8]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' ' 0x20
    [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00], // '!'
    [0x66, 0x66, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00], // '"'
    [0x24, 0x7E, 0x24, 0x24, 0x7E, 0x24, 0x00, 0x00], // '#'
    [0x18, 0x3E, 0x60, 0x3C, 0x06, 0x7C, 0x18, 0x00], // '$'
    [0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0x00, 0x00], // '%'
    [0x30, 0x48, 0x30, 0x56, 0x44, 0x3A, 0x00, 0x00], // '&'
    [0x18, 0x18, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00], // '''
    [0x0C, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0C, 0x00], // '('
    [0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x18, 0x30, 0x00], // ')'
    [0x00, 0x44, 0x28, 0x7C, 0x28, 0x44, 0x00, 0x00], // '*'
    [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00], // '+'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x30], // ','
    [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00], // '-'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00], // '.'
    [0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x00, 0x00], // '/'
    [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00], // '0'
    [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00], // '1'
    [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00], // '2'
    [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00], // '3'
    [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00], // '4'
    [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00], // '5'
    [0x3C, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x3C, 0x00], // '6'
    [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00], // '7'
    [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00], // '8'
    [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00], // '9'
    [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00], // ':'
    [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x30, 0x00], // ';'
    [0x0C, 0x18, 0x30, 0x60, 0x30, 0x18, 0x0C, 0x00], // '<'
    [0x00, 0x00, 0x7E, 0x00, 0x7E, 0x00, 0x00, 0x00], // '='
    [0x30, 0x18, 0x0C, 0x06, 0x0C, 0x18, 0x30, 0x00], // '>'
    [0x3C, 0x66, 0x06, 0x1C, 0x18, 0x00, 0x18, 0x00], // '?'
    [0x3C, 0x66, 0x6E, 0x6A, 0x6E, 0x60, 0x3C, 0x00], // '@'
    [0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00], // 'A'
    [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00], // 'B'
    [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00], // 'C'
    [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00], // 'D'
    [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x7E, 0x00], // 'E'
    [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x60, 0x00], // 'F'
    [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00], // 'G'
    [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00], // 'H'
    [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00], // 'I'
    [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00], // 'J'
    [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00], // 'K'
    [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00], // 'L'
    [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00], // 'M'
    [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00], // 'N'
    [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'O'
    [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00], // 'P'
    [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00], // 'Q'
    [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00], // 'R'
    [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00], // 'S'
    [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00], // 'T'
    [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'U'
    [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00], // 'V'
    [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00], // 'W'
    [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00], // 'X'
    [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00], // 'Y'
    [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00], // 'Z'
    [0x3C, 0x30, 0x30, 0x30, 0x30, 0x30, 0x3C, 0x00], // '['
    [0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x00, 0x00], // '\'
    [0x3C, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x3C, 0x00], // ']'
    [0x18, 0x3C, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00], // '^'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E, 0x00], // '_'
    [0x30, 0x18, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00], // '`'
    [0x00, 0x00, 0x3C, 0x06, 0x3E, 0x66, 0x3E, 0x00], // 'a'
    [0x60, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x7C, 0x00], // 'b'
    [0x00, 0x00, 0x3C, 0x66, 0x60, 0x66, 0x3C, 0x00], // 'c'
    [0x06, 0x06, 0x3E, 0x66, 0x66, 0x66, 0x3E, 0x00], // 'd'
    [0x00, 0x00, 0x3C, 0x66, 0x7E, 0x60, 0x3C, 0x00], // 'e'
    [0x1C, 0x30, 0x7C, 0x30, 0x30, 0x30, 0x30, 0x00], // 'f'
    [0x00, 0x00, 0x3E, 0x66, 0x66, 0x3E, 0x06, 0x3C], // 'g'
    [0x60, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x66, 0x00], // 'h'
    [0x18, 0x00, 0x38, 0x18, 0x18, 0x18, 0x3C, 0x00], // 'i'
    [0x0C, 0x00, 0x1C, 0x0C, 0x0C, 0x0C, 0x6C, 0x38], // 'j'
    [0x60, 0x60, 0x66, 0x6C, 0x78, 0x6C, 0x66, 0x00], // 'k'
    [0x38, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00], // 'l'
    [0x00, 0x00, 0x66, 0x7F, 0x6B, 0x63, 0x63, 0x00], // 'm'
    [0x00, 0x00, 0x7C, 0x66, 0x66, 0x66, 0x66, 0x00], // 'n'
    [0x00, 0x00, 0x3C, 0x66, 0x66, 0x66, 0x3C, 0x00], // 'o'
    [0x00, 0x00, 0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60], // 'p'
    [0x00, 0x00, 0x3E, 0x66, 0x66, 0x3E, 0x06, 0x06], // 'q'
    [0x00, 0x00, 0x7C, 0x66, 0x60, 0x60, 0x60, 0x00], // 'r'
    [0x00, 0x00, 0x3E, 0x60, 0x3C, 0x06, 0x7C, 0x00], // 's'
    [0x30, 0x30, 0x7C, 0x30, 0x30, 0x34, 0x18, 0x00], // 't'
    [0x00, 0x00, 0x66, 0x66, 0x66, 0x66, 0x3E, 0x00], // 'u'
    [0x00, 0x00, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00], // 'v'
    [0x00, 0x00, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00], // 'w'
    [0x00, 0x00, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x00], // 'x'
    [0x00, 0x00, 0x66, 0x66, 0x66, 0x3E, 0x06, 0x3C], // 'y'
    [0x00, 0x00, 0x7E, 0x0C, 0x18, 0x30, 0x7E, 0x00], // 'z'
    [0x0E, 0x18, 0x18, 0x70, 0x18, 0x18, 0x0E, 0x00], // '{'
    [0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00], // '|'
    [0x70, 0x18, 0x18, 0x0E, 0x18, 0x18, 0x70, 0x00], // '}'
    [0x32, 0x4C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // '~'
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_atlas_has_expected_size_and_solid_white_cell() {
        let rgba = build_font_atlas_rgba();
        assert_eq!(rgba.len(), ATLAS_W * ATLAS_H * 4);
        // Solid white pixel at (124, 44)
        let o = (44 * ATLAS_W + 124) * 4;
        assert_eq!(&rgba[o..o + 4], &[255, 255, 255, 255]);
        // Space (' ', cell 0) is transparent
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn pause_menu_navigation_wraps_and_toggles_controls() {
        let mut pm = PauseMenuState::default();
        assert_eq!(pm.current_action(), PauseAction::Resume);
        pm.move_selection(-1);
        assert_eq!(pm.current_action(), PauseAction::Quit);
        pm.move_selection(1);
        assert_eq!(pm.current_action(), PauseAction::Resume);
        pm.move_selection(3);
        assert_eq!(pm.current_action(), PauseAction::Controls);
        pm.show_controls = !pm.show_controls;
        assert!(pm.show_controls);
    }

    #[test]
    fn compass_bar_renders_vertices_with_waypoint_and_hostiles() {
        let mut verts = Vec::new();
        let compass = CompassState {
            player_yaw_deg: 45.0,
            waypoint_rel_deg: Some(15.0),
            waypoint_is_door: false,
            hostile_rel_degs: vec![-30.0, 120.0],
        };
        draw_compass_bar(&mut verts, 18.0, 430.0, 190.0, 1.0, &compass);
        assert!(!verts.is_empty());
        assert_eq!(verts.len() % 6, 0);
    }
}
