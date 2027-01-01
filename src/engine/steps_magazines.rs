//! The grenades players take out, throw and put back, as a map's scripts hear of them (`R14NetMagazine`).
//!
//! The scripts sit on one object for each kind of grenade, `r15_ord_` and the item's name, and every grenade of that kind
//! runs them. Here the object is there once: it hears of one grenade in a frame, and what a script asks then is answered
//! for that one. A script that waits before it asks may get the next one's answers.
//!
//! `delegate_OnTypeChanged` isn't raised: in the original only a grenade's `SetType` does, and nothing calls it.

use echo_script::Value;

use super::steps_elsewhere::NO_NAME;
use super::steps_objects::own_if_unset;
use super::steps_players::user_of;
use super::*;
use crate::engine::gear::{DEPOSIT_MAGAZINE, MAGAZINE_STATE, SPAWN_MAGAZINE};

const PART: u64 = symbol("R14NetMagazine");
/// A server has no player of its own, so everyone's are remote.
const SPAWNED: u64 = symbol("delegate_OnSpawnedRemote");
const STATE_CHANGED: u64 = symbol("delegate_OnStateChanged");
const DEPOSITED: u64 = symbol("delegate_OnDeposited");
const OBJECT_NAME: &str = "r15_ord_";
const LONGEST_NAME: usize = 32;
/// More than a full match has at once. The oldest goes first.
const MOST_MAGS: usize = 64;
const MOST_NEWS: usize = 256;

#[derive(Clone, Copy)]
pub struct Mag {
    pub id: [u8; 8],
    pub item: [u8; 8],
    object: u64,
    owner: u64,
    state: Option<u64>,
}

#[derive(Default)]
pub struct State {
    mags: VecDeque<Mag>,
    news: VecDeque<(u64, Mag)>,
    /// The one each object heard of last.
    told: HashMap<u64, Mag>,
}

impl State {
    pub fn told_of(&self, object: u64) -> Option<Mag> {
        self.told.get(&object).copied()
    }

    fn add_news(&mut self, event: u64, mag: Mag) {
        if self.news.len() < MOST_NEWS {
            self.news.push_back((event, mag));
        }
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    const OF_PART: &[&str] = &["actor", "component"];
    fn asked(s: &Session, object: u64, answer: fn(Mag) -> Value) -> Value {
        s.scripts.state.magazines.told_of(object).map_or(NO_NAME, answer)
    }
    vec![
        HostStep::ask("R15NetMagazineGetStateExpression", "output", &["magazinecomponent", "selfactor"], |s, c| {
            asked(s, own_if_unset(c, 1), |mag| mag.state.map_or(NO_NAME, Value::Symbol))
        }),
        HostStep::ask("R15NetMagazineTypeExpression", "output", &["actor", "componentname"], |s, c| {
            asked(s, own_if_unset(c, 0), |mag| Value::Symbol(u64::from_le_bytes(mag.item)))
        }),
        HostStep::ask("R15NetMagazineOwnerExpression", "output", OF_PART, |s, c| asked(s, own_if_unset(c, 0), |mag| user_of(mag.owner))),
    ]
}

/// The object of an item of which only the name's hash is known. The hash is linear: the name's own bytes count the same
/// whatever stands before them, so only its length has to be tried.
fn object_of(item: u64, is_there: impl Fn(u64) -> bool) -> Option<u64> {
    const POLYNOMIAL: u64 = 0x2b59_2653_5897_936a;
    let no_byte = |hash: u64| {
        let top = hash >> 56;
        (0..8).filter(|bit| top >> bit & 1 == 1).fold(hash << 8, |sum, bit| sum ^ POLYNOMIAL << bit)
    };
    std::iter::successors(Some(symbol(OBJECT_NAME) ^ !0), |hash| Some(no_byte(*hash)))
        .skip(1)
        .take(LONGEST_NAME)
        .map(|hash| hash ^ item)
        .find(|object| is_there(*object))
}

fn about(event: u64, object: u64) -> Event {
    Event { module: PART, ..Event::about(event, object) }
}

impl Session {
    /// A player's message about a grenade. Nothing is kept of kinds without a script.
    pub(in crate::engine::session) fn tell_scripts_of_magazine(&mut self, from: SocketAddr, ty: u64, body: &[u8]) {
        let Some(map) = &self.scripts.map else { return };
        let field = |at: usize| -> [u8; 8] { std::array::from_fn(|k| body[at + k]) };
        let state = &mut self.scripts.state.magazines;
        match (ty, body.len()) {
            (SPAWN_MAGAZINE, 40) => {
                let (item, id) = (field(24), field(32));
                let Some(object) = object_of(u64::from_le_bytes(item), |object| map.runs_on(object)) else { return };
                let Some((p, slot)) = self.peers.get(&from).and_then(|p| Some((p, p.slot?))) else { return };
                let mag = Mag { id, item, object, owner: player_actor(slot, p.generation.unwrap_or(p.genidx)), state: None };
                state.mags.retain(|m| m.id != id);
                if state.mags.len() == MOST_MAGS {
                    state.mags.pop_front();
                }
                state.mags.push_back(mag);
                state.add_news(SPAWNED, mag);
            }
            (MAGAZINE_STATE, 24) => {
                let (id, now) = (field(8), Some(u64::from_le_bytes(field(16))));
                let Some(mag) = state.mags.iter_mut().find(|m| m.id == id && m.state != now) else { return };
                mag.state = now;
                let mag = *mag;
                state.add_news(STATE_CHANGED, mag);
            }
            (DEPOSIT_MAGAZINE, 16) => {
                let id = field(8);
                let Some(at) = state.mags.iter().position(|m| m.id == id) else { return };
                if let Some(mag) = state.mags.remove(at) {
                    state.add_news(DEPOSITED, mag);
                }
            }
            _ => {}
        }
    }
}

/// Once a frame: every object hears of one grenade at most, the others wait their turn.
pub fn tell(s: &mut Session) {
    let news = std::mem::take(&mut s.scripts.state.magazines.news);
    let mut objects = Vec::new();
    for (event, mag) in news {
        if objects.contains(&mag.object) {
            s.scripts.state.magazines.news.push_back((event, mag));
            continue;
        }
        objects.push(mag.object);
        s.scripts.state.magazines.told.insert(mag.object, mag);
        s.tell_scripts(about(event, mag.object));
    }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, match_with, run};
    use super::*;

