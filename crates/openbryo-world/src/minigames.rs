//! Generic Fallout: New Vegas Caravan card game & Casino minigame suite (`CSNO`/`CCRD`/`CDCK`/`CMNY`).
//!
//! 100% ESM data-driven with deterministic seedable PRNG (`SplitMix64`) and zero hardcoded quest glue:
//! - **Caravan (`CaravanSession`)**: 3 opposing tracks, numeric seed cards (`A, 2..10`), ascending /
//!   descending direction locking, same-suit direction reversal, face cards (`Jack` remove stack,
//!   `Queen` reverse direction & set effective suit, `King` stackable 2× value, `Joker` global rank
//!   or suit wipe across all tracks), `21..=26` winning sale rule with tie contest, smart-but-fair
//!   AI opponent, wager escrow & `wager * 2` pot payout.
//! - **Casino (`CasinoSession`)**: driven by any `CSNO` record (Vikki & Vance, Atomic Wrangler,
//!   Gomorrah, The Tops, Ultra-Luxe, or generic fallback on Pack v13–v15). Includes Blackjack
//!   (multi-deck shoe, soft-17 rule, `CSNO` payout ratio `3:2`/`6:5`, `Luck` sway, Hit/Stand/Double),
//!   Slots (3 reels weighted by `CSNO` reel stops + `Luck` nudge), Roulette (single/double zero,
//!   Red/Black/Odd/Even/Low/High/Dozens/Straight-up), 1:1 Caps ↔ Chips Cashier, and cumulative
//!   net winnings comp/ban tiers (`0..=4`, `4 = banned from gambling`).

use openbryo_formats::esm::{CcrdRecord, CsnoRecord, EsmIndex};

use crate::rpg::RpgState;

/// Localize fallback Caravan/Casino default labels when the ESM record/opponent has no localized name.
pub fn localized_minigame_default(name: &str, is_zh: bool) -> String {
    if !is_zh {
        return name.to_string();
    }
    match name.trim() {
        "Mojave Starter Deck" => "莫哈韦新手牌组".to_string(),
        "Caravan Player" => "大篷车牌手".to_string(),
        "Mojave Casino" => "莫哈韦赌场".to_string(),
        other => other.to_string(),
    }
}

/// Compact deterministic 64-bit PRNG (SplitMix64, zero external dependencies).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    pub fn gen_range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() % (upper as u64)) as usize
    }

    #[inline]
    pub fn gen_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.gen_range(i + 1);
            slice.swap(i, j);
        }
    }
}

/// Persistent per-casino chip balance, cumulative net winnings, comp tier, and gambling ban flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CasinoStanding {
    pub chips: u32,
    pub net_winnings: i64,
    pub highest_comp_tier: u8,
    pub banned: bool,
}

/// Fallback generic comp/ban winnings tier (`0..=4`) when no `CSNO` record is loaded (Pack v13–v15).
pub fn fallback_winnings_level(net_winnings: i64, max_winnings: u32) -> u8 {
    if max_winnings == 0 || net_winnings <= 0 {
        return 0;
    }
    let mw = i64::from(max_winnings);
    if net_winnings >= mw {
        4
    } else if net_winnings * 4 >= mw * 3 {
        3
    } else if net_winnings * 2 >= mw {
        2
    } else if net_winnings * 4 >= mw {
        1
    } else {
        0
    }
}

// ================================================================================================
// Shared Card Representation (`CCRD`)
// ================================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CardSuit {
    Hearts = 1,
    Spades = 2,
    Diamonds = 3,
    Clubs = 4,
    Joker = 5,
}

impl CardSuit {
    pub fn from_ccrd(v: u8) -> Self {
        match v {
            1 => Self::Hearts,
            2 => Self::Spades,
            3 => Self::Diamonds,
            4 => Self::Clubs,
            _ => Self::Joker,
        }
    }

    #[inline]
    pub fn is_red(self) -> bool {
        matches!(self, Self::Hearts | Self::Diamonds)
    }

    /// Short ASCII-safe code (`H`, `S`, `D`, `C`, `*`) for crisp rendering in any font.
    #[inline]
    pub fn code(self) -> &'static str {
        match self {
            Self::Hearts => "H",
            Self::Spades => "S",
            Self::Diamonds => "D",
            Self::Clubs => "C",
            Self::Joker => "*",
        }
    }

    /// Localized suit name `(EN, ZH)`.
    #[inline]
    pub fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Hearts => ("Hearts", "红桃"),
            Self::Spades => ("Spades", "黑桃"),
            Self::Diamonds => ("Diamonds", "方块"),
            Self::Clubs => ("Clubs", "梅花"),
            Self::Joker => ("Joker", "王牌"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CardRank {
    Ace,
    Num(u8), // 2..=10
    Jack,
    Queen,
    King,
    Joker,
}

impl CardRank {
    pub fn from_ccrd(v: u8) -> Self {
        match v {
            1 => Self::Ace,
            2..=10 => Self::Num(v),
            11 | 12 => Self::Jack,
            13 => Self::Queen,
            14 => Self::King,
            _ => Self::Joker,
        }
    }

    #[inline]
    pub fn numeric_value(self) -> Option<u32> {
        match self {
            Self::Ace => Some(1),
            Self::Num(n) => Some(u32::from(n)),
            _ => None,
        }
    }

    #[inline]
    pub fn is_face(self) -> bool {
        matches!(self, Self::Jack | Self::Queen | Self::King | Self::Joker)
    }

    #[inline]
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Ace => "A",
            Self::Num(2) => "2",
            Self::Num(3) => "3",
            Self::Num(4) => "4",
            Self::Num(5) => "5",
            Self::Num(6) => "6",
            Self::Num(7) => "7",
            Self::Num(8) => "8",
            Self::Num(9) => "9",
            Self::Num(10) => "10",
            Self::Jack => "J",
            Self::Queen => "Q",
            Self::King => "K",
            Self::Joker => "JKR",
            Self::Num(_) => "?",
        }
    }

    #[inline]
    pub fn blackjack_base_value(self) -> u32 {
        match self {
            Self::Ace => 11,
            Self::Num(n) => u32::from(n),
            Self::Jack | Self::Queen | Self::King => 10,
            Self::Joker => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaravanCard {
    pub form_id: u32,
    pub suit: CardSuit,
    pub rank: CardRank,
}

impl CaravanCard {
    pub fn new(suit: CardSuit, rank: CardRank) -> Self {
        Self {
            form_id: 0,
            suit,
            rank,
        }
    }

    pub fn from_ccrd(rec: &CcrdRecord) -> Self {
        let rank = CardRank::from_ccrd(rec.value);
        let suit = if rank == CardRank::Joker {
            CardSuit::Joker
        } else {
            CardSuit::from_ccrd(rec.suit)
        };
        Self {
            form_id: rec.form_id,
            suit,
            rank,
        }
    }

    #[inline]
    pub fn numeric_value(&self) -> Option<u32> {
        self.rank.numeric_value()
    }

    #[inline]
    pub fn is_face(&self) -> bool {
        self.rank.is_face()
    }

    pub fn short_tag(&self) -> String {
        if self.rank == CardRank::Joker {
            "JKR".to_string()
        } else {
            format!("{}{}", self.rank.short_label(), self.suit.code())
        }
    }
}

/// Build a standard 54-card deck (52 suited + 2 Jokers).
pub fn build_standard_deck(include_jokers: bool) -> Vec<CaravanCard> {
    let mut deck = Vec::with_capacity(if include_jokers { 54 } else { 52 });
    for suit in [
        CardSuit::Hearts,
        CardSuit::Spades,
        CardSuit::Diamonds,
        CardSuit::Clubs,
    ] {
        deck.push(CaravanCard::new(suit, CardRank::Ace));
        for n in 2..=10 {
            deck.push(CaravanCard::new(suit, CardRank::Num(n)));
        }
        deck.push(CaravanCard::new(suit, CardRank::Jack));
        deck.push(CaravanCard::new(suit, CardRank::Queen));
        deck.push(CaravanCard::new(suit, CardRank::King));
    }
    if include_jokers {
        deck.push(CaravanCard::new(CardSuit::Joker, CardRank::Joker));
        deck.push(CaravanCard::new(CardSuit::Joker, CardRank::Joker));
    }
    deck
}

/// Build a balanced 30-card starter Caravan deck (when no ESM `CDCK` or fewer than 30 cards exist).
pub fn build_starter_caravan_deck() -> Vec<CaravanCard> {
    let mut out = Vec::with_capacity(30);
    for (suit, ranks) in [
        (CardSuit::Spades, &[10u8, 9, 8, 7, 6, 5, 1, 14, 12][..]),
        (CardSuit::Hearts, &[10, 9, 8, 6, 4, 14, 13, 12][..]),
        (CardSuit::Diamonds, &[10, 8, 7, 6, 5, 13, 12][..]),
        (CardSuit::Clubs, &[10, 9, 7, 5, 14, 15][..]),
    ] {
        for &rv in ranks {
            let rank = CardRank::from_ccrd(rv);
            let s = if rank == CardRank::Joker {
                CardSuit::Joker
            } else {
                suit
            };
            out.push(CaravanCard::new(s, rank));
        }
    }
    out
}

// ================================================================================================
// Caravan Card Game (`CaravanSession`)
// ================================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaravanSide {
    Player,
    Opponent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackDirection {
    None,
    Ascending,
    Descending,
}

impl TrackDirection {
    #[inline]
    pub fn reversed(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
            Self::None => Self::None,
        }
    }

    #[inline]
    pub fn arrow(self) -> &'static str {
        match self {
            Self::Ascending => "UP",
            Self::Descending => "DN",
            Self::None => "--",
        }
    }
}

/// One numeric card on a Caravan track plus any attached face cards (`King`/`Queen`/`Joker`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaravanStack {
    pub base: CaravanCard,
    pub modifiers: Vec<CaravanCard>,
}

