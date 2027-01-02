//! `PARAM`-backed equipment, character-class, and weapon Attack Rating (AR) domain records.

use ds2_formats::{DecodedParamRow, FormatError, ParamDef};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::combat::{DamagePacket, PLAYER_INNATE_ELEMENTAL_DEF, SweetSpotZone};
use crate::stats::{
    AttackBonuses, Attributes, DerivedStats, EquipLoadState, compute_equip_load_state,
};

/// Errors emitted while mapping decoded `PARAM` rows into `ds2-core` domain structs.
#[derive(Debug, Error)]
pub enum CoreParamError {
    #[error("format error reading PARAM record: {0}")]
    Format(#[from] FormatError),

    #[error("invalid PARAM field '{field}': {detail}")]
    InvalidField { field: &'static str, detail: String },
}

/// Physical damage subtype used for flat physical defense lookup and Old Leo Ring counter checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PhysicalDamageType {
    #[default]
    Standard,
    Slash,
    Strike,
    Thrust,
}

/// Canonical Dark Souls II weapon scaling letter grade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScalingGrade {
    None,
    E,
    D,
    C,
    B,
    A,
    S,
}

impl ScalingGrade {
    /// Baseline Strength scaling multiplier for this letter grade.
    pub fn str_multiplier(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::E => 0.05,
            Self::D => 0.20,
            Self::C => 0.35,
            Self::B => 0.55,
            Self::A => 0.80,
            Self::S => 1.00,
        }
    }

    /// Baseline Dexterity scaling multiplier for this letter grade.
    pub fn dex_multiplier(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::E => 0.05,
            Self::D => 0.15,
            Self::C => 0.25,
            Self::B => 0.35,
            Self::A => 0.45,
            Self::S => 0.60,
        }
    }

    /// Baseline Elemental (Magic/Fire/Lightning/Dark) scaling multiplier for this letter grade.
    pub fn elemental_multiplier(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::E => 0.05,
            Self::D => 0.15,
            Self::C => 0.30,
            Self::B => 0.50,
            Self::A => 0.75,
            Self::S => 1.00,
        }
    }
}

/// Five-channel base or bonus damage split.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ElementalSplit {
    pub physical: f32,
    pub magic: f32,
    pub fire: f32,
    pub lightning: f32,
    pub dark: f32,
}

/// Per-channel weapon scaling multipliers (normalized `0.0..` ratios).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct WeaponScalingFactors {
    pub str_scaling: f32,
    pub dex_scaling: f32,
    pub magic_scaling: f32,
    pub fire_scaling: f32,
    pub lightning_scaling: f32,
    pub dark_scaling: f32,
}

impl WeaponScalingFactors {
    /// Builds [`WeaponScalingFactors`] from canonical SotFS letter grades.
    pub fn from_grades(
        str_grade: ScalingGrade,
        dex_grade: ScalingGrade,
        magic_grade: ScalingGrade,
        fire_grade: ScalingGrade,
        lightning_grade: ScalingGrade,
        dark_grade: ScalingGrade,
    ) -> Self {
        Self {
            str_scaling: str_grade.str_multiplier(),
            dex_scaling: dex_grade.dex_multiplier(),
            magic_scaling: magic_grade.elemental_multiplier(),
            fire_scaling: fire_grade.elemental_multiplier(),
            lightning_scaling: lightning_grade.elemental_multiplier(),
            dark_scaling: dark_grade.elemental_multiplier(),
        }
    }
}

/// Computed per-channel Attack Rating (AR) for an equipped weapon.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AttackRatingBreakdown {
    pub physical: f32,
    pub magic: f32,
    pub fire: f32,
    pub lightning: f32,
    pub dark: f32,
    pub requirements_met: bool,
}

impl AttackRatingBreakdown {
    /// Total unrounded AR across all five damage channels.
    pub fn total_f32(&self) -> f32 {
        self.physical + self.magic + self.fire + self.lightning + self.dark
    }

    /// Displayed integer AR (`floor` of total).
    pub fn total_display(&self) -> u32 {
        self.total_f32().max(0.0).floor() as u32
    }

    /// Converts this AR breakdown into a [`DamagePacket`] ready for [`crate::combat::resolve_hit`].
    pub fn to_damage_packet(
        &self,
        physical_type: PhysicalDamageType,
        poise_damage: f32,
        counter_strength: u16,
    ) -> DamagePacket {
        DamagePacket {
            physical: self.physical,
            magic: self.magic,
            fire: self.fire,
            lightning: self.lightning,
            dark: self.dark,
            poise_damage,
            physical_type,
            motion_multiplier: 1.0,
            counter_strength,
            leo_ring_active: false,
            sweet_spot: SweetSpotZone::Standard,
        }
    }
}

/// Typed `WEAPON_PARAM` row record.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WeaponParamRecord {
    pub id: u32,
    pub reinforce_id: i32,
    pub req_str: i16,
    pub req_dex: i16,
    pub req_int: i16,
    pub req_fth: i16,
    pub weight: f32,
    pub max_durability: f32,
    pub stamina_cost: f32,
    pub poise_damage: f32,
    pub counter_strength: u16,
    pub physical_type: PhysicalDamageType,
}

