//! Map-local EZState host. Parsed files outlive their machines and are shared
//! by all event instances, including multiple placements of one talk group.
use crate::equipment::{CharacterState, ItemLotRecord, ItemParamRecord, join_flask_levels};
use crate::esd_vm::*;
use ds2_formats::esd::EsdFile;
use glam::Vec3;
use std::collections::{BTreeMap as Map, BTreeSet, VecDeque};

mod bindings;
mod data;
mod shop;
pub use bindings::{EsdBindingRegistry, Host};
pub use data::{GeneratorLocation, GuideRoles, MapScripts, NpcEventRecord, ShopLineupRecord};
pub use shop::ShopEntry;
#[cfg(test)]
mod tests;

pub type Syscall = (i32, i32);

#[derive(Default, Clone, Debug)]
pub struct EventFlagStore(Map<u32, i64>);
impl EventFlagStore {
    pub fn read(&self, id: u32) -> i64 {
        self.0.get(&id).copied().unwrap_or_default()
    }
    pub fn write(&mut self, id: u32, value: i64) {
        if value == 0 {
            self.0.remove(&id);
        } else {
            self.0.insert(id, value);
        }
    }
    pub fn reset(&mut self) {
        self.0.clear()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub id: u32,
    pub text: String,
}
#[derive(Clone, Debug)]
pub struct Prompt {
    pub entity: u32,
    pub label: Label,
}
#[derive(Clone, Debug)]
pub struct Choice {
    pub result: i32,
    pub label: Label,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowKind {
    #[default]
    None,
    Modal,
    ItemAward,
    AwardFailed,
    EventMsg,
}
#[derive(Debug)]
pub struct UnlockInfo {
    pub slot: i32,
    pub item_id: u32,
    pub open_text: u32,
    pub locked_text: u32,
    pub flag_id: u32,
}
#[derive(Default, Debug)]
pub struct Dialogue {
    pub speaker: u32,
    pub line_id: Option<u32>,
    pub talk_anim_id: Option<i32>,
    pub message: Option<Label>,
    pub choices: Vec<Choice>,
    pub selected: usize,
    lines: VecDeque<(u32, Label)>,
    pub kind: WindowKind,
    pub max_distance: Option<f32>,
}
impl Dialogue {
    fn advance(&mut self, data: &MapScripts, action: Option<i32>) {
        (self.line_id, self.message) = self.lines.pop_front().unzip();
        self.talk_anim_id = action.or_else(|| data.talk_animations.get(&self.line_id?).copied());
    }

