//! Script states: a script can be in one of several states, or have them on top of each other, and each state has functions
//! for the moments at which it begins, ends, goes on, is covered by another and comes back.
//!
//! As in the game, one step at a time changes a stack, each function ends before the next begins, and a change waits for the
//! function that runs. A second step that would change the same stack meanwhile does nothing.

use std::sync::Arc;

use super::{
    Arg, CALLS_OUT, CallOut, Frame, Host, Look, NOWHERE, PARAMS, Parcel, Shared, Text, Thread,
    Value, price,
};
use crate::program::{Moment, State, StateStack, Way};
use crate::value::symbol_of;

/// Keys under which [`super::Places`] has the stacks and what is asked of them.
pub(crate) const STACK: u64 = symbol_of(b"PushScriptStateNode");
pub(crate) const CURRENT: u64 = symbol_of(b"CurrentStateExpression");
pub(crate) const CHANGING: u64 = symbol_of(b"IsStateTransitioningExpression");

pub(crate) const NO_STACK: u32 = u32::MAX;
const NO_INPUTS: Parcel = ([Value::None; PARAMS], [Text::EMPTY; PARAMS]);

/// The states a running script is in.
pub(crate) struct Stack {
    script: u32,
    states: Arc<[State]>,
    /// The script's variables that hold the current state and whether it is being changed.
    current: u32,
    changing: u32,
    /// Numbers of `states`, the current one last.
    open: Vec<u16>,
    most: usize,
    /// The script and thread that are changing it.
    changed_by: Option<(u32, u16)>,
    next: u16,
    /// One of its functions hasn't ended.
    running: bool,
}

impl Stack {
    pub fn new(script: u32, stack: &StateStack) -> Stack {
        let most = stack.states.len() * 2;
        Stack {
            script,
            states: stack.states.clone(),
            current: stack.current,
            changing: stack.changing,
            open: Vec::with_capacity(most),
            most,
            changed_by: None,
            next: 0,
            running: false,
        }
    }

    pub fn bytes(stack: &StateStack) -> usize {
        size_of::<Stack>() + stack.states.len() * 2 * size_of::<u16>()
    }

    fn top(&self) -> Option<&State> {
        self.states.get(usize::from(*self.open.last()?))
    }

    fn find(&self, name: u64) -> Option<u16> {
        let k = self.states.iter().position(|s| s.name == name)?;
        Some(k as u16)
    }

    fn open(&mut self, state: u16) {
        if self.open.len() < self.most {
            self.open.push(state);
        }
    }
}

impl Shared {
    pub fn state_function_ended(&mut self, stack: u32) {
        let Some(stack) = self.stacks.get_mut(stack as usize) else {
            return;
        };
        stack.running = false;
        if let Some((script, _)) = stack.changed_by {
            self.wake(script as usize);
        }
    }

    /// This script got stopped. It holds up nobody any more.
    pub fn let_go_of_states(&mut self, script: u32) {
        for k in 0..self.stacks.len() {
            let Some(stack) = self.stacks.get_mut(k) else {
                return;
            };
            if stack.changed_by.is_some_and(|by| by.0 == script) {
                stack.changed_by = None;
            }
            if stack.script == script {
                self.state_function_ended(k as u32);
            }
        }
    }
}

