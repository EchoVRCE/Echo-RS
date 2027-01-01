//! Small questions of scripts: names, whether something is there, and what only a player's own game can know. (See
//! `scripts` for how these files work.)

use std::collections::BTreeSet;

use echo_script::{Act, Call, HostStep, Value, symbol};
use echo_server_map::{Field, ServerMap, SetValue, name_hash_after};

use super::steps_objects::{is_nobody, own_if_unset, slot_in};
use super::*;

/// The game's word for whoever plays on this machine. A server has nobody there.
const LOCAL_PLAYER: u64 = symbol("Player");
/// What the game's two kinds of player objects are tagged with.
const ARENA_BODY: u64 = symbol("arena");
const COMBAT_BODY: u64 = symbol("combat");
/// Types of parts named in the log, at most.
const MOST_NAMED: usize = 64;
/// Tags scripts give, on top of the map's own.
const MOST_TAGS: usize = 256;

#[derive(Default)]
pub struct State {
    /// Types of parts a script asked for that this server knows nothing about, named in the log once each.
    unknown_parts: Vec<u64>,
    /// Each tag with an object that has it: the level's, and what scripts gave and took away since.
    pub tags: BTreeSet<(u64, u64)>,
    of_level: usize,
    /// Tags a script asked for in vain.
    unknown_tags: Vec<u64>,
}

impl State {
    pub fn of_file(map: &ServerMap) -> State {
        let rows = [Field::Tags, Field::PlainTags].into_iter().flat_map(|field| map.scripts.values.all(field));
        let tag = |object: u64, value: &SetValue| if let SetValue::Symbol(tag) = value { Some((*tag, object)) } else { None };
        let tags: BTreeSet<_> = rows.flat_map(|(object, tags)| tags.iter().filter_map(move |t| tag(object, t))).collect();
        State { of_level: tags.len(), tags, ..State::default() }
    }

