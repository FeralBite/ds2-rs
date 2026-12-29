//! Talk state belongs to a placement, alongside its playback clock.
use super::*;
use crate::ezstate::EzStateWorld;

#[derive(Clone, Debug)]
pub(super) struct Conversation {
    pub(super) resting_path: Vec<u16>,
    requested: Option<i32>,
    pending: Option<i32>,
    routes: Vec<(Option<i32>, MorphemeRuntime)>,
    attentive: Option<i32>,
}

impl MorphemeRuntime {
    /// Dialogue owns both subtitle and choice windows. A script can also
    /// request an action before opening a window.
    pub fn sync_conversation(
        &mut self,
        startup: u8,
        owner: u32,
        world: Option<&EzStateWorld>,
    ) -> bool {
        let dialogue = world
            .and_then(|w| w.dialogue.as_ref())
            .filter(|d| d.speaker == owner);
        let explicit = world.and_then(|w| w.talk_actions.get(&owner)).copied();
        if dialogue.is_none() && explicit.is_none() {
            if self.talk.take().is_some() {
                self.return_to_startup_idle(startup);
            }
            return false;
        }
        let requested = explicit.or_else(|| dialogue.and_then(|d| d.talk_anim_id));
        if let Some(talk) = &mut self.talk {
            if requested != talk.requested {
                talk.requested = requested;
                if requested.is_some() {
                    talk.pending = requested;
                }
            }
        } else if let Some(p) = &self.playback {
            let resting_path = p.selection.path.clone();
            let routes = self.talk_routes();
            let attentive = routes
                .iter()
                .find(|(_, rt)| rt.playback.as_ref().is_some_and(|p| p.selection.looping))
                .and_then(|(id, _)| *id);
            let preferred = routes
                .iter()
                .position(|(id, _)| requested.is_some() && *id == requested)
                .or_else(|| routes.iter().position(|(id, _)| *id == attentive))
                .unwrap_or_default();
            if !routes.is_empty() {
                *self = routes[preferred].1.clone();
            }
            self.talk = Some(Conversation {
                resting_path,
                requested,
                pending: None,
                routes,
                attentive,
            });
        }
        true
    }

    // Only the innermost receiver owns the idle's gestures. Its parents
    // can use the same message for damage or leaving the startup branch.
    fn talk_routes(&self) -> Vec<(Option<i32>, Self)> {
        let mut routes = Vec::new();
        let Some(p) = &self.playback else {
            return routes;
        };
        let category = self.pin("NPCActionCategory");
        let startup = self.in_machine("SM_StartUp");
        for &id in p.selection.path.iter().rev() {
            let Some(Kind::Machine(m)) = self.node(id).map(|n| &n.kind) else {
                continue;
            };
            let current = *self.states.get(&id).unwrap_or(&m.initial);
            let Some(state) = m.states.get(current as usize) else {
                continue;
            };
            for &exit in &state.exits {
                let Some(edge) = m.states.get(exit as usize) else {
                    continue;
                };
                let checks = edge
                    .requires
                    .iter()
                    .filter_map(|&k| m.conditions.get(k as usize))
                    .filter(|c| !c.invert);
                let Some((message, name)) = checks.clone().find_map(|c| match c.test {
                    Test::Message(msg) => Some((msg, self.network.messages.get(&msg)?.as_str())),
                    _ => None,
                }) else {
                    continue;
                };
                let control = match name {
                    "NPCAction" => {
                        let Some((pin, value)) = checks.clone().find_map(|c| match c.test {
                            Test::Control(pin, Compare::Eq, value) if Some(pin) == category => {
                                Some((pin, value))
                            }
                            _ => None,
                        }) else {
                            continue;
                        };
                        Some((pin, value))
                    }
                    "Idle" if startup => None,
                    _ => continue,
                };
                let mut candidate = self.clone();
                let action = if let Some((pin, value)) = control {
                    let Some(n) = number(value) else { continue };
                    if n != (n as i32) as f64 {
                        continue;
                    }
                    candidate.set(pin, value);
                    Some(n as i32)
                } else {
                    None
                };
                candidate.request(message);
                let Some((to, duration, _)) = candidate.next(m, current, &[], Some(message)) else {
                    continue;
                };
                let target = m.states[to as usize].node;
                // Scope the request to this receiver. An unrelated overlay
                // can consume the same Idle message higher in the tree.
                candidate.messages.clear();
                candidate.states.insert(id, to);
                candidate.timers.insert(id, (0., duration));
                candidate.outgoing = Some((p.selection.clone(), p.elapsed));
                for _ in 0..4 {
                    candidate.step(self.network.root, 0., 1., &[]);
                }
                if candidate.playback.as_ref().is_some_and(|next| {
                    next.selection.path.contains(&target) && next.selection.clip != p.selection.clip
                }) {
                    routes.push((action, candidate));
                }
            }
            if !routes.is_empty() {
                break;
            }
        }
        routes
    }

    pub fn step_npc(&mut self, startup: u8, dt: f32) {
        let Some(mut talk) = self.talk.take() else {
            self.step(self.network.root, dt, 1., &[]);
            if self.playback.as_ref().is_some_and(|p| p.complete) {
                self.enter_startup(startup);
            }
            return;
        };
        if let Some(p) = &self.playback
            && (p.complete || p.selection.looping)
            && let Some(action) = talk
                .pending
                .take()
                .or_else(|| p.complete.then_some(talk.attentive).flatten())
        {
            let active = p.selection.clip;
            if let Some((_, next)) = talk.routes.iter().find(|(id, _)| *id == Some(action))
                && next
                    .playback
                    .as_ref()
                    .is_some_and(|p| p.selection.clip != active)
            {
                *self = next.clone();
            }
        }
        self.talk = Some(talk);
        if !self.playback.as_ref().is_some_and(|p| p.complete) {
            self.step(self.network.root, dt, 1., &[]);
            if let Some(p) = &mut self.playback
                && p.complete
            {
                p.elapsed = p.selection.seconds;
            }
        }
    }

