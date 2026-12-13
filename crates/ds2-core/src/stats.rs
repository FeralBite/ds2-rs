//! Clean-room Dark Souls II RPG attribute formulas (Agility, roll i-frames, Powerstance).

use serde::{Deserialize, Serialize};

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

/// Derived combat and mobility parameters computed from [`Attributes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedStats {
    pub agility: u32,
    pub roll_iframes_60fps: u32,
    pub base_hp: u32,
    pub base_stamina: u32,
}

impl DerivedStats {
    /// Computes derived statistics from a character's base [`Attributes`].
    pub fn from_attributes(attrs: &Attributes) -> Self {
        let agility = Self::compute_agility(attrs.attunement, attrs.adaptability);
        let roll_iframes_60fps = Self::roll_iframes_60fps(agility);
        let base_hp = 500 + attrs.vigor.saturating_mul(30);
        let base_stamina = 80 + attrs.endurance.saturating_mul(2);
        Self {
            agility,
            roll_iframes_60fps,
            base_hp,
            base_stamina,
        }
    }

    /// Clean-room approximation of DS2 Agility (`(ATN * 0.25) + (ADP * 0.75)` scaled from 85).
    ///
    /// Weighted `ATN + 3 * ADP` captures the 1:3 contribution ratio between Attunement and Adaptability.
    pub fn compute_agility(attunement: u32, adaptability: u32) -> u32 {
        let weighted = attunement + adaptability.saturating_mul(3);
        let raw = 80 + (weighted / 4);
        raw.clamp(85, 120)
    }

    /// Returns 60 FPS roll invulnerability frames for the given Agility value.
    pub fn roll_iframes_60fps(agility: u32) -> u32 {
        match agility {
            0..=85 => 8,
            86..=91 => 9,
            92..=95 => 10,
            96..=98 => 11,
            99..=104 => 12,
            105..=110 => 13,
            111..=113 => 14,
            114..=115 => 15,
            _ => 16,
        }
    }
}

impl Attributes {
    /// Returns `true` when Strength and Dexterity meet the 1.5x Powerstance threshold.
    pub fn can_powerstance(&self, req_str: u32, req_dex: u32) -> bool {
        self.strength >= (req_str.saturating_mul(3)) / 2
            && self.dexterity >= (req_dex.saturating_mul(3)) / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agility_and_iframe_breakpoints() {
        assert_eq!(DerivedStats::roll_iframes_60fps(85), 8);
        assert_eq!(DerivedStats::roll_iframes_60fps(86), 9);
        assert_eq!(DerivedStats::roll_iframes_60fps(88), 9);
        assert_eq!(DerivedStats::roll_iframes_60fps(92), 10);
        assert_eq!(DerivedStats::roll_iframes_60fps(96), 11);
        assert_eq!(DerivedStats::roll_iframes_60fps(99), 12);
        assert_eq!(DerivedStats::roll_iframes_60fps(105), 13);
        assert_eq!(DerivedStats::roll_iframes_60fps(111), 14);
        assert_eq!(DerivedStats::roll_iframes_60fps(114), 15);
        assert_eq!(DerivedStats::roll_iframes_60fps(116), 16);

        let low = DerivedStats::compute_agility(4, 5);
        assert_eq!(low, 85);
        let high = DerivedStats::compute_agility(10, 32);
        assert!(high >= 105);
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
