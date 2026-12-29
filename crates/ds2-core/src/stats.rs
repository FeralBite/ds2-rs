//! Clean-room Dark Souls II: Scholar of the First Sin RPG attribute, Agility,
//! stat bonus (`BNS`), and equip-load formulas.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_ATTRIBUTE_LEVEL: u32 = 99;
pub const MAX_SOUL_LEVEL: u32 = 838;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulWallet {
    pub souls: u64,
    pub soul_memory: u64,
    pub spent_souls: BTreeMap<u32, u64>,
}
impl SoulWallet {
    pub fn grant_souls(&mut self, amount: u64) {
        self.souls = self.souls.saturating_add(amount);
        self.soul_memory = self.soul_memory.saturating_add(amount);
    }
    pub fn try_spend_souls(&mut self, amount: u64) -> bool {
        let Some(balance) = self.souls.checked_sub(amount) else {
            return false;
        };
        self.souls = balance;
        true
    }
    pub fn try_spend_at_merchant(&mut self, npc_event_id: u32, amount: u64) -> bool {
        if !self.try_spend_souls(amount) {
            return false;
        }
        let spent = self.spent_souls.entry(npc_event_id).or_default();
        *spent = spent.saturating_add(amount);
        true
    }
    pub fn deduct_souls_saturating(&mut self, amount: u64) {
        self.souls = self.souls.saturating_sub(amount);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerLevelUpSoulsRecord {
    pub soul_level_threshold: u16,
    pub increased_souls_from_threshold: u32,
    pub necessary_souls: u32,
}
#[derive(Clone, Default, Debug)]
pub struct LevelUpCostTable {
    pub rows: BTreeMap<u32, PlayerLevelUpSoulsRecord>,
}
impl LevelUpCostTable {
    pub fn parse(p: &ds2_formats::ParamFile) -> Self {
        if p.table().param_type != "CHR_LEVEL_UP_SOULS_PARAM" {
            return Self::default();
        }
        let rows = crate::equipment::param_rows(p, 12)
            .map(|(id, r)| {
                (
                    id,
                    PlayerLevelUpSoulsRecord {
                        soul_level_threshold: u16::from_le_bytes(r[..2].try_into().unwrap()),
                        increased_souls_from_threshold: u32::from_le_bytes(
                            r[4..8].try_into().unwrap(),
                        ),
                        necessary_souls: u32::from_le_bytes(r[8..12].try_into().unwrap()),
                    },
                )
            })
            .collect();
        Self { rows }
    }
    pub fn cost_for_next_level(&self, current_sl: u32) -> Option<u64> {
        if !(1..MAX_SOUL_LEVEL).contains(&current_sl) {
            return None;
        }
        Some(self.rows.get(&current_sl)?.necessary_souls.into())
    }
    pub fn staged_cost(&self, base_sl: u32, target_sl: u32) -> Option<u64> {
        if base_sl == 0 || !(base_sl..=MAX_SOUL_LEVEL).contains(&target_sl) {
            return None;
        }
        (base_sl..target_sl).try_fold(0u64, |sum, l| sum.checked_add(self.cost_for_next_level(l)?))
    }
}

#[derive(Debug)]
pub struct LevelUpSession {
    pub base_attrs: Attributes,
    pub staged_attrs: Attributes,
    pub selected_attr: usize,
    pub focus_confirm: bool,
}
impl LevelUpSession {
    pub fn new(base_attrs: Attributes) -> Self {
        Self {
            base_attrs,
            staged_attrs: base_attrs,
            selected_attr: 0,
            focus_confirm: false,
        }
    }
    pub fn step_attr(
        &mut self,
        delta: i32,
        costs: &LevelUpCostTable,
        available_souls: u64,
    ) -> bool {
        let mut attrs = self.staged_attrs.as_array();
        let Some(value) = attrs.get_mut(self.selected_attr) else {
            return false;
        };
        if self.focus_confirm {
            return false;
        }
        if delta > 0
            && *value < MAX_ATTRIBUTE_LEVEL
            && self.staged_attrs.soul_level() < MAX_SOUL_LEVEL
        {
            *value += 1;
            let next = Attributes::from_array(attrs);
            if next.soul_level() == self.staged_attrs.soul_level()
                || costs
                    .staged_cost(self.base_attrs.soul_level(), next.soul_level())
                    .is_none_or(|c| c > available_souls)
            {
                return false;
            }
        } else if delta < 0 && *value > self.base_attrs.as_array()[self.selected_attr] {
            *value -= 1;
        } else {
            return false;
        }
        self.staged_attrs = Attributes::from_array(attrs);
        true
    }
    pub fn has_staged_changes(&self) -> bool {
        self.base_attrs != self.staged_attrs
    }
    pub fn total_cost(&self, costs: &LevelUpCostTable) -> Option<u64> {
        costs.staged_cost(self.base_attrs.soul_level(), self.staged_attrs.soul_level())
    }
    pub fn commit(&self, costs: &LevelUpCostTable, wallet: &mut SoulWallet) -> Option<Attributes> {
        (self.has_staged_changes() && wallet.try_spend_souls(self.total_cost(costs)?))
            .then_some(self.staged_attrs)
    }
}

/// Number of vulnerable startup frames at 30 Hz before backstep i-frames begin.
pub const BACKSTEP_STARTUP_FRAMES_30FPS: u32 = 4;

/// Number of vulnerable startup frames at 60 FPS before backstep i-frames begin.
pub const BACKSTEP_STARTUP_FRAMES_60FPS: u32 = 8;

/// Base stamina regeneration rate at 0% equip load (points/second).
pub const BASE_STAMINA_REGEN_PER_SEC: f32 = 51.9;

/// Primary character attributes in Dark Souls II.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attributes {
    pub vigor: u32,
    pub endurance: u32,
    pub vitality: u32,
    pub attunement: u32,
    pub strength: u32,
    pub dexterity: u32,
    pub adaptability: u32,
    pub intelligence: u32,
    pub faith: u32,
}

impl Default for Attributes {
    fn default() -> Self {
        Self {
            vigor: 10,
            endurance: 10,
            vitality: 10,
            attunement: 10,
            strength: 10,
            dexterity: 10,
            adaptability: 10,
            intelligence: 10,
            faith: 10,
        }
    }
}

impl Attributes {
    pub fn as_array(&self) -> [u32; 9] {
        [
            self.vigor,
            self.endurance,
            self.vitality,
            self.attunement,
            self.strength,
            self.dexterity,
            self.adaptability,
            self.intelligence,
            self.faith,
        ]
    }
    pub fn from_array(
        [
            vigor,
            endurance,
            vitality,
            attunement,
            strength,
            dexterity,
            adaptability,
            intelligence,
            faith,
        ]: [u32; 9],
    ) -> Self {
        Self {
            vigor,
            endurance,
            vitality,
            attunement,
            strength,
            dexterity,
            adaptability,
            intelligence,
            faith,
        }
    }
    pub fn soul_level(&self) -> u32 {
        self.as_array()
            .into_iter()
            .fold(0, u32::saturating_add)
            .saturating_sub(53)
            .clamp(1, MAX_SOUL_LEVEL)
    }

