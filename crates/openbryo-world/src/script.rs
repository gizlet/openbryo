//! Clean-room Gamebryo `SCPT` / `INFO` compiled `SCDA` bytecode virtual machine.
//!
//! Interprets real Fallout: New Vegas compiled `SCDA` instruction streams and RPN
//! expressions deterministically and panic-free, mutating `RpgState` (globals, quests,
//! objectives, inventory, caps, HP, XP, locks, enable/disable refs, notes, reputation)
//! and reporting UI/audio side effects (`ShowBarterMenu`, `PlaySound`, `ShowMessage`).

use openbryo_formats::esm::{CompiledScript, EsmIndex, ScriptRecord};

use crate::rpg::{QuestProgress, RpgState};

pub const PLAYER_REF_ID: u32 = 0x0000_0014;
pub const CAPS_FORM_ID: u32 = 0x0000_000F;

// Control-flow opcodes
const OP_BEGIN: u16 = 0x0010;
const OP_END: u16 = 0x0011;
const OP_SET: u16 = 0x0015;
const OP_IF: u16 = 0x0016;
const OP_ELSE: u16 = 0x0017;
const OP_ELSEIF: u16 = 0x0018;
const OP_ENDIF: u16 = 0x0019;
const OP_REF: u16 = 0x001C;
const OP_SCRIPT_NAME: u16 = 0x001D;
const OP_RETURN: u16 = 0x001E;
const OP_SCRIPT_EFFECT_FINISH: u16 = 0x001F;

// Verified FNV built-in function opcodes (0x1000..=0x12FF)
pub const FN_GET_DISTANCE: u16 = 0x1001;
pub const FN_ADD_ITEM: u16 = 0x1002;
pub const FN_GET_LOCKED: u16 = 0x1005;
pub const FN_ACTIVATE: u16 = 0x100D;
pub const FN_GET_ACTOR_VALUE: u16 = 0x100E;
pub const FN_SET_ACTOR_VALUE: u16 = 0x100F;
pub const FN_MOD_ACTOR_VALUE: u16 = 0x1010;
pub const FN_FORCE_ACTOR_VALUE: u16 = 0x1011;
pub const FN_GET_CURRENT_TIME: u16 = 0x1012;
pub const FN_ADD_SPELL: u16 = 0x101C;
pub const FN_REMOVE_SPELL: u16 = 0x101D;
pub const FN_ENABLE: u16 = 0x1021;
pub const FN_DISABLE: u16 = 0x1022;
pub const FN_GET_DISABLED: u16 = 0x1023;
pub const FN_PLACE_AT_ME: u16 = 0x1025;
pub const FN_PLAY_SOUND: u16 = 0x1026;
pub const FN_GET_DEAD: u16 = 0x102E;
pub const FN_GET_ITEM_COUNT: u16 = 0x102F;
pub const FN_START_QUEST: u16 = 0x1036;
pub const FN_STOP_QUEST: u16 = 0x1037;
pub const FN_GET_QUEST_RUNNING: u16 = 0x1038;
pub const FN_SET_STAGE: u16 = 0x1039;
pub const FN_GET_STAGE: u16 = 0x103A;
pub const FN_GET_STAGE_DONE: u16 = 0x103B;
pub const FN_GET_IN_CELL: u16 = 0x1043;
pub const FN_GET_IS_ID: u16 = 0x1048;
pub const FN_GET_GLOBAL_VALUE: u16 = 0x104A;
pub const FN_GET_RANDOM_PERCENT: u16 = 0x104D;
pub const FN_GET_LEVEL: u16 = 0x1050;
pub const FN_REMOVE_ITEM: u16 = 0x1052;
pub const FN_ADD_TOPIC: u16 = 0x1058;
pub const FN_SHOW_MESSAGE: u16 = 0x1059;
pub const FN_EVALUATE_PACKAGE: u16 = 0x105E;
pub const FN_ENABLE_PLAYER_CONTROLS: u16 = 0x1060;
pub const FN_DISABLE_PLAYER_CONTROLS: u16 = 0x1061;
pub const FN_COMPLETE_QUEST: u16 = 0x1071;
pub const FN_LOCK: u16 = 0x1072;
pub const FN_UNLOCK: u16 = 0x1073;
pub const FN_SET_ENEMY: u16 = 0x1078;
pub const FN_SET_ALLY: u16 = 0x1079;
pub const FN_KILL: u16 = 0x108B;
pub const FN_RESURRECT: u16 = 0x108C;
pub const FN_MOVE_TO: u16 = 0x109E;
pub const FN_REMOVE_ALL_ITEMS: u16 = 0x10AD;
pub const FN_GET_ACTION_REF: u16 = 0x10CD;
pub const FN_GET_OPEN_STATE: u16 = 0x10DB;
pub const FN_SET_OPEN_STATE: u16 = 0x10DD;
pub const FN_EQUIP_ITEM: u16 = 0x10EE;
pub const FN_UNEQUIP_ITEM: u16 = 0x10EF;
pub const FN_GET_BASE_ACTOR_VALUE: u16 = 0x1115;
pub const FN_GET_ACTOR_VALUE_PCT: u16 = 0x1136;
pub const FN_RESET_HEALTH: u16 = 0x1150;
pub const FN_SHOW_BARTER_MENU: u16 = 0x1173;
pub const FN_REWARD_XP: u16 = 0x1177;
pub const FN_SHOW_REPAIR_MENU: u16 = 0x117A;
pub const FN_ADD_NOTE: u16 = 0x117C;
pub const FN_REMOVE_NOTE: u16 = 0x117D;
pub const FN_GET_HAS_NOTE: u16 = 0x117E;
pub const FN_DAMAGE_ACTOR_VALUE: u16 = 0x1181;
pub const FN_RESTORE_ACTOR_VALUE: u16 = 0x1182;
pub const FN_SET_OBJECTIVE_COMPLETED: u16 = 0x11A2;
pub const FN_SET_OBJECTIVE_DISPLAYED: u16 = 0x11A3;
pub const FN_GET_OBJECTIVE_COMPLETED: u16 = 0x11A4;
pub const FN_GET_OBJECTIVE_DISPLAYED: u16 = 0x11A5;
pub const FN_MARK_FOR_DELETE: u16 = 0x11BB;
pub const FN_ADD_ITEM_HEALTH_PERCENT: u16 = 0x11BC;
pub const FN_IS_PLAYER_TAG_SKILL: u16 = 0x11CE;
pub const FN_CAST_IMMEDIATE_ON_SELF: u16 = 0x11D9;
pub const FN_ADD_REPUTATION: u16 = 0x1239;
pub const FN_REMOVE_REPUTATION: u16 = 0x123A;
pub const FN_GET_REPUTATION_THRESHOLD: u16 = 0x123F;