impl WeaponParamRecord {
    /// Returns a clean-room `WEAPON_PARAM` [`ParamDef`] matching retail SotFS offsets.
    pub fn sotfs_paramdef() -> ParamDef {
        ParamDef::new("WEAPON_PARAM", 24)
            .with_def_str("s32 Weapon Motion ID")
            .unwrap()
            .with_def_str("s32 Weapon Model ID")
            .unwrap()
            .with_def_str("s32 Weapon Reinforce ID")
            .unwrap()
            .with_def_str("s32 Action Category ID")
            .unwrap()
            .with_def_str("s32 Weapon Type ID = -1")
            .unwrap()
            .with_def_str("s32 Unk02 = -1")
            .unwrap()
            .with_def_str("s16 STR Requirement = -1")
            .unwrap()
            .with_def_str("s16 DEX Requirement = -1")
            .unwrap()
            .with_def_str("s16 INT Requirement = -1")
            .unwrap()
            .with_def_str("s16 FTH Requirement = -1")
            .unwrap()
            .with_def_str("f32 Weight")
            .unwrap()
            .with_def_str("f32 Recovery Animation Weight")
            .unwrap()
            .with_def_str("f32 Max Durability")
            .unwrap()
            .with_def_str("s32 Base Repair Cost = -1")
            .unwrap()
            .with_def_str("s32 Unk30 = -1")
            .unwrap()
            .with_def_str("f32 Stamina Consumption (*10)")
            .unwrap()
            .with_def_str("f32 Stamina Damage (*10)")
            .unwrap()
            .with_def_str("s32 Weapon Stamina Cost ID = -1")
            .unwrap()
            .with_def_str("f32 Unk40")
            .unwrap()
            .with_def_str("f32 Unk44")
            .unwrap()
            .with_def_str("f32 Unk48")
            .unwrap()
            .with_def_str("f32 Unk4C")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("s32 Player Damage ID: Critical = -1")
            .unwrap()
            .with_def_str("f32 Unk74")
            .unwrap()
            .with_def_str("s32 Unk78 = -1")
            .unwrap()
            .with_def_str("s32 Unk7C = -1")
            .unwrap()
            .with_def_str("f32 Damage Multiplier")
            .unwrap()
            .with_def_str("f32 Equipment Damage Multiplier")
            .unwrap()
            .with_def_str("f32 Guard Break Related")
            .unwrap()
            .with_def_str("f32 Guard Break Related")
            .unwrap()
            .with_def_str("f32 Status Effect Amount")
            .unwrap()
            .with_def_str("f32 Unk94")
            .unwrap()
            .with_def_str("f32 Hitbox Size")
            .unwrap()
            .with_def_str("f32 Hitbox Size 2")
            .unwrap()
            .with_def_str("f32 Hitbox Wall Cancel")
            .unwrap()
            .with_def_str("f32 Hitbox Wall Cancel")
            .unwrap()
            .with_def_str("s16 Damage Type = -1")
            .unwrap()
            .with_def_str("s16 Poise Damage = -1")
            .unwrap()
            .with_def_str("s16 Counter Damage = -1")
            .unwrap()
            .with_def_str("s16 Casting Speed = -1")
            .unwrap()
            .with_def_str("f32 UnkB0")
            .unwrap()
            .with_def_str("f32 Poise Damage (Float / 10)")
            .unwrap()
            .with_def_str("f32 UnkB8")
            .unwrap()
    }

    /// Populates a [`WeaponParamRecord`] from a decoded `WEAPON_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        let dmg_type_raw = row.req_i16("Damage Type")?;
        let physical_type = match dmg_type_raw {
            1 => PhysicalDamageType::Slash,
            2 => PhysicalDamageType::Strike,
            3 => PhysicalDamageType::Thrust,
            _ => PhysicalDamageType::Standard,
        };
        let poise_f = row.req_f32("Poise Damage (Float / 10)")?;
        let poise_i = row.req_i16("Poise Damage")?;
        let poise_damage = if poise_f > 0.0 {
            poise_f * 10.0
        } else {
            f32::from(poise_i.max(0))
        };
        let counter_raw = row.req_i16("Counter Damage")?;
        let counter_strength = if counter_raw > 0 {
            counter_raw as u16
        } else {
            100
        };

        Ok(Self {
            id: row.id,
            reinforce_id: row.req_i32("Weapon Reinforce ID")?,
            req_str: row.req_i16("STR Requirement")?.max(0),
            req_dex: row.req_i16("DEX Requirement")?.max(0),
            req_int: row.req_i16("INT Requirement")?.max(0),
            req_fth: row.req_i16("FTH Requirement")?.max(0),
            weight: row.req_f32("Weight")?.max(0.0),
            max_durability: row.req_f32("Max Durability")?.max(0.0),
            stamina_cost: row.req_f32("Stamina Consumption (*10)")? / 10.0,
            poise_damage,
            counter_strength,
            physical_type,
        })
    }
}

/// Typed `WEAPON_REINFORCE_PARAM` row record.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WeaponReinforceRecord {
    pub id: u32,
    pub base_damage: ElementalSplit,
    pub max_damage: ElementalSplit,
    pub max_reinforce_level: u32,
    pub stats_affect_id: i32,
}