    /// Deprived starting class (Soul Level 1, all nine attributes at `6`).
    pub fn deprived() -> Self {
        Self {
            vigor: 6,
            endurance: 6,
            vitality: 6,
            attunement: 6,
            strength: 6,
            dexterity: 6,
            adaptability: 6,
            intelligence: 6,
            faith: 6,
        }
    }

    /// Returns `true` when Strength and Dexterity meet the 1.5x Powerstance threshold.
    pub fn can_powerstance(&self, req_str: u32, req_dex: u32) -> bool {
        self.strength >= (req_str.saturating_mul(3)) / 2
            && self.dexterity >= (req_dex.saturating_mul(3)) / 2
    }
}

/// Character offensive scaling bonus values (`Atk BNS`, `50..=200`) derived from [`Attributes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttackBonuses {
    pub str_bns: u32,
    pub dex_bns: u32,
    pub magic_bns: u32,
    pub fire_bns: u32,
    pub lightning_bns: u32,
    pub dark_bns: u32,
}

impl AttackBonuses {
    /// Computes all six SotFS attack scaling bonuses from [`Attributes`].
    pub fn from_attributes(attrs: &Attributes) -> Self {
        Self {
            str_bns: compute_str_bonus(attrs.strength),
            dex_bns: compute_dex_bonus(attrs.dexterity),
            magic_bns: compute_magic_bonus(attrs.intelligence),
            fire_bns: compute_fire_bonus(attrs.intelligence, attrs.faith),
            lightning_bns: compute_lightning_bonus(attrs.faith),
            dark_bns: compute_dark_bonus(attrs.intelligence, attrs.faith),
        }
    }
}

