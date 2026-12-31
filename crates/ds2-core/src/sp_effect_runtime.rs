//! Temporary item effects. Time advances only on simulation ticks.
use crate::equipment::{ItemParamRecord, RingEffectModifiers, SpEffectEvaluator};
use ds2_formats::sp_effect::{HealKind, SpEffectScript};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    RejectedDuplicate,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct HealOverTimeState {
    pub rate_per_sec: f32,
    pub fractional_carry: f32,
    pub ends_when_max_hp: bool,
    total: f64,
    ticks: u64,
    delivered: i32,
}
#[derive(Debug, Clone)]
pub struct ActiveSpEffect {
    pub effect_id: u32,
    pub source_item_id: Option<u32>,
    pub target_region: u8,
    pub duplication_mode: u8,
    pub remaining_sec: f32,
    pub total_sec: f32,
    pub modifiers: RingEffectModifiers,
    pub hot: Option<HealOverTimeState>,
    additional_heals: Vec<HealOverTimeState>,
    stats: Vec<(u64, RingEffectModifiers)>,
    immunities: Vec<(u64, u8)>,
    elapsed: u64,
}
impl ActiveSpEffect {
    pub fn healing_per_second(&self) -> f32 {
        self.hot
            .iter()
            .chain(&self.additional_heals)
            .map(|h| h.rate_per_sec)
            .sum()
    }
}
#[derive(Debug, Clone, Default)]
pub struct SpEffectRuntime {
    pub active: Vec<ActiveSpEffect>,
    pub pending_status_clears: Vec<u8>,
}