pub const BLOCK_GAME_MODE: u16 = 0x0000;
pub const BLOCK_MENU_MODE: u16 = 0x0001;
pub const BLOCK_ON_ACTIVATE: u16 = 0x0002;
pub const BLOCK_ON_DEATH: u16 = 0x0006;
pub const BLOCK_SCRIPT_EFFECT_START: u16 = 0x0011;
pub const BLOCK_ON_LOAD: u16 = 0x0015;

/// Runtime context supplied to `ScriptVm::execute`.
#[derive(Clone, Debug)]
pub struct ScriptContext {
    /// Owning script/quest/INFO FormID used to namespace local variables.
    pub owner_id: u32,
    /// Calling/speaking actor reference FormID (e.g. Doc Mitchell / Chet / door ref).
    pub self_ref_id: u32,
    /// Base NPC/CREA FormID of `self_ref_id` when known (used for `GetIsID`).
    pub self_base_id: u32,
    /// Active cell FormID (used for `GetInCell`).
    pub current_cell_id: Option<u32>,
    /// Current in-game hour `0.0..24.0` (used for `GetCurrentTime`).
    pub current_hour: f32,
    /// Optional `Begin` block type filter (`None` executes top-level `INFO` result scripts directly).
    pub block_filter: Option<u16>,
    /// Deterministic RNG seed for `GetRandomPercent`.
    pub rng_seed: u32,
}

impl Default for ScriptContext {
    fn default() -> Self {
        Self {
            owner_id: 0,
            self_ref_id: PLAYER_REF_ID,
            self_base_id: 0,
            current_cell_id: None,
            current_hour: 15.5,
            block_filter: None,
            rng_seed: 0x5EED_0042,
        }
    }
}

/// Aggregated side effects and execution trace from running one or more `SCDA` scripts.
#[derive(Clone, Debug, Default)]
pub struct ScriptExecReport {
    pub instructions_executed: usize,
    pub opcodes_called: Vec<u16>,
    pub open_barter_discount: Option<i32>,
    pub open_repair_menu: bool,
    pub messages: Vec<String>,
    pub sounds: Vec<String>,
    pub unlocked_refs: Vec<u32>,
    pub locked_refs: Vec<(u32, u8)>,
    pub enabled_refs: Vec<u32>,
    pub disabled_refs: Vec<u32>,
    pub moved_refs: Vec<(u32, u32)>,
    pub added_topics: Vec<u32>,
    pub xp_awarded: u32,
    pub healed_hp: f32,
    pub caps_delta: i32,
}