/// Computes `STR BNS` (`50..=200`) with softcaps at 40 (`140`) and 50 (`155`).
pub fn compute_str_bonus(strength: u32) -> u32 {
    single_stat_bonus(strength)
}

/// Computes `DEX BNS` (`50..=200`) with softcaps at 40 (`140`) and 50 (`155`).
pub fn compute_dex_bonus(dexterity: u32) -> u32 {
    single_stat_bonus(dexterity)
}

/// Computes `Magic BNS` (`50..=200`) from Intelligence with softcaps at 40 (`140`) and 50 (`155`).
pub fn compute_magic_bonus(intelligence: u32) -> u32 {
    single_stat_bonus(intelligence)
}

/// Computes `Lightning BNS` (`50..=200`) from Faith with softcaps at 40 (`140`) and 50 (`155`).
pub fn compute_lightning_bonus(faith: u32) -> u32 {
    single_stat_bonus(faith)
}

/// Computes `Fire BNS` (`50..=200`) from `(INT + FTH) / 2` with softcap at `INT + FTH = 60` (`147`).
pub fn compute_fire_bonus(intelligence: u32, faith: u32) -> u32 {
    let avg = ((intelligence.min(99) + faith.min(99)) as f32 * 0.5).clamp(1.0, 99.0);
    let raw = if avg <= 1.0 {
        50.0
    } else if avg <= 2.0 {
        50.0 + (avg - 1.0) * 4.5
    } else if avg <= 10.0 {
        54.5 + (avg - 2.0) * 2.25
    } else if avg <= 20.0 {
        72.0 + (avg - 10.0) * 4.5
    } else if avg <= 30.0 {
        117.0 + (avg - 20.0) * 3.0
    } else if avg <= 40.0 {
        147.0 + (avg - 30.0) * 0.8
    } else if avg <= 50.0 {
        155.0 + (avg - 40.0) * 0.75
    } else {
        162.5 + (avg - 50.0) * (37.5 / 49.0)
    };
    raw.floor().clamp(50.0, 200.0) as u32
}

/// Computes `Dark BNS` (`50..=200`) from `min(INT, FTH)` with softcap at `30/30` (`162`).
pub fn compute_dark_bonus(intelligence: u32, faith: u32) -> u32 {
    let d = intelligence.min(faith).clamp(1, 99) as f32;
    let raw = if d <= 1.0 {
        50.0
    } else if d <= 2.0 {
        50.0 + (d - 1.0) * 4.5
    } else if d <= 10.0 {
        54.5 + (d - 2.0) * 2.25
    } else if d <= 30.0 {
        72.0 + (d - 10.0) * 4.5
    } else if d <= 50.0 {
        162.5 + (d - 30.0) * 0.75
    } else {
        177.5 + (d - 50.0) * (22.5 / 49.0)
    };
    raw.floor().clamp(50.0, 200.0) as u32
}

