//! Authored seconds. Windows are half open, edge events use (previous, now].
use ds2_formats::timeact::{ClipTracks, TimeActBank, TimeActTimeline};
use std::{collections::HashMap, sync::Arc};

pub type Timelines = Arc<HashMap<i32, ActionTimeline>>;
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub start: f32,
    pub end: f32,
}
impl Window {
    pub fn contains(self, t: f32) -> bool {
        self.start <= t && t < self.end
    }
    pub fn ticks(self) -> (u32, u32) {
        (tick(self.start), tick(self.end))
    }
}
fn tick(t: f32) -> u32 {
    (t * 60. - 0.0001).ceil() as u32
}
pub type IFrameWindow = Window;
pub type ParryWindow = Window;
#[derive(Debug, Clone, Copy)]
pub struct HitboxWindow {
    pub time: Window,
    /// First little-endian argument to AttackCtrl. Keep the complete selector
    /// even when the current weapon model has no matching dummy metadata.
    pub selector: u32,
}
impl HitboxWindow {
    /// Paired swings use selectors 0..4 on the primary hand and 5..9 on the other.
    /// Mirrored single-hand animations inherit their hand from the controller.
    pub fn hand_slot(&self, mirrored: bool, dual: bool) -> (usize, u32) {
        if dual && (5..10).contains(&self.selector) {
            (1, self.selector - 5)
        } else {
            (usize::from(mirrored), self.selector)
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub struct HyperArmorWindow {
    pub time: Window,
    pub multiplier: f32,
}
#[derive(Debug, Clone, Copy)]
pub struct SwapTriggerTime(pub f32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelKind {
    Combo(usize),
    Roll,
    Guard,
    Move,
}
#[derive(Debug, Clone, Copy)]
pub struct CancelWindow {
    pub kind: CancelKind,
    pub time: Window,
}
#[derive(Clone, Copy, Debug)]
pub enum TimeActEvent {
    ItemConsumeCommit { trigger_sec: f32 },
    ItemUseLockWindow { start_sec: f32, end_sec: f32 },
}
pub type ClipTimeline = ActionTimeline;
#[derive(Default, Debug)]
pub struct ActionTimeline {
    pub id: u32,
    pub duration: f32,
    /// Source seconds, indexed by WeaponAttackMotion rate slot.
    pub speed_windows: [Option<Window>; 2],
    pub hits: Vec<HitboxWindow>,
    pub iframes: Vec<IFrameWindow>,
    pub parries: Vec<ParryWindow>,
    pub armor: Vec<HyperArmorWindow>,
    pub cancels: Vec<CancelWindow>,
    pub swap: Option<SwapTriggerTime>,
    pub item_events: Vec<TimeActEvent>,
    pub unknown: usize,
}
pub fn compile_bank(bank: &TimeActBank, bindings: &HashMap<i32, ClipTracks>) -> Timelines {
    let by_id: HashMap<_, _> = bank.timelines.iter().map(|t| (t.id, t)).collect();
    Arc::new(
        bindings
            .iter()
            .filter_map(|(&clip, b)| {
                let action = ActionTimeline::compile(by_id.get(&b.timeline)?, b);
                Some((clip, action))
            })
            .collect(),
    )
}
impl ActionTimeline {
    pub fn crossed_item_commit(&self, prev_sec: f32, now_sec: f32) -> bool {
        self.item_events.iter().any(|e| {
            matches!(*e, TimeActEvent::ItemConsumeCommit { trigger_sec }
 if prev_sec < trigger_sec && trigger_sec <= now_sec)
        })
    }
    pub fn item_lock_active(&self, now_sec: f32) -> bool {
        self.item_events.iter().any(|e| {
            matches!(*e, TimeActEvent::ItemUseLockWindow { start_sec, end_sec }
 if start_sec <= now_sec && now_sec < end_sec)
        })
    }
    pub fn mapped(&self) -> usize {
        self.speed_windows.iter().flatten().count()
            + self.item_events.len()
            + self.hits.len()
            + self.iframes.len()
            + self.parries.len()
            + self.armor.len()
            + self.cancels.len()
            + usize::from(self.swap.is_some())
    }
    pub fn compile(t: &TimeActTimeline, b: &ClipTracks) -> Self {
        let mut a = Self {
            id: t.id,
            duration: b.seconds,
            ..Default::default()
        };
        for &(key, start, end) in &b.speeds {
            if matches!(key, 150 | 151) {
                a.speed_windows[(key - 150) as usize] = Some(Window {
                    start: start * b.seconds,
                    end: end * b.seconds,
                });
            }
        }
        for e in &t.events {
            let time = Window {
                start: e.start,
                end: e.end,
            };
            match e.kind {
                220000 => a.item_events.push(TimeActEvent::ItemConsumeCommit {
                    trigger_sec: e.start,
                }),
                220100 => a.item_events.push(TimeActEvent::ItemUseLockWindow {
                    start_sec: e.start,
                    end_sec: e.end,
                }),
                2200 if e.args.0.len() >= 4 => a.hits.push(HitboxWindow {
                    time,
                    selector: u32::from_le_bytes(e.args.0[..4].try_into().unwrap()),
                }),
                110300 => a.iframes.push(time),
                1220 => a.parries.push(time),
                // Heavy-motion correlation. The multiplier is the engine's existing tuning.
                111900 => a.armor.push(HyperArmorWindow {
                    time,
                    multiplier: 0.5,
                }),
                _ => a.unknown += 1,
            }
        }
        use CancelKind::*;
        let contact = a
            .hits
            .iter()
            .map(|h| h.time.end)
            .chain(a.parries.iter().map(|p| p.end))
            .fold(0., f32::max);
        for &(key, end) in &b.cancels {
            // Snap exporter noise near whole ticks, never release on a partial tick.
            let ticks = end * b.seconds * 60.;
            let start = ((ticks - 0.0005).ceil() / 60.).max(contact);
            let mut add = |kind| {
                a.cancels.push(CancelWindow {
                    kind,
                    time: Window {
                        start,
                        end: b.seconds,
                    },
                })
            };
            match key {
                30 => add(Roll),
                31 => add(Move),
                33..=36 => add(Combo((key - 33) as usize)),
                38 => add(Guard),
                39 => (0..4).for_each(|i| add(Combo(i))),
                _ => {}
            }
        }
        a
    }
    pub fn release(&self, kind: CancelKind) -> Option<f32> {
        self.cancels
            .iter()
            .filter(|w| w.kind == kind)
            .map(|w| w.time.start)
            .max_by(f32::total_cmp)
    }
}
/// Piecewise constant rates in source time. Gaps run at unit speed.
/// Integrate across boundaries so a partial tick carries into the next phase.
#[derive(Debug, Clone, Copy)]
pub struct Playback {
    windows: [Option<Window>; 2],
    rates: [f32; 2],
}
impl Playback {
    pub fn speed(self, now: f32) -> f32 {
        self.segments()
            .find(|(w, _)| w.contains(now))
            .map_or(1., |(_, r)| r)
    }
    fn segments(self) -> impl Iterator<Item = (Window, f32)> {
        self.windows
            .into_iter()
            .zip(self.rates)
            .filter_map(|(w, r)| Some((w?, r)))
    }
    pub fn seconds(self, tick: u32) -> f32 {
        let mut now = tick as f32 / 60.;
        for (w, rate) in self.segments() {
            let elapsed = (now - w.start).clamp(0., (w.end - w.start) / rate);
            now += elapsed * (rate - 1.);
        }
        now
    }
    pub fn ticks(self, seconds: f32) -> u32 {
        let mut elapsed = seconds;
        for (w, rate) in self.segments() {
            elapsed += (seconds - w.start).clamp(0., w.end - w.start) * (1. / rate - 1.);
        }
        tick(elapsed)
    }
}
pub struct TimeActRunner<'a>(pub &'a ActionTimeline);
pub struct Sample<'a> {
    pub timeline: &'a ActionTimeline,
    pub now: f32,
    pub speed: f32,
    pub iframe: bool,
    pub parry: bool,
    pub poise: Option<f32>,
    pub swap: bool,
}
impl Sample<'_> {
    pub fn hits(&self) -> impl Iterator<Item = &HitboxWindow> {
        self.timeline
            .hits
            .iter()
            .filter(|h| h.time.contains(self.now))
    }
    pub fn allows(&self, kind: CancelKind) -> bool {
        // A general attack lock and an input-specific lock can overlap.
        // Both must be released, just as in the state machine's tick gate.
        self.timeline
            .release(kind)
            .is_some_and(|start| self.now >= start)
            && self
                .timeline
                .cancels
                .iter()
                .any(|w| w.kind == kind && w.time.contains(self.now))
    }
}
impl<'a> TimeActRunner<'a> {
    pub fn playback(&self, rates: [f32; 2]) -> Option<Playback> {
        let windows = self.0.speed_windows;
        if windows.iter().all(Option::is_none) || rates.iter().any(|r| !r.is_finite() || *r <= 0.) {
            return None;
        }
        let clock = Playback { windows, rates };
        let mut end = 0.;
        for (w, _) in clock.segments() {
            if !(w.start >= end && w.end > w.start && w.end.is_finite()) {
                return None;
            }
            end = w.end;
        }
        Some(clock)
    }
    pub fn sample(&self, previous: f32, now: f32) -> Sample<'a> {
        let a = self.0;
        Sample {
            timeline: a,
            speed: 1.,
            now,
            iframe: a.iframes.iter().any(|w| w.contains(now)),
            parry: a.parries.iter().any(|w| w.contains(now)),
            poise: a
                .armor
                .iter()
                .find(|w| w.time.contains(now))
                .map(|w| w.multiplier),
            swap: a.swap.is_some_and(|s| previous < s.0 && s.0 <= now),
        }
    }
}

