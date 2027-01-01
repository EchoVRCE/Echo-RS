//! What scripts do with the objects the server moves: the main disc, other discs and loose objects, by their names. For any
//! other name, and while the scripts are `silent`, nothing happens.

use echo_script::Event;

use super::steps_objects::objects::{self, Turn, V3};
use super::*;
use crate::engine::body::Body;
use crate::engine::props::loose::{Loose, Place};

/// The main disc, held still: where, and the speed and spin it goes on with.
pub type Kept = ((i32, i32, i32), V3, V3);

impl Session {
    fn loose_place(&self, actor: u64) -> Option<(&Loose, Place)> {
        let loose = &self.fixtures.as_ref()?.loose;
        Some((loose, loose.named(actor)?))
    }

    fn change_loose(&mut self, actor: u64, change: impl FnOnce(&mut Loose, Place, Instant)) {
        if self.scripts.silent {
            return;
        }
        let Some(loose) = self.fixtures.as_mut().map(|f| &mut f.loose) else { return };
        let Some(place) = loose.named(actor) else { return };
        change(loose, place, Instant::now());
        self.loose_taken_back();
    }

    pub(super) fn flying(&self, actor: u64) -> bool {
        self.is_disc(actor) || self.loose_place(actor).is_some()
    }

    pub(super) fn flying_body(&self, actor: u64) -> Option<Body> {
        if self.is_disc(actor) {
            return Some(self.disc_body());
        }
        self.loose_place(actor).map(|(loose, place)| loose.body_at(place))
    }

    /// Whose it is (all bits set: the server's), and whether he has it in his hand.
    pub(super) fn flying_owner(&self, actor: u64) -> Option<(u32, bool)> {
        if self.is_disc(actor) {
            return Some(self.disc_touched());
        }
        let (loose, place) = self.loose_place(actor)?;
        let (set, entry) = loose.key(place);
        let owner = self.touch.get(&(set.into(), entry)).map_or(u32::MAX, |t| t.owner);
        Some((owner, owner != u32::MAX && loose.held(place)))
    }

    /// The server takes it and holds it at `at`, free to grab.
    pub(super) fn flying_put(&mut self, actor: u64, at: V3) {
        if self.is_disc(actor) {
            return self.put_disc(at);
        }
        let at = at.map(|x| x.clamp(-250.0, 250.0));
        self.change_loose(actor, |loose, place, now| loose.put(place, at, now));
        self.nobody_had(actor);
    }

    /// As in the game, one that moves by itself isn't put there: it gets the speed that brings it there within a frame, and
    /// flies on. Any other one stands there.
    pub(super) fn flying_place(&mut self, actor: u64, at: V3) {
        match self.flying_body(actor) {
            Some(body) if self.flying_free(actor) && matches!(self.flying_owner(actor), Some((u32::MAX, _))) => {
                let speed = std::array::from_fn(|i| (at[i] - body.p[i]) * frame_hz() as f32);
                self.scripts.state.physics.sent = Some(steps_physics::Sent { actor, to: at, speed: body.v, spin: body.w, frame: self.scripts.frames });
                self.flying_throw(actor, speed, body.w);
            }
            _ => self.flying_put(actor, at),
        }
    }

    /// Whether it moves by itself. The main disc has no flight without speed.
    fn flying_free(&self, actor: u64) -> bool {
        match self.loose_place(actor) {
            Some((loose, place)) => loose.is_free(place),
            None => self.arena.sim.is_some(),
        }
    }

    /// The server puts it there, turned like this.
    pub(super) fn flying_teleport(&mut self, actor: u64, at: V3, turn: Turn) {
        self.flying_put(actor, at);
        self.flying_lay(actor, turn);
    }

    /// A loose object that the server takes along a way.
    pub(super) fn flying_carry(&mut self, actor: u64, at: V3, turn: Turn, speed: V3) {
        let at = at.map(|x| x.clamp(-250.0, 250.0));
        self.change_loose(actor, |loose, place, now| loose.carry(place, at, turn, speed, now));
    }