    pub fn has_choices(&self) -> bool {
        !self.choices.is_empty()
    }
    pub fn waiting_for_confirm(&self) -> bool {
        self.message.is_some()
    }
    fn navigate(&mut self, delta: i32) {
        if !self.choices.is_empty() {
            self.selected = (self.selected as i64 + i64::from(delta))
                .rem_euclid(self.choices.len() as i64) as usize;
        }
    }
}

#[derive(Default, Debug)]
pub struct BonfireState {
    /// Separate engine persistence namespace keyed by MapObjectBonfireParam.
    /// The event reset list holds unrelated world flags.
    pub lit: EventFlagStore,
    pub active: Option<u32>,
    pub resting: bool,
    pub menu: Dialogue,
    pub refill_hp_stamina_estus: bool,
    pub exited: bool,
    pub selected_action: Option<i32>,
}

#[derive(Default, Clone, Copy)]
pub struct Input {
    pub confirm: bool,
    pub cancel: bool,
    pub movement: i32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceMenuKind {
    LevelUp,
    Shop { npc_event_id: u32 },
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveServiceMenu {
    pub event_id: u32,
    pub speaker: u32,
    pub kind: ServiceMenuKind,
    pub max_distance: Option<f32>,
}

#[derive(Default, Debug)]
pub struct EzStateWorld {
    pub shop_sold: Map<u32, u32>,
    pub service: Option<ActiveServiceMenu>,
    pub own_ezstate_flags: Map<(u32, i32), i32>,
    pub unlock_infos: Map<u32, UnlockInfo>,
    pub disabled_guides: BTreeSet<u32>,
    pub object_attachments: Map<u32, (u32, i32)>,
    pub flags: EventFlagStore,
    pub globals: EventFlagStore,
    pub variables: EventFlagStore,
    pub object_states: Map<u32, i32>,
    pub prompt: Option<Prompt>,
    pub dialogue: Option<Dialogue>,
    pub talk_actions: Map<u32, i32>,
    pub bonfire: BonfireState,
    pub completed: BTreeSet<u32>,
    pub activated: BTreeSet<u32>,
    pub player: Vec3,
    interaction: Option<u32>,
}
impl EzStateWorld {
    pub fn captures(&self) -> bool {
        self.service.is_some() || self.has_dialogue() || self.bonfire.resting
    }
    pub fn has_dialogue(&self) -> bool {
        self.dialogue.is_some()
    }
    pub fn captures_menu(&self) -> bool {
        self.service.is_some()
            || self.bonfire.resting
            || self.dialogue.as_ref().is_some_and(Dialogue::has_choices)
    }
    pub fn capture_gameplay(&self, input: &mut crate::LocomotionInput) {
        if self.captures_menu() {
            *input = crate::LocomotionInput {
                camera_yaw: input.camera_yaw,
                strafe: input.strafe,
                ..Default::default()
            }
        }
    }
}

#[derive(Default, Debug)]
pub struct EzStateDebugSummary {
    pub scripts: usize,
    pub ticks: u64,
    pub active: Vec<(u32, EsdLocation)>,
    pub active_talk: usize,
    pub focused: Option<EsdLocation>,
    pub transitions: VecDeque<(u32, EsdLocation, EsdLocation)>,
    pub lit: usize,
    pub hits: Map<Syscall, u64>,
    pub unhandled: Map<Syscall, u64>,
    pub faults: Map<u32, String>,
}
impl EzStateDebugSummary {
    pub fn unhandled_count(&self) -> u64 {
        self.unhandled.values().sum()
    }
}
#[derive(Clone, Copy, Default)]
struct Event {
    id: u32,
    group: u32,
    owner: u32,
    talk: bool,
    external: bool,
    fire: Option<u32>,
}
#[derive(Default)]
struct Local {
    talk_action: Option<i32>,
    rand_slots: [i32; 4],
    rng: u32,
    event: Event,
    background: Option<Dialogue>,
    guide: Option<(u32, u32)>,
    groups: Map<i32, Vec<bindings::Condition>>,
    elapsed: f32,
    result: i32,
    usage_result: i32,
    npc_event_id: Option<u32>,
    done: bool,
    restart: bool,
    last: Option<EsdLocation>,
}
struct Instance<'a> {
    vm: EsdMachine<'a>,
    local: Local,
}
impl<'a> Instance<'a> {
    fn new(file: &'a EsdFile, event: Event) -> Result<Self, EsdVmError> {
        Ok(Self {
            vm: EsdMachine::new(file, event.group, 0)?,
            local: Local {
                event,
                ..Default::default()
            },
        })
    }
}

pub struct EzStateRuntime<'a> {
    pub registry: EsdBindingRegistry,
    pub world: EzStateWorld,
    pub debug: EzStateDebugSummary,
    data: &'a MapScripts,
    instances: Vec<Instance<'a>>,
    focus: Option<u32>,
    target: Option<u32>,
}

impl<'a> EzStateRuntime<'a> {
    pub fn new(data: &'a MapScripts) -> Self {
        let mut debug = EzStateDebugSummary {
            scripts: usize::from(data.event.is_some()) + usize::from(data.talk.is_some()),
            ..Default::default()
        };
        let mut instances = vec![];
        for &event in &data.events {
            if let Some(file) = data.file(event) {
                match Instance::new(file, event) {
                    Ok(i) => instances.push(i),
                    Err(e) => {
                        debug.faults.insert(event.id, e.to_string());
                    }
                }
            }
        }
        Self {
            registry: EsdBindingRegistry::retail(),
            world: Default::default(),
            debug,
            data,
            instances,
            focus: None,
            target: None,
        }
    }
    pub fn active_spawn(&self) -> Option<Vec3> {
        self.data.bonfires.get(&self.world.bonfire.active?).copied()
    }
    pub fn is_generator_enabled(&self, id: u32) -> bool {
        self.data.enabled(id, &self.world)
    }

