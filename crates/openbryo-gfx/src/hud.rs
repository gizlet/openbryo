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

#[derive(Clone, Debug, Default)]
pub enum UiOverlay {
    #[default]
    None,
    Dialogue(DialogueUiState),
    PipBoy(PipBoyUiState),
    Loot(LootUiState),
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
    pub ammo_clip: Option<u32>,
    pub ammo_reserve: Option<u32>,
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
            ammo_clip: None,
            ammo_reserve: None,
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

        // 1. Top-left compact telemetry bar (hidden only during Pip-Boy full terminal)
        let mut telemetry_right = 0.0f32;
        let mut telemetry_bottom = 8.0 * s;
        if !state.telemetry.is_empty() && !matches!(state.overlay, UiOverlay::PipBoy(_)) {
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

        // 2. Active in-game HUD elements (suppressed while modal overlays are open)
        if !modal_open {
            draw_ingame_hud(&mut verts, w, h, s, state, telemetry_bottom);
        }

        // 3. Optional notification toast (top-right, or stacked neatly under telemetry on narrow screens)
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
                let by = if bx < telemetry_right + 8.0 * s && !matches!(state.overlay, UiOverlay::PipBoy(_)) {
                    telemetry_bottom + 6.0 * s
                } else {
                    8.0 * s
                };
                push_panel(&mut verts, bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER_BRIGHT);
                push_text_shadow(&mut verts, bx + pad_x, by + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
            }
        }

        // 4. Modal overlays (Dialogue / Pip-Boy 3000 / Loot)
        match &state.overlay {
            UiOverlay::None | UiOverlay::Loading(_) => {}
            UiOverlay::Dialogue(dlg) => draw_dialogue_overlay(&mut verts, w, h, s, dlg),
            UiOverlay::PipBoy(pb) => draw_pipboy_overlay(&mut verts, w, h, s, pb),
            UiOverlay::Loot(loot) => draw_loot_overlay(&mut verts, w, h, s, loot),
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

    // 4. Bottom-left HP + Level + Caps panel
    let bl_w = (196.0 * s).min(w * 0.45);
    let bl_h = 44.0 * s;
    let bl_x = 10.0 * s;
    let bl_y = (h - bl_h - 10.0 * s).floor();
    let hp_frac = (state.hp / state.max_hp.max(1.0)).clamp(0.0, 1.0);
    let hp_col = if hp_frac < 0.30 { COL_RED } else { COL_AMBER };
    push_panel(verts, bl_x, bl_y, bl_w, bl_h, 1.5 * s, COL_BG, hp_col);
    let hp_txt = format!("HP {:>3.0}/{:.0}", state.hp.ceil().max(0.0), state.max_hp);
    push_text_shadow(verts, bl_x + 8.0 * s, bl_y + 6.0 * s, s, &hp_txt, COL_AMBER_BRIGHT, COL_SHADOW);
    push_bar(
        verts,
        bl_x + 8.0 * s,
        bl_y + 18.0 * s,
        bl_w - 16.0 * s,
        7.0 * s,
        hp_frac,
        hp_col,
    );
    let stat_line = format!("LVL {}   CAPS {}", state.level, state.caps);
    let stat_trunc = truncate_str(&stat_line, (((bl_w - 16.0 * s) / (8.0 * s)) as usize).max(8));
    push_text_shadow(
        verts,
        bl_x + 8.0 * s,
        bl_y + 30.0 * s,
        s,
        &stat_trunc,
        COL_AMBER,
        COL_SHADOW,
    );

    // 5. Bottom-right AP + Equipped Weapon & Ammo panel
    let br_w = (212.0 * s).min(w * 0.46);
    let br_h = 44.0 * s;
    let br_x = (w - br_w - 10.0 * s).floor();
    let br_y = (h - br_h - 10.0 * s).floor();
    let ap_frac = (state.ap / state.max_ap.max(1.0)).clamp(0.0, 1.0);
    push_panel(verts, br_x, br_y, br_w, br_h, 1.5 * s, COL_BG, COL_AMBER);
    let ap_txt = format!("AP {:>3.0}/{:.0}", state.ap.ceil().max(0.0), state.max_ap);
    push_text_shadow(verts, br_x + 8.0 * s, br_y + 6.0 * s, s, &ap_txt, COL_AMBER_BRIGHT, COL_SHADOW);
    push_bar(
        verts,
        br_x + 8.0 * s,
        br_y + 18.0 * s,
        br_w - 16.0 * s,
        7.0 * s,
        ap_frac,
        COL_AMBER,
    );
    let ammo_str = match (state.ammo_clip, state.ammo_reserve) {
        (Some(clip), Some(res)) => format!("{clip}/{res}"),
        _ => "MELEE".to_string(),
    };
    let max_total_ch = (((br_w - 16.0 * s) / (8.0 * s)) as usize).max(10);
    let max_weap_ch = max_total_ch.saturating_sub(ammo_str.len() + 2).max(4);
    let weap_short = truncate_str(&state.weapon_name, max_weap_ch);
    push_text_shadow(
        verts,
        br_x + 8.0 * s,
        br_y + 30.0 * s,
        s,
        &weap_short,
        COL_AMBER,
        COL_SHADOW,
    );
    let ammo_w = measure_text(&ammo_str, s);
    push_text_shadow(
        verts,
        (br_x + br_w - 8.0 * s - ammo_w).floor(),
        br_y + 30.0 * s,
        s,
        &ammo_str,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );

    // 6. Bottom-center interact prompt (positioned cleanly above HP/AP corners so zero overlap at 640x480)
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
            let by = (h - bl_h - bh - 22.0 * s).floor();
            push_panel(verts, bx, by, bw, bh, 1.5 * s, COL_BG, p_border);
            push_text_shadow(verts, bx + pad_x, by + pad_y, s, &txt, p_text, COL_SHADOW);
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
        "[E/Enter/A] Continue   [Esc/B] Exit"
    } else {
        "[UP/DN] Select   [E/Enter/A] Choose   [Esc/B] Goodbye"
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
        PipBoyTab::Items => "[1-3/L1/R1] Tab  [L/R] Cat  [UP/DN] Move  [Enter/A] Use  [Tab/B] Close",
        PipBoyTab::Data => "[1-3/L1/R1] Tab  [UP/DN] Select  [Enter/A] Activate  [Tab/B] Close",
        PipBoyTab::Stats => "[1-3/L1/R1] Tab  [F5] Quick Save  [F9] Quick Load  [Tab/B] Close",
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
    let hint = truncate_str("[E/Enter/A] Take   [R/X] Take All   [Esc/B] Close", max_ch);
    push_text_shadow(verts, px + pad_x, footer_y, s, &hint, COL_AMBER_DIM, COL_SHADOW);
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
}