    /// The objects with this tag, in the order of their ids.
    pub fn tagged(&self, tag: u64) -> impl Iterator<Item = u64> + '_ {
        self.tags.range((tag, 0)..=(tag, u64::MAX)).map(|t| t.1)
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut steps: Vec<HostStep<Session>> = vec![
        // The first value of the event that began the thread: a changed variable's key, or the level that was switched on.
        HostStep::ask("R15NetVarNameExpression", "varname", &[], |_, c| Value::Symbol(c.sender)),
        HostStep::ask("DelegateLevelNameExpression", "output", &[], |_, c| Value::Symbol(c.sender)),
        HostStep::ask("ScriptLevelNameExpression", "output", &[], |s, c| Value::Symbol(s.script_level(c.script))),
        HostStep::ask("R15NetInstancedNetVarNameExpression", "output", &["nvname"], |s, c| {
            Value::Symbol(s.scripts.vars.of_object(s.script_handle(c.script), c.symbol(0)).unwrap_or(0))
        }),
        HostStep::ask("ScriptComponentNameExpression", "output", &[], |_, c| Value::Symbol(c.part)),
        HostStep::ask("ActorNodeIDExpression", "nodeid", &["actor"], |_, c| Value::Symbol(own_if_unset(c, 0))),
        HostStep::ask("ActorExpression", "valid", &["actor"], |s, c| Value::Flag(is_there(s, c))),
        HostStep::ask("ComponentExistsExpression", "output", &["actor", "component", "type"], has_part),
        HostStep::ask("ActorHasTagExpression", "output", &["actor", "component", "tag"], has_tag),
        HostStep::act("AddTagNode", &["actorname", "componentname", "tag"], |s, c| {
            let tag = (c.symbol(2), own_if_unset(c, 0));
            let state = &mut s.scripts.state.expr;
            if state.tags.len() >= state.of_level + MOST_TAGS && !state.tags.contains(&tag) {
                return Act::Dropped;
            }
            state.tags.insert(tag);
            Act::Done
        }),
        HostStep::ask("SymbolConcatExpression", "value_out", &["value_l", "value_r"], |_, c| {
            Value::Symbol(name_hash_after(c.symbol(0), c.text(1)))
        }),
        // A server keeps no data of parties or of a lobby's owner, so the script gets the value it brought.
        HostStep::ask("R15NetPartyIntExpression", "output", &["defval", "key"], |_, c| Value::Int(c.int(0))),
        HostStep::ask("R15NetPartyExpression", "count", &[], |_, _| Value::Int(0)),
        // The first value of the event, as above.
        HostStep::ask("R15NetConfigTypeExpression", "configtype", &[], |_, c| Value::Symbol(c.sender)),
        HostStep::ask("unixtime", "output", &[], |_, _| {
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            Value::Int(since.as_secs() as i32)
        }),
        // The time players' games are told, so an object on a path is in the same place here and there.
        HostStep::ask("R15NetServerTimeModExpression", "output", &["seconds"], |_, c| {
            let round = (c.real(0) * 1e6) as u64;
            Value::Real(wire_clock().1.checked_rem(round).map_or(0.0, |us| us as f32 * 1e-6))
        }),
        // The same time in millionths of a second, of which the game too hands on only the lower 32 bits.
        HostStep::ask("R15NetServerTimeExpression", "output", &[], |_, _| Value::Int(wire_clock().1 as i32)),
        HostStep::ask("R15NetServerTimeSubExpression", "output", &["in_time"], |_, c| Value::Real(seconds_since(wire_clock().1, c.int(0)))),
        HostStep::ask("R15NetServerTimeDivExpression", "output", &["seconds"], |_, c| {
            let round = (c.real(0) * 1e6) as i64;
            Value::Int((wire_clock().1 as i64).checked_div(round).unwrap_or(0) as i32)
        }),
        HostStep::ask("realexpblend", "output", &["input", "ascending", "p", "s"], |_, c| {
            let along = blend(c.real(0), c.real(2), c.real(3));
            Value::Real(if c.flag(1) { along } else { 1.0 - along })
        }),
        HostStep::ask("R15ArmsExpression", "left", &[], |_, _| Value::Int(0)),
        HostStep::ask("R15ArmsExpression", "right", &[], |_, _| Value::Int(1)),
        HostStep::ask("R15UISettingsLookupByNameExpression", "flagvalue", SETTING, |s, c| Value::Flag(setting(s, c).is_some_and(|(v, _)| v != 0))),
        HostStep::ask("R15UISettingsLookupByNameExpression", "intvalue", SETTING, |s, c| Value::Int(setting(s, c).map_or(0, |(v, _)| v))),
        HostStep::ask("R15UISettingsLookupByNameExpression", "stringarraycuridx", SETTING, |s, c| Value::Int(setting(s, c).map_or(0, |(v, _)| v))),
        HostStep::ask("R15UISettingsLookupByNameExpression", "pageidx", SETTING, |s, c| Value::Int(setting(s, c).map_or(0, |(_, r)| r.page as i32))),
        HostStep::ask("R15UISettingsLookupByNameExpression", "settingidx", SETTING, |s, c| Value::Int(setting(s, c).map_or(0, |(_, r)| r.row as i32))),
        HostStep::ask("R15AIDifficultiesExpression", "dflt", &[], |_, _| Value::Int(3)),
        HostStep::ask("R15AIDifficultiesExpression", "veryeasy", &[], |_, _| Value::Int(0)),
        HostStep::ask("R15AIDifficultiesExpression", "easy", &[], |_, _| Value::Int(1)),
        HostStep::ask("R15AIDifficultiesExpression", "easymedium", &[], |_, _| Value::Int(2)),
        HostStep::ask("R15AIDifficultiesExpression", "medium", &[], |_, _| Value::Int(3)),
        HostStep::ask("R15AIDifficultiesExpression", "mediumhard", &[], |_, _| Value::Int(4)),
        HostStep::ask("R15AIDifficultiesExpression", "hard", &[], |_, _| Value::Int(5)),
        HostStep::ask("R15AIDifficultiesExpression", "veryhard", &[], |_, _| Value::Int(6)),
    ];
    // The game writes the value to its log and hands it on.
    steps.extend(["PrintFlagExpression", "PrintIntExpression", "PrintRealExpression", "PrintSymbolExpression"].map(|step| {
        HostStep::ask(step, "output", &["input", "message"], |_, c| c.input(0))
    }));
    // Settings and records of a player's account stay with him: the script gets the value it brought.
    steps.extend(OF_THE_ACCOUNT.iter().map(|(step, inputs)| HostStep::ask(step, "output", inputs, |_, c| c.input(0))));
    steps.extend(NEVER.iter().flat_map(|(step, outputs, inputs)| outputs.iter().map(|o| HostStep::ask(step, o, inputs, |_, _| Value::Flag(false)))));
    steps.extend(["velocity.x", "velocity.y", "velocity.z"].map(|o| HostStep::ask("R15PlayerExpression", o, &["actor"], |_, _| Value::Real(0.0))));
    steps
}

