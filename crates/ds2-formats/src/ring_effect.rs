//! Direct passive instructions shared by SotFS SpEffectRing and SpEffectArmor.
//! All offsets inside an event/instruction are relative to their respective sections.

fn word(bytes: &[u8], offset: usize) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
    .ok()
}

fn section(data: &[u8], offset: usize, stride: usize) -> Option<&[u8]> {
    let count = word(data, offset)?;
    let start = word(data, offset + 8)?;
    data.get(start..start.checked_add(count.checked_mul(stride)?)?)
}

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
    let mut result = RingModifiers::default();
    if !data.starts_with(b"EVD\0\0\xff\0\0") {
        return None;
    }
    let events = section(data, 16, 48)?;
    let instructions = section(data, 32, 32)?;
    let args = section(data, 112, 1)?;
    let event = events
        .as_chunks::<48>()
        .0
        .iter()
        .find(|e| word(*e, 0) == Some(ring as usize))?;
    let start = word(event, 16)?;
    let size = word(event, 8)?.checked_mul(32)?;
    for op in instructions
        .get(start..start.checked_add(size)?)?
        .as_chunks::<32>()
        .0
    {
        let code = word(op, 0)?;
        let size = word(op, 8)?;
        let arg = word(op, 16)?;
        if code == (100090 | (1 << 32)) && size == 8 {
            let params = args.get(arg..arg.checked_add(8)?)?;
            if params[..4] == [0; 4] {
                let value = f32::from_le_bytes(params[4..].try_into().ok()?);
                if value.is_finite() && value > 0. {
                    result.recovery = Some(value);
                }
            }
        }
        // Direct attack/defense operands pack a u16 channel and signed amount.
        if size == 8 && (code == 100090 | (2 << 32) || code == 100090 | (4 << 32)) {
            let p = args.get(arg..arg.checked_add(8)?)?;
            let channel = u16::from_le_bytes(p[4..6].try_into().ok()?) as usize;
            let amount = i16::from_le_bytes(p[6..].try_into().ok()?) as f32;
            if p[..4] == [0; 4] && channel < 5 {
                if code >> 32 == 2 {
                    result.attack[channel] += amount;
                } else {
                    result.defense[channel] += amount;
                }
            }
        }
        if code == 100170 && size == 12 {
            let p = args.get(arg..arg.checked_add(size)?)?;
            let period = f32::from_le_bytes(p[4..8].try_into().ok()?);
            if (0.1..=3600.).contains(&period) && p[8..] == (-1f32).to_le_bytes() {
                result.periodic_damage =
                    Some((u32::from_le_bytes(p[..4].try_into().ok()?), period));
            }
        }
        if code == 100050 && size == 20 {
            let p = args.get(arg..arg.checked_add(size)?)?;
            let period = f32::from_le_bytes(p[12..16].try_into().ok()?);
            let amount = i32::from_le_bytes(p[8..12].try_into().ok()?) as f32;
            if word(p, 0)? == 1 | (850 << 32)
                && (0.1..=3600.).contains(&period)
                && (0.0..=1000.).contains(&amount)
            {
                result.heal_per_second += amount / period;
            }
        }
        if size != 12 || (code != 1000 && code != (1000 | (1 << 32))) {
            continue;
        }
        let params = args.get(arg..arg.checked_add(12)?)?;
        let value = f32::from_le_bytes(params[8..].try_into().ok()?);
        let flat = i32::from_le_bytes(params[8..].try_into().ok()?);
        if code == 1000 && word(params, 0)? == 0 && (-999..=999).contains(&flat) {
            result.poise = Some(flat as f32);
            continue;
        }
        if code == 1000
            && let index @ 7..=15 = word(params, 0)?
        {
            // VGR END VIT STR DEX INT FTH ADP ATN -> status sheet order.
            let slot = [0, 1, 2, 4, 5, 7, 8, 6, 3][index - 7];
            if (-99..=99).contains(&flat) {
                result.attributes[slot] += flat;
            }
            continue;
        }
        if !value.is_finite() || value <= 0. {
            continue;
        }
        match (code >> 32, word(params, 0)?) {
            (1, 7) => result.hp = Some(value),
            (1, 8) => result.stamina = Some(value),
            (1, 9) => result.capacity = Some(value),
            (0, 0) => result.poise = Some(value),
            _ => {}
        }
    }
    Some(result)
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