impl WeaponReinforceRecord {
    /// Returns a compact `WEAPON_REINFORCE_PARAM` [`ParamDef`] covering base/max damage and scaling link.
    pub fn sotfs_paramdef() -> ParamDef {
        ParamDef::new("WEAPON_REINFORCE_PARAM", 9)
            .with_def_str("f32 Damage: Physical")
            .unwrap()
            .with_def_str("f32 Damage: Magic")
            .unwrap()
            .with_def_str("f32 Damage: Fire")
            .unwrap()
            .with_def_str("f32 Damage: Lightning")
            .unwrap()
            .with_def_str("f32 Damage: Dark")
            .unwrap()
            .with_def_str("f32 Damage: Poison (Float / 5)")
            .unwrap()
            .with_def_str("f32 Damage: Bleed (Float / 5)")
            .unwrap()
            .with_def_str("f32 Damage: Petrify (Float / 5)")
            .unwrap()
            .with_def_str("f32 Damage: Curse (Float / 5)")
            .unwrap()
            .with_def_str("f32 Max Damage: Physical")
            .unwrap()
            .with_def_str("f32 Max Damage: Magic")
            .unwrap()
            .with_def_str("f32 Max Damage: Fire")
            .unwrap()
            .with_def_str("f32 Max Damage: Lightning")
            .unwrap()
            .with_def_str("f32 Max Damage: Dark")
            .unwrap()
            .with_def_str("f32 Max Damage: Poison (Float / 5)")
            .unwrap()
            .with_def_str("f32 Max Damage: Bleed (Float / 5)")
            .unwrap()
            .with_def_str("f32 Max Damage: Petrify (Float / 5)")
            .unwrap()
            .with_def_str("f32 Max Damage: Curse (Float / 5)")
            .unwrap()
            .with_def_str("s32 Max Reinforcement Level")
            .unwrap()
            .with_def_str("s32 Weapon Stats Affect ID")
            .unwrap()
    }

    /// Populates a [`WeaponReinforceRecord`] from a decoded `WEAPON_REINFORCE_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        let max_lvl = row.req_i32("Max Reinforcement Level")?.max(0) as u32;
        Ok(Self {
            id: row.id,
            base_damage: ElementalSplit {
                physical: row.req_f32("Damage: Physical")?,
                magic: row.req_f32("Damage: Magic")?,
                fire: row.req_f32("Damage: Fire")?,
                lightning: row.req_f32("Damage: Lightning")?,
                dark: row.req_f32("Damage: Dark")?,
            },
            max_damage: ElementalSplit {
                physical: row.req_f32("Max Damage: Physical")?,
                magic: row.req_f32("Max Damage: Magic")?,
                fire: row.req_f32("Max Damage: Fire")?,
                lightning: row.req_f32("Max Damage: Lightning")?,
                dark: row.req_f32("Max Damage: Dark")?,
            },
            max_reinforce_level: max_lvl,
            stats_affect_id: row.req_i32("Weapon Stats Affect ID")?,
        })
    }

    /// Interpolates base damage linearly for reinforcement level `level` (`0..=max_reinforce_level`).
    pub fn damage_at_level(&self, level: u32) -> ElementalSplit {
        if self.max_reinforce_level == 0 {
            return self.base_damage;
        }
        let t = (level.min(self.max_reinforce_level) as f32) / (self.max_reinforce_level as f32);
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        ElementalSplit {
            physical: lerp(self.base_damage.physical, self.max_damage.physical),
            magic: lerp(self.base_damage.magic, self.max_damage.magic),
            fire: lerp(self.base_damage.fire, self.max_damage.fire),
            lightning: lerp(self.base_damage.lightning, self.max_damage.lightning),
            dark: lerp(self.base_damage.dark, self.max_damage.dark),
        }
    }
}

/// Typed `WEAPON_STATS_AFFECT_PARAM` row record storing scaling factors for `+0..=+10`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponStatsAffectRecord {
    pub id: u32,
    pub base_damage_multiplier: f32,
    pub per_level_scaling: Vec<WeaponScalingFactors>,
}

