//! The lobby owner's record: values by name that every player's game has a copy of. A dedicated server owns its lobby, so
//! its scripts write the record and `SNSLobbyOwnerState` takes it to the players. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Text, Value, symbol};
use serde_json::json;

use super::*;

const MOST_ENTRIES: usize = 64;
/// Every change sends the whole record to everybody.
const BETWEEN_SENDS: Duration = Duration::from_millis(100);
/// What the server itself keeps in the record. The players' games go by it, so no script may change it.
const OF_THE_SERVER: [&str; 7] = ["battlepassstatgroup", "gametype", "ingame", "level", "starttime", "team", "user"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kept {
    Flag(bool),
    Int(i32),
    Real(f32),
    Symbol(u64),
    Text(Text),
}

#[derive(Default)]
pub struct State {
    entries: Vec<(String, Kept)>,
    changed: bool,
    sent: Option<Instant>,
}

impl State {
    fn get(&self, key: &str) -> Option<Kept> {
        self.entries.iter().find(|e| e.0 == key).map(|e| e.1)
    }

    fn set(&mut self, key: &str, value: Kept) -> Act {
        let first = key.split('|').next().unwrap_or_default();
        if first.is_empty() || OF_THE_SERVER.contains(&first) {
            return Act::Dropped;
        }
        let is_full = self.entries.len() >= MOST_ENTRIES;
        match self.entries.iter_mut().find(|e| e.0 == key) {
            Some(entry) if entry.1 == value => return Act::Done,
            Some(entry) => entry.1 = value,
            None if is_full => return Act::Dropped,
            None => self.entries.push((key.to_owned(), value)),
        }
        self.changed = true;
        Act::Done
    }

    /// `a|b` is `b` within `a`, as everywhere in the game's own JSON.
    pub fn add_to(&self, record: &mut serde_json::Value) {
        'entries: for (key, value) in &self.entries {
            let mut place = &mut *record;
            for part in key.split('|') {
                let Some(within) = place.as_object_mut() else { continue 'entries };
                place = within.entry(part).or_insert_with(|| json!({}));
            }
            *place = match value {
                Kept::Flag(on) => json!(on),
                Kept::Int(n) => json!(n),
                Kept::Real(x) => json!(x),
                // The game's JSON has whole numbers with a sign only.
                Kept::Symbol(name) => json!(*name as i64),
                Kept::Text(text) => json!(text.as_str()),
            };
        }
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    const ASK: &[&str] = &["key", "defval"];
    const SET: &[&str] = &["key", "val"];
    vec![
        HostStep::ask("R15NetLobbyOwnerIntExpression", "output", ASK, |s, c| Value::Int(int(s, c).unwrap_or_else(|| c.int(1)))),
        HostStep::ask("R15NetLobbyOwnerIntExpression", "exists", ASK, |s, c| Value::Flag(int(s, c).is_some())),
        HostStep::ask("R15NetLobbyOwnerRealExpression", "output", ASK, |s, c| Value::Real(real(s, c).unwrap_or_else(|| c.real(1)))),
        HostStep::ask("R15NetLobbyOwnerRealExpression", "exists", ASK, |s, c| Value::Flag(real(s, c).is_some())),
        HostStep::ask("R15NetLobbyOwnerFlagExpression", "output", ASK, |s, c| Value::Flag(flag(s, c).unwrap_or_else(|| c.flag(1)))),
        HostStep::ask("R15NetLobbyOwnerFlagExpression", "exists", ASK, |s, c| Value::Flag(flag(s, c).is_some())),
        HostStep::ask("R15NetLobbyOwnerSymbolExpression", "output", ASK, |s, c| Value::Symbol(name(s, c).unwrap_or_else(|| c.symbol(1)))),
        HostStep::ask("R15NetLobbyOwnerSymbolExpression", "exists", ASK, |s, c| Value::Flag(name(s, c).is_some())),
        HostStep::ask_text("R15NetLobbyOwnerStringExpression", "output", ASK, |s, c| text(s, c).unwrap_or_else(|| Text::new(c.text(1)))),
        HostStep::ask("R15NetLobbyOwnerStringExpression", "exists", ASK, |s, c| Value::Flag(text(s, c).is_some())),
        HostStep::act("R15NetSetLobbyOwnerFlagNode", SET, |s, c| set(s, c, Kept::Flag(c.flag(1)))),
        HostStep::act("R15NetSetLobbyOwnerSymbolNode", SET, |s, c| set(s, c, Kept::Symbol(c.symbol(1)))),
        HostStep::act("R15NetSetLobbyOwnerStringNode", SET, |s, c| set(s, c, Kept::Text(Text::new(c.text(1))))),
        HostStep::act("R15NetSetLobbyOwnerIntNode", SET, |s, c| set(s, c, Kept::Int(c.int(1)))),
        HostStep::act("R15NetSetLobbyOwnerRealNode", SET, |s, c| {
            let value = c.real(1);
            if value.is_finite() { set(s, c, Kept::Real(value)) } else { Act::Dropped }
        }),
    ]
}

fn set(s: &mut Session, c: &Call, value: Kept) -> Act {
    s.scripts.state.lobby_owner.set(c.text(0), value)
}

/// What the record says under the name in input 0, the server's own entries among them.
fn kept(s: &Session, c: &Call) -> Option<Kept> {
    match c.text(0) {
        "gametype" => Some(Kept::Symbol(s.info.mode)),
        "level" => Some(Kept::Symbol(s.map_switch.map_or(s.info.level, |(level, _)| level))),
        "ingame" => Some(Kept::Flag(s.map_switch.is_none())),
        "starttime" => Some(Kept::Int(s.start_time() as i32)),
        key => s.scripts.state.lobby_owner.get(key),
    }
}

/// A symbol is a whole number there.
fn int(s: &Session, c: &Call) -> Option<i32> {
    match kept(s, c)? {
        Kept::Int(n) => Some(n),
        Kept::Symbol(name) => Some(name as i32),
        _ => None,
    }
}

fn flag(s: &Session, c: &Call) -> Option<bool> {
    if let Kept::Flag(on) = kept(s, c)? { Some(on) } else { None }
}

/// The game takes a text for the name it spells.
fn name(s: &Session, c: &Call) -> Option<u64> {
    match kept(s, c)? {
        Kept::Symbol(name) => Some(name),
        Kept::Int(n) => Some(i64::from(n) as u64),
        Kept::Text(text) => Some(symbol(text.as_str())),
        _ => None,
    }
}

fn text(s: &Session, c: &Call) -> Option<Text> {
    if let Kept::Text(text) = kept(s, c)? { Some(text) } else { None }
}

fn real(s: &Session, c: &Call) -> Option<f32> {
    match kept(s, c)? {
        Kept::Real(x) => Some(x),
        Kept::Int(n) => Some(n as f32),
        _ => None,
    }
}

/// Whether `after` has nothing to do.
pub fn settled(s: &Session) -> bool {
    !s.scripts.state.lobby_owner.changed
}

pub fn after(s: &mut Session) {
    let now = s.scripts.now();
    let state = &mut s.scripts.state.lobby_owner;
    if !state.changed || state.sent.is_some_and(|at| now.saturating_duration_since(at) < BETWEEN_SENDS) {
        return;
    }
    (state.changed, state.sent) = (false, Some(now));
    if !s.scripts.silent {
        s.publish_owner_state();
    }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::*;

    /// Guards what the players' games read: a script's values reach the record they get, and none of them can change what
    /// the server says of the match.
    #[test]
    fn a_scripts_values_reach_the_players() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let state = &mut s.scripts.state.lobby_owner;
        for (key, number) in [("rounds", Kept::Int(5)), ("rules|time", Kept::Real(90.5)), ("rounds", Kept::Int(7)), ("name", Kept::Text(Text::new("Echo")))] {
            assert!(matches!(state.set(key, number), Act::Done));
        }
        for key in ["user", "user|0", "level", ""] {
            assert!(matches!(state.set(key, Kept::Int(1)), Act::Dropped), "{key}");
        }
        assert_eq!((state.get("rounds"), state.get("round")), (Some(Kept::Int(7)), None));
        let sent = s.owner_state();
        let json: serde_json::Value = serde_json::from_slice(&sent[1..sent.len() - 1]).unwrap();
        assert_eq!((&json["rounds"], &json["rules"]["time"]), (&json!(7), &json!(90.5)));
        assert_eq!((&json["level"], &json["name"]), (&json!(s.info.level as i64), &json!("Echo")));
        let ask = |key: &str| format!(r#"{{"key": {{"t": "{key}"}}}}"#);
        let of = "R15NetLobbyOwnerSymbolExpression";
        let got = answers(&mut s, &[(of, "symbol output", &ask("name")), (of, "symbol output", &ask("rounds")), ("R15NetLobbyOwnerFlagExpression", "exists", &ask("rounds"))]);
        assert_eq!(got, [Value::Symbol(symbol("Echo")), Value::Symbol(7), Value::Flag(false)]);
        run(&mut s, "R15NetSetLobbyOwnerFlagNode", r#"{"key": {"t": "on"}, "val": {"b": true}}"#);
        run(&mut s, "R15NetSetLobbyOwnerSymbolNode", r#"{"key": {"t": "who"}, "val": {"s": "00000000000000aa"}}"#);
        run(&mut s, "R15NetSetLobbyOwnerStringNode", r#"{"key": {"t": "name"}, "val": {"t": "Lone"}}"#);
        let (flag, text) = ("R15NetLobbyOwnerFlagExpression", "R15NetLobbyOwnerStringExpression");
        let got = answers(&mut s, &[(flag, "output", &ask("on")), (of, "symbol output", &ask("who")), (of, "symbol output", &ask("name")), (text, "exists", &ask("name")), (text, "exists", &ask("who"))]);
        assert_eq!(got, [Value::Flag(true), Value::Symbol(0xaa), Value::Symbol(symbol("Lone")), Value::Flag(true), Value::Flag(false)]);

        let queued = |s: &mut Session| s.peers.values_mut().map(|p| std::mem::take(&mut p.t.queued_reliable).len()).sum::<usize>();
        queued(&mut s);
        assert!(!settled(&s));
        after(&mut s);
        assert_eq!(queued(&mut s), 1);
        s.scripts.state.lobby_owner.set("rounds", Kept::Int(8));
        after(&mut s);
        assert_eq!(queued(&mut s), 0, "too soon after the last");
        assert!(!settled(&s), "but it isn't forgotten");
    }
}
