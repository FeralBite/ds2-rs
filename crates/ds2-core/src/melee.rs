//! Fixed-step melee queries in world metres.
use crate::{Combatant, DamagePacket, HitOutcome, SweetSpotZone, resolve_hit};
use glam::Vec3;
use rapier3d::{
    math::{Pose, Vector},
    parry::{query::details::closest_points_segment_segment_with_locations, shape::Segment},
};
use std::collections::HashSet;

pub type ActorId = usize;
#[derive(Clone, Copy, Debug)]
pub struct Sweep {
    pub start: [Vec3; 2],
    pub end: [Vec3; 2],
    pub radius: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Contact {
    pub time: f32,
    pub along: f32,
}

impl Contact {
    pub fn zone(self) -> SweetSpotZone {
        if self.along < 0.25 {
            SweetSpotZone::LateSourSpot
        } else {
            SweetSpotZone::SweetSpot
        }
    }
}

impl Sweep {
    /// Short capsule centered on the palm. The radius approximates a closed fist.
    pub fn fist([from, to]: [glam::Mat4; 2]) -> Self {
        let palm = |m: glam::Mat4| [-0.02, 0.02].map(|y| m.transform_point3(Vec3::Y * y));
        Self {
            start: palm(from),
            end: palm(to),
            radius: 0.09,
        }
    }

    fn at(self, t: f32) -> Segment {
        let point = |i: usize| Vector::from_array(self.start[i].lerp(self.end[i], t).to_array());
        Segment::new(point(0), point(1))
    }
    fn max_speed(self, dir: Vector) -> f32 {
        let speed =
            |i: usize| Vector::from_array((self.end[i] - self.start[i]).to_array()).dot(dir);
        speed(0).max(speed(1))
    }
    /// Advance to the earliest possible closure of the current separating plane.
    /// A segment's projected speed is bounded by its fastest endpoint.
    pub fn contact(self, target: Self) -> Option<Contact> {
        let mut time = 0.;
        for _ in 0..64 {
            let a = self.at(time);
            let b = target.at(time);
            let (u, v) = closest_points_segment_segment_with_locations(&Pose::IDENTITY, &a, &b);
            let delta = b.point_at(&v) - a.point_at(&u);
            let gap = delta.length() - self.radius - target.radius;
            if gap <= 0.0001 {
                return Some(Contact {
                    time,
                    along: u.barycentric_coordinates()[1],
                });
            }
            let normal = delta.normalize();
            let closing = self.max_speed(normal) + target.max_speed(-normal);
            if closing <= 0. {
                return None;
            }
            time += gap / closing;
            if time > 1. {
                return None;
            }
        }
        None
    }
}

#[derive(Default)]
pub struct SwingHits {
    instance: u64,
    hit: HashSet<ActorId>,
}
impl SwingHits {
    /// Only a successful hit consumes the target for this attack.
    pub fn strike(
        &mut self,
        instance: u64,
        id: ActorId,
        target: &mut Combatant,
        packet: &DamagePacket,
    ) -> Option<HitOutcome> {
        if self.instance != instance {
            self.hit.clear();
            self.instance = instance;
        }
        if self.hit.contains(&id) {
            return None;
        }
        let result = resolve_hit(target, packet);
        if matches!(result, HitOutcome::Hit { .. }) {
            self.hit.insert(id);
        }
        Some(result)
    }
}

#[derive(Clone, Copy)]
pub struct Target {
    pub id: ActorId,
    pub chest: Vec3,
    pub alive: bool,
}
#[derive(Default)]
pub struct LockOn(pub Option<ActorId>);
impl LockOn {
    pub fn retain(&mut self, player: Vec3, targets: &[Target]) {
        self.0 = self.0.filter(|id| {
            targets
                .iter()
                .any(|t| t.id == *id && t.alive && t.chest.distance(player) <= 20.)
        });
    }