impl WeaponStatsAffectRecord {
    /// Returns a `WEAPON_STATS_AFFECT_PARAM` [`ParamDef`] for `+0..=+10` scaling columns.
    pub fn sotfs_paramdef() -> ParamDef {
        let mut def = ParamDef::new("WEAPON_STATS_AFFECT_PARAM", 3)
            .with_def_str("f32 Base Damage Multiplier")
            .unwrap()
            .with_def_str("f32 Unk")
            .unwrap();
        for lvl in 0..=10 {
            def = def
                .with_def_str(&format!("f32 +{lvl} - Physical Scaling: STR"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Physical Scaling: DEX"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Magic Scaling:"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Lightning Scaling:"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Fire Scaling:"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Dark Scaling:"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Poison Scaling:"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Bleed Scaling:"))
                .unwrap()
                .with_def_str(&format!("f32 +{lvl} - Unk"))
                .unwrap();
        }
        def
    }

    /// Populates a [`WeaponStatsAffectRecord`] from a decoded `WEAPON_STATS_AFFECT_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        let base_damage_multiplier = row.req_f32("Base Damage Multiplier")?;
        let mut per_level_scaling = Vec::with_capacity(11);
        for lvl in 0..=10 {
            let str_raw = row
                .get(&format!("+{lvl} - Physical Scaling: STR"))
                .and_then(|v| v.as_f32())
                .unwrap_or(0.0);
            let dex_raw = row
                .get(&format!("+{lvl} - Physical Scaling: DEX"))
                .and_then(|v| v.as_f32())
                .unwrap_or(0.0);
            let magic_raw = row
                .get(&format!("+{lvl} - Magic Scaling:"))
                .or_else(|| row.get(&format!("+{lvl} - Magic Scaling")))
                .and_then(|v| v.as_f32())
                .unwrap_or(0.0);
            let lightning_raw = row
                .get(&format!("+{lvl} - Lightning Scaling:"))
                .or_else(|| row.get(&format!("+{lvl} - Lightning Scaling")))
                .and_then(|v| v.as_f32())
                .unwrap_or(0.0);
            let fire_raw = row
                .get(&format!("+{lvl} - Fire Scaling:"))
                .or_else(|| row.get(&format!("+{lvl} - Fire Scaling")))
                .and_then(|v| v.as_f32())
                .unwrap_or(0.0);
            let dark_raw = row
                .get(&format!("+{lvl} - Dark Scaling:"))
                .or_else(|| row.get(&format!("+{lvl} - Dark Scaling")))
                .and_then(|v| v.as_f32())
                .unwrap_or(0.0);

            per_level_scaling.push(WeaponScalingFactors {
                str_scaling: normalize_scaling_factor(str_raw),
                dex_scaling: normalize_scaling_factor(dex_raw),
                magic_scaling: normalize_scaling_factor(magic_raw),
                fire_scaling: normalize_scaling_factor(fire_raw),
                lightning_scaling: normalize_scaling_factor(lightning_raw),
                dark_scaling: normalize_scaling_factor(dark_raw),
            });
        }

        Ok(Self {
            id: row.id,
            base_damage_multiplier: if base_damage_multiplier > 0.0 {
                base_damage_multiplier
            } else {
                1.0
            },
            per_level_scaling,
        })
    }

    /// Returns the scaling multipliers at reinforcement `level` (clamped to available levels).
    pub fn scaling_at_level(&self, level: u32) -> WeaponScalingFactors {
        if self.per_level_scaling.is_empty() {
            return WeaponScalingFactors::default();
        }
        let idx = (level as usize).min(self.per_level_scaling.len() - 1);
        self.per_level_scaling[idx]
    }
}

fn normalize_scaling_factor(raw: f32) -> f32 {
    if raw > 5.0 { raw / 100.0 } else { raw.max(0.0) }
}

/// Complete weapon specification combining base, reinforce, and scaling data.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WeaponSpec {
    pub req_str: u32,
    pub req_dex: u32,
    pub req_int: u32,
    pub req_fth: u32,
    pub base_damage: ElementalSplit,
    pub scaling: WeaponScalingFactors,
    pub physical_type: PhysicalDamageType,
    pub poise_damage: f32,
    pub counter_strength: u16,
    pub weight: f32,
}

impl WeaponSpec {
    /// In uninfused reinforcement rows a repeated physical base in all
    /// four elemental columns represents alternative infusion bases.
    /// Preserve distinct authored splits and their scaling.
    pub fn uninfused(mut self) -> Self {
        let b = self.base_damage;
        let s = self.scaling;
        if b.physical > 0.
            && [b.magic, b.fire, b.lightning, b.dark] == [b.physical; 4]
            && [s.fire_scaling, s.lightning_scaling, s.dark_scaling] == [s.magic_scaling; 3]
        {
            self.base_damage = ElementalSplit {
                physical: b.physical,
                ..Default::default()
            };
            self.scaling = WeaponScalingFactors {
                str_scaling: s.str_scaling,
                dex_scaling: s.dex_scaling,
                ..Default::default()
            };
        }
        self
    }

    /// Builds a [`WeaponSpec`] at reinforcement `level` from `PARAM`-backed records.
    pub fn from_records(
        weapon: &WeaponParamRecord,
        reinforce: &WeaponReinforceRecord,
        stats_affect: &WeaponStatsAffectRecord,
        level: u32,
    ) -> Self {
        let mut base = reinforce.damage_at_level(level);
        let mult = stats_affect.base_damage_multiplier;
        base.physical *= mult;
        base.magic *= mult;
        base.fire *= mult;
        base.lightning *= mult;
        base.dark *= mult;

        Self {
            req_str: weapon.req_str.max(0) as u32,
            req_dex: weapon.req_dex.max(0) as u32,
            req_int: weapon.req_int.max(0) as u32,
            req_fth: weapon.req_fth.max(0) as u32,
            base_damage: base,
            scaling: stats_affect.scaling_at_level(level),
            physical_type: weapon.physical_type,
            poise_damage: weapon.poise_damage,
            counter_strength: weapon.counter_strength,
            weight: weapon.weight,
        }
    }

