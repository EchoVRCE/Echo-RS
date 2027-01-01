//! Scripts that start and stop other scripts. As in the game, what a step asks for happens when the frame is over.

use super::{Frame, IDLE, Look, Script, Seats, Shared, Thread};
use crate::host::Host;
use crate::limits::price;
use crate::program::{Arg, Do, On, Program};
use crate::value::symbol_of;

/// The key under which [`super::Places`] has every script, by its object and component.
pub(crate) const SCRIPT: u64 = symbol_of(b"RunScriptNode");
/// The count of a thread that waits for a script which never began: as in the game, it waits for good.
const FOR_GOOD: i32 = -1;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Switch {
    Run,
    Stop,
    /// Runs the script, waits until it has no thread left, and stops it.
    Sub,
}

/// What becomes of a script at the end of the frame.
#[derive(Clone, Copy)]
pub(crate) struct Switched {
    pub script: u32,
    pub runs: bool,
    /// The script whose variables for objects it takes over.
    pub heir_of: Option<u32>,
}

impl Script {
    pub fn arm_starts<H>(&mut self, p: &Program<H>, now: i64, on: On) {
        for (k, start) in p.starts.iter().enumerate().filter(|(_, start)| start.on == on) {
            let thread = Thread {
                step: start.step,
                start: k as u16,
                init: on == On::Init,
                ..IDLE
            };
            self.arm(now, thread, p.threads);
        }
    }

    pub fn begin_run<H>(&mut self, p: &Program<H>, now: i64) {
        if !self.stopped && !std::mem::replace(&mut self.runs, true) {
            self.arm_starts(p, now, On::Run);
        }
    }

    /// Ends all threads, whatever began them, but only if the script was set running. Events begin new ones.
    pub fn end_run<H>(&mut self, p: &Program<H>, shared: &mut Shared) {
        if !std::mem::take(&mut self.runs) {
            return;
        }
        let mut from = 0;
        while let Some(t) = self.busy.next(from) {
            if let Some(thread) = self.thread(t).filter(|thread| thread.count > 0) {
                let step = p.steps.get(thread.step as usize);
                if let Some(Do::Script(Switch::Sub, _)) = step.map(|s| &s.what) {
                    shared.switched.push(Switched {
                        script: thread.count as u32 - 1,
                        runs: false,
                        heir_of: None,
                    });
                }
            }
            from = t + 1;
        }
        self.threads.clear();
        self.fired.clear();
        (self.busy, self.rooms) = (Seats::new(p.seats), Seats::new(p.seats));
        for (count, start) in self.of_start.iter_mut().zip(&p.starts) {
            if !start.once {
                *count = 0;
            }
        }
        self.life = self.life.wrapping_add(1);
        self.wake = 0;
        self.let_go(&mut shared.answers);
        shared.let_go_of_states(self.id);
    }

    fn has_threads(&self) -> bool {
        !self.stopped && self.busy.next(0).is_some()
    }
}

impl<H: Host> Frame<'_, H> {
    /// `inputs`: object, component and, for a sub script, whether to run it at all.
    pub(super) fn switch_script(&mut self, t: u16, thread: &Thread, what: Switch, inputs: [Arg; 3], next: Look) -> Option<Look> {
        if thread.count == FOR_GOOD {
            return Some(self.sleep(i64::MAX));
        }
        if thread.count > 0 {
            let script = thread.count as u32 - 1;
            let begins = thread.arrived == self.shared.now;
            if begins || self.script_number(script).is_some_and(|s| s.has_threads()) {
                return Some(self.sleep(0));
            }
            self.switch(script, false, None);
            return Some(next);
        }
        let [actor, component, condition] = inputs.map(|arg| self.get(arg));
        self.script.work = self.script.work.saturating_add(price::FIND);
        if self.over() {
            return None;
        }
        let actor = actor.somebody().unwrap_or(self.script.actor);
        let component = component.somebody();
        let found = self.shared.state_stacks.find(actor, SCRIPT, component);
        let script = found.map(|place| place.0).filter(|script| {
            let named = |part| self.script_number(*script).is_some_and(|s| [s.part, s.module].contains(&part));
            component.is_none_or(named)
        });
        if what != Switch::Sub {
            if let Some(script) = script {
                self.switch(script, what == Switch::Run, None);
            }
            return Some(next);
        }
        match script.filter(|_| condition.flag()) {
            Some(script) => {
                self.switch(script, true, Some(self.script.id));
                self.count(t, script as i32 + 1);
                Some(self.sleep(0))
            }
            None => {
                self.count(t, FOR_GOOD);
                Some(self.sleep(i64::MAX))
            }
        }
    }

    fn switch(&mut self, script: u32, runs: bool, heir_of: Option<u32>) {
        let size = self.script_number(script).map_or(0, |s| s.threads.len() + s.of_start.len());
        self.script.work = self.script.work.saturating_add(size as u32);
        self.script.turn.moved = true;
        self.shared.switched.push(Switched { script, runs, heir_of });
    }
}