fn single_stat_bonus(stat: u32) -> u32 {
    let s = stat.clamp(1, 99) as f32;
    let raw = if s <= 1.0 {
        50.0
    } else if s <= 10.0 {
        50.0 + (s - 1.0) * (7.5 / 9.0)
    } else if s <= 20.0 {
        57.5 + (s - 10.0) * 2.25
    } else if s <= 30.0 {
        80.0 + (s - 20.0) * 2.25
    } else if s <= 40.0 {
        102.5 + (s - 30.0) * 3.75
    } else if s <= 50.0 {
        140.0 + (s - 40.0) * 1.5
    } else {
        155.0 + (s - 50.0) * (45.0 / 49.0)
    };
    raw.floor().clamp(50.0, 200.0) as u32
}

/// Roll mobility tier determined by equip load percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RollTier {
    /// `< 70.0%` equip load: normal/fast roll.
    Fast,
    /// `70.0% <= pct <= 100.0%`: fat roll.
    Fat,
    /// `100.0% < pct < 120.0%`: failed dodges only, sprint disabled.
    Overburdened,
    /// `>= 120.0%`: failed dodges only, sprint disabled.
    Encumbered,
}

impl RollTier {
    pub const fn overloaded(self) -> bool {
        matches!(self, Self::Overburdened | Self::Encumbered)
    }

    /// c0001 NSA ids. ShortTired gives heavy loads a distinct recovery.
    /// The 70% assignment is tuned, not encoded by the clip names.
    pub const fn clip_id(self) -> Option<i32> {
        match self {
            Self::Fast => Some(593),
            Self::Fat => Some(592),
            _ => Some(590),
        }
    }
}

/// Complete equip-load mobility and stamina recovery snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EquipLoadState {
    pub equipped_weight: f32,
    pub max_equip_load: f32,
    pub load_percent: f32,
    pub roll_tier: RollTier,
    pub roll_distance_multiplier: f32,
    pub stamina_regen_per_sec: f32,
}

/// Computes equip-load percentage, roll tier, roll distance multiplier, and stamina regeneration.
pub fn compute_equip_load_state(
    vitality: u32,
    equipped_weight: f32,
    load_multipliers: &[f32],
    stamina_regen_bonus_ratio: f32,
) -> EquipLoadState {
    let base_max = DerivedStats::compute_max_equip_load(vitality);
    let max_equip_load = load_multipliers
        .iter()
        .fold(base_max, |acc, &mult| acc * mult.max(0.0));
    let weight = equipped_weight.max(0.0);
    let load_percent = if max_equip_load > 0.0 {
        (weight / max_equip_load) * 100.0
    } else {
        120.0
    };

    let roll_tier = if load_percent < 70.0 {
        RollTier::Fast
    } else if load_percent <= 100.0 {
        RollTier::Fat
    } else if load_percent < 120.0 {
        RollTier::Overburdened
    } else {
        RollTier::Encumbered
    };

    let roll_distance_multiplier = compute_roll_distance_multiplier(load_percent);
    let stamina_regen_per_sec =
        compute_stamina_regen_rate(load_percent) * (1.0 + stamina_regen_bonus_ratio.max(-1.0));

    EquipLoadState {
        equipped_weight: weight,
        max_equip_load,
        load_percent,
        roll_tier,
        roll_distance_multiplier,
        stamina_regen_per_sec,
    }
}

/// Computes roll distance multiplier (`1.0` at 0%, `0.65` at 70%, `0.0` at `> 100%`).
pub fn compute_roll_distance_multiplier(load_percent: f32) -> f32 {
    let pct = load_percent.max(0.0);
    if pct > 100.0 {
        0.0
    } else if pct > 70.0 {
        0.65
    } else if pct <= 10.0 {
        1.0 - (pct / 10.0) * 0.05
    } else if pct <= 30.0 {
        0.95 - ((pct - 10.0) / 20.0) * 0.05
    } else if pct <= 50.0 {
        0.90 - ((pct - 30.0) / 20.0) * 0.10
    } else {
        0.80 - ((pct - 50.0) / 20.0) * 0.15
    }
}

/// Computes stamina regeneration rate in points/sec from equip load percentage.
pub fn compute_stamina_regen_rate(load_percent: f32) -> f32 {
    let pct = load_percent.max(0.0);
    let mult = if pct <= 70.0 {
        1.0 - 0.005 * pct
    } else if pct <= 100.0 {
        0.65 - 0.01 * (pct - 70.0)
    } else if pct <= 120.0 {
        0.35 - 0.0075 * (pct - 100.0)
    } else {
        0.20
    };
    BASE_STAMINA_REGEN_PER_SEC * mult
}

