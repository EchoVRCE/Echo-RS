//! What the players' games say of themselves: values by name that each keeps in its own record and sends to everybody.
//! Only a player's own game writes there, so on a server the steps that write do nothing. (See `scripts` for how these
//! files work.)

use echo_script::{Act, Call, HostStep, Text, Value, symbol};
use serde_json::Value as Json;

use super::steps_players::player_input;
use super::*;

const MEMBER: &[&str] = &["userid", "key", "defval"];

#[derive(Default)]
pub struct State {
    /// By slot: whose record, which of those he sent, and what it says.
    read: HashMap<usize, (u32, u32, Json)>,
}

pub fn steps() -> Vec<HostStep<Session>> {
    let there = |step: &'static str, is: fn(&mut Session, &Call) -> Value| HostStep::ask(step, "exists", MEMBER, is);
    let mut rows = vec![
        there("R15NetLobbyMemberFlagExpression", |s, c| Value::Flag(said(s, c, Json::as_bool).is_some())),
        there("R15NetLobbyMemberIntExpression", |s, c| Value::Flag(said(s, c, whole).is_some())),
        there("R15NetLobbyMemberRealExpression", |s, c| Value::Flag(said(s, c, Json::as_f64).is_some())),
        there("R15NetLobbyMemberSymbolExpression", |s, c| Value::Flag(said(s, c, name).is_some())),
        there("R15NetLobbyMemberStringExpression", |s, c| Value::Flag(said(s, c, text).is_some())),
        HostStep::ask("R15NetLobbyMemberFlagExpression", "output", MEMBER, |s, c| Value::Flag(said(s, c, Json::as_bool).unwrap_or_else(|| c.flag(2)))),
        HostStep::ask("R15NetLobbyMemberIntExpression", "output", MEMBER, |s, c| Value::Int(said(s, c, whole).map_or_else(|| c.int(2), |n| n as i32))),
        HostStep::ask("R15NetLobbyMemberRealExpression", "output", MEMBER, |s, c| Value::Real(said(s, c, Json::as_f64).map_or_else(|| c.real(2), |x| x as f32))),
        HostStep::ask("R15NetLobbyMemberSymbolExpression", "output", MEMBER, |s, c| Value::Symbol(said(s, c, name).unwrap_or_else(|| c.symbol(2)))),
        HostStep::ask_text("R15NetLobbyMemberStringExpression", "output", MEMBER, |s, c| said(s, c, text).unwrap_or_else(|| Text::new(c.text(2)))),
    ];
    let writes = ["R15NetSetLobbyMemberFlagNode", "R15NetSetLobbyMemberIntNode", "R15NetSetLobbyMemberSymbolNode", "R15NetSetLobbyMemberStringNode"];
    rows.extend(writes.map(|step| HostStep::act(step, &["key", "val"], |_, _| Act::Done)));
    rows
}

/// A symbol is a whole number with a sign there.
pub fn whole(value: &Json) -> Option<i64> {
    value.as_i64().or_else(|| value.as_u64().map(|n| n as i64))
}

/// The game takes a text for the name it spells.
pub fn name(value: &Json) -> Option<u64> {
    whole(value).map(|n| n as u64).or_else(|| value.as_str().map(symbol))
}

pub fn text(value: &Json) -> Option<Text> {
    value.as_str().map(Text::new)
}

/// What the player in input 0 says under the name in input 1; `a|b` is `b` within `a`. His record is read once for each
/// one he sends.
fn said<T>(s: &mut Session, c: &Call, take: fn(&Json) -> Option<T>) -> Option<T> {
    let player = player_input(s, c, 0)?;
    let peer = s.peers.get(s.slot_addr.get(player.slot)?.as_ref()?)?;
    let sent = peer.entrant_latest.as_deref()?;
    let read = &mut s.scripts.state.lobby_member.read;
    if read.get(&player.slot).is_none_or(|r| (r.0, r.1) != (player.id, peer.entrant_states)) {
        let json = sent.get(ENTRANT_HEADER..)?.split(|b| *b == 0).next()?;
        read.insert(player.slot, (player.id, peer.entrant_states, serde_json::from_slice(json).unwrap_or_default()));
    }
    let record = &read.get(&player.slot)?.2;
    c.text(1).split('|').try_fold(record, |place, part| place.get(part)).and_then(take)
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, answers, match_with, run};
    use super::*;

    /// Guards the way from a player's own record to the scripts, and that a newer one replaces it.
    #[test]
    fn a_players_own_values_reach_the_scripts() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let addr = s.slot_addr[0].unwrap();
        let send = |s: &mut Session, json: &str| {
            let p = s.peers.get_mut(&addr).unwrap();
            p.entrant_states += 1;
            p.entrant_latest = Some([&[0; ENTRANT_HEADER], json.as_bytes(), &[0]].concat());
        };
        let ask = |key: &str| format!(r#"{{"userid": {{"i": {}}}, "key": {{"t": "{key}"}}, "defval": {{"i": 4}}}}"#, actor(0) as u32 as i32);
        let step = "R15NetLobbyMemberIntExpression";
        assert_eq!(answers(&mut s, &[(step, "int output", &ask("n")), (step, "exists", &ask("n"))]), [Value::Int(4), Value::Flag(false)]);
        send(&mut s, r#"{"n": 7, "in": {"flag": true}}"#);
        let flag = "R15NetLobbyMemberFlagExpression";
        assert_eq!(answers(&mut s, &[(step, "int output", &ask("n")), (flag, "output", &ask("in|flag"))]), [Value::Int(7), Value::Flag(true)]);
        send(&mut s, r#"{"n": 8}"#);
        assert_eq!(answers(&mut s, &[(step, "int output", &ask("n")), (flag, "exists", &ask("in|flag"))]), [Value::Int(8), Value::Flag(false)]);
        send(&mut s, r#"{"who": "Echo"}"#);
        let (name, text) = ("R15NetLobbyMemberSymbolExpression", "R15NetLobbyMemberStringExpression");
        let got = answers(&mut s, &[(name, "symbol output", &ask("who")), (text, "exists", &ask("who")), (text, "exists", &ask("n"))]);
        assert_eq!(got, [Value::Symbol(symbol("Echo")), Value::Flag(true), Value::Flag(false)]);
    }

    /// Guards that a map with these steps starts, and that they touch nobody's record.
    #[test]
    fn steps_of_a_players_own_game_do_nothing() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        for step in ["R15NetSetLobbyMemberFlagNode", "R15NetSetLobbyMemberIntNode", "R15NetSetLobbyMemberSymbolNode", "R15NetSetLobbyMemberStringNode"] {
            run(&mut s, step, r#"{"key": {"t": "n"}}"#);
        }
        for step in ["R15ApplyVelocityTowardPlayerNode", "RxHealNode", "RxSetInvulnerableNode", "RxSetMinimumHealthNode", "RxSetNeverDieNode"] {
            run(&mut s, step, "{}");
        }
        assert!(s.scripts.heard.is_empty() && s.peers.values().all(|p| p.entrant_latest.is_none()));
    }
}