impl ScriptExecReport {
    pub fn merge(&mut self, other: ScriptExecReport) {
        self.instructions_executed += other.instructions_executed;
        self.opcodes_called.extend(other.opcodes_called);
        if other.open_barter_discount.is_some() {
            self.open_barter_discount = other.open_barter_discount;
        }
        self.open_repair_menu |= other.open_repair_menu;
        self.messages.extend(other.messages);
        self.sounds.extend(other.sounds);
        self.unlocked_refs.extend(other.unlocked_refs);
        self.locked_refs.extend(other.locked_refs);
        self.enabled_refs.extend(other.enabled_refs);
        self.disabled_refs.extend(other.disabled_refs);
        self.moved_refs.extend(other.moved_refs);
        self.added_topics.extend(other.added_topics);
        self.xp_awarded = self.xp_awarded.saturating_add(other.xp_awarded);
        self.healed_hp += other.healed_hp;
        self.caps_delta += other.caps_delta;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchState {
    /// Currently executing this branch body.
    Active,
    /// Condition failed so far; a subsequent `ElseIf` or `Else` may activate.
    Searching,
    /// A previous branch in this `If/ElseIf/Else` chain already ran; skip all remaining branches.
    Done,
}

#[derive(Clone, Copy, Debug)]
enum ArgVal {
    Form(u32),
    Num(f64),
}

impl ArgVal {
    fn as_u32(self) -> u32 {
        match self {
            Self::Form(id) => id,
            Self::Num(n) => n.max(0.0) as u32,
        }
    }

    fn as_i32(self) -> i32 {
        match self {
            Self::Form(id) => id as i32,
            Self::Num(n) => n.round() as i32,
        }
    }

    fn as_f32(self) -> f32 {
        match self {
            Self::Form(id) => id as f32,
            Self::Num(n) => n as f32,
        }
    }
}

/// Clean-room Gamebryo `SCDA` bytecode virtual machine.
pub struct ScriptVm;

impl ScriptVm {
    /// Execute a standalone `SCPT` record for the given `Begin` block type (e.g. `BLOCK_GAME_MODE`).
    pub fn execute_script_record(
        script: &ScriptRecord,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        mut ctx: ScriptContext,
    ) -> ScriptExecReport {
        if ctx.owner_id == 0 {
            ctx.owner_id = script.form_id;
        }
        Self::execute(&script.bytecode, &script.refs, esm, rpg, &ctx)
    }

    /// Execute an `INFO` dialogue result script block.
    pub fn execute_compiled(
        script: &CompiledScript,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        ctx: &ScriptContext,
    ) -> ScriptExecReport {
        Self::execute(&script.bytecode, &script.refs, esm, rpg, ctx)
    }

    /// Execute raw `SCDA` bytecode against `(esm, rpg)` with bounded instruction budget.
    pub fn execute(
        bytecode: &[u8],
        refs: &[u32],
        esm: &EsmIndex,
        rpg: &mut RpgState,
        ctx: &ScriptContext,
    ) -> ScriptExecReport {
        let mut report = ScriptExecReport::default();
        if bytecode.is_empty() {
            return report;
        }

        let mut pc = 0usize;
        let len = bytecode.len();
        let mut if_stack: Vec<BranchState> = Vec::new();
        let mut pending_ref: Option<u32> = None;
        let mut rng_state = ctx.rng_seed.wrapping_add(0x9E37_79B9);
        const MAX_INSTRUCTIONS: usize = 2048;

        while pc + 2 <= len && report.instructions_executed < MAX_INSTRUCTIONS {
            let op = u16_le(bytecode, pc);
            pc += 2;
            report.instructions_executed += 1;

            let is_executing = if_stack.iter().all(|&b| b == BranchState::Active);

            match op {
                OP_SCRIPT_NAME => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                }
                OP_BEGIN => {
                    if pc + 2 > len {
                        break;
                    }
                    let hdr_len = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + hdr_len > len || hdr_len < 6 {
                        break;
                    }
                    let block_type = u16_le(bytecode, pc);
                    let body_size = u32_le(bytecode, pc + 2) as usize;
                    pc += hdr_len;
                    pending_ref = None;
                    if let Some(wanted) = ctx.block_filter {
                        if block_type != wanted {
                            pc = pc.saturating_add(body_size).min(len);
                        }
                    }
                }
                OP_END => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                    if_stack.clear();
                }
                OP_RETURN => {
                    if pc + 2 <= len {
                        let slen = u16_le(bytecode, pc) as usize;
                        pc = (pc + 2 + slen).min(len);
                    }
                    if is_executing {
                        break;
                    }
                }
                OP_SCRIPT_EFFECT_FINISH => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                }
                OP_REF => {
                    if pc + 2 > len {
                        break;
                    }
                    let scro_idx = u16_le(bytecode, pc);
                    pc += 2;
                    pending_ref = resolve_scro(refs, scro_idx);
                }
                OP_IF => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + slen > len {
                        break;
                    }
                    let payload = &bytecode[pc..pc + slen];
                    pc += slen;
                    pending_ref = None;

                    if !is_executing {
                        // Nested inside inactive branch: push Done so Else/ElseIf/EndIf balance.
                        if_stack.push(BranchState::Done);
                    } else if payload.len() >= 4 {
                        let expr_len = u16_le(payload, 2) as usize;
                        let expr_end = (4 + expr_len).min(payload.len());
                        let val = eval_rpn(
                            &payload[4..expr_end],
                            refs,
                            esm,
                            rpg,
                            ctx,
                            &mut report,
                            &mut rng_state,
                        );
                        if val.abs() > 1e-6 {
                            if_stack.push(BranchState::Active);
                        } else {
                            if_stack.push(BranchState::Searching);
                        }
                    } else {
                        if_stack.push(BranchState::Searching);
                    }
                }
                OP_ELSEIF => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + slen > len {
                        break;
                    }
                    let payload = &bytecode[pc..pc + slen];
                    pc += slen;
                    pending_ref = None;

                    let outer_active = if_stack
                        .len()
                        .checked_sub(1)
                        .map(|n| if_stack[..n].iter().all(|&b| b == BranchState::Active))
                        .unwrap_or(true);
                    if let Some(top) = if_stack.last_mut() {
                        match *top {
                            BranchState::Active => *top = BranchState::Done,
                            BranchState::Done => {}
                            BranchState::Searching if outer_active && payload.len() >= 4 => {
                                let expr_len = u16_le(payload, 2) as usize;
                                let expr_end = (4 + expr_len).min(payload.len());
                                let val = eval_rpn(
                                    &payload[4..expr_end],
                                    refs,
                                    esm,
                                    rpg,
                                    ctx,
                                    &mut report,
                                    &mut rng_state,
                                );
                                if val.abs() > 1e-6 {
                                    *top = BranchState::Active;
                                }
                            }
                            BranchState::Searching => {}
                        }
                    }
                }
                OP_ELSE => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                    let outer_active = if_stack
                        .len()
                        .checked_sub(1)
                        .map(|n| if_stack[..n].iter().all(|&b| b == BranchState::Active))
                        .unwrap_or(true);
                    if let Some(top) = if_stack.last_mut() {
                        match *top {
                            BranchState::Active => *top = BranchState::Done,
                            BranchState::Searching if outer_active => *top = BranchState::Active,
                            _ => {}
                        }
                    }
                }
                OP_ENDIF => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                    if_stack.pop();
                }
                OP_SET => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + slen > len {
                        break;
                    }
                    let payload = &bytecode[pc..pc + slen];
                    pc += slen;
                    let explicit_ref = pending_ref.take();

                    if is_executing && !payload.is_empty() {
                        exec_set_stmt(
                            payload,
                            explicit_ref,
                            refs,
                            esm,
                            rpg,
                            ctx,
                            &mut report,
                            &mut rng_state,
                        );
                    }
                }
                func_op if func_op >= 0x1000 => {
                    if pc + 2 > len {
                        break;
                    }
                    let param_len = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + param_len > len {
                        break;
                    }
                    let params = &bytecode[pc..pc + param_len];
                    pc += param_len;
                    let target_ref = pending_ref.take();

                    if is_executing {
                        report.opcodes_called.push(func_op);
                        let _ = exec_builtin_call(
                            func_op,
                            params,
                            target_ref,
                            refs,
                            esm,
                            rpg,
                            ctx,
                            &mut report,
                            &mut rng_state,
                        );
                    }
                }
                _ => {
                    // Unknown control opcode: attempt length-prefixed skip safely, else stop.
                    pending_ref = None;
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    if pc + 2 + slen > len {
                        break;
                    }
                    pc += 2 + slen;
                }
            }
        }

        report
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_set_stmt(
    payload: &[u8],
    explicit_ref: Option<u32>,
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    rng_state: &mut u32,
) {
    let mut pos = 0usize;
    if pos >= payload.len() {
        return;
    }
    enum LhsTarget {
        Local { owner: u32, idx: u16 },
        Global(u32),
    }
    let target = match payload[pos] {
        b's' | b'f' if pos + 3 <= payload.len() => {
            let idx = u16_le(payload, pos + 1);
            pos += 3;
            LhsTarget::Local {
                owner: explicit_ref.unwrap_or(ctx.owner_id),
                idx,
            }
        }
        b'G' if pos + 3 <= payload.len() => {
            let scro_idx = u16_le(payload, pos + 1);
            pos += 3;
            let Some(gid) = resolve_scro(refs, scro_idx) else {
                return;
            };
            LhsTarget::Global(gid)
        }
        b'r' if pos + 6 <= payload.len() => {
            let scro_idx = u16_le(payload, pos + 1);
            let owner = resolve_scro(refs, scro_idx).unwrap_or(ctx.owner_id);
            pos += 3;
            let vtag = payload[pos];
            if vtag != b's' && vtag != b'f' {
                return;
            }
            let idx = u16_le(payload, pos + 1);
            pos += 3;
            LhsTarget::Local { owner, idx }
        }
        _ => return,
    };

    if pos + 2 > payload.len() {
        return;
    }
    let expr_len = u16_le(payload, pos) as usize;
    pos += 2;
    let expr_end = (pos + expr_len).min(payload.len());
    let val = eval_rpn(
        &payload[pos..expr_end],
        refs,
        esm,
        rpg,
        ctx,
        report,
        rng_state,
    ) as f32;

    match target {
        LhsTarget::Local { owner, idx } => {
            rpg.script_locals.insert((owner, idx), val);
        }
        LhsTarget::Global(gid) => {
            rpg.globals.insert(gid, val);
        }
    }
}