/// Derived combat and mobility parameters computed from [`Attributes`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DerivedStats {
    pub agility: u32,
    pub roll_iframes_60fps: u32,
    pub backstep_iframes_60fps: u32,
    pub base_hp: u32,
    pub base_stamina: u32,
    pub max_equip_load: f32,
    pub natural_poise: f32,
    pub natural_physical_def: u32,
    pub attack_bonuses: AttackBonuses,
}

impl DerivedStats {
    /// Computes exact SotFS derived statistics from a character's base [`Attributes`].
    pub fn from_attributes(attrs: &Attributes) -> Self {
        let agility = Self::compute_agility(attrs.attunement, attrs.adaptability);
        let roll_iframes_60fps = Self::roll_iframes_60fps(agility);
        let backstep_iframes_60fps = Self::backstep_iframes_60fps(agility);
        let base_hp = Self::compute_max_hp(attrs);
        let base_stamina = Self::compute_max_stamina(attrs.endurance);
        let max_equip_load = Self::compute_max_equip_load(attrs.vitality);
        let natural_poise = Self::compute_natural_poise(attrs.endurance, attrs.adaptability);
        let natural_physical_def = Self::compute_natural_physical_def(attrs);
        let attack_bonuses = AttackBonuses::from_attributes(attrs);

        Self {
            agility,
            roll_iframes_60fps,
            backstep_iframes_60fps,
            base_hp,
            base_stamina,
            max_equip_load,
            natural_poise,
            natural_physical_def,
            attack_bonuses,
        }
    }

    /// Computes exact unrounded SotFS Agility (`f32`) from `ATN` and `ADP`.
    pub fn compute_agility_f32(attunement: u32, adaptability: u32) -> f32 {
        let atn = attunement.min(99);
        let adp = adaptability.min(99);
        let weighted = (atn + adp.saturating_mul(3)) as f32;
        if weighted <= 20.0 {
            85.0
        } else if weighted <= 120.0 {
            80.0 + weighted * 0.25
        } else {
            110.0 + (weighted - 120.0) * (10.0 / 276.0)
        }
    }

    /// Computes exact integer SotFS Agility (`85..=120`) from `ATN` and `ADP`.
    pub fn compute_agility(attunement: u32, adaptability: u32) -> u32 {
        Self::compute_agility_f32(attunement, adaptability)
            .floor()
            .clamp(85.0, 120.0) as u32
    }

    /// Returns 30 Hz engine roll i-frames for the given Agility value.
    pub fn roll_iframes_30fps(agility: u32) -> u32 {
        match agility {
            0..=85 => 5,
            86..=87 => 8,
            88..=91 => 9,
            92..=95 => 10,
            96..=98 => 11,
            99..=104 => 12,
            105..=110 => 13,
            111..=113 => 14,
            114..=115 => 15,
            _ => 16,
        }
    }

    /// Returns 60 FPS roll invulnerability frames (`roll_iframes_30fps * 2`, active from frame 0).
    pub fn roll_iframes_60fps(agility: u32) -> u32 {
        Self::roll_iframes_30fps(agility) * 2
    }

    /// Returns 30 Hz engine backstep i-frames for the given Agility value.
    pub fn backstep_iframes_30fps(agility: u32) -> u32 {
        match agility {
            0..=86 => 3,
            87..=90 => 5,
            91..=99 => 6,
            100..=107 => 7,
            108..=112 => 8,
            _ => 9,
        }
    }

    /// Returns 60 FPS backstep invulnerability frames (active after [`BACKSTEP_STARTUP_FRAMES_60FPS`]).
    pub fn backstep_iframes_60fps(agility: u32) -> u32 {
        Self::backstep_iframes_30fps(agility) * 2
    }