impl<H: Host> Frame<'_, H> {
    /// `inputs`: object, component, state and the state expected before. `next`: where the thread goes on.
    pub(super) fn change_state(
        &mut self,
        t: u16,
        thread: &Thread,
        way: Way,
        inputs: [Arg; 4],
        next: Look,
    ) -> Option<Look> {
        let me = (self.script.id, t);
        let mut phase = thread.count;
        let k = if phase == 0 {
            let [actor, component, state, expected] = inputs.map(|arg| self.get(arg).somebody());
            self.script.work = self.script.work.saturating_add(price::FIND);
            if self.over() {
                return None;
            }
            let actor = actor.unwrap_or(self.script.actor);
            let Some((k, _)) = self.shared.state_stacks.find(actor, STACK, component) else {
                return Some(next);
            };
            let Some(stack) = self.shared.stacks.get_mut(k as usize) else {
                return Some(next);
            };
            let to = match way {
                Way::Pop => Some(0),
                _ => state.and_then(|name| stack.find(name)),
            };
            let as_expected = expected.is_none() || expected == stack.top().map(|s| s.name);
            let (Some(to), true, None) = (to, as_expected, stack.changed_by) else {
                return Some(next);
            };
            (stack.changed_by, stack.next) = (Some(me), to);
            phase = 1;
            self.count(t, phase);
            self.show_state(k);
            k
        } else {
            let mut stacks = self.shared.stacks.iter();
            let Some(k) = stacks.position(|s| s.changed_by == Some(me)) else {
                return Some(next);
            };
            k as u32
        };
        loop {
            let stack = self.shared.stacks.get_mut(k as usize)?;
            if stack.running {
                return Some(self.sleep(i64::MAX));
            }
            if self.script.calls_out.len() >= CALLS_OUT {
                return Some(self.sleep(0));
            }
            if (phase, way) == (2, Way::Clear) {
                let ended = stack.open.pop().is_some();
                if ended && self.fire(k, Moment::Exit) {
                    self.show_state(k);
                    continue;
                }
            }
            match (phase, way) {
                (1, Way::Push) => self.fire(k, Moment::Pause),
                (1, _) => self.fire(k, Moment::Exit),
                (2, Way::Pop) => {
                    let stack = self.shared.stacks.get_mut(k as usize)?;
                    stack.open.pop();
                    self.fire(k, Moment::Resume)
                }
                (2, _) => {
                    let stack = self.shared.stacks.get_mut(k as usize)?;
                    if way == Way::Replace {
                        stack.open.pop();
                    }
                    stack.open(stack.next);
                    self.fire(k, Moment::Enter)
                }
                _ => {
                    let stack = self.shared.stacks.get_mut(k as usize)?;
                    stack.changed_by = None;
                    let script = stack.script as usize;
                    self.show_state(k);
                    self.shared.wake(script);
                    self.script.wake = 0;
                    return Some(next);
                }
            };
            phase += 1;
            self.count(t, phase);
            self.show_state(k);
        }
    }

    /// Begins the current state's function for this moment. False: it has none.
    fn fire(&mut self, k: u32, moment: Moment) -> bool {
        let Some(stack) = self.shared.stacks.get_mut(k as usize) else {
            return false;
        };
        let step = stack.top().map_or(NOWHERE, |state| state.does[moment as usize]);
        if step == NOWHERE {
            return false;
        }
        if stack.script == self.script.id {
            let now = self.shared.now;
            let Some(t) = self
                .script
                .called(self.program, now, step, None, &NO_INPUTS, k)
            else {
                return false;
            };
            // It runs in this frame even if its seat has had its turn.
            if let Some(thread) = self.script.thread_mut(t) {
                thread.nested = true;
            }
            self.script.fired.push(t);
        } else {
            self.script.turn.moved = true;
            self.script.calls_out.push(CallOut {
                to: (stack.script, 0),
                args: NO_INPUTS.0,
                reply: None,
                state: Some((k, step)),
            });
        }
        stack.running = true;
        true
    }

    /// After the script's own threads: what its states have begun, then the current ones go on.
    pub(super) fn run_states(&mut self) {
        self.run_fired();
        for k in 0..self.program.stacks.len() as u32 {
            let k = self.script.first_stack + k;
            let stack = self.shared.stacks.get(k as usize);
            if stack.is_some_and(|s| !s.running && s.changed_by.is_none()) && !self.over() {
                self.fire(k, Moment::Update);
            }
        }
        self.run_fired();
    }

    fn run_fired(&mut self) {
        while !self.over() {
            let Some(t) = self.script.fired.pop() else {
                return;
            };
            if let Some(thread) = self.script.thread_mut(t) {
                thread.nested = false;
            }
            self.run_thread(t);
        }
    }

    /// Puts what can be asked of a stack into the variables of its script.
    fn show_state(&mut self, k: u32) {
        let Some(stack) = self.shared.stacks.get(k as usize) else {
            return;
        };
        let current = stack.top().map_or(u64::MAX, |state| state.name);
        let shown = [
            (stack.current, Value::Symbol(current)),
            (stack.changing, Value::Flag(stack.changed_by.is_some())),
        ];
        let script = stack.script;
        for (variable, value) in shown {
            let Some(owner) = self.script_number(script) else {
                return;
            };
            let before = std::mem::take(&mut owner.assigned);
            owner.assign(variable as usize, value, Text::EMPTY);
            if std::mem::replace(&mut owner.assigned, before) {
                self.script.turn.moved = true;
                self.shared.assigned += 1;
            }
        }
    }
}
