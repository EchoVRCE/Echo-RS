//! What the game's engine itself tells a map's scripts, under the names it uses: players who come and go, change teams
//! and spawn, the disc in a hand, changed variables. Damage and death are told in `steps_damage`.

use echo_script::{Event, symbol};

use super::*;

const JOINED: u64 = symbol("delegate_onlobbymemberjoined");
const LEFT: u64 = symbol("delegate_onlobbymemberleft");
const TEAM_CHANGED: u64 = symbol("delegate_onlobbymemberteamchanged");
const ALIGNMENT_CHANGED: u64 = symbol("delegate_onlobbymemberalignmentchanged");
const SPAWNED: u64 = symbol("delegate_onlobbymemberspawned");
const ACTOR_CHANGED: u64 = symbol("delegate_onlobbymemberactorchanged");
const GRAB: u64 = symbol("delegate_OnNetTouchGrab");
const RELEASE: u64 = symbol("delegate_OnNetTouchRelease");
const OWNER_CHANGED: u64 = symbol("delegate_OnNetTouchOwnershipTransfer");
pub const OF_TOUCH: [u64; 3] = [GRAB, RELEASE, OWNER_CHANGED];
const VAR_CHANGED: u64 = symbol("delegate_onnetvarchanged");

// What the disc's new holder did, for his team where there are two names (blue, orange). About no object.
const SAVE: u64 = symbol("nevt_player_save");
const STOLEN: u64 = symbol("nevt_disc_stolen");
const INTERCEPTED: [u64; 2] = [symbol("nevt_blue_intercepted"), symbol("nevt_orange_intercepted")];
const GAINED: [u64; 2] = [symbol("nevt_blue_gains_possession"), symbol("nevt_orange_gains_possession")];
const CLEARED: [u64; 2] = [symbol("nevt_blue_cleared_disc"), symbol("nevt_orange_cleared_disc")];
const PUNCHED: u64 = symbol("nevt_player_punched");

// The parts of an object these events come from.
const TOUCH: u64 = symbol("R14NetTouchInteract");
const REMOTE_PLAYER: u64 = symbol("R14RemotePlayer");
const PUNCHABLE: u64 = symbol("R14NetPunchable");
const FLAG: u64 = symbol("R14Flag");
const GLOBAL_VARS: u64 = symbol("global_vars");
/// The object that has the shared variables.
const VARS_OBJECT: u64 = symbol("mp_echovr_actor");

/// What the engine notices about the disc or a punch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Noticed {
    Save,
    Steal,
    Interception,
    /// A disc nobody had for a while is picked up.
    Possession,
    Clear,
    Punch,
}

impl Noticed {
    fn event(self, team: u8) -> Option<u64> {
        let of_team = |names: [u64; 2]| names.get(usize::from(team)).copied();
        match self {
            Noticed::Save => Some(SAVE),
            Noticed::Steal => Some(STOLEN),
            Noticed::Interception => of_team(INTERCEPTED),
            Noticed::Possession => of_team(GAINED),
            Noticed::Clear => of_team(CLEARED),
            Noticed::Punch => Some(PUNCHED),
        }
    }
}

/// Whether a player's game is through its loading screen.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum InLevel {
    No,
    /// It never said so, and has had more than enough time.
    Assumed,
    Yes,
}

/// What the scripts know of a player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Told {
    actor: u64,
    team: u8,
    in_level: InLevel,
}

impl Told {
    /// Whether they have heard that he spawned.
    pub(super) fn spawned(&self) -> bool {
        self.in_level != InLevel::No
    }
}

/// The result's screen and the podium's buttons wait for it.
const CELEBRATION: u64 = symbol("evt_mpl_start_postmatch_celebration");
/// As in recorded matches, after `net_celebration_active`.
const CELEBRATION_BEGINS: Duration = Duration::from_millis(3040);
/// The result's script first waits until the player on this PC has been moved. A server has none, and a script that still
/// waits misses the next match's celebration.
const TELEPORTED: u64 = symbol("evt_on_teleport_finished");