    /// Computes exact SotFS Attack Rating (AR) for `attrs`, using 1.5x STR for two-handed requirements and scaling.
    pub fn compute_attack_rating(
        &self,
        attrs: &Attributes,
        two_handed: bool,
    ) -> AttackRatingBreakdown {
        let effective_str = if two_handed {
            attrs.strength.saturating_mul(3) / 2
        } else {
            attrs.strength
        };

        let bonuses = AttackBonuses::from_attributes(&Attributes {
            strength: effective_str,
            ..*attrs
        });
        let str_ok = effective_str >= self.req_str;
        let dex_ok = attrs.dexterity >= self.req_dex;
        let int_ok = attrs.intelligence >= self.req_int;
        let fth_ok = attrs.faith >= self.req_fth;
        let requirements_met = str_ok && dex_ok && int_ok && fth_ok;

        let physical = if str_ok && dex_ok {
            self.base_damage.physical
                + (bonuses.str_bns as f32) * self.scaling.str_scaling
                + (bonuses.dex_bns as f32) * self.scaling.dex_scaling
        } else {
            let miss_str = missing_ratio(effective_str, self.req_str);
            let miss_dex = missing_ratio(attrs.dexterity, self.req_dex);
            let penalty = 0.40 * self.base_damage.physical * miss_str.max(miss_dex);
            (self.base_damage.physical - penalty).max(0.0)
        };

        let magic = if int_ok {
            self.base_damage.magic + (bonuses.magic_bns as f32) * self.scaling.magic_scaling
        } else {
            let miss = missing_ratio(attrs.intelligence, self.req_int);
            (self.base_damage.magic * (1.0 - 0.40 * miss)).max(0.0)
        };

        let lightning = if fth_ok {
            self.base_damage.lightning
                + (bonuses.lightning_bns as f32) * self.scaling.lightning_scaling
        } else {
            let miss = missing_ratio(attrs.faith, self.req_fth);
            (self.base_damage.lightning * (1.0 - 0.40 * miss)).max(0.0)
        };

        let fire = if int_ok && fth_ok {
            self.base_damage.fire + (bonuses.fire_bns as f32) * self.scaling.fire_scaling
        } else {
            let miss = missing_ratio(attrs.intelligence, self.req_int)
                .max(missing_ratio(attrs.faith, self.req_fth));
            (self.base_damage.fire * (1.0 - 0.40 * miss)).max(0.0)
        };

        let dark = if int_ok && fth_ok {
            self.base_damage.dark + (bonuses.dark_bns as f32) * self.scaling.dark_scaling
        } else {
            let miss = missing_ratio(attrs.intelligence, self.req_int)
                .max(missing_ratio(attrs.faith, self.req_fth));
            (self.base_damage.dark * (1.0 - 0.40 * miss)).max(0.0)
        };

        AttackRatingBreakdown {
            physical,
            magic,
            fire,
            lightning,
            dark,
            requirements_met,
        }
    }
}

fn missing_ratio(have: u32, req: u32) -> f32 {
    if req == 0 || have >= req {
        0.0
    } else {
        ((req - have) as f32 / req as f32).clamp(0.0, 1.0)
    }
}

/// Typed `ARMOR_PARAM` row record.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ArmorParamRecord {
    #[serde(default)]
    pub item_id: u32,
    #[serde(default)]
    pub effect: RingEffectModifiers,
    #[serde(default)]
    pub hide_face: bool,
    #[serde(default)]
    pub hide_hair: bool,
    pub id: u32,
    pub armor_id: u32,
    pub slot_category: u8,
    pub reinforce_id: u32,
    pub weight: f32,
    pub durability: f32,
    pub poise: f32,
}

impl ArmorParamRecord {
    /// Returns a clean-room `ARMOR_PARAM` [`ParamDef`] matching retail SotFS offsets.
    pub fn sotfs_paramdef() -> ParamDef {
        ParamDef::new("ARMOR_PARAM", 7)
            .with_def_str("u32 Armor ID")
            .unwrap()
            .with_def_str("u8 Unknown Category")
            .unwrap()
            .with_def_str("u8 Slot Category")
            .unwrap()
            .with_def_str("u8 Unk06")
            .unwrap()
            .with_def_str("u8 Unk07")
            .unwrap()
            .with_def_str("u32 Armor Set ID")
            .unwrap()
            .with_def_str("s32 Unk0C")
            .unwrap()
            .with_def_str("u32 Equip Interfere ID")
            .unwrap()
            .with_def_str("s32 Unk14")
            .unwrap()
            .with_def_str("u32 Armor Reinforce ID")
            .unwrap()
            .with_def_str("f32 Unk1C")
            .unwrap()
            .with_def_str("f32 Unk20")
            .unwrap()
            .with_def_str("f32 Unk24")
            .unwrap()
            .with_def_str("f32 Unk28")
            .unwrap()
            .with_def_str("u16 STR Requirement")
            .unwrap()
            .with_def_str("u16 DEX Requirement")
            .unwrap()
            .with_def_str("u16 INT Requirement")
            .unwrap()
            .with_def_str("u16 FAI Requirement")
            .unwrap()
            .with_def_str("f32 Weight")
            .unwrap()
            .with_def_str("f32 Durability")
            .unwrap()
            .with_def_str("u32 Repair Cost")
            .unwrap()
            .with_def_str("f32 Poise")
            .unwrap()
    }

    /// Populates an [`ArmorParamRecord`] from a decoded `ARMOR_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        Ok(Self {
            item_id: row.id,
            id: row.id,
            effect: Default::default(),
            hide_face: false,
            hide_hair: false,
            armor_id: row.req_u32("Armor ID")?,
            slot_category: row.req_u8("Slot Category")?,
            reinforce_id: row.req_u32("Armor Reinforce ID")?,
            weight: row.req_f32("Weight")?.max(0.0),
            durability: row.req_f32("Durability")?.max(0.0),
            poise: row.req_f32("Poise")?.max(0.0),
        })
    }
}