/// Evaluate a Gamebryo space-delimited RPN expression (`0x20`-separated tokens).
#[allow(clippy::too_many_arguments)]
fn eval_rpn(
    expr: &[u8],
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    rng_state: &mut u32,
) -> f64 {
    let mut stack: Vec<f64> = Vec::with_capacity(8);
    let mut pos = 0usize;
    let n = expr.len();

    while pos < n {
        if expr[pos] == b' ' {
            pos += 1;
            continue;
        }
        match expr[pos] {
            b's' | b'f' if pos + 3 <= n => {
                let idx = u16_le(expr, pos + 1);
                pos += 3;
                let v = *rpg.script_locals.get(&(ctx.owner_id, idx)).unwrap_or(&0.0) as f64;
                stack.push(v);
            }
            b'G' if pos + 3 <= n => {
                let scro_idx = u16_le(expr, pos + 1);
                pos += 3;
                let v = resolve_scro(refs, scro_idx)
                    .map(|gid| rpg.get_global(esm, gid) as f64)
                    .unwrap_or(0.0);
                stack.push(v);
            }
            b'r' if pos + 3 <= n => {
                let scro_idx = u16_le(expr, pos + 1);
                let ref_id = resolve_scro(refs, scro_idx);
                pos += 3;
                if pos < n && expr[pos] == b'X' && pos + 5 <= n {
                    // Inline ref-qualified function call: `r <scro:u16> X <op:u16> <plen:u16> <params>`
                    let fop = u16_le(expr, pos + 1);
                    let plen = u16_le(expr, pos + 3) as usize;
                    pos += 5;
                    let pend = (pos + plen).min(n);
                    let pslice = &expr[pos..pend];
                    pos = pend;
                    report.opcodes_called.push(fop);
                    let res = exec_builtin_call(
                        fop,
                        pslice,
                        ref_id,
                        refs,
                        esm,
                        rpg,
                        ctx,
                        report,
                        rng_state,
                    );
                    stack.push(res);
                } else if pos + 3 <= n && (expr[pos] == b's' || expr[pos] == b'f') {
                    // Remote quest/ref local variable: `r <scro:u16> ('s'|'f') <var:u16>`
                    let var_idx = u16_le(expr, pos + 1);
                    pos += 3;
                    let owner = ref_id.unwrap_or(ctx.owner_id);
                    let v = *rpg.script_locals.get(&(owner, var_idx)).unwrap_or(&0.0) as f64;
                    stack.push(v);
                } else {
                    stack.push(ref_id.unwrap_or(0) as f64);
                }
            }
            b'X' if pos + 5 <= n => {
                let fop = u16_le(expr, pos + 1);
                let plen = u16_le(expr, pos + 3) as usize;
                pos += 5;
                let pend = (pos + plen).min(n);
                let pslice = &expr[pos..pend];
                pos = pend;
                report.opcodes_called.push(fop);
                let res = exec_builtin_call(
                    fop,
                    pslice,
                    None,
                    refs,
                    esm,
                    rpg,
                    ctx,
                    report,
                    rng_state,
                );
                stack.push(res);
            }
            b'~' => {
                pos += 1;
                if let Some(a) = stack.pop() {
                    stack.push(-a);
                }
            }
            b'!' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if (a - b).abs() >= 1e-4 { 1.0 } else { 0.0 });
            }
            b'!' => {
                pos += 1;
                let a = stack.pop().unwrap_or(0.0);
                stack.push(if a.abs() < 1e-6 { 1.0 } else { 0.0 });
            }
            b'=' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if (a - b).abs() < 1e-4 { 1.0 } else { 0.0 });
            }
            b'<' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a <= b + 1e-4 { 1.0 } else { 0.0 });
            }
            b'>' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a >= b - 1e-4 { 1.0 } else { 0.0 });
            }
            b'<' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(if a < b - 1e-6 { 1.0 } else { 0.0 });
            }
            b'>' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(if a > b + 1e-6 { 1.0 } else { 0.0 });
            }
            b'&' if pos + 1 < n && expr[pos + 1] == b'&' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a.abs() > 1e-6 && b.abs() > 1e-6 {
                    1.0
                } else {
                    0.0
                });
            }
            b'|' if pos + 1 < n && expr[pos + 1] == b'|' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a.abs() > 1e-6 || b.abs() > 1e-6 {
                    1.0
                } else {
                    0.0
                });
            }
            b'+' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(a + b);
            }
            b'-' => {
                // Binary subtraction (unless followed immediately by digit without space)
                if pos + 1 < n && expr[pos + 1].is_ascii_digit() {
                    let start = pos;
                    pos += 1;
                    while pos < n && (expr[pos].is_ascii_digit() || expr[pos] == b'.') {
                        pos += 1;
                    }
                    let num = std::str::from_utf8(&expr[start..pos])
                        .ok()
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    stack.push(num);
                } else {
                    pos += 1;
                    let (b, a) = pop2(&mut stack);
                    stack.push(a - b);
                }
            }
            b'*' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(a * b);
            }
            b'/' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(if b.abs() > 1e-9 { a / b } else { 0.0 });
            }
            b'0'..=b'9' | b'.' => {
                let start = pos;
                while pos < n
                    && (expr[pos].is_ascii_digit()
                        || expr[pos] == b'.'
                        || expr[pos] == b'e'
                        || expr[pos] == b'E')
                {
                    pos += 1;
                }
                let num = std::str::from_utf8(&expr[start..pos])
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0);
                stack.push(num);
            }
            _ => {
                pos += 1;
            }
        }
    }

    stack.pop().unwrap_or(0.0)
}