impl CaravanStack {
    pub fn new(base: CaravanCard) -> Self {
        Self {
            base,
            modifiers: Vec::new(),
        }
    }

    /// Effective numeric contribution (`base * 2^(king_count)`).
    pub fn effective_value(&self) -> u32 {
        let base_val = self.base.numeric_value().unwrap_or(0);
        let kings = self
            .modifiers
            .iter()
            .filter(|c| c.rank == CardRank::King)
            .count()
            .min(4);
        base_val.saturating_mul(1u32 << kings)
    }

    /// Effective suit: the last attached Queen's suit overrides the base card's suit.
    pub fn effective_suit(&self) -> CardSuit {
        self.modifiers
            .iter()
            .rev()
            .find(|c| c.rank == CardRank::Queen)
            .map(|c| c.suit)
            .unwrap_or(self.base.suit)
    }

    pub fn modifier_tags(&self) -> Vec<String> {
        self.modifiers.iter().map(CaravanCard::short_tag).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaravanTrack {
    pub stacks: Vec<CaravanStack>,
    pub direction: TrackDirection,
}

impl Default for TrackDirection {
    fn default() -> Self {
        Self::None
    }
}

impl CaravanTrack {
    pub fn total(&self) -> u32 {
        self.stacks.iter().map(CaravanStack::effective_value).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.stacks.is_empty()
    }

    pub fn is_valid_bid(&self) -> bool {
        (21..=26).contains(&self.total())
    }

    pub fn is_overburdened(&self) -> bool {
        self.total() > 26
    }

    pub fn can_play_numeric(&self, card: &CaravanCard) -> bool {
        let Some(val) = card.numeric_value() else {
            return false;
        };
        let Some(top) = self.stacks.last() else {
            return true;
        };
        let top_val = top.base.numeric_value().unwrap_or(0);
        if val == top_val {
            // FNV rule: cannot stack two numeric cards of identical rank back-to-back.
            return false;
        }
        match self.direction {
            TrackDirection::None => true,
            TrackDirection::Ascending => val > top_val || card.suit == top.effective_suit(),
            TrackDirection::Descending => val < top_val || card.suit == top.effective_suit(),
        }
    }

    pub fn play_numeric(&mut self, card: CaravanCard) -> Result<(), &'static str> {
        if !self.can_play_numeric(&card) {
            return Err("card does not match track direction or suit");
        }
        let val = card.numeric_value().unwrap_or(0);
        if let Some(top) = self.stacks.last() {
            let top_val = top.base.numeric_value().unwrap_or(0);
            self.direction = if val > top_val {
                TrackDirection::Ascending
            } else {
                TrackDirection::Descending
            };
        }
        self.stacks.push(CaravanStack::new(card));
        Ok(())
    }

    pub fn clear(&mut self) {
        self.stacks.clear();
        self.direction = TrackDirection::None;
    }

    /// Recompute direction safely after a Jack/Joker removes a stack.
    pub fn recompute_direction_after_removal(&mut self) {
        if self.stacks.len() < 2 {
            self.direction = TrackDirection::None;
        } else {
            let prev = self.stacks[self.stacks.len() - 2]
                .base
                .numeric_value()
                .unwrap_or(0);
            let last = self.stacks[self.stacks.len() - 1]
                .base
                .numeric_value()
                .unwrap_or(0);
            if last > prev {
                self.direction = TrackDirection::Ascending;
            } else if last < prev {
                self.direction = TrackDirection::Descending;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaravanTarget {
    pub side: CaravanSide,
    pub track: usize,
    /// Optional stack index for face cards (`Jack`/`Queen`/`King`/`Joker`). Defaults to top stack.
    pub stack_idx: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaravanOutcome {
    PlayerWon,
    OpponentWon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaravanPhase {
    /// Each side seeds 1 numeric card onto each of their 3 empty caravans (face cards disallowed).
    Opening,
    Active,
    Finished(CaravanOutcome),
}

#[derive(Clone, Debug)]
pub struct CaravanSession {
    pub opponent_name: String,
    pub opponent_deck_name: String,
    pub deck_form_id: u32,
    pub wager: u32,
    pub pot: u32,
    pub payout_mult: f32,
    pub escrowed: bool,
    pub settled: bool,
    pub player_deck: Vec<CaravanCard>,
    pub player_hand: Vec<CaravanCard>,
    pub player_tracks: [CaravanTrack; 3],
    pub ai_deck: Vec<CaravanCard>,
    pub ai_hand: Vec<CaravanCard>,
    pub ai_tracks: [CaravanTrack; 3],
    pub phase: CaravanPhase,
    pub turn: u32,
    pub player_turn: bool,
    pub status_en: String,
    pub status_zh: String,
    /// Interactive UI cursor fields.
    pub selected_hand: usize,
    pub target_side: CaravanSide,
    pub target_track: usize,
    pub target_stack: usize,
    rng: SplitMix64,
}

impl CaravanSession {
    /// Start a new Caravan match drawing opponent/player decks from ESM `CDCK`/`CCRD` records
    /// (falling back cleanly to balanced starter decks on Pack v13–v15).
    pub fn new_from_esm(
        esm: &EsmIndex,
        rpg: &RpgState,
        deck_form_id: u32,
        opponent_name: &str,
        wager: u32,
        payout_mult: f32,
        seed: u64,
    ) -> Self {
        let mut rng = SplitMix64::new(seed);
        let mult = if payout_mult.is_finite() && payout_mult > 0.0 {
            payout_mult.clamp(0.5, 4.0)
        } else {
            1.0
        };

        // Resolve opponent deck from `CDCK`
        let resolved_cdck = esm
            .caravan_decks
            .get(&deck_form_id)
            .or_else(|| esm.find_caravan_deck_by_edid("CaravanDeckRingo"))
            .or_else(|| esm.caravan_decks.values().min_by_key(|d| d.form_id));
        let (ai_deck_raw, opponent_deck_name) = if let Some(cdck) = resolved_cdck {
            let cards: Vec<CaravanCard> = cdck
                .card_ids
                .iter()
                .filter_map(|cid| esm.caravan_cards.get(cid))
                .map(CaravanCard::from_ccrd)
                .collect();
            let name = if cdck.full_name.is_empty() {
                cdck.edid.clone()
            } else {
                cdck.full_name.clone()
            };
            if cards.len() >= 15 {
                (cards, name)
            } else {
                (build_starter_caravan_deck(), name)
            }
        } else {
            (build_starter_caravan_deck(), "Mojave Starter Deck".into())
        };

        // Resolve player deck from saved custom IDs, then owned `CCRD` inventory items, then `CaravanDeckRingo` / starter.
        let mut player_deck_raw: Vec<CaravanCard> = rpg
            .caravan_deck_ids
            .iter()
            .filter_map(|cid| esm.caravan_cards.get(cid))
            .map(CaravanCard::from_ccrd)
            .collect();
        if player_deck_raw.len() < 30 {
            for it in &rpg.inventory {
                if let Some(rec) = esm.caravan_cards.get(&it.form_id) {
                    for _ in 0..it.count {
                        player_deck_raw.push(CaravanCard::from_ccrd(rec));
                    }
                }
            }
        }
        if player_deck_raw.len() < 30 {
            if let Some(starter) = esm
                .find_caravan_deck_by_edid("CaravanDeckRingo")
                .or(resolved_cdck)
            {
                let mut cards: Vec<CaravanCard> = starter
                    .card_ids
                    .iter()
                    .filter_map(|cid| esm.caravan_cards.get(cid))
                    .map(CaravanCard::from_ccrd)
                    .collect();
                if cards.len() >= 30 {
                    player_deck_raw = cards;
                } else {
                    cards.extend(build_starter_caravan_deck());
                    player_deck_raw = cards.into_iter().take(30).collect();
                }
            } else {
                player_deck_raw = build_starter_caravan_deck();
            }
        }

        let mut player_deck = player_deck_raw;
        let mut ai_deck = ai_deck_raw;
        rng.shuffle(&mut player_deck);
        rng.shuffle(&mut ai_deck);

        let mut player_hand = draw_opening_hand(&mut player_deck);
        let ai_hand = draw_opening_hand(&mut ai_deck);
        ensure_min_numeric_in_hand(&mut player_hand, &mut player_deck, 3);
        let mut ai_hand = ai_hand;
        ensure_min_numeric_in_hand(&mut ai_hand, &mut ai_deck, 3);

        let eff_wager = wager.min(rpg.caps.max(wager));
        let pot = ((eff_wager as f32) * 2.0 * mult).round() as u32;

        Self {
            opponent_name: if opponent_name.trim().is_empty() {
                "Caravan Player".into()
            } else {
                opponent_name.to_string()
            },
            opponent_deck_name,
            deck_form_id,
            wager: eff_wager,
            pot,
            payout_mult: mult,
            escrowed: false,
            settled: false,
            player_deck,
            player_hand,
            player_tracks: Default::default(),
            ai_deck,
            ai_hand,
            ai_tracks: Default::default(),
            phase: CaravanPhase::Opening,
            turn: 1,
            player_turn: true,
            status_en: "Opening: place 1 numeric card (A-10) on each of your 3 tracks.".into(),
            status_zh: "开局：在你的 3 条商路上各放置 1 张数字牌（A-10）。".into(),
            selected_hand: 0,
            target_side: CaravanSide::Player,
            target_track: 0,
            target_stack: 0,
            rng,
        }
    }

    /// Construct a deterministic match with explicit decks & hands (ideal for unit tests).
    pub fn from_explicit_hands(
        player_hand: Vec<CaravanCard>,
        player_deck: Vec<CaravanCard>,
        ai_hand: Vec<CaravanCard>,
        ai_deck: Vec<CaravanCard>,
        wager: u32,
        seed: u64,
    ) -> Self {
        Self {
            opponent_name: "Opponent".into(),
            opponent_deck_name: "Custom".into(),
            deck_form_id: 0,
            wager,
            pot: wager.saturating_mul(2),
            payout_mult: 1.0,
            escrowed: false,
            settled: false,
            player_deck,
            player_hand,
            player_tracks: Default::default(),
            ai_deck,
            ai_hand,
            ai_tracks: Default::default(),
            phase: CaravanPhase::Opening,
            turn: 1,
            player_turn: true,
            status_en: String::new(),
            status_zh: String::new(),
            selected_hand: 0,
            target_side: CaravanSide::Player,
            target_track: 0,
            target_stack: 0,
            rng: SplitMix64::new(seed),
        }
    }

    /// Escrow the player's wager in bottle caps at match start (clamped to `rpg.caps`).
    pub fn escrow_wager(&mut self, rpg: &mut RpgState) -> u32 {
        if self.escrowed {
            return self.wager;
        }
        let stake = self.wager.min(rpg.caps);
        rpg.caps = rpg.caps.saturating_sub(stake);
        self.wager = stake;
        self.pot = ((stake as f32) * 2.0 * self.payout_mult).round() as u32;
        self.escrowed = true;
        stake
    }

    /// Return the winning side for paired track `i` (`0..3`), or `None` if unsold / tied / overburdened.
    pub fn lane_winner(&self, i: usize) -> Option<CaravanSide> {
        let p = self.player_tracks[i].total();
        let a = self.ai_tracks[i].total();
        let p_ok = (21..=26).contains(&p);
        let a_ok = (21..=26).contains(&a);
        match (p_ok, a_ok) {
            (true, false) => Some(CaravanSide::Player),
            (false, true) => Some(CaravanSide::Opponent),
            (true, true) => {
                if p > a {
                    Some(CaravanSide::Player)
                } else if a > p {
                    Some(CaravanSide::Opponent)
                } else {
                    None // tied bid stays contested!
                }
            }
            (false, false) => None,
        }
    }

    /// Count sold lanes `(player_sold, opponent_sold)`.
    pub fn sold_counts(&self) -> (u8, u8) {
        let mut p = 0u8;
        let mut a = 0u8;
        for i in 0..3 {
            match self.lane_winner(i) {
                Some(CaravanSide::Player) => p += 1,
                Some(CaravanSide::Opponent) => a += 1,
                None => {}
            }
        }
        (p, a)
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.phase, CaravanPhase::Finished(_))
    }

    /// Check whether `side` may legally play `card` onto `target` in the current phase.
    pub fn can_play(&self, side: CaravanSide, card: &CaravanCard, target: CaravanTarget) -> bool {
        if self.is_finished() || target.track >= 3 {
            return false;
        }
        if self.phase == CaravanPhase::Opening {
            if target.side != side || card.is_face() {
                return false;
            }
            let own = self.tracks(side);
            return own[target.track].is_empty();
        }
        if card.is_face() {
            let t = &self.tracks(target.side)[target.track];
            if t.is_empty() {
                return false;
            }
            if let Some(si) = target.stack_idx {
                si < t.stacks.len()
            } else {
                true
            }
        } else {
            if target.side != side {
                return false;
            }
            self.tracks(side)[target.track].can_play_numeric(card)
        }
    }

    fn tracks(&self, side: CaravanSide) -> &[CaravanTrack; 3] {
        match side {
            CaravanSide::Player => &self.player_tracks,
            CaravanSide::Opponent => &self.ai_tracks,
        }
    }

    fn tracks_mut(&mut self, side: CaravanSide) -> &mut [CaravanTrack; 3] {
        match side {
            CaravanSide::Player => &mut self.player_tracks,
            CaravanSide::Opponent => &mut self.ai_tracks,
        }
    }

    /// Execute the player's card play at `hand_idx` onto `target`.
    pub fn play_player_card(
        &mut self,
        hand_idx: usize,
        target: CaravanTarget,
    ) -> Result<(), &'static str> {
        if !self.player_turn || self.is_finished() {
            return Err("not player's turn");
        }
        self.apply_play(CaravanSide::Player, hand_idx, target)
    }

    fn apply_play(
        &mut self,
        side: CaravanSide,
        hand_idx: usize,
        target: CaravanTarget,
    ) -> Result<(), &'static str> {
        let hand_len = match side {
            CaravanSide::Player => self.player_hand.len(),
            CaravanSide::Opponent => self.ai_hand.len(),
        };
        if hand_idx >= hand_len {
            return Err("invalid hand index");
        }
        let card = match side {
            CaravanSide::Player => self.player_hand[hand_idx].clone(),
            CaravanSide::Opponent => self.ai_hand[hand_idx].clone(),
        };
        if !self.can_play(side, &card, target) {
            return Err("illegal Caravan play");
        }
        match side {
            CaravanSide::Player => {
                self.player_hand.remove(hand_idx);
            }
            CaravanSide::Opponent => {
                self.ai_hand.remove(hand_idx);
            }
        }

        let lane_name = ["A", "B", "C"][target.track];
        let tag = card.short_tag();
        if let Some(_nv) = card.numeric_value() {
            self.tracks_mut(side)[target.track].play_numeric(card)?;
            self.status_en = format!("Played {tag} on Track {lane_name}.");
            self.status_zh = format!("在商路 {lane_name} 打出 {tag}。");
        } else {
            let t_len = self.tracks(target.side)[target.track].stacks.len();
            let si = target.stack_idx.unwrap_or(t_len.saturating_sub(1)).min(t_len - 1);
            match card.rank {
                CardRank::Jack => {
                    let tr = &mut self.tracks_mut(target.side)[target.track];
                    let removed = tr.stacks.remove(si);
                    tr.recompute_direction_after_removal();
                    let rtag = removed.base.short_tag();
                    self.status_en = format!("Jack removed {rtag} from Track {lane_name}!");
                    self.status_zh = format!("J 移除了商路 {lane_name} 上的 {rtag}！");
                }
                CardRank::Queen => {
                    let tr = &mut self.tracks_mut(target.side)[target.track];
                    tr.stacks[si].modifiers.push(card);
                    tr.direction = tr.direction.reversed();
                    self.status_en = format!("Queen reversed Track {lane_name} direction ({})!", tr.direction.arrow());
                    self.status_zh = format!("Q 反转了商路 {lane_name} 方向！");
                }
                CardRank::King => {
                    let tr = &mut self.tracks_mut(target.side)[target.track];
                    tr.stacks[si].modifiers.push(card);
                    let new_tot = tr.total();
                    self.status_en = format!("King doubled card on Track {lane_name} (total {new_tot})!");
                    self.status_zh = format!("K 使商路 {lane_name} 点数翻倍（合计 {new_tot}）！");
                }
                CardRank::Joker => {
                    let anchor_base = self.tracks(target.side)[target.track].stacks[si].base.clone();
                    let anchor_rank = anchor_base.rank;
                    let anchor_suit = anchor_base.suit;
                    self.tracks_mut(target.side)[target.track].stacks[si]
                        .modifiers
                        .push(card);
                    let mut removed_cnt = 0usize;
                    let mut anchor_si = si;
                    for s_check in [CaravanSide::Player, CaravanSide::Opponent] {
                        for ti in 0..3 {
                            let tr = &mut self.tracks_mut(s_check)[ti];
                            let mut idx = 0usize;
                            let mut removed_here = false;
                            while idx < tr.stacks.len() {
                                let is_anchor =
                                    s_check == target.side && ti == target.track && idx == anchor_si;
                                if !is_anchor {
                                    let st = &tr.stacks[idx];
                                    let wipe = if anchor_rank == CardRank::Ace {
                                        // On an Ace: remove all other non-face cards of the same suit.
                                        st.base.suit == anchor_suit
                                    } else {
                                        // On 2..10: remove all other cards of the same rank across all tracks.
                                        st.base.rank == anchor_rank
                                    };
                                    if wipe {
                                        tr.stacks.remove(idx);
                                        if s_check == target.side
                                            && ti == target.track
                                            && idx < anchor_si
                                        {
                                            anchor_si -= 1;
                                        }
                                        removed_here = true;
                                        removed_cnt += 1;
                                        continue;
                                    }
                                }
                                idx += 1;
                            }
                            if removed_here {
                                tr.recompute_direction_after_removal();
                            }
                        }
                    }
                    self.status_en = format!("Joker cleared {removed_cnt} matching card(s)!");
                    self.status_zh = format!("王牌清除了全场 {removed_cnt} 张匹配牌！");
                }
                _ => {}
            }
        }

        // Authentic FNV hand refill: draw 1 when hand drops below 5 (opening 8 drains down to 5 first).
        self.refill_hand(side);
        self.finish_turn_checks(side);
        Ok(())
    }

    pub fn discard_player_card(&mut self, hand_idx: usize) -> Result<(), &'static str> {
        if !self.player_turn || self.is_finished() {
            return Err("not player's turn");
        }
        if hand_idx >= self.player_hand.len() {
            return Err("invalid hand index");
        }
        let c = self.player_hand.remove(hand_idx);
        let tag = c.short_tag();
        self.status_en = format!("Discarded {tag}.");
        self.status_zh = format!("弃掉了 {tag}。");
        self.refill_hand(CaravanSide::Player);
        if self.selected_hand >= self.player_hand.len() {
            self.selected_hand = self.player_hand.len().saturating_sub(1);
        }
        if self.phase != CaravanPhase::Opening {
            self.finish_turn_checks(CaravanSide::Player);
        }
        Ok(())
    }

    pub fn disband_player_track(&mut self, track_idx: usize) -> Result<(), &'static str> {
        if !self.player_turn || self.is_finished() || track_idx >= 3 {
            return Err("cannot disband track");
        }
        if self.phase == CaravanPhase::Opening {
            return Err("cannot disband during opening");
        }
        self.player_tracks[track_idx].clear();
        let lane = ["A", "B", "C"][track_idx];
        self.status_en = format!("Disbanded Track {lane}.");
        self.status_zh = format!("解散了商路 {lane}。");
        self.finish_turn_checks(CaravanSide::Player);
        Ok(())
    }

    pub fn forfeit(&mut self) {
        if !self.is_finished() {
            self.phase = CaravanPhase::Finished(CaravanOutcome::OpponentWon);
            self.status_en = format!("You forfeited the match ({} Caps lost).", self.wager);
            self.status_zh = format!("你认输了（损失 {} 瓶盖）。", self.wager);
        }
    }

    fn refill_hand(&mut self, side: CaravanSide) {
        match side {
            CaravanSide::Player => {
                if self.player_hand.len() < 5 {
                    if let Some(c) = self.player_deck.pop() {
                        self.player_hand.push(c);
                    }
                }
                if self.selected_hand >= self.player_hand.len() {
                    self.selected_hand = self.player_hand.len().saturating_sub(1);
                }
            }
            CaravanSide::Opponent => {
                if self.ai_hand.len() < 5 {
                    if let Some(c) = self.ai_deck.pop() {
                        self.ai_hand.push(c);
                    }
                }
            }
        }
    }

    fn finish_turn_checks(&mut self, just_played: CaravanSide) {
        // Transition Opening -> Active once all 6 tracks hold at least 1 seed card.
        if self.phase == CaravanPhase::Opening
            && self.player_tracks.iter().all(|t| !t.is_empty())
            && self.ai_tracks.iter().all(|t| !t.is_empty())
        {
            self.phase = CaravanPhase::Active;
            self.status_en = "All caravans started! Build 21-26 bids or use face cards.".into();
            self.status_zh = "商路已建立！凑齐 21-26 点出价或使用人头牌干扰对手。".into();
        }

        // Evaluate 3-lane sale victory (all 3 paired tracks must have a strict winner).
        if self.phase == CaravanPhase::Active {
            let (ps, as_) = self.sold_counts();
            if ps + as_ == 3 {
                let outcome = if ps > as_ {
                    self.status_en = format!(
                        "VICTORY! You sold {ps}/3 caravans and won {} Caps!",
                        self.pot
                    );
                    self.status_zh = format!("胜利！你成交了 {ps}/3 条商路，赢得 {} 瓶盖！", self.pot);
                    CaravanOutcome::PlayerWon
                } else {
                    self.status_en = format!(
                        "DEFEAT! {} sold {as_}/3 caravans.",
                        self.opponent_name
                    );
                    self.status_zh = format!("落败！{} 成交了 {as_}/3 条商路。", self.opponent_name);
                    CaravanOutcome::OpponentWon
                };
                self.phase = CaravanPhase::Finished(outcome);
                return;
            }
        }

        // Deck-out loss check
        if self.player_hand.is_empty() && self.player_deck.is_empty() {
            self.phase = CaravanPhase::Finished(CaravanOutcome::OpponentWon);
            self.status_en = "Out of cards! You lose the match.".into();
            self.status_zh = "手牌与牌库耗尽，你输掉了牌局。".into();
            return;
        }
        if self.ai_hand.is_empty() && self.ai_deck.is_empty() {
            self.phase = CaravanPhase::Finished(CaravanOutcome::PlayerWon);
            self.status_en = format!("{} ran out of cards! You won {} Caps!", self.opponent_name, self.pot);
            self.status_zh = format!("{} 无牌可出！你赢得 {} 瓶盖！", self.opponent_name, self.pot);
            return;
        }

        self.turn += 1;
        self.player_turn = just_played == CaravanSide::Opponent;
    }

    /// Execute one smart-but-fair AI opponent turn.
    pub fn take_ai_turn(&mut self) {
        if self.player_turn || self.is_finished() {
            return;
        }
        if self.ai_hand.is_empty() {
            self.refill_hand(CaravanSide::Opponent);
            if self.ai_hand.is_empty() {
                self.finish_turn_checks(CaravanSide::Opponent);
                return;
            }
        }

        // Opening: place highest mid-range numeric card (prefer 6..=10) onto an empty AI track.
        if self.phase == CaravanPhase::Opening {
            if let Some(ti) = (0..3).find(|&i| self.ai_tracks[i].is_empty()) {
                let best_hi = self
                    .ai_hand
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| !c.is_face())
                    .max_by_key(|(_, c)| {
                        let v = c.numeric_value().unwrap_or(0);
                        if (6..=10).contains(&v) { 20 + v } else { v }
                    })
                    .map(|(i, _)| i);
                if let Some(hi) = best_hi {
                    let _ = self.apply_play(
                        CaravanSide::Opponent,
                        hi,
                        CaravanTarget {
                            side: CaravanSide::Opponent,
                            track: ti,
                            stack_idx: None,
                        },
                    );
                    return;
                }
                // Discard a face card to hunt for a numeric seed
                self.ai_hand.remove(0);
                self.refill_hand(CaravanSide::Opponent);
                self.finish_turn_checks(CaravanSide::Opponent);
                return;
            }
        }

        // Active phase: score every legal move and pick the highest heuristic value.
        let mut best_move: Option<(i32, usize, CaravanTarget)> = None;
        for (hi, card) in self.ai_hand.iter().enumerate() {
            if let Some(nv) = card.numeric_value() {
                for ti in 0..3 {
                    let tgt = CaravanTarget {
                        side: CaravanSide::Opponent,
                        track: ti,
                        stack_idx: None,
                    };
                    if !self.can_play(CaravanSide::Opponent, card, tgt) {
                        continue;
                    }
                    let cur = self.ai_tracks[ti].total();
                    let next = cur + nv;
                    let opp = self.player_tracks[ti].total();
                    let opp_ok = (21..=26).contains(&opp);
                    let score = if (21..=26).contains(&next) {
                        if !opp_ok || next > opp {
                            120 + next as i32
                        } else if next == opp {
                            70
                        } else {
                            40
                        }
                    } else if next > 26 {
                        -80
                    } else if (16..=20).contains(&next) {
                        45 + next as i32
                    } else {
                        15 + next as i32
                    };
                    // Small tie-break jitter
                    let jitter = (self.rng.next_u64() & 3) as i32;
                    let total_score = score + jitter;
                    if best_move.map_or(true, |b| total_score > b.0) {
                        best_move = Some((total_score, hi, tgt));
                    }
                }
            } else {
                match card.rank {
                    CardRank::King => {
                        // Own tracks: finish a winning 21..=26 bid
                        for ti in 0..3 {
                            let cur = self.ai_tracks[ti].total();
                            let opp = self.player_tracks[ti].total();
                            for (si, st) in self.ai_tracks[ti].stacks.iter().enumerate() {
                                let gain = st.effective_value();
                                let next = cur + gain;
                                let tgt = CaravanTarget {
                                    side: CaravanSide::Opponent,
                                    track: ti,
                                    stack_idx: Some(si),
                                };
                                if (21..=26).contains(&next)
                                    && (!(21..=26).contains(&opp) || next > opp)
                                {
                                    let sc = 135 + next as i32;
                                    if best_move.map_or(true, |b| sc > b.0) {
                                        best_move = Some((sc, hi, tgt));
                                    }
                                }
                            }
                        }
                        // Opponent tracks: bust a sold player track over 26!
                        for ti in 0..3 {
                            if self.lane_winner(ti) != Some(CaravanSide::Player) {
                                continue;
                            }
                            let cur = self.player_tracks[ti].total();
                            for (si, st) in self.player_tracks[ti].stacks.iter().enumerate() {
                                if cur + st.effective_value() > 26 {
                                    let sc = 140;
                                    let tgt = CaravanTarget {
                                        side: CaravanSide::Player,
                                        track: ti,
                                        stack_idx: Some(si),
                                    };
                                    if best_move.map_or(true, |b| sc > b.0) {
                                        best_move = Some((sc, hi, tgt));
                                    }
                                }
                            }
                        }
                    }
                    CardRank::Jack => {
                        for ti in 0..3 {
                            if self.lane_winner(ti) == Some(CaravanSide::Player) {
                                let top_si = self.player_tracks[ti]
                                    .stacks
                                    .iter()
                                    .enumerate()
                                    .max_by_key(|(_, s)| s.effective_value())
                                    .map(|(i, _)| i);
                                if let Some(si) = top_si {
                                    let sc = 130;
                                    let tgt = CaravanTarget {
                                        side: CaravanSide::Player,
                                        track: ti,
                                        stack_idx: Some(si),
                                    };
                                    if best_move.map_or(true, |b| sc > b.0) {
                                        best_move = Some((sc, hi, tgt));
                                    }
                                }
                            }
                        }
                    }
                    CardRank::Queen => {
                        for ti in 0..3 {
                            if !self.ai_tracks[ti].is_empty() && !self.ai_tracks[ti].is_valid_bid() {
                                let tgt = CaravanTarget {
                                    side: CaravanSide::Opponent,
                                    track: ti,
                                    stack_idx: None,
                                };
                                let sc = 8;
                                if best_move.map_or(true, |b| sc > b.0) {
                                    best_move = Some((sc, hi, tgt));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some((score, hi, tgt)) = best_move {
            if score > 0 {
                let _ = self.apply_play(CaravanSide::Opponent, hi, tgt);
                return;
            }
        }

        // Disband any overburdened AI track (> 26)
        if let Some(ti) = (0..3).find(|&i| self.ai_tracks[i].is_overburdened()) {
            self.ai_tracks[ti].clear();
            let lane = ["A", "B", "C"][ti];
            self.status_en = format!("{} disbanded Track {lane}.", self.opponent_name);
            self.status_zh = format!("{} 解散了商路 {lane}。", self.opponent_name);
            self.finish_turn_checks(CaravanSide::Opponent);
            return;
        }

        // Otherwise discard lowest-value card
        let drop_i = self
            .ai_hand
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| c.numeric_value().unwrap_or(5))
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.ai_hand.remove(drop_i);
        self.refill_hand(CaravanSide::Opponent);
        self.status_en = format!("{} discarded a card.", self.opponent_name);
        self.status_zh = format!("{} 弃掉了一张牌。", self.opponent_name);
        self.finish_turn_checks(CaravanSide::Opponent);
    }

    /// Settle the match outcome once against `rpg.caps`, `rpg.caravan_wins`, and `rpg.caravan_losses`.
    /// Returns the Caps delta applied during settlement (`pot` on win if escrowed, else `+wager` / `-wager`).
    pub fn settle(&mut self, rpg: &mut RpgState) -> i32 {
        if self.settled {
            return 0;
        }
        let CaravanPhase::Finished(outcome) = self.phase else {
            return 0;
        };
        self.settled = true;
        match outcome {
            CaravanOutcome::PlayerWon => {
                rpg.caravan_wins = rpg.caravan_wins.saturating_add(1);
                let award = if self.escrowed {
                    self.pot
                } else {
                    self.pot.saturating_sub(self.wager)
                };
                rpg.caps = rpg.caps.saturating_add(award);
                award as i32
            }
            CaravanOutcome::OpponentWon => {
                rpg.caravan_losses = rpg.caravan_losses.saturating_add(1);
                if self.escrowed {
                    0
                } else {
                    let loss = self.wager.min(rpg.caps);
                    rpg.caps = rpg.caps.saturating_sub(loss);
                    -(loss as i32)
                }
            }
        }
    }
}

fn draw_opening_hand(deck: &mut Vec<CaravanCard>) -> Vec<CaravanCard> {
    let mut hand = Vec::with_capacity(8);
    for _ in 0..8 {
        if let Some(c) = deck.pop() {
            hand.push(c);
        }
    }
    hand
}

fn ensure_min_numeric_in_hand(
    hand: &mut Vec<CaravanCard>,
    deck: &mut Vec<CaravanCard>,
    min_numeric: usize,
) {
    while hand.iter().filter(|c| !c.is_face()).count() < min_numeric {
        let Some(di) = deck.iter().position(|c| !c.is_face()) else {
            break;
        };
        let Some(hi) = hand.iter().position(|c| c.is_face()) else {
            break;
        };
        std::mem::swap(&mut hand[hi], &mut deck[di]);
    }
}

// ================================================================================================
// Generic Casino Suite (`CasinoSession`)
// ================================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CasinoGame {
    Blackjack = 0,
    Slots = 1,
    Roulette = 2,
    Cashier = 3,
}

impl CasinoGame {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Blackjack,
            1 => Self::Slots,
            2 => Self::Roulette,
            _ => Self::Cashier,
        }
    }

    pub fn next(self) -> Self {
        Self::from_u8((self as u8 + 1) % 4)
    }

    pub fn prev(self) -> Self {
        Self::from_u8((self as u8 + 3) % 4)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlackjackPhase {
    Betting,
    PlayerTurn,
    RoundOver,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotSymbol {
    Cherry = 0,
    Orange = 1,
    Grape = 2,
    Bell = 3,
    Bar = 4,
    VaultBoy = 5,
    Seven = 6,
}

impl SlotSymbol {
    pub const ALL: [Self; 7] = [
        Self::Cherry,
        Self::Orange,
        Self::Grape,
        Self::Bell,
        Self::Bar,
        Self::VaultBoy,
        Self::Seven,
    ];

    pub fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Cherry => ("CHERRY", "樱桃"),
            Self::Orange => ("ORANGE", "柑橘"),
            Self::Grape => ("GRAPE", "葡萄"),
            Self::Bell => ("BELL", "铃铛"),
            Self::Bar => ("BAR", "金条"),
            Self::VaultBoy => ("V-BOY", "小子"),
            Self::Seven => ("777", "七星"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouletteBetKind {
    Red,
    Black,
    Odd,
    Even,
    Low1To18,
    High19To36,
    Dozen1,
    Dozen2,
    Dozen3,
    /// `0..=36` (and `37` represents American `00` when `roulette_double_zero == true`).
    Straight(u8),
}

impl RouletteBetKind {
    pub fn presets() -> &'static [Self] {
        &[
            Self::Red,
            Self::Black,
            Self::Odd,
            Self::Even,
            Self::Low1To18,
            Self::High19To36,
            Self::Dozen1,
            Self::Dozen2,
            Self::Dozen3,
            Self::Straight(7),
            Self::Straight(17),
            Self::Straight(0),
        ]
    }

    /// Net payout multiplier on win (excluding returned stake): e.g. `1` = 1:1, `2` = 2:1, `35` = 35:1.
    pub fn payout_multiplier(self) -> u32 {
        match self {
            Self::Red
            | Self::Black
            | Self::Odd
            | Self::Even
            | Self::Low1To18
            | Self::High19To36 => 1,
            Self::Dozen1 | Self::Dozen2 | Self::Dozen3 => 2,
            Self::Straight(_) => 35,
        }
    }

    pub fn matches_pocket(self, pocket: u8) -> bool {
        if let Self::Straight(n) = self {
            return pocket == n;
        }
        if pocket == 0 || pocket == 37 {
            return false;
        }
        match self {
            Self::Red => is_roulette_red(pocket),
            Self::Black => !is_roulette_red(pocket),
            Self::Odd => pocket % 2 == 1,
            Self::Even => pocket % 2 == 0,
            Self::Low1To18 => (1..=18).contains(&pocket),
            Self::High19To36 => (19..=36).contains(&pocket),
            Self::Dozen1 => (1..=12).contains(&pocket),
            Self::Dozen2 => (13..=24).contains(&pocket),
            Self::Dozen3 => (25..=36).contains(&pocket),
            Self::Straight(_) => false,
        }
    }

    pub fn label(self) -> (String, String) {
        match self {
            Self::Red => ("RED (1:1)".into(), "红 (1:1)".into()),
            Self::Black => ("BLACK (1:1)".into(), "黑 (1:1)".into()),
            Self::Odd => ("ODD (1:1)".into(), "单 (1:1)".into()),
            Self::Even => ("EVEN (1:1)".into(), "双 (1:1)".into()),
            Self::Low1To18 => ("1-18 (1:1)".into(), "小 1-18 (1:1)".into()),
            Self::High19To36 => ("19-36 (1:1)".into(), "大 19-36 (1:1)".into()),
            Self::Dozen1 => ("1st 12 (2:1)".into(), "1-12 (2:1)".into()),
            Self::Dozen2 => ("2nd 12 (2:1)".into(), "13-24 (2:1)".into()),
            Self::Dozen3 => ("3rd 12 (2:1)".into(), "25-36 (2:1)".into()),
            Self::Straight(37) => ("00 (35:1)".into(), "00 (35:1)".into()),
            Self::Straight(n) => (format!("#{n} (35:1)"), format!("单号 {n} (35:1)")),
        }
    }
}

pub fn is_roulette_red(pocket: u8) -> bool {
    matches!(
        pocket,
        1 | 3 | 5 | 7 | 9 | 12 | 14 | 16 | 18 | 19 | 21 | 23 | 25 | 27 | 30 | 32 | 34 | 36
    )
}

#[derive(Clone, Debug)]
pub struct CasinoSession {
    pub casino_id: u32,
    pub casino_edid: String,
    pub casino_name: String,
    pub shuffle_pct: f32,
    pub blackjack_payout: f32,
    pub num_decks: u32,
    pub max_winnings: u32,
    /// Localized `CHIP` display name resolved via `CsnoRecord::chip_form_id` (fallback `"chips"`).
    pub chip_name: String,
    /// Optional `CHIP::ICON` VFS texture path resolved via `CsnoRecord::chip_form_id`.
    pub chip_icon: Option<String>,
    pub dealer_stays_soft17: bool,
    pub slot_reel_stops: [u32; 7],
    pub min_bet: u32,
    pub max_bet: u32,
    pub active_game: CasinoGame,
    pub bet: u32,
    pub luck: u8,
    pub status_en: String,
    pub status_zh: String,
    pub last_comp_banner_en: Option<String>,
    pub last_comp_banner_zh: Option<String>,
    pub last_delta: i32,
    // Blackjack
    pub shoe: Vec<CaravanCard>,
    pub bj_player: Vec<CaravanCard>,
    pub bj_dealer: Vec<CaravanCard>,
    pub bj_phase: BlackjackPhase,
    pub bj_active_bet: u32,
    pub bj_doubled: bool,
    pub bj_reveal_dealer: bool,
    // Slots
    pub slot_reels: [SlotSymbol; 3],
    pub slot_last_payout: u32,
    // Roulette
    pub roulette_double_zero: bool,
    pub roulette_bet_idx: usize,
    pub roulette_bet_kind: RouletteBetKind,
    pub roulette_last_pocket: Option<u8>,
    rng: SplitMix64,
}

impl CasinoSession {
    pub fn new_from_esm(
        esm: &EsmIndex,
        casino_id: u32,
        game: CasinoGame,
        luck: u8,
        seed: u64,
    ) -> Self {
        let rec = esm
            .casinos
            .get(&casino_id)
            .or_else(|| esm.casinos_sorted().into_iter().next());
        let mut s = if let Some(c) = rec {
            Self::from_record(c, game, luck, seed)
        } else {
            let fallback = CsnoRecord {
                form_id: if casino_id != 0 { casino_id } else { 0x0014_4C41 },
                edid: "MojaveCasino".into(),
                full_name: "Mojave Casino".into(),
                decks_shuffle_percent: 0.30,
                blackjack_payout_ratio: 1.5,
                slot_reel_stops: [2; 7],
                number_of_decks: 2,
                max_winnings: 5_000,
                chip_form_id: None,
                winnings_quest_id: None,
                flags: 1,
            };
            Self::from_record(&fallback, game, luck, seed)
        };
        if let Some(chip) = rec
            .and_then(|c| c.chip_form_id)
            .and_then(|id| esm.chips.get(&id))
        {
            let name = chip.display_name().trim();
            if !name.is_empty() {
                s.chip_name = name.to_string();
            }
            if !chip.icon.is_empty() {
                s.chip_icon = Some(chip.icon.clone());
            }
        }
        s.reshuffle_shoe();
        s
    }

    pub fn from_record(rec: &CsnoRecord, game: CasinoGame, luck: u8, seed: u64) -> Self {
        let (min_bet, max_bet) = rec.table_bet_limits();
        let mut s = Self {
            casino_id: rec.form_id,
            casino_edid: rec.edid.clone(),
            casino_name: rec.display_name().to_string(),
            shuffle_pct: rec.decks_shuffle_percent.clamp(0.1, 0.75),
            blackjack_payout: rec.blackjack_payout_ratio.clamp(1.0, 2.5),
            num_decks: rec.number_of_decks.clamp(1, 8),
            max_winnings: rec.max_winnings.max(100),
            chip_name: "chips".to_string(),
            chip_icon: None,
            dealer_stays_soft17: rec.dealer_stays_on_soft_17(),
            slot_reel_stops: rec.slot_reel_stops,
            min_bet,
            max_bet,
            active_game: game,
            bet: (min_bet * 5).clamp(min_bet, max_bet),
            luck: luck.clamp(1, 10),
            status_en: "Place your bet and deal or spin.".into(),
            status_zh: "调整下注额并开始发牌或旋转。".into(),
            last_comp_banner_en: None,
            last_comp_banner_zh: None,
            last_delta: 0,
            shoe: Vec::new(),
            bj_player: Vec::new(),
            bj_dealer: Vec::new(),
            bj_phase: BlackjackPhase::Betting,
            bj_active_bet: 0,
            bj_doubled: false,
            bj_reveal_dealer: false,
            slot_reels: [SlotSymbol::Seven, SlotSymbol::VaultBoy, SlotSymbol::Seven],
            slot_last_payout: 0,
            roulette_double_zero: true,
            roulette_bet_idx: 0,
            roulette_bet_kind: RouletteBetKind::Red,
            roulette_last_pocket: None,
            rng: SplitMix64::new(seed),
        };
        s.reshuffle_shoe();
        s
    }

    pub fn standing<'a>(&self, rpg: &'a RpgState) -> CasinoStanding {
        rpg.casino_standings
            .get(&self.casino_id)
            .copied()
            .unwrap_or_default()
    }

    fn standing_mut<'a>(&self, rpg: &'a mut RpgState) -> &'a mut CasinoStanding {
        rpg.casino_standings.entry(self.casino_id).or_default()
    }

    pub fn adjust_bet(&mut self, delta: i32) {
        let next = (self.bet as i32 + delta).clamp(self.min_bet as i32, self.max_bet as i32);
        self.bet = next as u32;
    }

    pub fn buy_chips(&mut self, rpg: &mut RpgState, amount: u32) -> u32 {
        let bought = amount.min(rpg.caps);
        if bought == 0 {
            self.status_en = "Not enough Caps to buy chips.".into();
            self.status_zh = "瓶盖不足，无法兑换筹码。".into();
            return 0;
        }
        rpg.caps -= bought;
        let st = self.standing_mut(rpg);
        st.chips = st.chips.saturating_add(bought);
        self.status_en = format!("Exchanged {bought} Caps for {bought} chips.");
        self.status_zh = format!("已用 {bought} 瓶盖兑换 {bought} 枚筹码。");
        bought
    }

    pub fn cash_out_chips(&mut self, rpg: &mut RpgState, amount: u32) -> u32 {
        let cur = self.standing(rpg).chips;
        let out = amount.min(cur);
        if out == 0 {
            self.status_en = "No chips to cash out.".into();
            self.status_zh = "没有可兑现的筹码。".into();
            return 0;
        }
        let st = self.standing_mut(rpg);
        st.chips -= out;
        rpg.caps = rpg.caps.saturating_add(out);
        self.status_en = format!("Cashed out {out} chips for {out} Caps.");
        self.status_zh = format!("已将 {out} 枚筹码兑现为 {out} 瓶盖。");
        out
    }

    fn check_can_wager(&mut self, rpg: &RpgState, stake: u32) -> bool {
        let st = self.standing(rpg);
        if st.banned {
            self.status_en = format!("You are banned from gambling at {}!", self.casino_name);
            self.status_zh = format!("你已被 {} 禁止赌博！", self.casino_name);
            return false;
        }
        if st.chips < stake {
            self.status_en = "Not enough chips! Visit the Cashier tab.".into();
            self.status_zh = "筹码不足！请前往收银台兑换。".into();
            return false;
        }
        true
    }

    pub fn record_net_delta(&mut self, rpg: &mut RpgState, esm: &EsmIndex, delta: i64) {
        self.last_delta = delta.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        self.last_comp_banner_en = None;
        self.last_comp_banner_zh = None;
        let max_w = self.max_winnings;
        let casino_id = self.casino_id;
        let (new_tier, crossed) = {
            let st = self.standing_mut(rpg);
            st.net_winnings = st.net_winnings.saturating_add(delta);
            let tier = if let Some(rec) = esm.casinos.get(&casino_id) {
                rec.winnings_level(st.net_winnings)
            } else {
                fallback_winnings_level(st.net_winnings, max_w)
            };
            let crossed = tier > st.highest_comp_tier;
            if crossed {
                st.highest_comp_tier = tier;
            }
            if tier >= 4 {
                st.banned = true;
            }
            (tier, crossed)
        };
        if crossed {
            let (en, zh) = match new_tier {
                1 => (
                    format!("COMP TIER 1: {} offers you a complimentary drink!", self.casino_name),
                    format!("贵宾奖励 1：{} 赠送你一杯免费饮品！", self.casino_name),
                ),
                2 => (
                    format!("COMP TIER 2: {} comps a meal at the lounge!", self.casino_name),
                    format!("贵宾奖励 2：{} 赠送你一顿免费大餐！", self.casino_name),
                ),
                3 => (
                    format!("COMP TIER 3: {} grants you the high-roller suite!", self.casino_name),
                    format!("贵宾奖励 3：{} 为你开放贵宾套房！", self.casino_name),
                ),
                _ => (
                    format!(
                        "BANNED! You broke the bank at {} ({} chips limit)!",
                        self.casino_name, self.max_winnings
                    ),
                    format!(
                        "禁止入场！你在 {} 赢得太多（达到 {} 筹码上限）！",
                        self.casino_name, self.max_winnings
                    ),
                ),
            };
            self.last_comp_banner_en = Some(en);
            self.last_comp_banner_zh = Some(zh);
        }
    }

    // ---- Blackjack ----

    pub fn reshuffle_shoe(&mut self) {
        self.shoe.clear();
        for _ in 0..self.num_decks {
            self.shoe.extend(build_standard_deck(false));
        }
        self.rng.shuffle(&mut self.shoe);
    }

    fn maybe_reshuffle(&mut self) {
        let full = (self.num_decks as usize) * 52;
        let threshold = ((full as f32) * self.shuffle_pct).round() as usize;
        if self.shoe.len() <= threshold.max(12) {
            self.reshuffle_shoe();
        }
    }

    fn draw_card(&mut self) -> CaravanCard {
        if self.shoe.is_empty() {
            self.reshuffle_shoe();
        }
        self.shoe
            .pop()
            .unwrap_or_else(|| CaravanCard::new(CardSuit::Spades, CardRank::Num(10)))
    }

    fn draw_card_luck_swayed(&mut self, cur_total: u32, for_player: bool) -> CaravanCard {
        let card = self.draw_card();
        let diff = i32::from(self.luck) - 5;
        if diff == 0 {
            return card;
        }
        let bias = (diff.abs() as f32) * 0.045; // up to 22.5% sway at Luck 10 or 1
        let favorable = (for_player && diff > 0) || (!for_player && diff < 0);
        let would_bust = cur_total + card.rank.blackjack_base_value() > 21 && card.rank != CardRank::Ace;
        if favorable && would_bust && self.rng.gen_f32() < bias {
            // Look for a non-busting card in the shoe (authentic FNV "you feel lucky" redraw)
            if let Some(pos) = self.shoe.iter().position(|c| {
                let v = if c.rank == CardRank::Ace {
                    1
                } else {
                    c.rank.blackjack_base_value()
                };
                cur_total + v <= 21
            }) {
                self.shoe.push(card);
                return self.shoe.swap_remove(pos);
            }
        }
        card
    }

    pub fn bj_hand_value(cards: &[CaravanCard]) -> (u32, bool) {
        let mut total = 0u32;
        let mut aces = 0u32;
        for c in cards {
            if c.rank == CardRank::Ace {
                aces += 1;
                total += 11;
            } else {
                total += c.rank.blackjack_base_value();
            }
        }
        while total > 21 && aces > 0 {
            total -= 10;
            aces -= 1;
        }
        (total, aces > 0)
    }

    pub fn bj_deal(&mut self, rpg: &mut RpgState, esm: &EsmIndex) -> bool {
        if self.bj_phase == BlackjackPhase::PlayerTurn {
            return false;
        }
        let stake = self.bet.clamp(self.min_bet, self.max_bet);
        if !self.check_can_wager(rpg, stake) {
            return false;
        }
        self.standing_mut(rpg).chips -= stake;
        self.maybe_reshuffle();
        self.bj_player.clear();
        self.bj_dealer.clear();
        self.bj_active_bet = stake;
        self.bj_doubled = false;
        self.bj_reveal_dealer = false;

        let p1 = self.draw_card();
        let d1 = self.draw_card();
        let p2 = self.draw_card_luck_swayed(p1.rank.blackjack_base_value(), true);
        let d2 = self.draw_card();
        self.bj_player.extend([p1, p2]);
        self.bj_dealer.extend([d1, d2]);
        self.bj_phase = BlackjackPhase::PlayerTurn;

        let (pt, _) = Self::bj_hand_value(&self.bj_player);
        if pt == 21 {
            self.bj_reveal_dealer = true;
            let (dt, _) = Self::bj_hand_value(&self.bj_dealer);
            self.bj_phase = BlackjackPhase::RoundOver;
            if dt == 21 {
                self.standing_mut(rpg).chips += stake;
                self.status_en = "Push! Both have Blackjack.".into();
                self.status_zh = "平局！双方皆为二十一点。".into();
                self.last_delta = 0;
            } else {
                let profit = ((stake as f32) * self.blackjack_payout).round() as u32;
                self.standing_mut(rpg).chips += stake + profit;
                self.status_en = format!("BLACKJACK! Won +{profit} chips!");
                self.status_zh = format!("二十一点！赢得 +{profit} 筹码！");
                self.record_net_delta(rpg, esm, i64::from(profit));
            }
        } else {
            self.status_en = format!("Your hand: {pt}. Hit, Stand, or Double Down.");
            self.status_zh = format!("当前点数：{pt}。请选择要牌、停牌或加倍。");
        }
        true
    }

    pub fn bj_hit(&mut self, rpg: &mut RpgState, esm: &EsmIndex) -> bool {
        if self.bj_phase != BlackjackPhase::PlayerTurn {
            return false;
        }
        let (cur, _) = Self::bj_hand_value(&self.bj_player);
        let card = self.draw_card_luck_swayed(cur, true);
        self.bj_player.push(card);
        let (pt, _) = Self::bj_hand_value(&self.bj_player);
        if pt > 21 {
            self.bj_reveal_dealer = true;
            self.bj_phase = BlackjackPhase::RoundOver;
            let loss = self.bj_active_bet;
            self.status_en = format!("BUST ({pt})! Lost -{loss} chips.");
            self.status_zh = format!("爆牌（{pt}）！输掉 -{loss} 筹码。");
            self.record_net_delta(rpg, esm, -i64::from(loss));
        } else if pt == 21 {
            self.bj_stand(rpg, esm);
        } else {
            self.status_en = format!("Drew card -> {pt}.");
            self.status_zh = format!("要牌后点数：{pt}。");
        }
        true
    }

    pub fn bj_double(&mut self, rpg: &mut RpgState, esm: &EsmIndex) -> bool {
        if self.bj_phase != BlackjackPhase::PlayerTurn || self.bj_player.len() != 2 || self.bj_doubled {
            return false;
        }
        let extra = self.bj_active_bet;
        if self.standing(rpg).chips < extra {
            self.status_en = "Not enough chips to Double Down.".into();
            self.status_zh = "筹码不足，无法加倍。".into();
            return false;
        }
        self.standing_mut(rpg).chips -= extra;
        self.bj_active_bet += extra;
        self.bj_doubled = true;
        self.bj_hit(rpg, esm);
        if self.bj_phase == BlackjackPhase::PlayerTurn {
            self.bj_stand(rpg, esm);
        }
        true
    }

    pub fn bj_stand(&mut self, rpg: &mut RpgState, esm: &EsmIndex) -> bool {
        if self.bj_phase != BlackjackPhase::PlayerTurn {
            return false;
        }
        self.bj_reveal_dealer = true;
        loop {
            let (dt, soft) = Self::bj_hand_value(&self.bj_dealer);
            let must_hit = dt < 17 || (dt == 17 && soft && !self.dealer_stays_soft17);
            if !must_hit {
                break;
            }
            let card = self.draw_card_luck_swayed(dt, false);
            self.bj_dealer.push(card);
        }
        let (pt, _) = Self::bj_hand_value(&self.bj_player);
        let (dt, _) = Self::bj_hand_value(&self.bj_dealer);
        let stake = self.bj_active_bet;
        self.bj_phase = BlackjackPhase::RoundOver;
        if dt > 21 || pt > dt {
            self.standing_mut(rpg).chips += stake * 2;
            self.status_en = format!("YOU WIN! {pt} vs Dealer {dt} (+{stake} chips).");
            self.status_zh = format!("获胜！{pt} 比庄家 {dt}（+{stake} 筹码）。");
            self.record_net_delta(rpg, esm, i64::from(stake));
        } else if pt == dt {
            self.standing_mut(rpg).chips += stake;
            self.status_en = format!("PUSH! {pt} vs Dealer {dt}.");
            self.status_zh = format!("平局！{pt} 比庄家 {dt}。");
            self.last_delta = 0;
        } else {
            self.status_en = format!("DEALER WINS. {pt} vs {dt} (-{stake} chips).");
            self.status_zh = format!("庄家胜。{pt} 比 {dt}（-{stake} 筹码）。");
            self.record_net_delta(rpg, esm, -i64::from(stake));
        }
        true
    }

    // ---- Slots ----

    fn spin_one_reel(&mut self) -> SlotSymbol {
        // Weight symbols inversely to rarity modulated by CSNO `slot_reel_stops`.
        let base_weights = [10u32, 9, 8, 6, 4, 3, 2];
        let mut weights = [0u32; 7];
        let mut total = 0u32;
        for i in 0..7 {
            let stop_mod = self.slot_reel_stops[i].max(1).min(8);
            weights[i] = base_weights[i] * stop_mod;
            total += weights[i];
        }
        let mut pick = self.rng.gen_range(total.max(1) as usize) as u32;
        for i in 0..7 {
            if pick < weights[i] {
                return SlotSymbol::ALL[i];
            }
            pick -= weights[i];
        }
        SlotSymbol::Cherry
    }

    pub fn slots_payout_mult(reels: [SlotSymbol; 3]) -> u32 {
        if reels[0] == reels[1] && reels[1] == reels[2] {
            return match reels[0] {
                SlotSymbol::Seven => 50,
                SlotSymbol::VaultBoy => 25,
                SlotSymbol::Bar => 15,
                SlotSymbol::Bell => 10,
                SlotSymbol::Grape => 6,
                SlotSymbol::Orange => 4,
                SlotSymbol::Cherry => 3,
            };
        }
        let cherries = reels.iter().filter(|&&s| s == SlotSymbol::Cherry).count();
        match cherries {
            2 => 2,
            1 => 1,
            _ => 0,
        }
    }

    pub fn slots_spin(&mut self, rpg: &mut RpgState, esm: &EsmIndex) -> bool {
        let stake = self.bet.clamp(self.min_bet, self.max_bet);
        if !self.check_can_wager(rpg, stake) {
            return false;
        }
        self.standing_mut(rpg).chips -= stake;
        let mut reels = [self.spin_one_reel(), self.spin_one_reel(), self.spin_one_reel()];
        // Luck nudge: on a losing spin, high Luck has a chance to align reel 2 with reel 0.
        if Self::slots_payout_mult(reels) == 0 && self.luck > 5 {
            let chance = f32::from(self.luck - 5) * 0.035;
            if self.rng.gen_f32() < chance {
                reels[1] = reels[0];
                if reels[0] != SlotSymbol::Cherry && self.rng.gen_f32() < chance * 0.5 {
                    reels[2] = reels[0];
                }
            }
        }
        self.slot_reels = reels;
        let mult = Self::slots_payout_mult(reels);
        let payout = stake.saturating_mul(mult);
        self.slot_last_payout = payout;
        self.standing_mut(rpg).chips += payout;
        let net = i64::from(payout) - i64::from(stake);
        if net > 0 {
            self.status_en = format!("JACKPOT {mult}x! Won {payout} chips (+{net})!");
            self.status_zh = format!("中奖 {mult} 倍！赢得 {payout} 筹码（+{net}）！");
        } else if net == 0 {
            self.status_en = format!("1x Cherry! Returned {stake} chips.");
            self.status_zh = format!("1 倍樱桃！返还 {stake} 筹码。");
        } else {
            self.status_en = format!("No match (-{stake} chips).");
            self.status_zh = format!("未中奖（-{stake} 筹码）。");
        }
        self.record_net_delta(rpg, esm, net);
        true
    }

    // ---- Roulette ----

    pub fn roulette_select_delta(&mut self, delta: i32) {
        let presets = RouletteBetKind::presets();
        let n = presets.len() as i32;
        self.roulette_bet_idx = (self.roulette_bet_idx as i32 + delta).rem_euclid(n) as usize;
        self.roulette_bet_kind = presets[self.roulette_bet_idx];
    }

    pub fn roulette_spin(&mut self, rpg: &mut RpgState, esm: &EsmIndex) -> bool {
        let stake = self.bet.clamp(self.min_bet, self.max_bet);
        if !self.check_can_wager(rpg, stake) {
            return false;
        }
        self.standing_mut(rpg).chips -= stake;
        let slots = if self.roulette_double_zero { 38 } else { 37 };
        let mut pocket = self.rng.gen_range(slots) as u8;
        if !self.roulette_bet_kind.matches_pocket(pocket) && self.luck > 5 {
            let chance = f32::from(self.luck - 5) * 0.025;
            if self.rng.gen_f32() < chance {
                // Re-roll once in favor of high Luck
                pocket = self.rng.gen_range(slots) as u8;
            }
        }
        self.roulette_last_pocket = Some(pocket);
        let p_str = if pocket == 37 {
            "00".to_string()
        } else {
            pocket.to_string()
        };
        if self.roulette_bet_kind.matches_pocket(pocket) {
            let mult = self.roulette_bet_kind.payout_multiplier();
            let profit = stake.saturating_mul(mult);
            self.standing_mut(rpg).chips += stake + profit;
            self.status_en = format!("Ball landed on {p_str}! Won +{profit} chips ({mult}:1)!");
            self.status_zh = format!("滚球落入 {p_str}！赢得 +{profit} 筹码（{mult}:1）！");
            self.record_net_delta(rpg, esm, i64::from(profit));
        } else {
            self.status_en = format!("Ball landed on {p_str}. Lost -{stake} chips.");
            self.status_zh = format!("滚球落入 {p_str}，输掉 -{stake} 筹码。");
            self.record_net_delta(rpg, esm, -i64::from(stake));
        }
        true
    }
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

    fn c(suit: CardSuit, rank: CardRank) -> CaravanCard {
        CaravanCard::new(suit, rank)
    }

    #[test]
    fn caravan_direction_and_suit_reversal() {
        let mut tr = CaravanTrack::default();
        tr.play_numeric(c(CardSuit::Spades, CardRank::Num(4))).unwrap();
        assert!(!tr.can_play_numeric(&c(CardSuit::Hearts, CardRank::Num(4)))); // same rank disallowed
        tr.play_numeric(c(CardSuit::Hearts, CardRank::Num(8))).unwrap();
        assert_eq!(tr.direction, TrackDirection::Ascending);
        // 5 of Spades violates ascending & doesn't match Hearts
        assert!(!tr.can_play_numeric(&c(CardSuit::Spades, CardRank::Num(5))));
        // 5 of Hearts matches suit -> legal & reverses direction to Descending!
        tr.play_numeric(c(CardSuit::Hearts, CardRank::Num(5))).unwrap();
        assert_eq!(tr.direction, TrackDirection::Descending);
        assert_eq!(tr.total(), 17);
    }

    #[test]
    fn caravan_face_cards_jack_queen_king_joker_and_victory_payout() {
        let hand = vec![
            c(CardSuit::Spades, CardRank::King),
            c(CardSuit::Hearts, CardRank::Jack),
            c(CardSuit::Diamonds, CardRank::Queen),
            c(CardSuit::Joker, CardRank::Joker),
            c(CardSuit::Spades, CardRank::Num(6)),
        ];
        let deck = vec![c(CardSuit::Clubs, CardRank::Num(2)); 6];
        let mut sess = CaravanSession::from_explicit_hands(hand, deck.clone(), deck.clone(), deck, 100, 42);
        let esm = empty_esm();
        let mut rpg = RpgState::new_game(&esm);
        rpg.caps = 500;
        sess.escrow_wager(&mut rpg);
        assert_eq!(rpg.caps, 400);
        assert_eq!(sess.pot, 200);

        // Manually seed active phase: player has A=10 (8+2), B=24, C=20; AI has A=22, B=22, C=10
        sess.phase = CaravanPhase::Active;
        sess.player_tracks[0].play_numeric(c(CardSuit::Spades, CardRank::Num(8))).unwrap();
        sess.player_tracks[0].play_numeric(c(CardSuit::Clubs, CardRank::Num(2))).unwrap();
        sess.player_tracks[1].play_numeric(c(CardSuit::Hearts, CardRank::Num(10))).unwrap();
        sess.player_tracks[1].play_numeric(c(CardSuit::Hearts, CardRank::Num(8))).unwrap();
        sess.player_tracks[1].play_numeric(c(CardSuit::Hearts, CardRank::Num(6))).unwrap();
        sess.player_tracks[2].play_numeric(c(CardSuit::Diamonds, CardRank::Num(10))).unwrap();
        sess.player_tracks[2].play_numeric(c(CardSuit::Diamonds, CardRank::Num(9))).unwrap();
        sess.player_tracks[2].play_numeric(c(CardSuit::Diamonds, CardRank::Ace)).unwrap();
        sess.ai_tracks[0].play_numeric(c(CardSuit::Spades, CardRank::Num(10))).unwrap();
        sess.ai_tracks[0].play_numeric(c(CardSuit::Spades, CardRank::Num(7))).unwrap();
        sess.ai_tracks[0].play_numeric(c(CardSuit::Spades, CardRank::Num(5))).unwrap();
        sess.ai_tracks[1].play_numeric(c(CardSuit::Clubs, CardRank::Num(10))).unwrap();
        sess.ai_tracks[1].play_numeric(c(CardSuit::Clubs, CardRank::Num(7))).unwrap();
        sess.ai_tracks[1].play_numeric(c(CardSuit::Clubs, CardRank::Num(5))).unwrap();
        sess.ai_tracks[2].play_numeric(c(CardSuit::Clubs, CardRank::Num(10))).unwrap();

        // King on Player Track A's 8 -> doubles 8 to 16 -> total 18
        sess.play_player_card(
            0,
            CaravanTarget {
                side: CaravanSide::Player,
                track: 0,
                stack_idx: Some(0),
            },
        )
        .unwrap();
        assert_eq!(sess.player_tracks[0].total(), 18);

        // Jack on AI Track A's top card (5) -> drops AI A from 22 to 17
        sess.player_turn = true;
        sess.play_player_card(
            0,
            CaravanTarget {
                side: CaravanSide::Opponent,
                track: 0,
                stack_idx: Some(2),
            },
        )
        .unwrap();
        assert_eq!(sess.ai_tracks[0].total(), 17);

        // Queen on Player Track C (currently Descending) -> flips to Ascending
        sess.player_turn = true;
        assert_eq!(sess.player_tracks[2].direction, TrackDirection::Descending);
        sess.play_player_card(
            0,
            CaravanTarget {
                side: CaravanSide::Player,
                track: 2,
                stack_idx: None,
            },
        )
        .unwrap();
        assert_eq!(sess.player_tracks[2].direction, TrackDirection::Ascending);

        // Joker on AI Track A's 7 -> wipes AI Track B's 7 too, keeping anchor!
        sess.player_turn = true;
        sess.play_player_card(
            0,
            CaravanTarget {
                side: CaravanSide::Opponent,
                track: 0,
                stack_idx: Some(1),
            },
        )
        .unwrap();
        assert_eq!(sess.ai_tracks[0].total(), 17);
        assert_eq!(sess.ai_tracks[1].total(), 15);

        // Play 6 of Spades on Player Track C (Ascending from Ace -> 20+6=26!)
        // Wait: Track A is still 18 vs 17; also push Track A to 24 (18+6) -> all 3 sold -> PlayerWon!
        sess.player_turn = true;
        sess.player_tracks[0].stacks.push(CaravanStack::new(c(CardSuit::Clubs, CardRank::Num(6))));
        assert_eq!(sess.player_tracks[0].total(), 24);
        sess.play_player_card(
            0,
            CaravanTarget {
                side: CaravanSide::Player,
                track: 2,
                stack_idx: None,
            },
        )
        .unwrap();
        assert_eq!(sess.phase, CaravanPhase::Finished(CaravanOutcome::PlayerWon));
        let delta = sess.settle(&mut rpg);
        assert_eq!(delta, 200);
        assert_eq!(rpg.caps, 600);
        assert_eq!(rpg.caravan_wins, 1);
    }

    #[test]
    fn casino_blackjack_slots_roulette_cashier_and_ban_tiers() {
        let csno = CsnoRecord {
            form_id: 0x0014_4C41,
            edid: "VikkiVanceCasinoData".into(),
            full_name: "Vikki & Vance".into(),
            decks_shuffle_percent: 0.25,
            blackjack_payout_ratio: 1.5,
            slot_reel_stops: [2; 7],
            number_of_decks: 2,
            max_winnings: 1000,
            chip_form_id: None,
            winnings_quest_id: None,
            flags: 0,
        };
        let esm = empty_esm().with_casinos(HashMap::from([(csno.form_id, csno.clone())]));
        let mut rpg = RpgState::new_game(&esm);
        rpg.caps = 5000;

        let mut sess = CasinoSession::from_record(&csno, CasinoGame::Blackjack, 9, 12345);
        assert_eq!(sess.buy_chips(&mut rpg, 1000), 1000);
        assert_eq!(rpg.caps, 4000);
        assert_eq!(sess.standing(&rpg).chips, 1000);

        // Play several Blackjack, Slots, and Roulette rounds cleanly
        assert!(sess.bj_deal(&mut rpg, &esm));
        if sess.bj_phase == BlackjackPhase::PlayerTurn {
            assert!(sess.bj_stand(&mut rpg, &esm));
        }
        assert!(sess.slots_spin(&mut rpg, &esm));
        sess.roulette_bet_kind = RouletteBetKind::Red;
        assert!(sess.roulette_spin(&mut rpg, &esm));
        assert!(sess.roulette_last_pocket.is_some());

        // Escalate comp/ban tiers 0 -> 1 -> 2 -> 3 -> 4 (banned)
        let cur_net = sess.standing(&rpg).net_winnings;
        sess.record_net_delta(&mut rpg, &esm, 300 - cur_net);
        assert_eq!(rpg.casino_winnings_level(&esm, csno.form_id), 1);
        sess.record_net_delta(&mut rpg, &esm, 250);
        assert_eq!(rpg.casino_winnings_level(&esm, csno.form_id), 2);
        sess.record_net_delta(&mut rpg, &esm, 250);
        assert_eq!(rpg.casino_winnings_level(&esm, csno.form_id), 3);
        sess.record_net_delta(&mut rpg, &esm, 250);
        assert_eq!(rpg.casino_winnings_level(&esm, csno.form_id), 4);
        assert!(sess.standing(&rpg).banned);
        assert!(!sess.bj_deal(&mut rpg, &esm), "banned player cannot wager");

        // Cash out remaining chips
        let rem = sess.standing(&rpg).chips;
        assert_eq!(sess.cash_out_chips(&mut rpg, rem), rem);
        assert_eq!(sess.standing(&rpg).chips, 0);
    }

    #[test]
    fn caravan_ai_plays_full_opening_without_stalling() {
        let esm = empty_esm();
        let rpg = RpgState::new_game(&esm);
        let mut sess = CaravanSession::new_from_esm(&esm, &rpg, 0, "Ringo", 50, 1.0, 999);
        assert_eq!(sess.phase, CaravanPhase::Opening);
        for ti in 0..3 {
            let hi = sess
                .player_hand
                .iter()
                .position(|c| !c.is_face())
                .expect("numeric card in opening hand");
            sess.play_player_card(
                hi,
                CaravanTarget {
                    side: CaravanSide::Player,
                    track: ti,
                    stack_idx: None,
                },
            )
            .unwrap();
            sess.take_ai_turn();
        }
        assert_eq!(sess.phase, CaravanPhase::Active);
    }
}