/// The low half of the clock starts over every 71 minutes; the difference stays right for half of that.
fn seconds_since(now: u64, then: i32) -> f32 {
    (now as i32).wrapping_sub(then) as f32 * 1e-6
}

type Outputs = &'static [&'static str];

const SETTING: Outputs = &["actor", "component", "settingsname"];

const OF_THE_ACCOUNT: [(&str, Outputs); 8] = [
    ("R15NetClientProfileFlagExpression", &["defval", "key", "which", "xplatformid"]),
    ("R15NetClientProfileIntExpression", &["defval", "key", "which", "xplatformid"]),
    ("R15NetClientSettingsFlag", &["defval", "name"]),
    ("R15NetClientSettingsInt", &["defval", "name"]),
    ("R15NetPartyRealExpression", &["defval", "key"]),
    ("R15NetPartySymbolExpression", &["defval", "key"]),
    ("R15NetProfileStatIntExpression", &["defval", "group", "key", "xplatformid"]),
    ("R15NetProfileStatRealExpression", &["defval", "group", "key", "xplatformid"]),
];

/// Questions about the screen, the headset, the party or the account of whoever plays on this machine.
const NEVER: [(&str, Outputs, Outputs); 6] = [
    ("R15GameExpression", &["usinglowspec"], &[]),
    ("R15HeadsetTypeExpression", &["quest", "rift"], &[]),
    ("R15NetPartyExpression", &["enabled", "insamelobby", "ishost", "joinable", "ready"], &[]),
    ("R15NetEarlyQuitPenaltyExpression", &["lockoutcountdownactive", "showearlyquitwarning"], &[]),
    (
        "R15NetMatchmakingStatusExpression",
        &["creating", "error", "finding", "joining", "joininglobby", "lobbyjoinqueued", "matchmaking", "queued"],
        &["status"],
    ),
    ("R15PlayerExpression", &["lefthandholdingstatic", "righthandholdingstatic"], &["actor"]),
];

/// A setting of the private match's rules screen as it is now, and where it stands there. The server knows no other
/// screen's.
fn setting(s: &Session, c: &Call) -> Option<(i32, &'static rules::Rule)> {
    let i = Rules::named(c.symbol(2))?;
    Some((s.arena.rules.v[i], &RULES[i]))
}

/// The game's S curve from 0 to 1: `middle` is the point that stays where it is, `strength` 0 a straight line.
fn blend(x: f32, middle: f32, strength: f32) -> f32 {
    const MOST: f32 = 0.9999;
    let power = 2.0 / (1.0 - strength.max(0.0).min(MOST)) - 1.0;
    let part = |x: f32, whole: f32| if whole * whole < f32::MIN_POSITIVE { 0.0 } else { whole * (x / whole).powf(power) };
    let (x, middle) = (x.max(0.0).min(1.0), middle.max(0.0).min(MOST));
    let y = if x < middle { part(x, middle) } else { 1.0 - part(1.0 - x, 1.0 - middle) };
    y.max(0.0).min(1.0)
}

/// An input that isn't set is no object here, unlike in the other steps.
pub(super) fn is_there(s: &Session, c: &Call) -> bool {
    let actor = match c.symbol(0) {
        0 | Event::NOBODY | LOCAL_PLAYER => return false,
        _ => own_if_unset(c, 0),
    };
    actor == c.actor || if slot_in(actor).is_some() { s.player_slot(actor).is_some() } else { s.scripts.state.objects.knows(actor) }
}