    /// Computes exact SotFS Maximum HP (`500` base + Vigor tiers + passive attribute bonuses).
    pub fn compute_max_hp(attrs: &Attributes) -> u32 {
        let vgr = attrs.vigor.min(99);
        let vgr_bonus = vgr.min(20) * 30
            + vgr.saturating_sub(20).min(30) * 20
            + vgr.saturating_sub(50).min(49) * 5;

        let others = [
            attrs.endurance,
            attrs.vitality,
            attrs.attunement,
            attrs.strength,
            attrs.dexterity,
            attrs.adaptability,
            attrs.intelligence,
            attrs.faith,
        ];
        let other_bonus: u32 = others
            .into_iter()
            .map(|stat| {
                let s = stat.min(99);
                s.min(20) * 2 + s.saturating_sub(20).min(30)
            })
            .sum();

        500 + vgr_bonus + other_bonus
    }

    /// Computes exact SotFS Maximum Stamina (`80` base + Endurance tiers).
    pub fn compute_max_stamina(endurance: u32) -> u32 {
        let end = endurance.min(99);
        let bonus =
            end.min(20) * 2 + end.saturating_sub(20).min(78) + if end == 99 { 2 } else { 0 };
        80 + bonus
    }

    /// Computes exact SotFS base Maximum Equip Load (`f32`) from Vitality.
    pub fn compute_max_equip_load(vitality: u32) -> f32 {
        let vit = vitality.min(99);
        if vit == 99 {
            return 120.0;
        }
        let tier1 = vit.min(29) as f32 * 1.5;
        let tier2 = vit.saturating_sub(29).min(20) as f32 * 1.0;
        let tier3 = vit.saturating_sub(49).min(21) as f32 * 0.5;
        let tier4 = (vit.saturating_sub(70) / 2) as f32 * 0.5;
        38.5 + tier1 + tier2 + tier3 + tier4
    }

    /// Computes exact SotFS Natural Poise (`f32`) from `min(END, ADP)`.
    pub fn compute_natural_poise(endurance: u32, adaptability: u32) -> f32 {
        let n = endurance.min(adaptability).min(99);
        let tenths =
            n.min(30) * 3 + n.saturating_sub(30).min(20) * 2 + n.saturating_sub(50).min(49);
        tenths as f32 / 10.0
    }