    pub fn step(&mut self, dt: f32, player: Vec3, input: Input) {
        self.step_with_character(dt, player, input, None)
    }
    pub fn step_with_character(
        &mut self,
        dt: f32,
        player: Vec3,
        input: Input,
        mut character: Option<&mut CharacterState>,
    ) {
        self.process_input(player, input, character.as_deref_mut());
        self.run_scripts(dt, character);
    }
    pub fn complete_service(&mut self, committed_action: bool) {
        if let Some(service) = self.world.service.take()
            && committed_action
            && let Some(i) = self
                .instances
                .iter_mut()
                .find(|i| i.local.event.id == service.event_id)
        {
            i.local.usage_result = 1;
        }
    }
    fn process_input(
        &mut self,
        player: Vec3,
        input: Input,
        character: Option<&mut CharacterState>,
    ) {
        let w = &mut self.world;
        w.player = player;
        w.interaction = None;
        let fire = &mut w.bonfire;
        fire.refill_hp_stamina_estus = false;
        fire.exited = false;
        fire.selected_action = None;
        if let Some(service) = w.service {
            if let Some(limit) = service.max_distance
                && let Some(i) = self
                    .instances
                    .iter_mut()
                    .find(|i| i.local.event.id == service.event_id)
                && self
                    .data
                    .origin(i.local.event)
                    .is_some_and(|p| player.distance(*p) > limit)
            {
                i.local.restart = true;
                w.service = None;
                w.dialogue = None;
            }
            return;
        }
        let dismiss_banner = (input.confirm || input.cancel)
            && w.dialogue.as_ref().is_some_and(|d| {
                matches!(
                    d.kind,
                    WindowKind::ItemAward | WindowKind::AwardFailed | WindowKind::EventMsg
                )
            });
        if fire.resting {
            fire.menu.navigate(input.movement);
            if input.confirm && !input.cancel {
                fire.selected_action = fire.menu.choices.get(fire.menu.selected).map(|c| c.result);
            }
            if input.cancel || fire.selected_action == Some(data::LEAVE) {
                fire.resting = false;
                fire.exited = true;
                fire.menu = Default::default();
            }
        } else if let Some(id) = self.focus
            && let Some(i) = self.instances.iter_mut().find(|i| i.local.event.id == id)
        {
            let local = &mut i.local;
            if let Some(limit) = w.dialogue.as_ref().and_then(|d| d.max_distance)
                && self
                    .data
                    .origin(local.event)
                    .is_some_and(|pos| player.distance(*pos) > limit)
            {
                local.restart = true;
                w.dialogue = None;
            } else if dismiss_banner {
                w.dialogue = None;
            } else if let Some(d) = &mut w.dialogue {
                d.navigate(input.movement);
                if input.cancel && !d.choices.is_empty() {
                    local.npc_event_id = None;
                    local.result = if d.kind == WindowKind::Modal {
                        3
                    } else {
                        bindings::CANCEL
                    };
                    d.message = None;
                    d.choices.clear();
                } else if input.cancel {
                    local.restart = true;
                } else if input.confirm {
                    if d.message.is_some() && d.choices.is_empty() {
                        d.advance(self.data, local.talk_action);
                    } else if let Some(choice) = d.choices.get(d.selected) {
                        if choice.result == data::BUY
                            && let Some(npc_event_id) = local.npc_event_id
                        {
                            w.service = Some(ActiveServiceMenu {
                                event_id: local.event.id,
                                speaker: local.event.owner,
                                kind: ServiceMenuKind::Shop { npc_event_id },
                                max_distance: d.max_distance,
                            });
                            return;
                        }
                        local.npc_event_id = None;
                        local.result = choice.result;
                        d.message = None;
                        d.choices.clear();
                    }
                }
            } else if input.cancel {
                local.restart = true;
            }
        } else if dismiss_banner {
            w.dialogue = None;
        }
        // Only consume a prompt that is still in range. Ownership is by
        // EventParam row, since several machines may share an owner.
        let mut nearest = f32::INFINITY;
        let mut candidate = None;
        for i in &mut self.instances {
            let e = i.local.event;
            if (i.local.done && e.fire.is_none()) || (e.talk && !self.data.enabled(e.owner, w)) {
                continue;
            }
            if self.focus.is_none() && !w.bonfire.resting && !w.bonfire.exited {
                let guide = if let Some(id) = e.fire {
                    self.data.fire_guide(id, w)
                } else {
                    i.local.guide
                };
                if let Some((entity, key)) = guide
                    && (e.talk || !w.disabled_guides.contains(&entity))
                    && let Some((distance, label)) = self.data.prompt(e, entity, key, player)
                    && distance < nearest
                {
                    nearest = distance;
                    candidate = Some((e, Prompt { entity, label }));
                }
            }
        }
        if input.confirm
            && !dismiss_banner
            && !input.cancel
            && let Some((e, _)) = &candidate
            && self.target == Some(e.id)
        {
            if let Some(id) = e.fire {
                let f = &mut w.bonfire;
                f.active = Some(id);
                if f.lit.read(id) == 0 {
                    f.lit.write(id, 1);
                } else {
                    f.resting = true;
                    if let Some(c) = character {
                        c.rest()
                    }
                    f.refill_hp_stamina_estus = true;
                    f.menu = Dialogue {
                        speaker: id,
                        choices: self.data.fire_menu.clone(),
                        ..Default::default()
                    };
                }
            } else {
                w.interaction = Some(e.id);
                self.focus = Some(e.id);
            }
            candidate = None;
        }
        self.target = candidate.as_ref().map(|(e, _)| e.id);
        w.prompt = candidate.map(|(_, p)| p);
    }
    fn run_scripts(&mut self, dt: f32, mut character: Option<&mut CharacterState>) {
        let w = &mut self.world;
        self.debug.ticks = self.debug.ticks.wrapping_add(1);
        self.debug.active.clear();
        self.debug.active_talk = 0;
        self.debug.focused = None;
        for i in &mut self.instances {
            let e = i.local.event;
            if let Some(id) = e.fire {
                if !w.bonfire.refill_hp_stamina_estus || w.bonfire.active != Some(id) {
                    continue;
                }
                if let Some(file) = self.data.file(e)
                    && let Ok(new) = Instance::new(file, e)
                {
                    *i = new;
                }
            }
            if (e.external && !w.activated.contains(&e.id))
                || i.local.done
                || (e.talk
                    && self.focus != Some(e.id)
                    && (self.focus.is_some() || !self.data.enabled(e.owner, w)))
            {
                continue;
            }
            if !i.local.restart {
                // Ambient scripts can wait for a line without owning player input.
                let background = self.focus != Some(e.id);
                if background {
                    std::mem::swap(&mut w.dialogue, &mut i.local.background);
                }
                let mut host = Host {
                    character: character.as_deref_mut(),
                    registry: &self.registry,
                    world: w,
                    local: &mut i.local,
                    data: self.data,
                    debug: &mut self.debug,
                };
                if let Err(err) = i.vm.step(dt, &mut host) {
                    self.debug.faults.insert(e.id, err.to_string());
                    i.local.done = true;
                }
                if background {
                    std::mem::swap(&mut w.dialogue, &mut i.local.background);
                }
                if i.vm.result().is_some() {
                    i.local.done = true;
                }
            }
            if i.local.restart
                || i.local.done
                || (w.service.is_none()
                    && (i.local.guide.is_some() || !e.talk)
                    && self.focus == Some(e.id)
                    && (!e.talk || w.interaction.is_none())
                    && w.dialogue
                        .as_ref()
                        .is_none_or(|d| d.message.is_none() && d.choices.is_empty()))
            {
                if w.service.is_some_and(|s| s.event_id == e.id) {
                    w.service = None;
                }
                if i.local.talk_action.take().is_some() {
                    w.talk_actions.remove(&e.owner);
                }
                if self.focus == Some(e.id) {
                    self.focus = None;
                    w.dialogue = None;
                }
                if i.local.done && !self.debug.faults.contains_key(&e.id) {
                    w.completed.insert(e.id);
                }
                if i.local.restart
                    && let Some(file) = self.data.file(e)
                    && let Ok(new) = Instance::new(file, e)
                {
                    *i = new;
                }
            }
            if !i.local.done {
                let at = i.vm.snapshot().active;
                self.debug.active.push((e.id, at));
                self.debug.active_talk += usize::from(e.talk);
                if self.focus == Some(e.id) {
                    self.debug.focused = Some(at);
                }
            }
        }
        self.debug.lit = w.bonfire.lit.0.len();
    }
}
