//! Direct passive instructions shared by SotFS SpEffectRing and SpEffectArmor.
//! All offsets inside an event/instruction are relative to their respective sections.

/// Returns the equip-load factor for a ring, or None for missing or malformed effects.
pub fn equip_load_multiplier(data: &[u8], ring: u32) -> Option<f32> {
    modifiers(data, ring)?.capacity
}

#[derive(Default, Debug)]
pub struct RingModifiers {
    pub hp: Option<f32>,
    pub stamina: Option<f32>,
    pub capacity: Option<f32>,
    pub recovery: Option<f32>,
    pub poise: Option<f32>,
    pub attributes: [i32; 9],
    pub attack: [f32; 5],
    pub defense: [f32; 5],
    pub heal_per_second: f32,
    pub periodic_damage: Option<(u32, f32)>,
}

/// Decode direct stat changes only. Conditional effects need an event runner.
pub fn modifiers(data: &[u8], ring: u32) -> Option<RingModifiers> {
    use crate::sp_effect::{SpEffectInstruction::*, decode_passive};
    let script = decode_passive(data, ring)?;
    let mut r = RingModifiers {
        periodic_damage: script.periodic_damage,
        ..Default::default()
    };
    for heal in script.heals {
        if let crate::sp_effect::HealKind::FlatHp(amount) = heal.kind {
            r.heal_per_second += amount / heal.time_sec;
        }
    }
    for m in script.modifiers {
        match m.instruction {
            MaxHpRate(v) => r.hp = Some(v),
            MaxStaminaRate(v) => r.stamina = Some(v),
            EquipLoadRate(v) => r.capacity = Some(v),
            PoiseFlat(v) => r.poise = Some(v),
            StaminaRecoveryRate(v) => r.recovery = Some(v),
            AttributeDelta { slot, delta } => {
                r.attributes[slot] = r.attributes[slot].saturating_add(delta)
            }
            AttackFlat {
                evd_channel,
                amount,
            } if evd_channel < 5 => r.attack[evd_channel as usize] += amount,
            DefenseFlat {
                evd_channel,
                amount,
            } if evd_channel < 5 => r.defense[evd_channel as usize] += amount,
            _ => {}
        }
    }
    Some(r)
}

#[test]
fn bounds_and_relative_offsets() {
    let mut data = [0u8; 236];
    data[..8].copy_from_slice(b"EVD\0\0\xff\0\0");
    for (i, v) in [
        (16, 1u64),
        (24, 144),
        (32, 1),
        (40, 192),
        (112, 12),
        (120, 224),
        (144, 123),
        (152, 1),
        (192, 1000 + (1 << 32)),
        (200, 12),
        (224, 9),
    ] {
        data[i..i + 8].copy_from_slice(&v.to_le_bytes());
    }
    data[232..].copy_from_slice(&1.15f32.to_le_bytes());
    assert_eq!(equip_load_multiplier(&data, 123), Some(1.15));
    for len in 0..data.len() {
        assert!(equip_load_multiplier(&data[..len], 123).is_none());
    }
    data[192..200].copy_from_slice(&1000u64.to_le_bytes());
    data[224..232].copy_from_slice(&10u64.to_le_bytes());
    data[232..].copy_from_slice(&3i32.to_le_bytes());
    assert_eq!(modifiers(&data, 123).unwrap().attributes[4], 3);
    data[192..200].copy_from_slice(&(100090u64 | (2 << 32)).to_le_bytes());
    data[200..208].copy_from_slice(&8u64.to_le_bytes());
    data[224..232].copy_from_slice(&(12u64 << 48).to_le_bytes());
    assert_eq!(modifiers(&data, 123).unwrap().attack[0], 12.);
    data[208..216].fill(255);
    assert!(equip_load_multiplier(&data, 123).is_none());
}