    /// Computes SotFS Natural Physical Defense (`u32`) from `END + VIT + STR + DEX`.
    pub fn compute_natural_physical_def(attrs: &Attributes) -> u32 {
        let sum = (attrs.endurance.min(99)
            + attrs.vitality.min(99)
            + attrs.strength.min(99)
            + attrs.dexterity.min(99)) as f32;
        let raw = if sum <= 4.0 {
            50.0
        } else if sum <= 84.0 {
            50.0 + (sum - 4.0) * (20.0 / 80.0)
        } else if sum <= 160.0 {
            70.0 + (sum - 84.0) * (65.0 / 76.0)
        } else if sum <= 200.0 {
            135.0 + (sum - 160.0) * (20.0 / 40.0)
        } else {
            155.0 + (sum - 200.0) * (45.0 / 196.0)
        };
        raw.floor() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agility_and_iframe_breakpoints() {
        assert_eq!(DerivedStats::roll_iframes_60fps(85), 10);
        assert_eq!(DerivedStats::roll_iframes_60fps(86), 16);
        assert_eq!(DerivedStats::roll_iframes_60fps(88), 18);
        assert_eq!(DerivedStats::roll_iframes_60fps(92), 20);
        assert_eq!(DerivedStats::roll_iframes_60fps(96), 22);
        assert_eq!(DerivedStats::roll_iframes_60fps(99), 24);
        assert_eq!(DerivedStats::roll_iframes_60fps(105), 26);
        assert_eq!(DerivedStats::roll_iframes_60fps(111), 28);
        assert_eq!(DerivedStats::roll_iframes_60fps(114), 30);
        assert_eq!(DerivedStats::roll_iframes_60fps(116), 32);

        let low = DerivedStats::compute_agility(4, 5);
        assert_eq!(low, 85);
        let high = DerivedStats::compute_agility(10, 32);
        assert_eq!(high, 106);
    }

    #[test]
    fn powerstance_requires_one_point_five_x_requirements() {
        let attrs = Attributes {
            strength: 30,
            dexterity: 18,
            ..Attributes::default()
        };

        assert!(attrs.can_powerstance(20, 12));
        assert!(!attrs.can_powerstance(21, 12));
        assert!(!attrs.can_powerstance(20, 13));
    }
}

#[test]
fn level_up_costs_and_atomic_commit() {
    let row = [7, 0, 0, 0, 9, 0, 0, 0, 11, 0, 0, 0];
    let other = [0, 0, 0, 0, 0, 0, 0, 0, 21, 0, 0, 0];
    let bytes = ds2_formats::param::encode_param_table(
        "CHR_LEVEL_UP_SOULS_PARAM",
        1,
        true,
        false,
        &[(1, None, &row), (2, None, &other)],
    );
    let costs = LevelUpCostTable::parse(&ds2_formats::ParamFile::parse(&bytes).unwrap());
    assert_eq!(
        costs.rows[&1],
        PlayerLevelUpSoulsRecord {
            soul_level_threshold: 7,
            increased_souls_from_threshold: 9,
            necessary_souls: 11
        }
    );
    assert_eq!(costs.staged_cost(1, 3), Some(32));
    assert_eq!(costs.staged_cost(1, 4), None);
    let base = Attributes::deprived();
    assert_eq!(base.soul_level(), 1);
    let mut wallet = SoulWallet::default();
    wallet.grant_souls(32);
    {
        let mut cancel = LevelUpSession::new(base);
        assert!(cancel.step_attr(1, &costs, wallet.souls));
    }
    assert_eq!(base, Attributes::deprived());
    assert_eq!(wallet.souls, 32);
    let mut session = LevelUpSession::new(base);
    assert_eq!(session.commit(&costs, &mut wallet), None);
    assert!(!session.step_attr(-1, &costs, 32));
    assert!(session.step_attr(1, &costs, 32));
    session.selected_attr = 1;
    assert!(!session.step_attr(1, &costs, 31));
    assert!(session.step_attr(1, &costs, 32));
    assert!(session.step_attr(-1, &costs, 32));
    assert!(session.step_attr(1, &costs, 32));
    assert_eq!(session.total_cost(&costs), Some(32));
    assert_eq!(session.commit(&costs, &mut SoulWallet::default()), None);
    let new = session.commit(&costs, &mut wallet).unwrap();
    assert_eq!((new.vigor, new.endurance, new.soul_level()), (7, 7, 3));
    assert_eq!((wallet.souls, wallet.soul_memory), (0, 32));
    let cap = Attributes::from_array([99; 9]);
    assert_eq!(cap.soul_level(), 838);
    assert!(!LevelUpSession::new(cap).step_attr(1, &costs, u64::MAX));
    let mut partial = LevelUpSession::new(Attributes { vigor: 99, ..base });
    let mut costs = costs;
    costs
        .rows
        .insert(partial.base_attrs.soul_level(), costs.rows[&1].clone());
    assert!(!partial.step_attr(1, &costs, u64::MAX));
    costs.rows.insert(838, costs.rows[&1].clone());
    assert_eq!(costs.cost_for_next_level(838), None);
}
#[test]
fn wallet_preserves_memory_and_tracks_spending() {
    let mut w = SoulWallet::default();
    w.grant_souls(40);
    assert!(!w.try_spend_at_merchant(88, 41));
    assert!(w.spent_souls.is_empty());
    assert!(w.try_spend_at_merchant(88, 11));
    assert!(w.try_spend_at_merchant(88, 12));
    assert_eq!(w.spent_souls[&88], 23);
    w.deduct_souls_saturating(20);
    assert_eq!((w.souls, w.soul_memory), (0, 40));
    w.grant_souls(u64::MAX);
    w.grant_souls(1);
    assert_eq!((w.souls, w.soul_memory), (u64::MAX, u64::MAX));
}
