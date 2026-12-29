//! Bounds-checked SotFS special effect scripts. Channels and amounts retain EVD units.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpEffectInstruction {
    MaxHpRate(f32),
    MaxStaminaRate(f32),
    EquipLoadRate(f32),
    StaminaRecoveryRate(f32),
    PoiseFlat(f32),
    AttributeDelta { slot: usize, delta: i32 },
    AttackFlat { evd_channel: u16, amount: f32 },
    AttackRate { evd_channel: u16, added_pct: f32 },
    DefenseFlat { evd_channel: u16, amount: f32 },
    OutgoingDamageRate(f32),
    IncomingDamageRate(f32),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedStatModifier {
    pub duration: f32,
    pub instruction: SpEffectInstruction,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HealKind {
    FlatHp(f32),
    MaxHpPercent(f32),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpEffectHeal {
    pub kind: HealKind,
    pub time_sec: f32,
    pub ends_when_max_hp: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpEffectUnsupportedMask(u8);
impl SpEffectUnsupportedMask {
    pub const PROJECTILE: Self = Self(1);
    pub const WARP: Self = Self(2);
    pub const SOUL: Self = Self(4);
    pub const WEAPON_VFX: Self = Self(8);
    pub const SPELL_RESTORE: Self = Self(16);
    pub fn contains(self, tag: Self) -> bool {
        self.0 & tag.0 == tag.0
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpEffectScript {
    pub duration_override: Option<f32>,
    pub infinite: bool,
    pub modifiers: Vec<TimedStatModifier>,
    pub heals: Vec<SpEffectHeal>,
    pub status_clears: Vec<u8>,
    pub status_immunities: Vec<(u8, f32)>,
    pub periodic_damage: Option<(u32, f32)>,
    pub unsupported_tags: SpEffectUnsupportedMask,
}
fn word(bytes: &[u8], offset: usize) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
    .ok()
}

fn section<'a>(data: &'a [u8], header: &[u8], offset: usize, stride: usize) -> Option<&'a [u8]> {
    let count = word(header, offset)?;
    let start = word(header, offset + 8)?;
    data.get(start..start.checked_add(count.checked_mul(stride)?)?)
}

fn int(p: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(p[i..i + 4].try_into().unwrap())
}
fn float(p: &[u8], i: usize) -> f32 {
    f32::from_bits(int(p, i))
}
struct Evd<'a> {
    events: BTreeMap<u32, &'a [u8]>,
    ops: &'a [u8],
    copies: &'a [u8],
    args: &'a [u8],
}
impl<'a> Evd<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if !data.starts_with(b"EVD\0\0\xff\0\0") {
            return None;
        }
        let events = section(data, data, 16, 48)?
            .as_chunks::<48>()
            .0
            .iter()
            .filter_map(|e| Some((u32::try_from(word(e, 0)?).ok()?, e.as_slice())))
            .collect();
        // Retail stores parameter replacements after the packed argument section.
        let copies = section(data, data, if word(data, 80)? != 0 { 80 } else { 64 }, 32)?;
        Some(Self {
            events,
            ops: section(data, data, 32, 32)?,
            copies,
            args: section(data, data, 112, 1)?,
        })
    }
    fn decode(
        &self,
        event: &[u8],
        subs: Option<&Self>,
        payload: Option<&[u8]>,
        script: &mut SpEffectScript,
        passive_payload: bool,
    ) -> Option<()> {
        let ops = section(self.ops, event, 8, 32)?;
        let copies = if word(event, 24)? == 0 {
            &[][..]
        } else {
            section(self.copies, event, 24, 32)?
        };
        for c in copies.as_chunks::<32>().0 {
            if word(c, 0)? >= ops.len() / 32 {
                return None;
            }
        }
        for (idx, op) in ops.as_chunks::<32>().0.iter().enumerate() {
            let (bank, code) = (int(op, 0), int(op, 4));
            let raw = if word(op, 8)? == 0 {
                &[][..]
            } else {
                section(self.args, op, 8, 1)?
            };
            let mut p = std::borrow::Cow::Borrowed(raw);
            if let Some(src) = payload {
                for c in copies
                    .as_chunks::<32>()
                    .0
                    .iter()
                    .filter(|c| word(*c, 0) == Some(idx))
                {
                    let (dst, from, len) = (word(c, 8)?, word(c, 16)?, word(c, 24)?);
                    p.to_mut()
                        .get_mut(dst..dst.checked_add(len)?)?
                        .copy_from_slice(src.get(from..from.checked_add(len)?)?);
                }
            }
            if matches!(bank, 100050 | 100070) && code == 0 && p.len() >= 8 && int(&p, 0) == 1 {
                if let Some(subs) = subs
                    && let Some(target) = subs.events.get(&int(&p, 4))
                {
                    subs.decode(target, None, Some(&p[8..]), script, false)?;
                } else if passive_payload && bank == 100050 && p.len() == 20 && p[10..12] == [0, 0]
                {
                    // The two-argument passive API only has the caller's flat recovery payload.
                    script.read(101050, 0, &p[8..]);
                }
            } else {
                script.read(bank, code, &p)
            }
        }
        Some(())
    }
    fn script(&self, event: &[u8], subs: Option<&Self>) -> Option<SpEffectScript> {
        let mut s = SpEffectScript::default();
        self.decode(event, subs, None, &mut s, false)?;
        Some(s)
    }
}
pub(crate) fn decode_passive(data: &[u8], id: u32) -> Option<SpEffectScript> {
    let evd = Evd::parse(data)?;
    let mut script = SpEffectScript::default();
    evd.decode(evd.events.get(&id)?, None, None, &mut script, true)?;
    Some(script)
}
pub fn decode_sp_effect(
    evd_bytes: &[u8],
    must_sub_bytes: Option<&[u8]>,
    event_id: u32,
) -> Option<SpEffectScript> {
    let evd = Evd::parse(evd_bytes)?;
    evd.script(
        evd.events.get(&event_id)?,
        must_sub_bytes.and_then(Evd::parse).as_ref(),
    )
}
pub fn decode_all_sp_effects(
    evd_bytes: &[u8],
    must_sub_bytes: Option<&[u8]>,
) -> BTreeMap<u32, SpEffectScript> {
    let Some(evd) = Evd::parse(evd_bytes) else {
        return BTreeMap::new();
    };
    let subs = must_sub_bytes.and_then(Evd::parse);
    evd.events
        .iter()
        .filter_map(|(&id, e)| Some((id, evd.script(e, subs.as_ref())?)))
        .collect()
}
impl SpEffectScript {
    fn read(&mut self, bank: u32, code: u32, p: &[u8]) {
        use SpEffectInstruction::*;
        use SpEffectUnsupportedMask as Mask;
        let mut push = |duration: f32, instruction| {
            if duration.is_finite() && duration >= 0. {
                self.modifiers.push(TimedStatModifier {
                    duration,
                    instruction,
                })
            }
        };
        match (bank, code, p.len()) {
            (1000, 0, 12) => {
                let delta = int(p, 8) as i32;
                let instr = match p[0] {
                    0 => PoiseFlat(delta as f32),
                    s @ 7..=15 => AttributeDelta {
                        slot: [0, 1, 2, 4, 5, 7, 8, 6, 3][usize::from(s - 7)],
                        delta,
                    },
                    _ => return,
                };
                push(float(p, 4), instr)
            }
            (1000, 1, 12) => {
                let r = float(p, 8);
                if !r.is_finite() || r <= 0. {
                    return;
                }
                push(
                    float(p, 4),
                    match p[0] {
                        7 => MaxHpRate(r),
                        8 => MaxStaminaRate(r),
                        9 => EquipLoadRate(r),
                        25 | 58 => OutgoingDamageRate(r),
                        26 | 59 => IncomingDamageRate(r),
                        _ => return,
                    },
                )
            }
            (100090, 1, 8) if float(p, 4).is_finite() && float(p, 4) > 0. => {
                push(float(p, 0), StaminaRecoveryRate(float(p, 4)))
            }
            (100080, 1, 12) if float(p, 8).is_finite() => push(
                float(p, 0),
                AttackRate {
                    evd_channel: int(p, 4) as u16,
                    added_pct: float(p, 8),
                },
            ),
            (100090, 2 | 4 | 5, 8) => {
                let evd_channel = u16::from_le_bytes([p[4], p[5]]);
                let amount = f32::from(i16::from_le_bytes([p[6], p[7]]));
                push(
                    float(p, 0),
                    if code == 2 {
                        AttackFlat {
                            evd_channel,
                            amount,
                        }
                    } else {
                        DefenseFlat {
                            evd_channel,
                            amount: if code == 5 { -amount } else { amount },
                        }
                    },
                )
            }
            (100170, 0, 12)
                if float(p, 4) > 0. && float(p, 4).is_finite() && float(p, 8) == -1. =>
            {
                self.periodic_damage = Some((int(p, 0), float(p, 4)))
            }
            (100700, 2, _) => self.infinite = true,
            (100700, 4, 4) if float(p, 0).is_finite() && float(p, 0) >= 0. => {
                self.duration_override = Some(float(p, 0))
            }
            (101050, 0 | 1, 12) => {
                let time_sec = float(p, 4);
                let amount = if code == 0 {
                    int(p, 0) as f32
                } else {
                    float(p, 0)
                };
                if time_sec > 0. && time_sec.is_finite() && amount > 0. && amount.is_finite() {
                    self.heals.push(SpEffectHeal {
                        kind: if code == 0 {
                            HealKind::FlatHp(amount)
                        } else {
                            HealKind::MaxHpPercent(amount)
                        },
                        time_sec,
                        ends_when_max_hp: p[8] != 0,
                    })
                }
            }
            (101070, 0, 8) if float(p, 4).is_finite() && float(p, 4) >= 0. => {
                self.status_immunities.push((p[0], float(p, 4)))
            }
            (101070, 1, 4) => self.status_clears.push(p[0]),
            _ => {
                self.unsupported_tags.0 |= match (bank, code) {
                    (100120, _) => Mask::PROJECTILE,
                    (100130, 0) => Mask::WARP,
                    (100130, 1) | (101130, _) => Mask::SOUL,
                    (100130, 4) => Mask::WEAPON_VFX,
                    (100060, _) => Mask::SPELL_RESTORE,
                    _ => return,
                }
                .0
            }
        }
    }
}