/// Typed `ARMOR_REINFORCE_PARAM` row record.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ArmorReinforceRecord {
    pub id: u32,
    pub base_physical: [f32; 4],  // [Standard, Slash, Strike, Thrust]
    pub max_physical: [f32; 4],   // [Standard, Slash, Strike, Thrust]
    pub base_elemental: [f32; 4], // [Magic, Fire, Lightning, Dark]
    pub max_elemental: [f32; 4],  // [Magic, Fire, Lightning, Dark]
    pub max_reinforce_level: u32,
}

impl ArmorReinforceRecord {
    /// Returns a clean-room `ARMOR_REINFORCE_PARAM` [`ParamDef`] matching retail SotFS offsets.
    pub fn sotfs_paramdef() -> ParamDef {
        ParamDef::new("ARMOR_REINFORCE_PARAM", 7)
            .with_def_str("f32 Slash Defence")
            .unwrap()
            .with_def_str("f32 Thrust Defence")
            .unwrap()
            .with_def_str("f32 Strike Defence")
            .unwrap()
            .with_def_str("f32 Standard Defence")
            .unwrap()
            .with_def_str("f32 Magic Absorption")
            .unwrap()
            .with_def_str("f32 Lightning Absorption")
            .unwrap()
            .with_def_str("f32 Fire Absorption")
            .unwrap()
            .with_def_str("f32 Dark Absorption")
            .unwrap()
            .with_def_str("f32 Poison Resist")
            .unwrap()
            .with_def_str("f32 Bleed Resist")
            .unwrap()
            .with_def_str("f32 Petrify Resist")
            .unwrap()
            .with_def_str("f32 Curse Resist")
            .unwrap()
            .with_def_str("f32 Max Slash Defence")
            .unwrap()
            .with_def_str("f32 Max Thrust Defence")
            .unwrap()
            .with_def_str("f32 Max Strike Defence")
            .unwrap()
            .with_def_str("f32 Max Standard Defence")
            .unwrap()
            .with_def_str("f32 Max Magic Absorption")
            .unwrap()
            .with_def_str("f32 Max Lightning Absorption")
            .unwrap()
            .with_def_str("f32 Max Fire Absorption")
            .unwrap()
            .with_def_str("f32 Max Dark Absorption")
            .unwrap()
            .with_def_str("f32 Max Poison Resist")
            .unwrap()
            .with_def_str("f32 Max Bleed Resist")
            .unwrap()
            .with_def_str("f32 Max Petrify Resist")
            .unwrap()
            .with_def_str("f32 Max Curse Resist")
            .unwrap()
            .with_def_str("u32 Max Reinforce Level = 10")
            .unwrap()
    }

    /// Populates an [`ArmorReinforceRecord`] from a decoded `ARMOR_REINFORCE_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        Ok(Self {
            id: row.id,
            base_physical: [
                row.req_f32("Standard Defence")?,
                row.req_f32("Slash Defence")?,
                row.req_f32("Strike Defence")?,
                row.req_f32("Thrust Defence")?,
            ],
            max_physical: [
                row.req_f32("Max Standard Defence")?,
                row.req_f32("Max Slash Defence")?,
                row.req_f32("Max Strike Defence")?,
                row.req_f32("Max Thrust Defence")?,
            ],
            base_elemental: [
                row.req_f32("Magic Absorption")?,
                row.req_f32("Fire Absorption")?,
                row.req_f32("Lightning Absorption")?,
                row.req_f32("Dark Absorption")?,
            ],
            max_elemental: [
                row.req_f32("Max Magic Absorption")?,
                row.req_f32("Max Fire Absorption")?,
                row.req_f32("Max Lightning Absorption")?,
                row.req_f32("Max Dark Absorption")?,
            ],
            max_reinforce_level: row.req_u32("Max Reinforce Level")?,
        })
    }

    /// Interpolates `(physical [Standard, Slash, Strike, Thrust], elemental [Magic, Fire, Lightning, Dark])` at `level`.
    pub fn defense_at_level(&self, level: u32) -> ([f32; 4], [f32; 4]) {
        if self.max_reinforce_level == 0 {
            return (self.base_physical, self.base_elemental);
        }
        let t = (level.min(self.max_reinforce_level) as f32) / (self.max_reinforce_level as f32);
        let mut phys = [0.0f32; 4];
        let mut elem = [0.0f32; 4];
        for i in 0..4 {
            phys[i] = self.base_physical[i] + (self.max_physical[i] - self.base_physical[i]) * t;
            elem[i] = self.base_elemental[i] + (self.max_elemental[i] - self.base_elemental[i]) * t;
        }
        (phys, elem)
    }
}

/// Typed `RING_PARAM` row record.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RingParamRecord {
    #[serde(default)]
    pub item_id: u32,
    pub id: u32,
    pub weight: f32,
    pub durability: f32,
    pub repair_cost: i32,
    pub item_discovery: i32,
}

impl RingParamRecord {
    /// Returns the retail SotFS `RING_PARAM` [`ParamDef`].
    pub fn sotfs_paramdef() -> ParamDef {
        ParamDef::new("RING_PARAM", 4)
            .with_def_str("f32 Weight")
            .unwrap()
            .with_def_str("f32 Durability")
            .unwrap()
            .with_def_str("s32 Repair Cost")
            .unwrap()
            .with_def_str("s32 Item Discovery")
            .unwrap()
    }