    pub fn return_to_startup_idle(&mut self, startup: u8) {
        self.talk = None;
        let mut idle = self.clone();
        idle.enter_startup(startup);
        // Prefer a guarded reverse message where the rig provides one.
        if let Some(rest) = &idle.playback
            && self
                .playback
                .as_ref()
                .is_some_and(|p| p.selection.path != rest.selection.path)
            && let Some((_, exit)) = self.talk_routes().into_iter().find(|(_, rt)| {
                rt.playback
                    .as_ref()
                    .is_some_and(|p| p.selection.path == rest.selection.path)
            })
        {
            *self = exit;
            return;
        }
        if self.playback.as_ref().is_none_or(|p| {
            p.complete
                || idle
                    .playback
                    .as_ref()
                    .is_none_or(|i| i.selection.path != p.selection.path)
        }) {
            *self = idle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ezstate::{Choice, Label};

    fn fixture(with_loop: bool) -> (MorphemeRuntime, EzStateWorld) {
        let mut net = (*super::super::tests::synthetic().network).clone();
        net.root = 1;
        net.nodes[10].name = "ControlParameters|StartUpCategory".into();
        net.nodes[11].name = "ControlParameters|NPCActionCategory".into();
        net.messages.insert(9, "StartUp".into());
        net.messages.insert(12, "NPCAction".into());
        let Kind::Machine(m) = &mut net.nodes[0].kind else {
            unreachable!()
        };
        m.states[2].exits.clear();
        m.conditions[1].test = Test::Message(12);
        for action in [87, 99] {
            m.conditions.push(Condition {
                type_id: 0,
                invert: false,
                test: Test::Control(29, Compare::Eq, Value::Int(action)),
            });
        }
        m.states[4].requires = vec![1, 3];
        m.states[5].requires = vec![1, 4];
        if !with_loop {
            m.states[1].exits.pop();
        }
        let mut rt = MorphemeRuntime::new(net);
        assert_eq!(rt.enter_startup(3).unwrap().selection.clip, 2);
        let mut world = EzStateWorld::default();
        world.dialogue.get_or_insert_default().speaker = 42;
        (rt, world)
    }

    #[test]
    fn rushing_and_choices_preserve_one_shot_until_close() {
        let (mut rt, mut world) = fixture(false);
        for line in 1..=3 {
            world.dialogue.as_mut().unwrap().line_id = Some(line);
            assert!(rt.sync_conversation(3, 42, Some(&world)));
            rt.step_npc(3, 0.125);
            let p = rt.playback.as_ref().unwrap();
            assert_eq!(p.selection.clip, 3);
            assert_eq!(p.elapsed, line as f32 * 0.125);
        }
        let d = world.dialogue.as_mut().unwrap();
        d.line_id = None;
        d.choices.push(Choice {
            result: 1,
            label: Label {
                id: 0,
                text: String::new(),
            },
        });
        for _ in 0..2 {
            assert!(rt.sync_conversation(3, 42, Some(&world)));
            rt.step_npc(3, 1.);
            let p = rt.playback.as_ref().unwrap();
            assert!(p.complete);
            assert_eq!(p.elapsed, 1.);
            assert_eq!(p.selection.clip, 3);
        }
        world.dialogue = None;
        assert!(!rt.sync_conversation(3, 42, Some(&world)));
        assert_eq!(rt.playback.unwrap().selection.clip, 2);
    }

    #[test]
    fn authored_actions_wait_for_completion_and_do_not_restart_a_loop() {
        let (mut rt, mut world) = fixture(true);
        world.dialogue.as_mut().unwrap().talk_anim_id = Some(87);
        rt.sync_conversation(3, 42, Some(&world));
        rt.step_npc(3, 0.25);
        world.talk_actions.insert(42, 99);
        rt.sync_conversation(3, 42, Some(&world));
        rt.step_npc(3, 0.25);
        let p = rt.playback.as_ref().unwrap();
        assert_eq!((p.selection.clip, p.elapsed), (3, 0.5));
        rt.step_npc(3, 0.5);
        for tick in 1..=2 {
            rt.sync_conversation(3, 42, Some(&world));
            rt.step_npc(3, 0.25);
            let p = rt.playback.as_ref().unwrap();
            assert_eq!((p.selection.clip, p.elapsed), (0, tick as f32 * 0.25));
        }
        world.talk_actions.insert(42, 87);
        rt.sync_conversation(3, 42, Some(&world));
        rt.step_npc(3, 0.25);
        assert_eq!(rt.playback.as_ref().unwrap().selection.clip, 3);
        rt.step_npc(3, 0.75);
        rt.step_npc(3, 0.25);
        assert_eq!(rt.playback.as_ref().unwrap().selection.clip, 0);
    }

    #[test]
    fn unsupported_action_preserves_idle() {
        let mut world = EzStateWorld::default();
        world.talk_actions.insert(42, 99);
        let mut missing = super::super::tests::synthetic();
        let idle = missing.enter_startup(0).unwrap().selection.clip;
        missing.sync_conversation(0, 42, Some(&world));
        missing.step_npc(0, 0.1);
        assert_eq!(missing.playback.unwrap().selection.clip, idle);
    }
}