/// How far a match's celebration is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Celebration {
    Since(Instant),
    /// The scripts heard of it in this frame.
    ToldIn(u64),
    Runs,
}

/// Compares each player with what the scripts were last told of him, and passes on which variables the server's rules
/// changed.
pub fn before(s: &mut Session) {
    s.tell_of_celebration();
    s.other_goals_count();
    let mut changed = std::mem::take(&mut s.scripts.of_rules);
    for key in changed.drain(..) {
        if let Some(key) = s.scripts.vars.map_name(key) {
            s.tell_var_changed(key);
        }
    }
    s.scripts.of_rules = changed;
    for addr in s.slot_addr.into_iter().flatten() {
        let Some(p) = s.peers.get_mut(&addr).filter(|p| p.stage == Stage::Joined) else { continue };
        let Some(slot) = p.slot else { continue };
        let now = Told { actor: player_actor(slot, p.generation.unwrap_or(p.genidx)), team: p.team, in_level: p.in_level() };
        if p.told == Some(now) {
            continue;
        }
        let was = p.told.replace(now);
        s.scripts.players_changed = true;
        let mut tell = |name| s.scripts.heard.push(Event { sender: now.actor, ..Event::about(name, now.actor) });
        if was.is_none() {
            tell(JOINED);
        }
        let known = was.unwrap_or(Told { in_level: InLevel::No, ..now });
        if known.actor != now.actor {
            tell(ACTOR_CHANGED);
        }
        if known.team != now.team {
            tell(TEAM_CHANGED);
            tell(ALIGNMENT_CHANGED);
        }
        // Told again when an assumed one really comes: what they did to him before was lost.
        if now.in_level > known.in_level {
            tell(SPAWNED);
        }
    }
    s.tell_deeds();
    steps_guns::tell(s);
    steps_magazines::tell(s);
    s.tell_stuns();
    s.tell_disc_zone();
}

impl Session {
    /// No script sends it, on any stock level: in the original it comes from outside them.
    pub(super) fn tell_of_celebration(&mut self) {
        // A flag is the lowest byte: combat maps start this one with others set.
        if self.scripts.vars.get(VAR_CELEBRATION).unwrap_or(0) & 0xff == 0 {
            self.scripts.celebrates = None;
            return;
        }
        let (now, frame) = (self.scripts.now(), self.scripts.frames);
        match *self.scripts.celebrates.get_or_insert(Celebration::Since(now)) {
            Celebration::Since(since) if now.saturating_duration_since(since) >= CELEBRATION_BEGINS => {
                self.scripts.celebrates = Some(Celebration::ToldIn(frame));
                self.tell_scripts(Event::new(CELEBRATION, Event::NOBODY));
            }
            Celebration::ToldIn(told) if frame > told => {
                self.scripts.celebrates = Some(Celebration::Runs);
                self.tell_scripts(Event::new(TELEPORTED, Event::NOBODY));
            }
            _ => (),
        }
    }

    /// Compared once a frame: a player's game sends about one pose in each, and can't fill the scripts' events with more.
    fn tell_deeds(&mut self) {
        for slot in 0..MAX_SLOTS {
            let player = self.slot_addr[slot].and_then(|addr| self.peers.get(&addr));
            let now = player.and_then(|p| {
                let plays = p.told.is_some_and(|t| t.spawned()) && !matches!(p.team, TEAM_SPECTATOR | TEAM_MODERATOR);
                let pose = p.tape_pose.as_deref().filter(|_| plays)?;
                Some((player_actor(slot, p.generation.unwrap_or(p.genidx)), steps_players::Deeds::of(pose)))
            });
            let was = std::mem::replace(&mut self.scripts.deeds[slot], now);
            let Some((actor, does)) = now else { continue };
            let did = was.filter(|(before, _)| *before == actor).map(|(_, did)| did).unwrap_or_default();
            did.changes(does, |name| self.tell_scripts(Event { module: REMOTE_PLAYER, ..Event::about(symbol(name), actor) }));
        }
    }

