//! Shield contacts and paired attacks. All intervals are zero-based 60 Hz ticks.
use crate::{
    ActionState, CharacterStateMachine, Combatant, DamagePacket, HitOutcome,
    ai::{AiState, EnemyAiStateMachine},
    combat::resolve_absorbed,
    resolve_hit,
};
use glam::Vec3;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ShieldSpec {
    pub physical_percent: f32,
    pub elemental_percent: f32,
    pub stability: f32,
    pub arc_degrees: f32,
    pub weapon_parry_clip: Option<i32>,
    pub startup: u32,
    pub active: u32,
    pub recovery: u32,
    pub stamina_cost: f32,
}
impl Default for ShieldSpec {
    fn default() -> Self {
        Self {
            physical_percent: 85.,
            elemental_percent: 50.,
            stability: 50.,
            arc_degrees: 140.,
            weapon_parry_clip: None,
            startup: 12,
            active: 12,
            recovery: 66,
            stamina_cost: 20.,
        }
    }
}
#[derive(Debug, PartialEq)]
pub enum ContactResult {
    Normal(HitOutcome),
    Blocked(HitOutcome),
    GuardBroken(HitOutcome),
    Parried,
}
pub fn free(state: ActionState) -> bool {
    matches!(state, ActionState::Idle | ActionState::Locomotion)
}
impl ShieldSpec {
    pub fn parry(self, fsm: &mut CharacterStateMachine, stamina: &mut f32) -> bool {
        if !free(fsm.state()) || *stamina < self.stamina_cost {
            return false;
        }
        *fsm = CharacterStateMachine::for_playback(ActionState::Parry {
            frame: 0,
            weapon_clip: self.weapon_parry_clip,
            startup: self.startup,
            active: self.active,
            recovery: self.recovery,
        });
        if self.weapon_parry_clip.is_none() {
            fsm.set_windows(crate::state_machine::CancelFrames {
                combo: 50,
                dodge: 60,
                movement: 66,
            });
        }
        *stamina -= self.stamina_cost.max(0.);
        true
    }
    pub fn intercept(
        self,
        defender: &mut Combatant,
        enemy: &mut EnemyAiStateMachine,
        blocking: bool,
        facing_dot: f32,
        packet: DamagePacket,
        base_stamina_damage: f32,
    ) -> ContactResult {
        let state = defender.fsm.state();
        if defender.hp > 0 && facing_dot >= (self.arc_degrees.to_radians() * 0.5).cos() {
            if defender.fsm.parry_active() {
                enemy.state = AiState::Parried;
                enemy.frame = 0;
                enemy.running = false;
                return ContactResult::Parried;
            }
            if blocking && (free(state) || matches!(state, ActionState::GuardRecoil { .. })) {
                let ratio = |v: f32| v.clamp(0., 100.) / 100.;
                // A guard break can drain the remaining bar, but must not
                // erase debt from the preceding swing or roll.
                if defender.stamina > 0. {
                    defender.stamina = (defender.stamina
                        - base_stamina_damage.max(0.) * (1. - ratio(self.stability)))
                    .max(0.);
                }
                let outcome = resolve_absorbed(
                    defender,
                    &DamagePacket {
                        poise_damage: 0.,
                        ..packet
                    },
                    ratio(self.physical_percent),
                    ratio(self.elemental_percent),
                );
                let broken = defender.stamina <= 0.;
                if defender.hp > 0 {
                    defender.fsm = CharacterStateMachine::for_playback(if broken {
                        ActionState::GuardBroken { frame: 0 }
                    } else {
                        ActionState::GuardRecoil { frame: 0 }
                    });
                }
                return if broken {
                    ContactResult::GuardBroken(outcome)
                } else {
                    ContactResult::Blocked(outcome)
                };
            }
        }
        ContactResult::Normal(resolve_hit(defender, &packet))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CriticalKind {
    Backstab,
    Riposte,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CriticalSpec {
    pub kind: CriticalKind,
    pub reach: f32,
    pub cone_degrees: f32,
    pub confirm: u32,
    pub duration: u32,
    pub impact: u32,
    pub multiplier: f32,
    pub iframes: u32,
}
// c0001 365, FistAttack1HandCatch_R_Hit. Peak extension at ticks 10–12.
pub const GRAB_END: u32 = 16;
impl CriticalKind {
    pub fn spec(self) -> CriticalSpec {
        let back = self == Self::Backstab;
        CriticalSpec {
            kind: self,
            reach: if back { 2. } else { 2.2 },
            cone_degrees: if back { 140. } else { 160. },
            confirm: if back { 10 } else { 0 },
            duration: 240,
            impact: if back { 58 } else { 108 },
            multiplier: if back { 2.4 } else { 2.8 },
            iframes: 240,
        }
    }
}
impl CriticalSpec {
    /// The offset points from victim to attacker.
    pub fn eligible(
        self,
        state: AiState,
        mut offset: Vec3,
        victim_yaw: f32,
        attacker_yaw: f32,
    ) -> bool {
        if matches!(
            state,
            AiState::Dead | AiState::Victim(_) | AiState::GettingUp(..)
        ) || offset.y.abs()
            > if self.kind == CriticalKind::Backstab {
                0.9
            } else {
                1.0
            }
            || offset.with_y(0.).length() > self.reach
        {
            return false;
        }
        offset.y = 0.;
        let dir = offset.normalize_or_zero();
        let forward = |yaw: f32| Vec3::new(yaw.sin(), 0., yaw.cos());
        let dot = forward(victim_yaw).dot(dir);
        let threshold = (self.cone_degrees.to_radians() * 0.5).cos();
        forward(attacker_yaw).dot(-dir) > 0.
            && match self.kind {
                CriticalKind::Backstab => dot <= -threshold,
                CriticalKind::Riposte => {
                    (state == AiState::Parried && dot >= -0.001)
                        || (state == AiState::GuardBroken && dot >= threshold)
                }
            }
    }
    /// First press starts an interruptible grab. Only claim the target after
    /// rechecking the live geometry at the confirmation tick.
    pub fn try_start(
        self,
        player: &mut CharacterStateMachine,
        enemy: &mut EnemyAiStateMachine,
        offset: Vec3,
        victim_yaw: f32,
        attacker_yaw: f32,
    ) -> bool {
        let confirming = self.kind == CriticalKind::Backstab
            && matches!(player.state(), ActionState::BackstabAttempt { frame, confirm } if (confirm..=GRAB_END).contains(&frame));
        let follow_up = self.kind == CriticalKind::Riposte
            && matches!(
                player.state(),
                ActionState::Parry {
                    weapon_clip: None,
                    frame: 50..,
                    ..
                }
            );
        if !free(player.state()) && !confirming && !follow_up {
            return false;
        }
        if !self.eligible(enemy.state, offset, victim_yaw, attacker_yaw) {
            return false;
        }
        if self.confirm > 0 && !confirming {
            return player
                .transition(ActionState::BackstabAttempt {
                    frame: 0,
                    confirm: self.confirm,
                })
                .is_ok();
        }

        *player = CharacterStateMachine::for_playback(ActionState::Critical {
            frame: 0,
            kind: self.kind,
            duration: self.duration,
            iframes: self.iframes,
        });
        enemy.state = AiState::Victim(self.kind);
        enemy.running = false;
        enemy.frame = 0;
        true
    }
    pub fn strike(
        self,
        frame: u32,
        target: &mut Combatant,
        mut packet: DamagePacket,
    ) -> Option<HitOutcome> {
        if frame != self.impact {
            return None;
        }
        packet.motion_multiplier *= self.multiplier;
        Some(resolve_hit(target, &packet))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;
    fn fighter() -> Combatant {
        Combatant::new(
            500,
            100.,
            crate::DefenseProfile {
                physical_def: 0.,
                ..Default::default()
            },
        )
    }
    fn swing() -> EnemyAiStateMachine {
        EnemyAiStateMachine {
            state: AiState::Attack,
            ..Default::default()
        }
    }
    fn packet() -> DamagePacket {
        DamagePacket::simple_physical(100., 60.)
    }
    #[test]
    fn shield_arc_stability_and_guard_break() {
        let spec = ShieldSpec {
            physical_percent: 75.,
            stability: 60.,
            ..Default::default()
        };
        for (dot, stamina, hp, left) in [
            (1., 100., 475, 80.),
            (-1., 100., 400, 100.),
            (1., 19., 475, 0.),
            (1., -8., 475, -8.),
        ] {
            let mut p = fighter();
            p.stamina = stamina;
            let result = spec.intercept(&mut p, &mut swing(), true, dot, packet(), 50.);
            assert_eq!((p.hp, p.stamina), (hp, left));
            if left <= 0. {
                assert!(matches!(result, ContactResult::GuardBroken(_)));
                assert_eq!(p.fsm.state(), ActionState::GuardBroken { frame: 0 });
                for _ in 0..100 {
                    p.fsm.tick_frame();
                }
                assert_eq!(p.fsm.state(), ActionState::Idle);
            } else if dot > 0. {
                assert!(matches!(result, ContactResult::Blocked(_)));
                assert_eq!(p.fsm.state(), ActionState::GuardRecoil { frame: 0 });
            } else {
                assert!(matches!(p.fsm.state(), ActionState::Stagger { .. }));
            }
        }
    }
    #[test]
    fn active_parry_only_intercepts_frontal_hits() {
        let spec = ShieldSpec::default();
        for (frame, dot, success) in [
            (11, 1., false),
            (12, 1., true),
            (23, 1., true),
            (24, 1., false),
            (12, -1., false),
        ] {
            let mut p = fighter();
            let mut enemy = swing();
            assert!(spec.parry(&mut p.fsm, &mut p.stamina));
            for _ in 0..frame {
                p.fsm.tick_frame();
            }
            let hit = spec.intercept(&mut p, &mut enemy, true, dot, packet(), 60.);
            assert_eq!(hit == ContactResult::Parried, success);
            assert_eq!(p.stamina, 80.);
            if success {
                assert_eq!((p.hp, p.poise), (500, 40.));
                for _ in 0..168 {
                    assert_eq!(enemy.state, AiState::Parried);
                    enemy.tick(ActionState::Idle, 1., 1., 0.);
                }
                assert_eq!(enemy.state, AiState::Chase);
            } else {
                assert_eq!(p.hp, 400);
                assert_eq!(enemy.state, AiState::Attack);
            }
        }
    }
    #[test]
    fn frontal_riposte_protects_attacker_and_hits_once() {
        let spec = CriticalKind::Riposte.spec();
        let mut ai = swing();
        let mut attacker = fighter();
        let mut victim = fighter();
        assert!(!spec.try_start(&mut attacker.fsm, &mut ai, Vec3::Z, 0., PI));
        ai.state = AiState::Parried;
        assert!(!spec.try_start(&mut attacker.fsm, &mut ai, -Vec3::Z, 0., 0.));
        assert!(spec.try_start(&mut attacker.fsm, &mut ai, Vec3::Z, 0., PI));
        assert_eq!(ai.state, AiState::Victim(CriticalKind::Riposte));
        for frame in 0..spec.duration {
            assert_eq!(
                resolve_hit(&mut attacker, &packet()),
                HitOutcome::EvadedByIframes
            );
            assert_eq!(
                spec.strike(frame, &mut victim, packet()).is_some(),
                frame == spec.impact
            );
            attacker.fsm.tick_frame();
        }
        assert_eq!(victim.hp, 220);
        assert!(!attacker.fsm.is_invulnerable());
    }
    #[test]
    fn surviving_riposte_protects_until_standing() {
        let spec = CriticalKind::Riposte.spec();
        let mut ai = swing();
        ai.state = AiState::Parried;
        let mut player = CharacterStateMachine::new();
        assert!(spec.try_start(&mut player, &mut ai, Vec3::Z, 0., std::f32::consts::PI));
        let mut victim = fighter();
        spec.strike(spec.impact, &mut victim, packet()).unwrap();
        assert!(victim.hp > 0);
        ai.finish_victim(120);
        for _ in 0..120 {
            assert!(ai.protected());
            assert!(
                !CriticalKind::Backstab
                    .spec()
                    .eligible(ai.state, -Vec3::Z, 0., 0.)
            );
            ai.tick(ActionState::Idle, 1., 1., 0.);
        }
        assert!(!ai.protected());
        assert_eq!(ai.state, AiState::Chase);
    }
    #[test]
    fn backstab_rechecks_at_confirm_without_locking_early() {
        let spec = CriticalKind::Backstab.spec();
        for (offset, success) in [(-Vec3::Z, true), (-2.1 * Vec3::Z, false), (Vec3::X, false)] {
            let mut ai = swing();
            let mut player = CharacterStateMachine::new();
            assert!(spec.try_start(&mut player, &mut ai, -Vec3::Z, 0., 0.));
            for _ in 0..spec.confirm {
                assert!(!spec.try_start(&mut player, &mut ai, -Vec3::Z, 0., 0.));
                assert_eq!(ai.state, AiState::Attack);
                assert!(!player.is_invulnerable());
                player.tick_frame();
            }
            assert_eq!(
                spec.try_start(&mut player, &mut ai, offset, 0., 0.),
                success
            );
            assert_eq!(player.is_invulnerable(), success);
            if success {
                assert_eq!(ai.state, AiState::Victim(CriticalKind::Backstab));
            } else {
                assert_eq!(ai.state, AiState::Attack);
                assert!(matches!(
                    player.state(),
                    ActionState::BackstabAttempt { .. }
                ));
                for _ in spec.confirm..90 {
                    player.tick_frame();
                }
                assert_eq!(player.state(), ActionState::Idle);
            }
        }
    }
}