fn pop2(stack: &mut Vec<f64>) -> (f64, f64) {
    let b = stack.pop().unwrap_or(0.0);
    let a = stack.pop().unwrap_or(0.0);
    (b, a)
}

fn takes_actor_value_first_arg(func_op: u16) -> bool {
    matches!(
        func_op,
        FN_GET_ACTOR_VALUE
            | FN_SET_ACTOR_VALUE
            | FN_MOD_ACTOR_VALUE
            | FN_FORCE_ACTOR_VALUE
            | FN_DAMAGE_ACTOR_VALUE
            | FN_RESTORE_ACTOR_VALUE
            | FN_GET_BASE_ACTOR_VALUE
            | FN_GET_ACTOR_VALUE_PCT
            | FN_IS_PLAYER_TAG_SKILL
    )
}

/// Decode the argument list of a compiled built-in function call (`params` slice).
fn parse_call_args(
    func_op: u16,
    params: &[u8],
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &RpgState,
    ctx: &ScriptContext,
) -> Vec<ArgVal> {
    if params.len() < 2 {
        return Vec::new();
    }
    let num_args = u16_le(params, 0) as usize;
    let mut out = Vec::with_capacity(num_args.min(8));
    let mut pos = 2usize;

    for arg_i in 0..num_args.min(8) {
        if pos >= params.len() {
            break;
        }
        if arg_i == 0 && takes_actor_value_first_arg(func_op) {
            if pos + 2 <= params.len() {
                let av = u16_le(params, pos);
                pos += 2;
                out.push(ArgVal::Num(av as f64));
                continue;
            } else {
                break;
            }
        }
        match params[pos] {
            b'r' if pos + 3 <= params.len() => {
                let scro_idx = u16_le(params, pos + 1);
                pos += 3;
                out.push(ArgVal::Form(resolve_scro(refs, scro_idx).unwrap_or(0)));
            }
            b'n' if pos + 5 <= params.len() => {
                let v = i32_le(params, pos + 1);
                pos += 5;
                out.push(ArgVal::Num(v as f64));
            }
            b'z' if pos + 9 <= params.len() => {
                let v = f64_le(params, pos + 1);
                pos += 9;
                out.push(ArgVal::Num(if v.is_finite() { v } else { 0.0 }));
            }
            b's' | b'f' if pos + 3 <= params.len() => {
                let var_idx = u16_le(params, pos + 1);
                pos += 3;
                let v = *rpg.script_locals.get(&(ctx.owner_id, var_idx)).unwrap_or(&0.0) as f64;
                out.push(ArgVal::Num(v));
            }
            b'G' if pos + 3 <= params.len() => {
                let scro_idx = u16_le(params, pos + 1);
                pos += 3;
                let v = resolve_scro(refs, scro_idx)
                    .map(|gid| rpg.get_global(esm, gid) as f64)
                    .unwrap_or(0.0);
                out.push(ArgVal::Num(v));
            }
            _ => {
                // Raw u16 enum / short integer fallback (e.g. axis/flag arguments)
                if pos + 2 <= params.len() {
                    let v = u16_le(params, pos);
                    pos += 2;
                    out.push(ArgVal::Num(v as f64));
                } else {
                    break;
                }
            }
        }
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn exec_builtin_call(
    func_op: u16,
    params: &[u8],
    target_ref: Option<u32>,
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    rng_state: &mut u32,
) -> f64 {
    let args = parse_call_args(func_op, params, refs, esm, rpg, ctx);
    let effective_target = target_ref.unwrap_or(ctx.self_ref_id);
    let is_player = target_ref == Some(PLAYER_REF_ID)
        || (target_ref.is_none() && ctx.self_ref_id == PLAYER_REF_ID);

    match func_op {
        FN_ADD_ITEM | FN_ADD_ITEM_HEALTH_PERCENT => {
            if let (Some(item_arg), Some(cnt_arg)) = (args.first(), args.get(1)) {
                let item_id = item_arg.as_u32();
                let count = cnt_arg.as_i32().max(0) as u32;
                if is_player && item_id != 0 && count > 0 {
                    let caps_before = rpg.caps;
                    rpg.add_item(esm, item_id, count);
                    let caps_diff = rpg.caps as i32 - caps_before as i32;
                    report.caps_delta += caps_diff;
                    let name = if item_id == CAPS_FORM_ID {
                        "Caps".to_string()
                    } else {
                        esm.item_display_name(item_id)
                    };
                    report.messages.push(format!("Added {name} ({count})"));
                }
            }
            0.0
        }
        FN_REMOVE_ITEM => {
            if let (Some(item_arg), Some(cnt_arg)) = (args.first(), args.get(1)) {
                let item_id = item_arg.as_u32();
                let count = cnt_arg.as_i32().max(0) as u32;
                if is_player && item_id != 0 && count > 0 {
                    if item_id == CAPS_FORM_ID {
                        let spent = rpg.caps.min(count);
                        rpg.caps -= spent;
                        report.caps_delta -= spent as i32;
                        if spent > 0 {
                            report.messages.push(format!("Removed {spent} Caps"));
                        }
                    } else if rpg.remove_item(item_id, count) {
                        let name = esm.item_display_name(item_id);
                        report.messages.push(format!("Removed {name} ({count})"));
                    }
                }
            }
            0.0
        }
        FN_REMOVE_ALL_ITEMS => {
            if is_player {
                rpg.inventory.clear();
                rpg.equipped_weapon = None;
                rpg.equipped_armor = None;
            }
            0.0
        }
        FN_GET_ITEM_COUNT => {
            let item_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player {
                rpg.item_count(item_id) as f64
            } else {
                0.0
            }
        }
        FN_SHOW_BARTER_MENU => {
            let discount = args.first().map(|a| a.as_i32()).unwrap_or(0);
            report.open_barter_discount = Some(discount);
            0.0
        }
        FN_SHOW_REPAIR_MENU => {
            report.open_repair_menu = true;
            0.0
        }
        FN_REWARD_XP => {
            let amount = args.first().map(|a| a.as_i32().max(0) as u32).unwrap_or(0);
            if amount > 0 {
                report.xp_awarded = report.xp_awarded.saturating_add(amount);
                if let Some(lvl_msg) = rpg.award_xp(amount) {
                    report.messages.push(lvl_msg);
                } else {
                    report.messages.push(format!("+{amount} XP"));
                }
            }
            0.0
        }
        FN_START_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                ensure_quest_entry(esm, rpg, qid);
            }
            0.0
        }
        FN_STOP_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                if let Some(q) = rpg.quests.iter_mut().find(|q| q.quest_id == qid) {
                    q.completed = true;
                }
            }
            0.0
        }
        FN_COMPLETE_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                let q = ensure_quest_entry(esm, rpg, qid);
                if !q.completed {
                    q.completed = true;
                    report.messages.push(format!("Quest Completed: {}", q.title));
                }
            }
            0.0
        }
        FN_GET_QUEST_RUNNING => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.quests.iter().any(|q| q.quest_id == qid && !q.completed) {
                1.0
            } else {
                0.0
            }
        }
        FN_SET_STAGE => {
            if let (Some(qid), Some(stage)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_i32() as i16),
            ) {
                let q = ensure_quest_entry(esm, rpg, qid);
                q.stage = stage;
                if let Some(qrec) = esm.quests.get(&qid) {
                    if let Some(st) = qrec.stages.iter().find(|s| s.index == stage) {
                        if !st.log_entry.is_empty() {
                            q.objective = st.log_entry.clone();
                        }
                    }
                }
                let title = q.title.clone();
                rpg.completed_stages.insert((qid, stage));
                report.messages.push(format!("Quest Updated: {title}"));
            }
            0.0
        }
        FN_GET_STAGE => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            rpg.quests
                .iter()
                .find(|q| q.quest_id == qid)
                .map(|q| q.stage as f64)
                .unwrap_or(0.0)
        }
        FN_GET_STAGE_DONE => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let st = args.get(1).map(|a| a.as_i32() as i16).unwrap_or(0);
            let done = rpg.completed_stages.contains(&(qid, st))
                || rpg.quests.iter().any(|q| q.quest_id == qid && q.stage >= st);
            if done { 1.0 } else { 0.0 }
        }
        FN_SET_OBJECTIVE_DISPLAYED => {
            if let (Some(qid), Some(oidx), Some(val)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_i32()),
                args.get(2).map(|a| a.as_i32()),
            ) {
                if val != 0 {
                    rpg.displayed_objectives.insert((qid, oidx));
                    let q = ensure_quest_entry(esm, rpg, qid);
                    if let Some(qrec) = esm.quests.get(&qid) {
                        if let Some(obj) = qrec.objectives.iter().find(|o| o.index == oidx) {
                            q.objective = obj.text.clone();
                            report.messages.push(format!("Objective: {}", obj.text));
                        }
                    }
                } else {
                    rpg.displayed_objectives.remove(&(qid, oidx));
                }
            }
            0.0
        }
        FN_SET_OBJECTIVE_COMPLETED => {
            if let (Some(qid), Some(oidx), Some(val)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_i32()),
                args.get(2).map(|a| a.as_i32()),
            ) {
                if val != 0 {
                    rpg.completed_objectives.insert((qid, oidx));
                    if let Some(qrec) = esm.quests.get(&qid) {
                        if let Some(obj) = qrec.objectives.iter().find(|o| o.index == oidx) {
                            report.messages.push(format!("Completed: {}", obj.text));
                        }
                    }
                } else {
                    rpg.completed_objectives.remove(&(qid, oidx));
                }
            }
            0.0
        }
        FN_GET_OBJECTIVE_DISPLAYED => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let oidx = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            if rpg.displayed_objectives.contains(&(qid, oidx)) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_OBJECTIVE_COMPLETED => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let oidx = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            if rpg.completed_objectives.contains(&(qid, oidx)) {
                1.0
            } else {
                0.0
            }
        }
        FN_RESTORE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let amt = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if av == 16 && is_player {
                let before = rpg.hp;
                rpg.hp = (rpg.hp + amt).min(rpg.max_hp);
                let healed = (rpg.hp - before).max(0.0);
                report.healed_hp += healed;
                if healed > 0.0 {
                    report.messages.push(format!("Restored +{:.0} HP", healed));
                }
            } else if av == 17 && is_player {
                rpg.ap = (rpg.ap + amt).min(rpg.max_ap);
            }
            0.0
        }
        FN_DAMAGE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let amt = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if av == 16 && is_player {
                rpg.hp = (rpg.hp - amt).max(1.0);
            } else if av == 17 && is_player {
                rpg.ap = (rpg.ap - amt).max(0.0);
            }
            0.0
        }
        FN_RESET_HEALTH => {
            if is_player {
                let before = rpg.hp;
                rpg.hp = rpg.max_hp;
                let healed = (rpg.hp - before).max(0.0);
                report.healed_hp += healed;
                if healed > 0.0 {
                    report.messages.push(format!("Health Restored (+{:.0} HP)", healed));
                }
            }
            0.0
        }
        FN_GET_ACTOR_VALUE | FN_GET_BASE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            if is_player {
                player_actor_value(rpg, av) as f64
            } else {
                *rpg.script_locals
                    .get(&(effective_target, 0x8000 | (av as u16 & 0x7FFF)))
                    .unwrap_or(&0.0) as f64
            }
        }
        FN_GET_ACTOR_VALUE_PCT => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            if is_player && av == 16 {
                (rpg.hp / rpg.max_hp.max(1.0)) as f64
            } else {
                1.0
            }
        }
        FN_SET_ACTOR_VALUE | FN_FORCE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let val = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            if is_player {
                set_player_actor_value(rpg, av, val);
            } else {
                rpg.script_locals
                    .insert((effective_target, 0x8000 | (av as u16 & 0x7FFF)), val);
                // FNV doctor healing dialogue uses `SetAv Variable01 1` (av=62) to trigger
                // doctor's medical healing service on the player!
                if av == 62 && (val - 1.0).abs() < 0.01 {
                    let before = rpg.hp;
                    rpg.hp = rpg.max_hp;
                    let healed = (rpg.hp - before).max(0.0);
                    report.healed_hp += healed;
                    report.messages.push(if healed > 0.0 {
                        format!("Patched up! Restored +{:.0} HP", healed)
                    } else {
                        "Patched up to full health!".to_string()
                    });
                }
            }
            0.0
        }
        FN_MOD_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let delta = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            if is_player {
                let cur = player_actor_value(rpg, av);
                set_player_actor_value(rpg, av, cur + delta);
            } else {
                let key = (effective_target, 0x8000 | (av as u16 & 0x7FFF));
                let cur = *rpg.script_locals.get(&key).unwrap_or(&0.0);
                rpg.script_locals.insert(key, cur + delta);
            }
            0.0
        }
        FN_ENABLE => {
            rpg.disabled_refs.remove(&effective_target);
            report.enabled_refs.push(effective_target);
            0.0
        }
        FN_DISABLE | FN_MARK_FOR_DELETE => {
            rpg.disabled_refs.insert(effective_target);
            report.disabled_refs.push(effective_target);
            0.0
        }
        FN_GET_DISABLED => {
            if rpg.disabled_refs.contains(&effective_target) {
                1.0
            } else {
                0.0
            }
        }
        FN_UNLOCK => {
            rpg.unlocked_refs.insert(effective_target);
            report.unlocked_refs.push(effective_target);
            report.messages.push("Unlocked!".to_string());
            0.0
        }
        FN_LOCK => {
            let lvl = args.first().map(|a| a.as_i32().clamp(1, 255) as u8).unwrap_or(50);
            rpg.unlocked_refs.remove(&effective_target);
            report.locked_refs.push((effective_target, lvl));
            0.0
        }
        FN_GET_LOCKED => {
            if rpg.unlocked_refs.contains(&effective_target) {
                0.0
            } else {
                1.0
            }
        }
        FN_SET_OPEN_STATE => {
            let open = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF01), open as f32);
            0.0
        }
        FN_GET_OPEN_STATE => *rpg.script_locals.get(&(effective_target, 0xFF01)).unwrap_or(&0.0) as f64,
        FN_MOVE_TO => {
            if let Some(dest) = args.first().map(|a| a.as_u32()) {
                report.moved_refs.push((effective_target, dest));
            }
            0.0
        }
        FN_PLAY_SOUND => {
            if let Some(sid) = args.first().map(|a| a.as_u32()) {
                if let Some(soun) = esm.sounds.get(&sid) {
                    report.sounds.push(soun.filename.clone());
                }
            }
            0.0
        }
        FN_SHOW_MESSAGE => {
            if let Some(mid) = args.first().map(|a| a.as_u32()) {
                let label = esm
                    .base_objects
                    .get(&mid)
                    .map(|b| if !b.full_name.is_empty() { b.full_name.clone() } else { b.edid.clone() })
                    .unwrap_or_else(|| format!("Message 0x{mid:08x}"));
                report.messages.push(label);
            }
            0.0
        }
        FN_GET_GLOBAL_VALUE => {
            let gid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            rpg.get_global(esm, gid) as f64
        }
        FN_GET_CURRENT_TIME => ctx.current_hour as f64,
        FN_GET_DEAD => {
            let id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            if rpg.dead_actors.contains(&id) { 1.0 } else { 0.0 }
        }
        FN_GET_IS_ID => {
            let id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if id != 0 && (id == ctx.self_base_id || id == effective_target) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_IN_CELL => {
            let cid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if ctx.current_cell_id == Some(cid) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_RANDOM_PERCENT => {
            *rng_state = rng_state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((*rng_state >> 16) % 100) as f64
        }
        FN_GET_LEVEL => rpg.level as f64,
        FN_GET_DISTANCE => 256.0,
        FN_ADD_TOPIC => {
            if let Some(tid) = args.first().map(|a| a.as_u32()) {
                report.added_topics.push(tid);
            }
            0.0
        }
        FN_ADD_NOTE => {
            if let Some(nid) = args.first().map(|a| a.as_u32()) {
                rpg.notes.insert(nid);
            }
            0.0
        }
        FN_REMOVE_NOTE => {
            if let Some(nid) = args.first().map(|a| a.as_u32()) {
                rpg.notes.remove(&nid);
            }
            0.0
        }
        FN_GET_HAS_NOTE => {
            let nid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.notes.contains(&nid) { 1.0 } else { 0.0 }
        }
        FN_EQUIP_ITEM => {
            if is_player {
                if let Some(fid) = args.first().map(|a| a.as_u32()) {
                    let _ = rpg.equip_or_use(esm, fid);
                }
            }
            0.0
        }
        FN_UNEQUIP_ITEM => {
            if is_player {
                if let Some(fid) = args.first().map(|a| a.as_u32()) {
                    if rpg.equipped_weapon == Some(fid) {
                        rpg.equipped_weapon = None;
                    }
                    if rpg.equipped_armor == Some(fid) {
                        rpg.equipped_armor = None;
                    }
                }
            }
            0.0
        }
        FN_KILL => {
            let victim = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            if victim != PLAYER_REF_ID {
                rpg.dead_actors.insert(victim);
            }
            0.0
        }
        FN_RESURRECT => {
            rpg.dead_actors.remove(&effective_target);
            0.0
        }
        FN_ADD_REPUTATION => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_positive = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            let amt = args.get(2).map(|a| a.as_f32()).unwrap_or(1.0);
            let entry = rpg.reputations.entry(rep_id).or_insert((0.0, 0.0));
            if is_positive {
                entry.0 += amt;
            } else {
                entry.1 += amt;
            }
            0.0
        }
        FN_REMOVE_REPUTATION => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_positive = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            let amt = args.get(2).map(|a| a.as_f32()).unwrap_or(1.0);
            let entry = rpg.reputations.entry(rep_id).or_insert((0.0, 0.0));
            if is_positive {
                entry.0 = (entry.0 - amt).max(0.0);
            } else {
                entry.1 = (entry.1 - amt).max(0.0);
            }
            0.0
        }
        FN_GET_REPUTATION_THRESHOLD => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_fame = args.get(1).map(|a| a.as_i32()).unwrap_or(0) == 0;
            let (fame, infamy) = rpg.reputations.get(&rep_id).copied().unwrap_or((0.0, 0.0));
            let score = if is_fame { fame } else { infamy };
            if score >= 30.0 {
                3.0
            } else if score >= 15.0 {
                2.0
            } else if score >= 5.0 {
                1.0
            } else {
                0.0
            }
        }
        FN_IS_PLAYER_TAG_SKILL => 0.0,
        FN_GET_ACTION_REF => PLAYER_REF_ID as f64,
        // Benign world/AI/spell/control no-ops cleanly recognized & accounted for
        FN_ACTIVATE
        | FN_ADD_SPELL
        | FN_REMOVE_SPELL
        | FN_CAST_IMMEDIATE_ON_SELF
        | FN_PLACE_AT_ME
        | FN_EVALUATE_PACKAGE
        | FN_ENABLE_PLAYER_CONTROLS
        | FN_DISABLE_PLAYER_CONTROLS
        | FN_SET_ENEMY
        | FN_SET_ALLY => 0.0,
        _ => 0.0,
    }
}