    /// `body`: a stun as it goes out to the players, `[victim's user id u32]..`.
    pub(in crate::engine::session) fn note_stun(&mut self, body: &[u8]) {
        let Some(victim) = body.first_chunk().map(|id| u32::from_le_bytes(*id)) else { return };
        if self.scripts.on
            && let Some(slot) = self.player_slot(self.actor_of(victim))
        {
            self.scripts.stunned |= 1 << slot;
        }
    }

    /// Each player at most once a frame, however many punches his attackers' games report.
    fn tell_stuns(&mut self) {
        let stunned = std::mem::take(&mut self.scripts.stunned);
        for slot in (0..MAX_SLOTS).filter(|slot| stunned & 1 << slot != 0) {
            let Some(p) = self.slot_addr[slot].and_then(|addr| self.peers.get(&addr)) else { continue };
            let actor = player_actor(slot, p.generation.unwrap_or(p.genidx));
            for name in [symbol("delegate_OnHit"), symbol("delegate_OnStun")] {
                self.tell_scripts(Event { module: PUNCHABLE, ..Event::about(name, actor) });
            }
        }
    }

    /// The disc came where a goal gives other points (`CR15FlagCS::Update`), one event for each such goal.
    fn tell_disc_zone(&mut self) {
        if !self.scripts.on || !self.follows_disc {
            return;
        }
        let Some(disc) = self.map.as_ref().and_then(|m| m.disc()) else { return };
        let at = self.disc_body().p.map(|m| (m * 1000.0) as i32);
        let mut zones = std::mem::take(&mut self.scripts.disc_zones);
        let known = zones.len() == self.arena.goals.len();
        zones.resize(self.arena.goals.len(), 0);
        let mut changed = 0;
        for (zone, goal) in zones.iter_mut().zip(self.arena.goals.iter()) {
            let now = goal.throw_from(at).zone;
            changed += usize::from(known && std::mem::replace(zone, now) != now);
            *zone = now;
        }
        self.scripts.disc_zones = zones;
        for _ in 0..changed {
            self.tell_scripts(Event { module: FLAG, ..Event::about(symbol("delegate_OnPointScoreZoneChanged"), disc) });
        }
    }

    /// Only while a match is played, as in the original (`CR15NetGameplay::UpdateTrackingStatsArena`, `Stun`).
    pub(in crate::engine::session) fn tell_noticed(&mut self, what: Noticed, team: u8) {
        if self.script_points && self.script_plays()
            && let Some(event) = what.event(team)
        {
            self.tell_scripts(Event::new(event, Event::NOBODY));
        }
    }

    /// The player is out of his slot when the scripts hear it.
    pub(in crate::engine::session) fn tell_left(&mut self, told: Option<Told>) {
        self.scripts.players_changed = true;
        if let Some(Told { actor, .. }) = told {
            self.tell_scripts(Event { sender: actor, ..Event::about(LEFT, actor) });
        }
    }

    /// The main disc's holder or owner is another now.
    pub(in crate::engine::session) fn tell_disc_touched(&mut self, was: (u32, bool), now: (u32, bool)) {
        let object = self.map.as_ref().and_then(|m| m.disc()).unwrap_or(Event::NOBODY);
        self.tell_touched(object, was, now);
    }

    /// The same for a disc by its object.
    pub(super) fn tell_touched(&mut self, object: u64, was: (u32, bool), now: (u32, bool)) {
        if !self.scripts.on {
            return;
        }
        let of_disc = |name, sender| Event { name, object, module: TOUCH, sender };
        if now.1 && was != now {
            self.tell_scripts(of_disc(GRAB, Event::NOBODY));
        } else if was.1 && !now.1 {
            self.tell_scripts(of_disc(RELEASE, Event::NOBODY));
        }
        if was.0 != now.0 {
            self.tell_scripts(of_disc(OWNER_CHANGED, self.actor_of(now.0)));
        }
    }

    /// `key`: the map's own name of the variable.
    pub(in crate::engine::session) fn tell_var_changed(&mut self, key: u64) {
        self.tell_scripts(Event { name: VAR_CHANGED, object: VARS_OBJECT, module: GLOBAL_VARS, sender: key });
    }
}
