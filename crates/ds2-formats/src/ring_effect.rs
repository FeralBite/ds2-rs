//! Narrow reader for the stat multiplier instruction in SotFS SpEffectRing.emevd.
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
        // Bank 1000, instruction 1, stat 9 (equipment capacity).
        if op[..8] != [232, 3, 0, 0, 1, 0, 0, 0] || word(op, 8)? != 12 {
            continue;
        }
        let arg = word(op, 16)?;
        let params = args.get(arg..arg.checked_add(12)?)?;
        if word(params, 0) == Some(9) {
            let factor = f32::from_le_bytes(params[8..].try_into().ok()?);
            return (factor.is_finite() && factor > 0.).then_some(factor);
        }
    }
    None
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
    data[208..216].fill(255);
    assert!(equip_load_multiplier(&data, 123).is_none());
}