pub(super) fn is_tagged(s: &Session, object: u64, tag: u64) -> bool {
    s.scripts.state.expr.tags.contains(&(tag, object))
}

/// Whether the object has this tag from its level or from a script. A player has the one of his kind of body.
fn has_tag(s: &mut Session, c: &Call) -> Value {
    let (object, tag) = (own_if_unset(c, 0), c.symbol(2));
    let player = s.player_slot(object).and_then(|slot| s.slot_addr[slot]);
    let body = player.filter(|_| matches!(tag, ARENA_BODY | COMBAT_BODY)).map(|addr| s.gear.in_combat(&addr) == (tag == COMBAT_BODY));
    let state = &mut s.scripts.state.expr;
    let has = state.tags.contains(&(tag, object)) || body == Some(true);
    if !has && body.is_none() && object != LOCAL_PLAYER && state.unknown_tags.len() < MOST_NAMED && !state.unknown_tags.contains(&tag) {
        state.unknown_tags.push(tag);
        warn!(script = c.script, tag = format_args!("{tag:016x}"), "a script asks for a tag that neither the map file nor a script gave the object: the answer is no (said once for each tag)");
    }
    Value::Flag(has)
}

/// As the map file says. For an object it doesn't list the answer is no, and the log says for which type.
fn has_part(s: &mut Session, c: &Call) -> Value {
    let (name, part) = (c.symbol(1), c.symbol(2));
    if let Some(parts) = s.map.as_ref().and_then(|m| m.map().scripts.parts.get(&own_if_unset(c, 0))) {
        return Value::Flag(parts.iter().any(|(t, n)| *t == part && (is_nobody(name) || *n == name)));
    }
    let named = &mut s.scripts.state.expr.unknown_parts;
    if named.len() < MOST_NAMED && !named.contains(&part) {
        named.push(part);
        warn!(script = c.script, part = format_args!("{part:016x}"), "a script asks for a part of an object this server knows nothing about: the answer is no");
    }
    Value::Flag(false)
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, answers, match_with, run};
    use super::*;

    fn flags(s: &mut Session, questions: &[(&str, &str, &str)]) -> Vec<bool> {
        answers(s, questions).into_iter().map(Value::flag).collect()
    }

    #[test]
    fn an_object_is_there_only_while_it_is() {
        let mut s = match_with(&[(0, 0)]);
        let ask = |a: u64| format!(r#"{{"actor": {{"s": "{a:016x}"}}}}"#);
        let inputs = [actor(0), actor(1), 7, u64::MAX, LOCAL_PLAYER, symbol("Self"), 0xdead].map(ask);
        let questions: Vec<_> = inputs.iter().map(|i| ("ActorExpression", "valid", i.as_str())).collect();
        // The script of these tests sits on object 7.
        assert_eq!(flags(&mut s, &questions), [true, false, true, false, false, true, false]);
    }

    #[test]
    fn an_instanced_variable_is_the_one_of_the_scripts_own_object() {
        const PLAIN: u64 = 0xa1;
        const OWN: u64 = 0xa2;
        let mut s = match_with(&[(0, 0)]);
        let mut table = VarTable::default();
        table.rows.push(VarRow { key: OWN, ty: VarType::Bool, stream: 0, start: 0 });
        table.by_key.insert(OWN, 0);
        table.of_objects.insert((PLAIN, s.script_handle(0)), OWN);
        s.scripts.vars = NetVars::new(Arc::new(table));
        let name = |instanced: bool| format!(r#"{{"name": {{"s": "{PLAIN:016x}"}}, "value": {{"b": true}}, "instanced": {{"b": {instanced}}}}}"#);
        run(&mut s, "R15NetSetFlag", &name(false));
        assert_eq!(s.scripts.vars.get(OWN), Some(0));
        run(&mut s, "R15NetSetFlag", &name(true));
        assert_eq!(s.scripts.vars.get(OWN), Some(1));
    }

    #[test]
    fn a_round_counts_on_the_clock_players_are_told() {
        let mut s = match_with(&[(0, 0)]);
        let before = wire_clock().1;
        let got = answers(&mut s, &[("R15NetServerTimeModExpression", "output", r#"{"seconds": {"r": 3.25}}"#), ("R15NetServerTimeModExpression", "output", r#"{"seconds": {"r": 0.0}}"#)]);
        let since = (got[0].real() * 1e6).round() as u64 + 3_250_000 - before % 3_250_000;
        assert!(since % 3_250_000 < 1_000_000, "{got:?}");
        assert_eq!(got[1].real(), 0.0);
        let now = wire_clock().1;
        let ago = format!(r#"{{"in_time": {{"i": {}}}}}"#, (now as i32).wrapping_sub(2_000_000));
        let got = answers(
            &mut s,
            &[
                ("R15NetServerTimeExpression", "int output", "{}"),
                ("R15NetServerTimeSubExpression", "real output", &ago),
                ("R15NetServerTimeDivExpression", "int output", r#"{"seconds": {"r": 3600.0}}"#),
            ],
        );
        assert!((0..1_000_000).contains(&got[0].int().wrapping_sub(now as i32)), "{got:?}");
        assert!((2.0..3.0).contains(&got[1].real()), "{got:?}");
        assert!((0..2).contains(&(got[2].int() - (now / 3_600_000_000) as i32)), "{got:?}");
        assert_eq!(seconds_since(5, i32::from(-1i8) - 4), 1e-5, "past the end of its 32 bits");
    }

    /// Most scripts of the game wait for events about "Self", never about their object's name.
    #[test]
    fn a_script_that_waits_for_self_hears_its_own_object() {
        const NEWS: u64 = 0xe1;
        const OBJECT: u64 = 7;
        let program = format!(
            r#"{{"program": 1, "name": "t", "threads": 4, "functions": [], "needs": [], "values": [["var", 0]],
            "vars": [{{"name": "me", "type": "actor", "hash": "{:016x}", "start": "{:016x}"}}, {{"name": "heard", "type": "flag", "hash": "{:016x}"}}],
            "starts": [{{"on": "event", "event": "{NEWS:016x}", "step": 0, "actor": {{"x": 0}}}}],
            "steps": [{{"id": "1", "do": "SetVariable", "var": 1, "in": {{"value": {{"b": true}}}}, "next": []}}]}}"#,
            symbol("me"),
            symbol("Self"),
            symbol("heard")
        );
        let program = echo_script::Program::<Session>::load(&program, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
        let mut map = Map::new(vec![echo_script::Row::new(Arc::new(program), OBJECT, 8)], 1, Limits::default()).unwrap();
        let mut s = match_with(&[]);
        let mut hears = |object: u64, frame: i64| {
            map.event(Event::about(NEWS, object));
            assert_eq!(map.frame(frame * 8_000, &mut s), None);
            map.variable(0, "heard")
        };
        assert_eq!(hears(OBJECT + 1, 1), Value::Flag(false));
        assert_eq!(hears(OBJECT, 2), Value::Flag(true));
    }

    /// Guards the length of a private match: the map's rules script takes it from another object's variables, and a value
    /// that isn't known must not be 0.
    #[test]
    fn an_objects_own_variable_is_the_servers_setting_until_a_script_writes_it() {
        const MINUTES: u64 = RULES[0].var;
        let mut s = match_with(&[(0, 0)]);
        let of = |object: u64| format!(r#""name": {{"s": "{MINUTES:016x}"}}, "localvars": {{"b": true}}, "actorname": {{"s": "{object:016x}"}}"#);
        s.arena.rules.set(0, 4);
        run(&mut s, "R15NetSetInt", &format!(r#"{{{}, "value": {{"i": 9}}}}"#, of(0xb0)));
        let (theirs, written) = (format!("{{{}}}", of(0xa0)), format!("{{{}}}", of(0xb0)));
        let shared = format!(r#"{{"name": {{"s": "{MINUTES:016x}"}}}}"#);
        let setting = format!(r#"{{"settingsname": {{"s": "{MINUTES:016x}"}}}}"#);
        let got = answers(&mut s, &[("R15NetInt", "value_out", &theirs), ("R15NetInt", "value_out", &written), ("R15NetInt", "value_out", &shared), ("R15UISettingsLookupByNameExpression", "intvalue", &setting)]);
        assert_eq!(got.iter().map(|v| v.int()).collect::<Vec<_>>(), [4, 9, 0, 4]);
    }

    #[test]
    fn a_name_goes_on_with_the_text() {
        let start = symbol("blue");
        assert_eq!(name_hash_after(start, "_Punch"), symbol("blue_punch"));
        assert_eq!(name_hash_after(start, ""), start);
    }

    #[test]
    fn a_blend_is_slow_at_both_ends() {
        let mut s = match_with(&[(0, 0)]);
        let of = |x: f32, up: bool, p: f32, strength: f32| {
            format!(r#"{{"input": {{"r": {x}}}, "ascending": {{"b": {up}}}, "p": {{"r": {p}}}, "s": {{"r": {strength}}}}}"#)
        };
        for (inputs, expected) in [
            (of(0.25, true, 0.5, 0.5), 0.0625),
            (of(0.75, true, 0.5, 0.5), 0.9375),
            (of(0.25, false, 0.5, 0.5), 0.9375),
            (of(0.5, true, 0.25, 0.5), 7.0 / 9.0),
            (of(0.3, true, 0.5, 0.0), 0.3),
            (of(7.0, true, 0.5, 0.5), 1.0),
            (of(1.0, true, 0.5, 0.99), 1.0),
            (of(-7.0, true, 0.0, 0.5), 0.0),
        ] {
            let got = answers(&mut s, &[("realexpblend", "output", &inputs)])[0].real();
            assert!((got - expected).abs() < 1e-4, "{inputs}: {got}, not {expected}");
        }
    }

    /// Guards the lobby's brawler room: its script lets those punch who came in with the arena's kind of body.
    #[test]
    fn a_player_has_the_tag_of_his_body() {
        let mut s = match_with(&[(0, 0)]);
        let ask = |tag: u64| format!(r#"{{"actor": {{"s": "{:016x}"}}, "tag": {{"s": "{tag:016x}"}}}}"#, actor(0));
        let (arena, combat) = (ask(ARENA_BODY), ask(COMBAT_BODY));
        assert_eq!(flags(&mut s, &[("ActorHasTagExpression", "output", &arena), ("ActorHasTagExpression", "output", &combat)]), [true, false]);
    }

    /// Guards scripts that begin when their level is there: the lobby's disc court.
    #[test]
    fn a_script_hears_that_its_level_is_there() {
        let program = serde_json::json!({
            "program": 1, "name": "t", "threads": 4, "functions": [],
            "vars": [{"name": "heard", "type": "int", "hash": "0000000000000001"}],
            "starts": [{"on": "event", "event": format!("{:016x}", symbol("delegate_ongamespaceenabled")), "step": 0, "shouldexecute": {"x": 2}}],
            "steps": [{"id": "1", "do": "SetVariable", "var": 0, "in": {"value": {"x": 4}}, "next": []}],
            "values": [["ask", "DelegateLevelNameExpression", "output", {}], ["ask", "ScriptLevelNameExpression", "output", {}],
                ["op", "EqualSymbol", {"a": {"x": 0}, "b": {"x": 1}}], ["var", 0], ["op", "AddIntegers", {"a": {"x": 3}, "b": {"i": 1}}]],
            "needs": ["DelegateLevelNameExpression", "ScriptLevelNameExpression"]
        });
        let level = crate::engine::map_file::tests::custom_arena_with("level_is_there_test", Some(program));
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level }, 1);
        s.next_script_frame();
        let map = s.scripts.map.as_ref().expect("it runs");
        assert_eq!(map.variable(0, "heard"), Value::Int(1), "once, though the map has more levels");
    }

    #[test]
    fn a_server_has_no_screen_and_no_party() {
        let mut s = match_with(&[(0, 0)]);
        let own = r#"{"status": {"i": 4}}"#;
        let q = [("R15GameExpression", "usinglowspec", "{}"), ("R15NetPartyExpression", "ishost", "{}"), ("R15NetMatchmakingStatusExpression", "queued", own)];
        assert_eq!(flags(&mut s, &q), [false; 3]);
    }
}