fn ensure_quest_entry<'a>(esm: &EsmIndex, rpg: &'a mut RpgState, qid: u32) -> &'a mut QuestProgress {
    if let Some(pos) = rpg.quests.iter().position(|q| q.quest_id == qid) {
        return &mut rpg.quests[pos];
    }
    let (edid, title, objective) = if let Some(qrec) = esm.quests.get(&qid) {
        let t = if !qrec.full_name.is_empty() {
            qrec.full_name.clone()
        } else {
            qrec.edid.clone()
        };
        let obj = qrec
            .objectives
            .first()
            .map(|o| o.text.clone())
            .unwrap_or_default();
        (qrec.edid.clone(), t, obj)
    } else {
        (format!("Quest_{qid:08x}"), format!("Quest 0x{qid:08x}"), String::new())
    };
    rpg.quests.push(QuestProgress {
        quest_id: qid,
        edid,
        title,
        stage: 0,
        completed: false,
        objective,
    });
    rpg.quests.last_mut().unwrap()
}

fn player_actor_value(rpg: &RpgState, av: i32) -> f32 {
    match av {
        5..=11 => rpg.special[(av - 5) as usize] as f32,
        16 => rpg.hp,
        17 => rpg.ap,
        32..=45 => 35.0, // Default starter skill level (Barter/Lockpick/Guns/Medicine/Speech)
        _ => 0.0,
    }
}