    /// A map with a script on this object.
    fn map_with_script_on(object: u64) -> Box<Map<Session>> {
        let program = format!(
            r#"{{"program": 1, "name": "t", "threads": 1, "functions": [], "needs": [], "values": [], "starts": [{{"on": "start", "step": 0}}],
            "vars": [{{"name": "heard", "type": "flag", "hash": "{:016x}"}}],
            "steps": [{{"id": "1", "do": "SetVariable", "var": 0, "in": {{"value": {{"b": true}}}}, "next": []}}]}}"#,
            symbol("heard")
        );
        let program = echo_script::Program::<Session>::load(&program, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
        Box::new(Map::new(vec![echo_script::Row::new(Arc::new(program), object, 8)], 1, Limits::default()).unwrap())
    }

    /// Guards the three events of a grenade, one grenade of a kind in a frame, and that a script's own blast adds nothing
    /// to the one `gear` does.
    #[test]
    fn scripts_hear_of_a_grenade_and_its_blast_comes_once() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let from = s.slot_addr[0].unwrap();
        let object = symbol("r15_ord_det");
        (s.scripts.on, s.scripts.map) = (true, Some(map_with_script_on(object)));
        let (det, first, second) = (symbol("det"), 1_u64, 2_u64);
        let body = |words: &[u64]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        for id in [first, second] {
            s.tell_scripts_of_magazine(from, SPAWN_MAGAZINE, &body(&[0, 0, 0, det, id]));
        }
        s.tell_scripts_of_magazine(from, SPAWN_MAGAZINE, &body(&[0, 0, 0, symbol("arc"), 3]));
        for _ in 0..2 {
            s.tell_scripts_of_magazine(from, MAGAZINE_STATE, &body(&[0, first, 0x77]));
        }
        s.tell_scripts_of_magazine(from, DEPOSIT_MAGAZINE, &body(&[0, first]));
        s.scripts.map = None;
        let mut told = Vec::new();
        for _ in 0..5 {
            tell(&mut s);
            let heard = std::mem::take(&mut s.scripts.heard);
            assert!(heard.len() <= 1 && heard.iter().all(|e| (e.object, e.module) == (object, PART)));
            let mag = s.scripts.state.magazines.told_of(object).unwrap();
            assert_eq!((mag.owner, mag.item), (actor(0), det.to_le_bytes()));
            told.extend(heard.iter().map(|e| (e.name, u64::from_le_bytes(mag.id), mag.state)));
        }
        let state = Some(0x77);
        assert_eq!(told, [(SPAWNED, first, None), (SPAWNED, second, None), (STATE_CHANGED, first, state), (DEPOSITED, first, state)]);
        run(&mut s, "R15NetActivateExplosionNode", &format!(r#"{{"actor": {{"s": "{object:016x}"}}}}"#));
        assert!(s.scripts.heard.is_empty(), "the blast is left to `gear`");
        assert_eq!(s.peers[&from].t.queued_reliable.len(), 0);
    }

    /// Guards that a script finds the object of an item it only knows by its hash.
    #[test]
    fn an_items_object_is_found() {
        for item in ["det", "burst", "a longer name of a modder's"] {
            let object = symbol(&format!("{OBJECT_NAME}{item}"));
            assert_eq!(object_of(symbol(item), |o| o == object), Some(object), "{item}");
        }
        assert_eq!(object_of(symbol("det"), |_| false), None);
    }
}