impl crate::PlayerCharacterController {
    pub fn parry_seconds(&self, frame: u32) -> f32 {
        self.parry_clock
            .map_or(frame as f32 / 60., |clock| clock.seconds(frame))
    }
    pub fn action_clip(&self, state: crate::ActionState) -> Option<i32> {
        use crate::ActionState::*;
        match state {
            Attack { .. } => self.attack_step.clip,
            Roll { .. } | Backstep { .. } | Dead => {
                i32::try_from(self.action_binding.as_ref()?.selection.clip).ok()
            }
            Parry { weapon_clip, .. } => Some(weapon_clip.unwrap_or(self.shield_clip)),
            StanceSwitch { clip, .. } => Some(clip),
            _ => None,
        }
    }
    pub fn timeact_sample(&self, state: crate::ActionState) -> Option<Sample<'_>> {
        let sample = self.bound_sample(state)?;
        let a = sample.timeline;
        match state {
            crate::ActionState::Attack { .. } if a.hits.is_empty() => None,
            crate::ActionState::Parry { .. } if a.parries.is_empty() => None,
            crate::ActionState::StanceSwitch { .. } if a.swap.is_none() => None,
            _ => Some(sample),
        }
    }
    pub fn bound_sample(&self, state: crate::ActionState) -> Option<Sample<'_>> {
        use crate::ActionState::*;
        let clip = self.action_clip(state)?;
        let a = self.timelines.get(&clip)?;
        let seconds = |f| match state {
            Attack { .. } => self.attack_seconds(f),
            Parry { .. } => self.parry_seconds(f),
            StanceSwitch { duration, .. } if duration > 0 && a.duration > 0. => {
                a.duration * f as f32 / duration as f32
            }
            _ => f as f32 / 60.,
        };
        let f = if state == Dead {
            self.death_ticks?
        } else {
            state.current_frame()
        };
        let mut sample =
            TimeActRunner(a).sample(if f == 0 { -1. } else { seconds(f - 1) }, seconds(f));
        sample.speed = match state {
            Attack { .. } => self.attack_step.speed(sample.now),
            Parry { .. } | StanceSwitch { .. } => (seconds(f.saturating_add(1)) - sample.now) * 60.,
            _ => 1.,
        };
        Some(sample)
    }
    pub fn combat_snapshot(&self) -> crate::CharacterStateMachine {
        use crate::ActionState::*;
        let state = self.playback_state;
        let mut snapshot = crate::CharacterStateMachine::for_playback(state);
        if let Some(s) = self.timeact_sample(state) {
            match state {
                Roll { frame, iframes, .. } | Backstep { frame, iframes, .. } => {
                    // Agility caps the duration from the opening of each authored window.
                    snapshot.sampled_invulnerable = Some(s.timeline.iframes.iter().any(|w| {
                        w.contains(s.now) && frame < tick(w.start).saturating_add(iframes)
                    }));
                }
                Parry { .. } => snapshot.sampled_parry = Some(s.parry),
                Attack { .. } => snapshot.sampled_attack = Some(s.hits().next().is_some()),
                _ => {}
            }
        }
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_timeline_is_bound_but_absent_id_is_not() {
        let bank = TimeActBank {
            timelines: vec![TimeActTimeline {
                id: 123,
                frames: 30,
                events: vec![],
                tracks: vec![],
            }],
        };
        let binding = |timeline| ClipTracks {
            timeline,
            seconds: 1.,
            ..Default::default()
        };
        let actions = compile_bank(&bank, &[(7, binding(123)), (8, binding(124))].into());
        assert_eq!(actions[&7].id, 123);
        assert!(!actions.contains_key(&8));
    }

    #[test]
    fn authored_windows_and_edges() {
        use ds2_formats::timeact::{TimeActArg, TimeActEvent};
        let t = TimeActTimeline {
            id: 1,
            frames: 30,
            tracks: vec![],
            events: [2200, 110300, 1220, 111900, 999]
                .into_iter()
                .map(|kind| TimeActEvent {
                    kind,
                    start: 0.25,
                    end: 0.5,
                    args: TimeActArg(&[5, 0, 0, 0]),
                })
                .collect(),
        };
        let mut a = ActionTimeline::compile(
            &t,
            &ClipTracks {
                timeline: 1,
                seconds: 1.,
                cancels: vec![(33, 0.75), (30, 0.1)],
                speeds: vec![(150, 0., 0.25), (151, 0.5, 0.75)],
            },
        );
        assert_eq!(a.unknown, 1);
        a.swap = Some(SwapTriggerTime(0.5));
        let r = TimeActRunner(&a);
        let clock = r.playback([0.5, 2.]).unwrap();
        assert_eq!(clock.seconds(15), 0.125);
        assert_eq!(clock.seconds(45), 0.5);
        assert!((clock.seconds(51) - 0.7).abs() < 1e-5);
        assert_eq!(clock.ticks(0.75), 53);
        for t in [0., 0.25, 0.49, 0.5, 0.75, 1.] {
            let s = r.sample(t - 0.01, t);
            let active = (0.25..0.5).contains(&t);
            assert_eq!(s.hits().next().map(|h| h.selector), active.then_some(5));
            assert_eq!(s.iframe, active);
            assert_eq!(s.parry, active);
            assert_eq!(s.poise, active.then_some(0.5));
            assert_eq!(s.swap, t == 0.5);
            assert_eq!(s.allows(CancelKind::Combo(0)), (0.75..1.).contains(&t));
            assert_eq!(s.allows(CancelKind::Roll), (0.5..1.).contains(&t));
            assert!(!s.allows(CancelKind::Move));
        }
        assert!(!r.sample(0.5, 0.6).swap);
    }
    #[test]
    #[ignore = "requires DS2_GAME_DIR"]
    fn audit_retail_timeact() {
        let v = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
        for (actor, clips) in [
            (
                "c0001",
                &[
                    952, 953, 972, 973, 261, 380, 368, 247, 234, 397, 593, 592, 767, 766, 590, 764,
                    389, 377, 407, 228, 222, 164, 326, 384, 371, 237, 301, 282, 319, 383, 370, 236,
                    227, 220, 157, 417, 427, 413, 423, 148, 169, 505, 506, 508, 347, 116, 117, 24,
                    563, 214, 251, 193, 172, 308, 325, 156, 328, 209, 438, 434, 412, 422, 433,
                ][..],
            ),
            ("c1000", &[105][..]),
        ] {
            let bytes = v
                .read(&format!("morpheme4/chr/{actor}.anibnd.dcx"))
                .unwrap();
            let binder = ds2_formats::Bnd4Archive::parse(&bytes).unwrap();
            let raw = binder.entry_bytes_by_path(&format!("{actor}.nmb")).unwrap();
            let bundle = ds2_formats::MorphemeBundle::parse_simple_bundle(&raw).unwrap();
            let tracks = ds2_formats::timeact::clip_tracks(&bundle, &raw);
            for suffix in ["snd", "sfx", "pl"] {
                let path = format!("timeact/chr/{actor}00_{suffix}.tae");
                let data = v.read(&path).unwrap();
                let bank = TimeActBank::parse(&data).unwrap();
                println!("{path} {}", bank.timelines.len());
                if suffix != "pl" {
                    continue;
                }
                let tracks = ds2_formats::timeact::resolve_tracks(&bank, tracks.clone(), &binder);
                let actions = compile_bank(&bank, &tracks);
                let ids: Vec<_> = binder
                    .entries()
                    .iter()
                    .filter(|e| e.name.as_ref().is_some_and(|s| s.ends_with(".nsa")))
                    .filter_map(|e| e.id)
                    .collect();
                println!(
                    "{} clips, {} linked, {} actionable",
                    ids.len(),
                    ids.iter().filter(|i| tracks.contains_key(i)).count(),
                    ids.iter().filter(|i| actions.contains_key(i)).count()
                );
                for id in clips {
                    let name = binder
                        .entries()
                        .iter()
                        .find(|e| e.id == Some(*id))
                        .unwrap()
                        .name
                        .as_deref()
                        .unwrap()
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap()
                        .get(..11)
                        .unwrap();
                    let link = &tracks[id];
                    let a = ActionTimeline::compile(
                        bank.timelines
                            .iter()
                            .find(|t| t.id == link.timeline)
                            .unwrap(),
                        link,
                    );
                    println!(
                        "{id} -> {name} -> {} hits {:?} evade {:?} parry {:?} cancels {}",
                        a.id,
                        a.hits.iter().map(|h| h.time.ticks()).collect::<Vec<_>>(),
                        a.iframes.iter().map(|w| w.ticks()).collect::<Vec<_>>(),
                        a.parries.iter().map(|w| w.ticks()).collect::<Vec<_>>(),
                        a.cancels.len()
                    );
                }
                if actor == "c0001" {
                    for id in [389, 384, 383, 261, 380, 368, 247, 234, 397] {
                        let a = &actions[&id];
                        assert!(!a.hits.is_empty() && a.speed_windows.iter().all(Option::is_some));
                        assert!(a.release(CancelKind::Combo(0)).unwrap() >= a.hits[0].time.end);
                    }
                    assert_eq!(actions[&261].id, 32010011);
                    assert_eq!(
                        tick(actions[&261].release(CancelKind::Combo(0)).unwrap()),
                        91
                    );
                    assert!(
                        !actions[&214].hits.is_empty()
                            && !actions[&593].iframes.is_empty()
                            && !actions[&505].parries.is_empty()
                            && !actions[&214].cancels.is_empty()
                    )
                } else {
                    assert!(!actions[&105].hits.is_empty())
                }
            }
        }
    }
}