fn set_player_actor_value(rpg: &mut RpgState, av: i32, val: f32) {
    match av {
        5..=11 => rpg.special[(av - 5) as usize] = val.round().clamp(1.0, 10.0) as u8,
        16 => rpg.hp = val.clamp(1.0, rpg.max_hp),
        17 => rpg.ap = val.clamp(0.0, rpg.max_ap),
        _ => {}
    }
}

#[inline]
fn resolve_scro(refs: &[u32], scro_idx: u16) -> Option<u32> {
    if scro_idx == 0 {
        return None;
    }
    refs.get((scro_idx - 1) as usize).copied()
}

#[inline]
fn u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn i32_le(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn f64_le(b: &[u8], off: usize) -> f64 {
    f64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn empty_esm() -> EsmIndex {
        EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
    }

    fn hex_bytes(s: &str) -> Vec<u8> {
        let clean: String = s.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        (0..clean.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn scda_vm_runs_real_night_quest_global_branching_script() {
        // Exact FNV NightQuestScript bytecode:
        // If GetCurrentTime >= 21 || GetCurrentTime < 4.30 -> Set VNight to 1 Else Set VNight to 0
        let scda = hex_bytes(
            "1d000000 10000600 0000 48000000 \
             16002000 0100 1c00 205812100000 203231 203e3d 205812100000 20342e3330 203c 207c7c \
             15000700 470100 0200 2031 \
             17000200 0100 \
             15000700 470100 0200 2030 \
             19000000 11000000",
        );
        let refs = vec![0x0017_6537]; // VNight GLOB
        let esm = empty_esm();
        let mut rpg = RpgState::default();

        // Daytime (15.5) -> VNight = 0
        let ctx_day = ScriptContext {
            current_hour: 15.5,
            block_filter: Some(BLOCK_GAME_MODE),
            ..Default::default()
        };
        let rep_day = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx_day);
        assert!(rep_day.instructions_executed >= 5);
        assert_eq!(rpg.get_global(&esm, 0x0017_6537), 0.0);

        // Nighttime (22.5) -> VNight = 1
        let ctx_night = ScriptContext {
            current_hour: 22.5,
            block_filter: Some(BLOCK_GAME_MODE),
            ..Default::default()
        };
        let _ = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx_night);
        assert_eq!(rpg.get_global(&esm, 0x0017_6537), 1.0);
    }

    #[test]
    fn scda_vm_runs_real_barter_xp_additem_restoreav_and_unlock_scripts() {
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        rpg.hp = 45.0;
        rpg.caps = 50;

        // 1. Chet ShowBarterMenu branching script (`if GetReputationThreshold > 2 -> 75 elseif GetStageDone -> 50 else 0`)
        let chet_scda = hex_bytes(
            "16001800 0100 1400 20583f120a0002007201006e00000000 2032 203e \
             73110700 0100 6e4b000000 \
             18001400 0100 1000 20583b100a0002007202006e64000000 \
             73110700 0100 6e32000000 \
             17000200 0100 \
             73110200 0000 \
             19000000",
        );
        let rep = ScriptVm::execute(
            &chet_scda,
            &[0x0010_4c22, 0x0015_ec5b],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert_eq!(rep.open_barter_discount, Some(0));

        // 2. RewardXP 25 + player.AddItem Caps001 25
        let trudy_scda = hex_bytes(
            "77110700 0100 6e19000000 \
             1c00 0100 02100a00 0200 720200 6e19000000",
        );
        let rep2 = ScriptVm::execute(
            &trudy_scda,
            &[PLAYER_REF_ID, CAPS_FORM_ID],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert_eq!(rep2.xp_awarded, 25);
        assert_eq!(rpg.xp, 25);
        assert_eq!(rpg.caps, 75);

        // 3. player.RemoveItem Caps001 10 + player.RestoreAV Health 100
        let heal_scda = hex_bytes(
            "1c00 0100 52100a00 0200 720200 6e0a000000 \
             1c00 0100 82110d00 0200 1000 7a0000000000005940",
        );
        let rep3 = ScriptVm::execute(
            &heal_scda,
            &[PLAYER_REF_ID, CAPS_FORM_ID],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert_eq!(rpg.caps, 65);
        assert!((rpg.hp - rpg.max_hp).abs() < 1e-3);
        assert!(rep3.healed_hp > 70.0);

        // 4. DoorRef.Unlock
        let unlock_scda = hex_bytes("1c00 0100 73100200 0000");
        let rep4 = ScriptVm::execute(
            &unlock_scda,
            &[0x0010_873f],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert!(rpg.unlocked_refs.contains(&0x0010_873f));
        assert_eq!(rep4.unlocked_refs, vec![0x0010_873f]);
    }
}