    /// A zero direction toggles. Otherwise cycle in camera-relative horizontal order.
    pub fn select(
        &mut self,
        player: Vec3,
        eye: Vec3,
        forward: Vec3,
        targets: &[Target],
        direction: i8,
    ) {
        if direction == 0 && self.0.take().is_some() {
            return;
        }
        if direction != 0 && self.0.is_none() {
            return;
        }
        let right = Vec3::Y.cross(forward).normalize_or_zero();
        let mut candidates = Vec::new();
        for t in targets.iter().filter(|t| t.alive) {
            let distance = t.chest.distance(player);
            let view = (t.chest - eye).normalize_or_zero();
            let alignment = view.dot(forward);
            if distance <= 16. && alignment >= 0.707 || Some(t.id) == self.0 {
                candidates.push((
                    t.id,
                    view.dot(right).atan2(alignment),
                    alignment - distance * 0.0125,
                ));
            }
        }
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        if let Some(current) = self.0 {
            if let Some(i) = candidates.iter().position(|c| c.0 == current) {
                let n = candidates.len();
                self.0 = Some(
                    candidates[if direction > 0 {
                        (i + 1) % n
                    } else {
                        (i + n - 1) % n
                    }]
                    .0,
                );
            }
        } else {
            self.0 = candidates
                .into_iter()
                .max_by(|a, b| a.2.total_cmp(&b.2))
                .map(|c| c.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActionState, DefenseProfile};
    #[test]
    fn moving_capsules_cross_between_ticks() {
        let blade = Sweep {
            start: [-Vec3::Z, Vec3::X - Vec3::Z],
            end: [Vec3::Z, Vec3::X + Vec3::Z],
            radius: 0.05,
        };
        for (x, zone) in [
            (0.1, SweetSpotZone::LateSourSpot),
            (0.8, SweetSpotZone::SweetSpot),
        ] {
            let p = Vec3::X * x;
            let target = Sweep {
                start: [p - Vec3::Y + Vec3::Z, p + Vec3::Y + Vec3::Z],
                end: [p - Vec3::Y, p + Vec3::Y],
                radius: 0.15,
            };
            let hit = blade.contact(target).unwrap();
            assert!((hit.time - 0.6).abs() < 1e-5);
            assert_eq!(hit.zone(), zone);
        }
        assert!(
            blade
                .contact(Sweep {
                    start: [Vec3::X * 2.; 2],
                    end: [Vec3::X * 2.; 2],
                    radius: 0.2
                })
                .is_none()
        );
        assert_eq!(blade.contact(blade).unwrap().time, 0.);
    }
    #[test]
    fn followup_can_stagger_and_kill() {
        let mut hits = SwingHits::default();
        let mut enemy = Combatant::new(250, 100., DefenseProfile::default());
        let packet = DamagePacket::simple_physical(111., 21.);
        for id in 1..=3 {
            assert!(matches!(
                hits.strike(id, 0, &mut enemy, &packet),
                Some(HitOutcome::Hit { .. })
            ));
            assert_eq!(hits.strike(id, 0, &mut enemy, &packet), None);
            if id == 2 {
                assert!(matches!(enemy.fsm.state(), ActionState::Stagger { .. }));
            }
        }
        assert_eq!(enemy.fsm.state(), ActionState::Dead);
    }
    #[test]
    fn acquire_cycle_release() {
        let mut targets =
            [Vec3::Z * 6., Vec3::new(2., 0., 6.), -Vec3::Z, Vec3::Z * 17.].map(|chest| Target {
                id: 0,
                chest,
                alive: true,
            });
        for (i, t) in targets.iter_mut().enumerate() {
            t.id = i
        }
        let mut lock = LockOn::default();
        for (d, id) in [(0, 0), (1, 1), (-1, 0)] {
            lock.select(Vec3::ZERO, Vec3::ZERO, Vec3::Z, &targets, d);
            assert_eq!(lock.0, Some(id));
        }
        targets[0].alive = false;
        lock.retain(Vec3::ZERO, &targets);
        assert_eq!(lock.0, None);
        lock.select(Vec3::ZERO, Vec3::ZERO, Vec3::Z, &targets, 0);
        assert_eq!(lock.0, Some(1));
        lock.retain(-Vec3::Z * 15., &targets);
        assert_eq!(lock.0, None);
    }
}