    fn flying_lay(&mut self, actor: u64, turn: Turn) {
        if !self.is_disc(actor) {
            return self.change_loose(actor, |loose, place, now| loose.lay(place, turn, now));
        }
        if self.scripts.silent {
            return;
        }
        if self.arena.parked.is_none() {
            self.put_disc(self.disc_body().p);
        }
        self.arena.parked_turn = Some((turn, [0.0; 3]));
    }

    /// As in the game, one that moves by itself isn't put into the turn: it gets the spin that brings it there within a
    /// frame, and keeps it. One that is held still stands turned. One that a player has is moved by his game alone.
    pub(super) fn flying_turn(&mut self, actor: u64, turn: Turn) {
        let (Some((u32::MAX, _)), Some(body)) = (self.flying_owner(actor), self.flying_body(actor)) else { return };
        if self.flying_free(actor) {
            let spin = objects::between(body.q, turn).map(|x| x * frame_hz() as f32);
            self.flying_throw(actor, body.v, spin);
        } else {
            self.flying_lay(actor, turn);
        }
    }

    /// The server takes it where it is and throws it (m/s and rad/s in the world). It stays the last holder's shot.
    pub(super) fn flying_throw(&mut self, actor: u64, speed: V3, spin: V3) {
        if !self.is_disc(actor) {
            return self.change_loose(actor, |loose, place, now| loose.throw(place, speed, spin, now));
        }
        if let Some((_, v, w)) = self.kept_disc() {
            (*v, *w) = (speed, spin);
        } else {
            self.throw_disc(speed, spin);
        }
    }

    /// Back to the server, moving as it did.
    pub(super) fn flying_take(&mut self, actor: u64) {
        if !self.is_disc(actor) {
            return self.change_loose(actor, |loose, place, now| loose.take(place, now));
        }
        if !self.scripts.silent && !self.arena.server_disc {
            self.arena.park_disc();
        }
    }

    /// `still`: the server takes it and it stands, free to grab. Otherwise it goes on as it moved, unless somebody had it or
    /// it was put elsewhere since.
    pub(super) fn flying_freeze(&mut self, actor: u64, still: bool) {
        if !self.is_disc(actor) {
            return self.change_loose(actor, |loose, place, now| loose.freeze(place, still, now));
        }
        let kept = self.kept_disc().map(|(_, v, w)| (*v, *w));
        if still && kept.is_none() && !self.scripts.silent {
            let Body { v, w, .. } = self.disc_body();
            self.throw_disc([0.0; 3], [0.0; 3]);
            self.scripts.state.discs.kept = self.arena.parked.map(|at| (at, v, w));
        } else if !still && let Some((v, w)) = kept {
            self.scripts.state.discs.kept = None;
            self.throw_disc(v, w);
        }
    }

    /// Off, a loose object is neither moved, sent nor for anyone to take; back on it lies where it was. The main disc
    /// is only held still (see `switch_object`): the match always has one.
    pub(super) fn flying_switch(&mut self, actor: u64, on: bool) {
        self.change_loose(actor, |loose, place, now| loose.switch(place, on, now));
    }

    /// Which walls a loose object goes through. The main disc's is with the walls.
    pub(super) fn flying_filter(&mut self, actor: u64, filter: crate::engine::walls::doors::Filter) {
        self.change_loose(actor, |loose, place, _| loose.set_filter(place, filter));
    }

    /// The time since a player last had this disc in his hand starts again.
    pub(super) fn flying_untouched(&mut self, actor: u64) {
        if self.is_disc(actor) {
            let touch = &mut self.scripts.state.objects.disc_touch;
            (touch.free_since, touch.free_for) = (Some(Instant::now()), 0.0);
        } else if actor != Event::NOBODY {
            self.forget_when_other_was_held(actor);
        }
    }

    /// What the main disc goes on with, if it still stands where it was held still.
    fn kept_disc(&mut self) -> Option<&mut Kept> {
        let a = &self.arena;
        let stands = a.parked.filter(|_| a.server_disc && a.sim.is_none());
        self.scripts.state.discs.kept.as_mut().filter(|k| stands == Some(k.0))
    }
}