    /// Populates a [`RingParamRecord`] from a decoded `RING_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        Ok(Self {
            item_id: row.id,
            id: row.id,
            weight: row.req_f32("Weight")?.max(0.0),
            durability: row.req_f32("Durability")?.max(0.0),
            repair_cost: row.req_i32("Repair Cost")?,
            item_discovery: row.req_i32("Item Discovery")?,
        })
    }
}

/// Stat modifiers contributed by an equipped ring (equip-load multiplier, stamina regen, poise, elemental DEF).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RingEffectModifiers {
    pub attributes: [i32; 9],
    pub attack: [f32; 5],
    #[serde(default)]
    pub status_resist: [f32; 4],
    #[serde(default)]
    pub outgoing_damage_bonus_ratio: f32,
    #[serde(default)]
    pub incoming_damage_mult: Option<f32>,
    pub attack_ratio: [f32; 5],
    pub physical_def: f32,
    pub recovery_flat: f32,
    pub hp_per_second: f32,
    #[serde(default)]
    pub hp_bonus_ratio: f32,
    #[serde(default)]
    pub stamina_bonus_ratio: f32,
    pub equip_load_bonus_ratio: f32,
    pub stamina_regen_bonus_ratio: f32,
    pub bonus_poise: f32,
    pub bonus_elemental_def: [f32; 4],
}

/// Typed `PLAYER_STATUS_PARAM` starting-class record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerStatusParamRecord {
    pub id: u32,
    pub soul_level: u16,
    pub vigor: u16,
    pub endurance: u16,
    pub adaptability: u16,
    pub attunement: u16,
    pub vitality: u16,
    pub strength: u16,
    pub dexterity: u16,
    pub intelligence: u16,
    pub faith: u16,
}

impl PlayerStatusParamRecord {
    /// Returns a `PLAYER_STATUS_PARAM` [`ParamDef`] covering starting class attributes.
    pub fn sotfs_paramdef() -> ParamDef {
        ParamDef::new("PLAYER_STATUS_PARAM", 10)
            .with_def_str("s32 Unk00")
            .unwrap()
            .with_def_str("u16 Soul Level")
            .unwrap()
            .with_def_str("u16 Vigor")
            .unwrap()
            .with_def_str("s32 Unk08")
            .unwrap()
            .with_def_str("u16 Endurance")
            .unwrap()
            .with_def_str("u16 Attunement")
            .unwrap()
            .with_def_str("u16 Vitality")
            .unwrap()
            .with_def_str("u16 Strength")
            .unwrap()
            .with_def_str("u16 Dexterity")
            .unwrap()
            .with_def_str("u16 Intelligence")
            .unwrap()
            .with_def_str("u16 Faith")
            .unwrap()
            .with_def_str("u16 Adaptability")
            .unwrap()
    }

    /// Populates a [`PlayerStatusParamRecord`] from a decoded `PLAYER_STATUS_PARAM` row.
    pub fn from_param_row(row: &DecodedParamRow) -> Result<Self, CoreParamError> {
        Ok(Self {
            id: row.id,
            soul_level: row.req_u16("Soul Level")?,
            vigor: row.req_u16("Vigor")?,
            endurance: row.req_u16("Endurance")?,
            adaptability: row.req_u16("Adaptability")?,
            attunement: row.req_u16("Attunement")?,
            vitality: row.req_u16("Vitality")?,
            strength: row.req_u16("Strength")?,
            dexterity: row.req_u16("Dexterity")?,
            intelligence: row.req_u16("Intelligence")?,
            faith: row.req_u16("Faith")?,
        })
    }

    /// Converts this starting-class row into [`Attributes`].
    pub fn to_attributes(&self) -> Attributes {
        Attributes {
            vigor: u32::from(self.vigor),
            endurance: u32::from(self.endurance),
            vitality: u32::from(self.vitality),
            attunement: u32::from(self.attunement),
            strength: u32::from(self.strength),
            dexterity: u32::from(self.dexterity),
            adaptability: u32::from(self.adaptability),
            intelligence: u32::from(self.intelligence),
            faith: u32::from(self.faith),
        }
    }
}