// Round to the nearest tick for authored whole-frame durations, including
// values like 1.8 that have no exact binary floating point representation.
fn ticks(seconds: f32) -> u64 {
    (seconds * 60.).round().max(1.) as u64
}
fn fold(stats: &[(u64, RingEffectModifiers)]) -> RingEffectModifiers {
    stats
        .iter()
        .map(|v| v.1)
        .fold(RingEffectModifiers::default(), SpEffectEvaluator::combine)
}
impl SpEffectRuntime {
    pub fn can_apply(
        &self,
        effect_id: u32,
        item: &ItemParamRecord,
        script: &SpEffectScript,
        max_hp: i32,
    ) -> ApplyOutcome {
        self.clone()
            .apply_active_item(effect_id, item, script, max_hp)
    }
    pub fn apply_active_item(
        &mut self,
        effect_id: u32,
        item: &ItemParamRecord,
        script: &SpEffectScript,
        max_hp: i32,
    ) -> ApplyOutcome {
        if item.enchant_type() != 0 {
            return ApplyOutcome::Unsupported;
        }
        let mut duration = 0f32;
        let mut stats = Vec::new();
        for m in &script.modifiers {
            if let Some(mods) = RingEffectModifiers::from_instruction(m.instruction) {
                duration = duration.max(m.duration);
                stats.push((m.duration, mods));
            }
        }
        let mut heals = Vec::new();
        for h in &script.heals {
            let amount = match h.kind {
                HealKind::FlatHp(v) => v,
                HealKind::MaxHpPercent(v) => v * max_hp as f32 / 100.,
            };
            if !amount.is_finite() || amount <= 0. || !h.time_sec.is_finite() || h.time_sec <= 0. {
                continue;
            }
            duration = duration.max(h.time_sec);
            heals.push(HealOverTimeState {
                rate_per_sec: amount / h.time_sec,
                fractional_carry: 0.,
                ends_when_max_hp: h.ends_when_max_hp,
                total: f64::from(amount),
                ticks: ticks(h.time_sec),
                delivered: 0,
            });
        }
        for &(_, d) in &script.status_immunities {
            duration = duration.max(d)
        }
        if stats.is_empty()
            && heals.is_empty()
            && script.status_clears.is_empty()
            && script.status_immunities.is_empty()
        {
            return ApplyOutcome::Unsupported;
        }
        let total_sec = if script.infinite {
            f32::INFINITY
        } else {
            script.duration_override.unwrap_or(duration)
        };
        let target_region = item.sp_effect_target_region();
        let duplication_mode = item.sp_effect_duplication();
        if !matches!(target_region, 0 | 254) {
            let same = |e: &ActiveSpEffect| e.target_region == target_region;
            match duplication_mode {
                3 if self
                    .active
                    .iter()
                    .any(|e| same(e) || e.effect_id == effect_id) =>
                {
                    return ApplyOutcome::RejectedDuplicate;
                }
                4 if self
                    .active
                    .iter()
                    .any(|e| same(e) && e.remaining_sec > total_sec) =>
                {
                    return ApplyOutcome::RejectedDuplicate;
                }
                2 | 4 => self.active.retain(|e| !same(e)),
                _ => {}
            }
        }
        self.pending_status_clears
            .extend_from_slice(&script.status_clears);
        if stats.is_empty() && heals.is_empty() && script.status_immunities.is_empty() {
            return ApplyOutcome::Applied;
        }
        let expiry = |d: f32| ticks(if d > 0. { d.min(total_sec) } else { total_sec });
        let stats: Vec<_> = stats.into_iter().map(|(d, m)| (expiry(d), m)).collect();
        let immunities = script
            .status_immunities
            .iter()
            .map(|&(id, d)| (expiry(d), id))
            .collect();
        let mut heals = heals.into_iter();
        self.active.push(ActiveSpEffect {
            effect_id,
            source_item_id: Some(item.id),
            target_region,
            duplication_mode,
            total_sec,
            remaining_sec: total_sec,
            modifiers: fold(&stats),
            stats,
            immunities,
            hot: heals.next(),
            additional_heals: heals.collect(),
            elapsed: 0,
        });
        ApplyOutcome::Applied
    }
    pub fn is_immune(&self, status: u8) -> bool {
        self.active
            .iter()
            .any(|e| e.immunities.iter().any(|&(_, s)| s == status))
    }
    pub fn clear_temporary(&mut self) {
        self.active.clear();
        self.pending_status_clears.clear();
    }
    pub fn combined_modifiers(&self) -> RingEffectModifiers {
        self.active
            .iter()
            .map(|e| e.modifiers)
            .fold(RingEffectModifiers::default(), SpEffectEvaluator::combine)
    }
    pub fn tick_60hz(&mut self, hp: &mut i32, max_hp: i32) {
        for e in &mut self.active {
            e.elapsed += 1;
            e.remaining_sec = (e.total_sec - e.elapsed as f32 / 60.).max(0.);
            for h in e.hot.iter_mut().chain(&mut e.additional_heals) {
                // Cumulative entitlement avoids dropping a point to rounding on the final frame.
                let due = h.total * e.elapsed as f64 / h.ticks as f64;
                h.fractional_carry = due.fract() as f32;
                let whole = due.floor() as i32;
                *hp = hp.saturating_add(whole - h.delivered).min(max_hp);
                h.delivered = whole;
            }
        }
        // Check all simultaneous heals against the final HP of this frame.
        self.active.retain_mut(|e| {
            if e.elapsed >= ticks(e.total_sec) {
                return false;
            }
            let keep = |h: &HealOverTimeState| {
                e.elapsed < h.ticks && (!h.ends_when_max_hp || *hp < max_hp)
            };
            e.additional_heals.retain(keep);
            if e.hot.as_ref().is_some_and(|h| !keep(h)) {
                e.hot = e.additional_heals.pop();
            }
            e.immunities.retain(|&(end, _)| end > e.elapsed);
            let before = e.stats.len();
            e.stats.retain(|&(end, _)| end > e.elapsed);
            if before != e.stats.len() {
                e.modifiers = fold(&e.stats);
            }
            e.hot.is_some() || !e.stats.is_empty() || !e.immunities.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equipment::{PlayerLoadout, RingParamRecord};
    use ApplyOutcome::*;
    use ds2_formats::sp_effect::{SpEffectHeal, SpEffectInstruction::*, TimedStatModifier};

    fn buff(duration: f32) -> SpEffectScript {
        SpEffectScript {
            modifiers: vec![TimedStatModifier {
                duration,
                instruction: PoiseFlat(2.),
            }],
            ..Default::default()
        }
    }
    #[test]
    fn healing_precision_stacking_and_full_health() {
        let mut r = SpEffectRuntime::default();
        let mut s = SpEffectScript::default();
        let item = ItemParamRecord::default();
        let mut hp = 1;
        s.heals.push(SpEffectHeal {
            kind: HealKind::FlatHp(137.),
            time_sec: 1.8,
            ends_when_max_hp: true,
        });
        for _ in 0..2 {
            assert_eq!(r.apply_active_item(u32::MAX, &item, &s, 1000), Applied);
        }
        for _ in 0..107 {
            r.tick_60hz(&mut hp, 1000);
        }
        assert_eq!(hp, 271);
        r.tick_60hz(&mut hp, 1000);
        assert_eq!(hp, 275);
        assert!(r.active.is_empty());
        s.heals.push(SpEffectHeal {
            kind: HealKind::MaxHpPercent(50.),
            time_sec: 1.,
            ends_when_max_hp: false,
        });
        r.apply_active_item(42, &item, &s, 600);
        hp = 599;
        r.tick_60hz(&mut hp, 600);
        assert_eq!(hp, 600);
        assert!(!r.active[0].hot.as_ref().unwrap().ends_when_max_hp);
        hp = 0;
        for _ in 1..60 {
            r.tick_60hz(&mut hp, 600);
        }
        assert_eq!(hp, 295);
        assert!(r.active.is_empty());
    }
    #[test]
    fn region_rules_and_unsupported_items() {
        let mut r = SpEffectRuntime::default();
        let apply = |r: &mut SpEffectRuntime, region, mode, id, d| {
            r.apply_active_item(
                id,
                &ItemParamRecord {
                    effect_fields: [region, mode, 0],
                    ..Default::default()
                },
                &buff(d),
                100,
            )
        };
        for mode in [0, 1] {
            assert_eq!(apply(&mut r, 77, mode, 45, 3.), Applied)
        }
        assert_eq!(r.combined_modifiers().bonus_poise, 4.);
        assert_eq!(apply(&mut r, 77, 3, 46, 4.), RejectedDuplicate);
        assert_eq!(apply(&mut r, 78, 3, 45, 4.), RejectedDuplicate);
        assert_eq!(apply(&mut r, 77, 4, 46, 2.), RejectedDuplicate);
        assert_eq!(apply(&mut r, 77, 4, 46, 3.), Applied);
        assert_eq!(apply(&mut r, 77, 2, 47, 1.), Applied);
        assert_eq!(r.active.len(), 1);
        for region in [0, 254] {
            for _ in 0..2 {
                assert_eq!(apply(&mut r, region, 3, 47, 1.), Applied)
            }
        }
        assert_eq!(r.active.len(), 5);
        assert_eq!(
            r.apply_active_item(
                47,
                &ItemParamRecord {
                    flags: [1, 0, 0, 0],
                    ..Default::default()
                },
                &buff(1.),
                1
            ),
            Unsupported
        );
        assert_eq!(
            r.apply_active_item(47, &Default::default(), &Default::default(), 1),
            Unsupported
        );
        r.clear_temporary();
        assert!(r.active.is_empty());
    }
    #[test]
    fn channel_conversion_and_equipment_stacking() {
        let mut s = buff(2.);
        for evd_channel in 0..=9 {
            s.modifiers.push(TimedStatModifier {
                duration: 1.,
                instruction: DefenseFlat {
                    evd_channel,
                    amount: f32::from(evd_channel + 1),
                },
            });
        }
        for instruction in [
            AttackFlat {
                evd_channel: 2,
                amount: 7.,
            },
            AttackRate {
                evd_channel: 3,
                added_pct: 25.,
            },
            AttributeDelta { slot: 4, delta: 5 },
            MaxStaminaRate(1.25),
            OutgoingDamageRate(1.5),
            IncomingDamageRate(0.5),
            StaminaRecoveryRate(1.25),
        ] {
            s.modifiers.push(TimedStatModifier {
                duration: 1.,
                instruction,
            });
        }
        let passive = RingEffectModifiers::from_sp_effect_passive(&s, |_| None);
        assert_eq!(passive.physical_def, 1.);
        assert_eq!(passive.bonus_elemental_def, [20., 40., 30., 50.]);
        assert_eq!(passive.status_resist, [60., 70., 100., 90.]);
        assert_eq!(passive.attack[3], 7.);
        assert_eq!(passive.attack_ratio[2], 0.25);
        let mut l = PlayerLoadout::default();
        l.rings[0] = Some((
            RingParamRecord {
                item_id: 42,
                id: 42,
                weight: 0.,
                durability: 1.,
                repair_cost: 0,
                item_discovery: 0,
            },
            passive,
        ));
        let mut r = SpEffectRuntime::default();
        s.status_clears.push(200);
        s.status_immunities.push((200, 1.));
        r.apply_active_item(80, &Default::default(), &s, 500);
        assert!(r.is_immune(200));
        assert_eq!(r.pending_status_clears, [200]);
        assert_eq!(
            l.effects_with(Some(&r)),
            SpEffectEvaluator::combine(passive, passive)
        );
        assert_eq!(
            l.effective_attrs_with(Some(&r)).strength,
            l.attrs.strength + 10
        );
        assert_eq!(l.maxima_with(100, 100., Some(&r)).1, 156.25);
        assert_eq!(
            l.defense_and_load_with(Some(&r)).0.elemental_def,
            [40., 80., 60., 100.]
        );
        assert!(
            l.defense_and_load_with(Some(&r)).1.stamina_regen_per_sec
                > l.defense_and_load().1.stamina_regen_per_sec
        );
        let mut hp = 5;
        for _ in 0..60 {
            r.tick_60hz(&mut hp, 500)
        }
        assert!(!r.is_immune(200));
        assert_eq!(l.effects_with(Some(&r)).bonus_poise, 4.);
        assert_eq!(l.effective_attrs_with(Some(&r)), l.effective_attrs());
        for _ in 0..60 {
            r.tick_60hz(&mut hp, 500)
        }
        assert_eq!(l.effects_with(Some(&r)), l.effects());
    }
}

#[cfg(test)]
mod decoding {
    use super::*;
    use ds2_formats::sp_effect::*;

    fn evd(id: u32, bank: u32, op: u32, args: &[u8], copies: &[[u64; 4]]) -> Vec<u8> {
        let start = 224 + copies.len() * 32;
        let mut b = vec![0; start];
        b[..8].copy_from_slice(b"EVD\0\0\xff\0\0");
        for (at, value) in [
            (16, 1u64),
            (24, 144),
            (32, 1),
            (40, 192),
            (64, copies.len() as u64),
            (72, 224),
            (112, args.len() as u64),
            (120, start as u64),
            (144, id.into()),
            (152, 1),
            (168, copies.len() as u64),
            (192, u64::from(bank) | (u64::from(op) << 32)),
            (200, args.len() as u64),
        ] {
            b[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        for (i, v) in copies.iter().flatten().enumerate() {
            b[224 + i * 8..232 + i * 8].copy_from_slice(&v.to_le_bytes());
        }
        b.extend(args);
        b
    }
    #[test]
    fn subroutine_reorders_bytes_and_checks_ranges() {
        let sub = evd(
            73,
            101050,
            1,
            &[0; 12],
            &[[0, 0, 4, 4], [0, 4, 0, 4], [0, 8, 8, 1]],
        );
        let mut payload = Vec::new();
        for x in [1, 73, 2f32.to_bits(), 25f32.to_bits(), 1] {
            payload.extend(x.to_le_bytes())
        }
        let main = evd(u32::MAX, 100050, 0, &payload, &[]);
        let script = decode_sp_effect(&main, Some(&sub), u32::MAX).unwrap();
        assert_eq!(
            script.heals,
            [SpEffectHeal {
                kind: HealKind::MaxHpPercent(25.),
                time_sec: 2.,
                ends_when_max_hp: true
            }]
        );
        assert_eq!(decode_all_sp_effects(&main, Some(&sub))[&u32::MAX], script);
        assert!(
            decode_sp_effect(&main, None, u32::MAX)
                .unwrap()
                .heals
                .is_empty()
        );
        for offset in [224, 232, 240, 248] {
            let mut broken = sub.clone();
            broken[offset..offset + 8].fill(255);
            assert!(decode_sp_effect(&main, Some(&broken), u32::MAX).is_none());
        }
        for len in 0..main.len() {
            assert!(decode_all_sp_effects(&main[..len], Some(&sub)).is_empty());
        }
    }
    #[test]
    fn timed_opcodes_preserve_units_and_reject_unsupported_scripts() {
        let decode = |bank, op, args: &[u8]| {
            decode_sp_effect(&evd(77, bank, op, args, &[]), None, 77).unwrap()
        };
        let mut args = [0; 12];
        args[0] = 10;
        args[4..8].copy_from_slice(&7f32.to_le_bytes());
        args[8..].copy_from_slice(&(-4i32).to_le_bytes());
        let m = decode(1000, 0, &args).modifiers[0];
        assert_eq!(m.duration, 7.);
        assert_eq!(
            m.instruction,
            SpEffectInstruction::AttributeDelta { slot: 4, delta: -4 }
        );
        args[8..].copy_from_slice(&[2, 0, 15, 0]);
        let s = decode(100090, 5, &args[4..]);
        assert_eq!(s.modifiers[0].duration, 7.);
        assert_eq!(
            RingEffectModifiers::from_sp_effect_passive(&s, |_| None).bonus_elemental_def,
            [0., 0., -150., 0.]
        );
        let script = decode(100120, 9, &[]);
        assert!(
            script
                .unsupported_tags
                .contains(SpEffectUnsupportedMask::PROJECTILE)
        );
        assert_eq!(
            SpEffectRuntime::default().apply_active_item(77, &Default::default(), &script, 100),
            ApplyOutcome::Unsupported
        );
    }
}