/// Aggregates equipped armor pieces and rings into a [`crate::combat::DefenseProfile`] and [`EquipLoadState`].
pub fn aggregate_armor_and_rings(
    attrs: &Attributes,
    extra_weapon_weight: f32,
    armors: &[(&ArmorParamRecord, &ArmorReinforceRecord, u32)],
    rings: &[(&RingParamRecord, &RingEffectModifiers)],
) -> (crate::combat::DefenseProfile, EquipLoadState) {
    let effects = rings
        .iter()
        .map(|(_, m)| **m)
        .chain(armors.iter().map(|(a, _, _)| a.effect))
        .fold(RingEffectModifiers::default(), SpEffectEvaluator::combine);
    defense_from_effects(attrs, extra_weapon_weight, armors, rings, effects)
}
fn defense_from_effects(
    attrs: &Attributes,
    extra_weapon_weight: f32,
    armors: &[(&ArmorParamRecord, &ArmorReinforceRecord, u32)],
    rings: &[(&RingParamRecord, &RingEffectModifiers)],
    mods: RingEffectModifiers,
) -> (crate::combat::DefenseProfile, EquipLoadState) {
    let derived = DerivedStats::from_attributes(attrs);
    let mut phys = [derived.natural_physical_def as f32; 4];
    let mut elem = [0.0f32; 4];
    let mut poise = derived.natural_poise;
    let mut weight = extra_weapon_weight.max(0.0);

    for (armor, reinforce, level) in armors {
        weight += armor.weight;
        poise += armor.poise;
        let (p_def, e_def) = reinforce.defense_at_level(*level);
        for i in 0..4 {
            phys[i] += p_def[i];
            elem[i] += e_def[i];
        }
    }

    weight += rings.iter().map(|(r, _)| r.weight).sum::<f32>();
    for v in &mut phys {
        *v += mods.physical_def;
    }
    poise += mods.bonus_poise;
    for (v, b) in elem.iter_mut().zip(mods.bonus_elemental_def) {
        *v += b
    }
    let load_mults = [1. + mods.equip_load_bonus_ratio];
    let stam_bonus = mods.stamina_regen_bonus_ratio;
    let recovery_flat = mods.recovery_flat;
    let defense = crate::combat::DefenseProfile {
        physical_def: phys[0],
        slash_def: Some(phys[1]),
        strike_def: Some(phys[2]),
        thrust_def: Some(phys[3]),
        elemental_def: elem,
        innate_elemental_def: PLAYER_INNATE_ELEMENTAL_DEF,
        max_poise: poise,
    };
    let mut equip_load = compute_equip_load_state(attrs.vitality, weight, &load_mults, stam_bonus);
    equip_load.stamina_regen_per_sec = (equip_load.stamina_regen_per_sec
        + recovery_flat * crate::stats::BASE_STAMINA_REGEN_PER_SEC
            / crate::physics::PLAYER_REGEN_BASE)
        .max(0.);

    (defense, equip_load)
}

mod character;
pub use character::*;
mod loadout;
pub use loadout::*;

pub mod items;
pub(crate) use items::param_rows;
pub use items::{
    AgilitySpeedTable, BagEntries, EstusMaxReinforceRecord, ItemBag, ItemLotRecord,
    ItemParamRecord, ItemTypeRecord, ItemUsageRecord, join_flask_levels,
};
mod inventory;
pub use inventory::*;

/// Compatibility input for callers constructing entries without reinforcement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BagEntry {
    pub count: u32,
    pub charges: Option<u32>,
}
impl From<BagEntry> for items::BagEntry {
    fn from(entry: BagEntry) -> Self {
        Self {
            count: entry.count,
            charges: entry.charges,
            reinforce_level: 0,
        }
    }
}

impl RingEffectModifiers {
    pub fn from_sp_effect_passive(
        script: &ds2_formats::sp_effect::SpEffectScript,
        damage_lookup: impl Fn(u32) -> Option<f32>,
    ) -> Self {
        use ds2_formats::sp_effect::HealKind;
        let mut result = script
            .modifiers
            .iter()
            .filter_map(|m| Self::from_instruction(m.instruction))
            .fold(Self::default(), SpEffectEvaluator::combine);
        for heal in &script.heals {
            if let HealKind::FlatHp(hp) = heal.kind
                && heal.time_sec > 0.
            {
                result.hp_per_second += hp / heal.time_sec;
            }
        }
        if let Some((id, period)) = script.periodic_damage
            && period > 0.
            && let Some(damage) = damage_lookup(id)
        {
            result.hp_per_second -= damage / period;
        }
        result
    }
    pub(crate) fn from_instruction(
        instruction: ds2_formats::sp_effect::SpEffectInstruction,
    ) -> Option<Self> {
        use ds2_formats::sp_effect::SpEffectInstruction::*;
        let mut r = Self::default();
        // EVD places lightning before fire. The combat arrays use fire first.
        let channel = |c: u16| [0usize, 1, 3, 2, 4].get(usize::from(c)).copied();
        match instruction {
            MaxHpRate(v) => r.hp_bonus_ratio = v - 1.,
            MaxStaminaRate(v) => r.stamina_bonus_ratio = v - 1.,
            EquipLoadRate(v) => r.equip_load_bonus_ratio = v - 1.,
            StaminaRecoveryRate(v) => r.stamina_regen_bonus_ratio = v - 1.,
            PoiseFlat(v) => r.bonus_poise = v,
            AttributeDelta { slot, delta } => *r.attributes.get_mut(slot)? = delta,
            AttackFlat {
                evd_channel,
                amount,
            } => r.attack[channel(evd_channel)?] = amount,
            AttackRate {
                evd_channel,
                added_pct,
            } => r.attack_ratio[channel(evd_channel)?] = added_pct / 100.,
            DefenseFlat {
                evd_channel,
                amount,
            } => match evd_channel {
                0 => r.physical_def = amount,
                1..=4 => r.bonus_elemental_def[channel(evd_channel)? - 1] = amount * 10.,
                5 | 6 | 9 | 8 => {
                    r.status_resist[[5, 6, 9, 8].iter().position(|&v| v == evd_channel)?] =
                        amount * 10.
                }
                _ => return None,
            },
            OutgoingDamageRate(v) => r.outgoing_damage_bonus_ratio = v - 1.,
            IncomingDamageRate(v) => r.incoming_damage_mult = Some(v),
        }
        Some(r)
    }
}

mod player_start;
pub use player_start::*;
