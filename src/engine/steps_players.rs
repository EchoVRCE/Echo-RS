//! Steps about players and the match: who is here and on which team, what kind
//! of match it is, its settings, team changes, resets, stats. (See `scripts`
//! for how these files work.)
//!
//! A user id is the game's own: 32 bits, `generation << 16 | slot`, all set for
//! nobody. A shared variable with one in it means the same to a player's game.
//! A player's actor carries it in its low half.

use echo_script::{Act, Call, Event, HostStep, Text, Value, symbol};
use echo_server_map::{Field, SetValue};

use super::*;
use crate::engine::balance;
use crate::wire::symbol::symbol_from;
use crate::engine::stats::{COMBAT_TEAM_STATS, STAT_NAMES};

pub const NOBODY: Value = Value::Symbol(0xffff_ffff);
/// "No team", "no slot": 16 bits, all set.
pub const NONE: i32 = 0xffff;
const TEAMS: usize = 5;
const NO_SLOT: u8 = u8::MAX;
/// The game's lobby state "in game" (`R15NetLobbyStatusesExpression`), the only one a running match is in.
const IN_GAME: i32 = 11;
/// Account platforms, as in a player's platform id.
const PLATFORM_BOT: u64 = 6;
const PLATFORM_DEMO: i32 = 7;
/// A body's place goes out in 19 bits of millimetres around the middle of the level: farther away it can't be told.
const FARTHEST: f32 = 250.0;
/// Where a `PLAYER_STATE` has its 28 flags (EchoDecomp's `PlayerState`), and after them the user ids of the players his
/// left and his right hand hold.
const FLAGS_AT: usize = 260;
const HELD_AT: usize = 288;
const STUNNED: u32 = 1;
const PUNCHES: [u32; 2] = [1 << 1, 1 << 2];
const ON_A_WALL: [u32; 2] = [1 << 5, 1 << 6];
const BOOSTS: u32 = 1 << 8;
const BRAKES: u32 = 1 << 9;
const THRUSTS: [u32; 2] = [1 << 10, 1 << 11];
const BLOCKS: u32 = 0b0111 << 12;
/// What scripts can ask about.
const ASKED: u32 =
    STUNNED | PUNCHES[0] | PUNCHES[1] | ON_A_WALL[0] | ON_A_WALL[1] | BOOSTS | BRAKES | THRUSTS[0] | THRUSTS[1] | BLOCKS;
/// How long somebody has to have played before a script can end a public match, so that a wrong one doesn't send the
/// matchmaker's players home again and again.
const SHORTEST_MATCH: Duration = Duration::from_secs(15);

/// A joined player, as he was when the scripts first asked in this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct User {
    pub id: u32,
    pub slot: usize,
    /// His place among the users, by slot.
    index: usize,
    pub team: u8,
    /// Another side a script gave him: bit 0 blue, bit 1 orange.
    sides: Option<u8>,
    team_slot: u16,
    platform: u64,
    pub combat_body: bool,
    /// Of the flags of his last pose ([`pose_flags`]) those that are asked about.
    act: u32,
    /// Whether his left and his right hand hold another player.
    holds: [bool; 2],
}

impl User {
    pub fn id_value(&self) -> Value {
        Value::Symbol(self.id.into())
    }

    fn actor(&self) -> Value {
        Value::Symbol(PLAYER | u64::from(self.id))
    }

    fn spectates(&self) -> bool {
        matches!(self.team, TEAM_SPECTATOR | TEAM_MODERATOR)
    }

    /// Blue 0, orange 1: this server moves the players when teams change ends, never the teams' sides.
    fn alignment(&self) -> Option<u8> {
        let sides = self.sides.map(|sides| sides.trailing_zeros() as u8);
        sides.or(matches!(self.team, TEAM_BLUE | TEAM_ORANGE).then_some(self.team))
    }

    fn does(&self, what: u32) -> bool {
        self.act & what != 0
    }

    pub fn stunned(&self) -> bool {
        self.does(STUNNED)
    }

    pub fn blocks(&self) -> bool {
        self.does(BLOCKS)
    }
}

pub struct State {
    /// The scripts' frame the users were read in. Only maps that ask have them read.
    pub read_in: u64,
    users: [Option<User>; MAX_SLOTS],
    /// The slot of the user at each place, and of the one in each seat of each team.
    by_index: [u8; MAX_SLOTS],
    by_seat: [[u8; MAX_SLOTS]; TEAMS],
    /// Players and bots of blue and orange.
    counts: [[i32; 2]; 2],
    people: i32,
    names: [Text; MAX_SLOTS],
    /// Whose name that is: the id, and the number of the entrant state it came with.
    named: [(u32, u32); MAX_SLOTS],
    /// What the match is, and what the last other game type asked about is.
    kind: (u64, Kind),
    other_kind: (u64, Kind),
    balance: Option<Arc<balance::Table>>,
    balance_load: u64,
    /// The teams have changed ends since the match began.
    ends_changed: bool,
    /// A script keeps new players out.
    locked: bool,
    /// When this match's awards were given.
    pub rewarded: Option<Instant>,
    /// Since when somebody plays: from the first player on whose game is through its loading screen.
    played_since: Option<Instant>,
    /// Count changes of the users and of the balance values.
    users_version: u64,
    pub balance_version: u64,
    /// A script wants the match to end after this frame.
    pub ends: bool,
    early_said: bool,
}

impl Default for State {
    fn default() -> State {
        State {
            read_in: 0,
            users: [None; MAX_SLOTS],
            by_index: [NO_SLOT; MAX_SLOTS],
            by_seat: [[NO_SLOT; MAX_SLOTS]; TEAMS],
            counts: [[0; 2]; 2],
            people: 0,
            names: [Text::EMPTY; MAX_SLOTS],
            named: [(u32::MAX, 0); MAX_SLOTS],
            kind: Default::default(),
            other_kind: Default::default(),
            balance: None,
            balance_load: 0,
            ends_changed: false,
            locked: false,
            rewarded: None,
            played_since: None,
            users_version: 0,
            balance_version: 0,
            ends: false,
            early_said: false,
        }
    }
}

impl State {
    /// The built-in rule for when a match takes players must leave the lock alone.
    pub fn holds_lock(&self) -> bool {
        self.locked
    }

    /// The match's own balance values changed.
    pub fn balance_changed(&mut self) {
        self.balance = None;
    }
}

fn pose_flags(pose: &[u8]) -> u32 {
    let bytes = pose.get(FLAGS_AT / 8..FLAGS_AT / 8 + 4).and_then(|b| b.try_into().ok()).unwrap_or_default();
    u32::from_le_bytes(bytes) >> (FLAGS_AT % 8)
}

fn held_players(pose: &[u8]) -> [u32; 2] {
    [0, 1].map(|hand| {
        let at = HELD_AT / 8 + 4 * hand;
        pose.get(at..at + 4).map_or(u32::MAX, |b| u32::from_le_bytes(b.try_into().expect("4")))
    })
}

/// What a player's last pose shows him doing.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Deeds {
    act: u32,
    holds: [bool; 2],
}

impl Deeds {
    pub fn of(pose: &[u8]) -> Deeds {
        Deeds { act: pose_flags(pose) & ASKED, holds: held_players(pose).map(|id| id != u32::MAX) }
    }

    /// The events for what is another now, in the original's order (`CR15RemotePlayerCS::EmitChangedDelegates`).
    pub fn changes(self, now: Deeds, mut tell: impl FnMut(&'static str)) {
        let mut flip = |was: bool, is: bool, on: &'static str, off: &'static str| {
            if was != is {
                tell(if is { on } else { off });
            }
        };
        let mut switch = |what: u32, on, off| flip(self.act & what != 0, now.act & what != 0, on, off);
        switch(BOOSTS, "delegate_OnBoostStarted", "delegate_OnBoostStopped");
        switch(BRAKES, "delegate_OnBrakeStarted", "delegate_OnBrakeStopped");
        switch(PUNCHES[1], "delegate_OnRightPunchPressed", "delegate_OnRightPunchReleased");
        switch(PUNCHES[0], "delegate_OnLeftPunchPressed", "delegate_OnLeftPunchReleased");
        switch(BLOCKS, "delegate_OnBlockPressed", "delegate_OnBlockReleased");
        flip(self.holds[0], now.holds[0], "delegate_OnLeftHandAttachedToRemotePlayer", "delegate_OnLeftHandDetachedFromPlayer");
        flip(self.holds[1], now.holds[1], "delegate_OnRightHandAttachedToRemotePlayer", "delegate_OnRightHandDetachedFromPlayer");
        let walls = [
            ("delegate_OnLeftHandAttachedToGeo", "delegate_OnLeftHandDetachedFromGeo"),
            ("delegate_OnRightHandAttachedToGeo", "delegate_OnRightHandDetachedFromGeo"),
        ];
        for (hand, (on, off)) in walls.into_iter().enumerate() {
            if !self.holds[hand] && !now.holds[hand] {
                flip(self.act & ON_A_WALL[hand] != 0, now.act & ON_A_WALL[hand] != 0, on, off);
            }
        }
        let mut switch = |what: u32, on, off| flip(self.act & what != 0, now.act & what != 0, on, off);
        switch(THRUSTS[0], "delegate_LeftThrusterOn", "delegate_LeftThrusterOff");
        switch(THRUSTS[1], "delegate_RightThrusterOn", "delegate_RightThrusterOff");
    }
}

/// What a player does, by his object and by his user id.
macro_rules! deeds {
    ($($output:literal: $does:expr,)*) => {
        [$(
            HostStep::ask("R15NetPlayerExpression", $output, &["actor"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and($does))),
            HostStep::ask("R15NetPlayerByUserIdExpression", $output, &["userid"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and($does))),
        )*]
    };
}

pub fn steps() -> Vec<HostStep<Session>> {
    fn yes(_: &mut Session, _: &Call) -> Value {
        Value::Flag(true)
    }
    fn no(_: &mut Session, _: &Call) -> Value {
        Value::Flag(false)
    }
    fn nobody(_: &mut Session, _: &Call) -> Value {
        NOBODY
    }
    /// For steps about the one player at a game's own machine. A server has none.
    fn nothing(_: &mut Session, _: &Call) -> Act {
        Act::Done
    }
    let mut steps = vec![
        // The match.
        match_fact("isserver", yes),
        match_fact("isdedicatedserver", yes),
        match_fact("multiplayer", yes),
        match_fact("offlinemode", no),
        match_fact("hideui", no),
        match_fact("locallypaused", no),
        match_fact("matchissimulation", no),
        match_fact("matchissocial", |s, _| is(s, Kind::SOCIAL)),
        match_fact("matchisarena", |s, _| is(s, Kind::ARENA)),
        match_fact("matchiscombat", |s, _| is(s, Kind::COMBAT)),
        match_fact("matchisprivate", |s, _| is(s, Kind::PRIVATE)),
        match_fact("gametypeispayload", |s, _| Value::Flag(s.combat.as_ref().is_some_and(|c| c.is_payload()))),
        match_fact("gametypeispointcapture", |s, _| Value::Flag(s.combat.as_ref().is_some_and(|c| c.is_capture()))),
        match_fact("gameover", |s, _| Value::Flag(s.match_over())),
        match_fact("blueteamcount", |s, _| Value::Int(users(s).counts[0][0])),
        match_fact("orangeteamcount", |s, _| Value::Int(users(s).counts[0][1])),
        match_fact("bluebotcount", |s, _| Value::Int(users(s).counts[1][0])),
        match_fact("orangebotcount", |s, _| Value::Int(users(s).counts[1][1])),
        match_fact("numberofrealusers", |s, _| Value::Int(users(s).people)),
        match_fact("maxteamsize", |s, _| Value::Int(s.team_max() as i32)),
        match_fact("maxspectators", |_, _| Value::Int(MAX_SLOTS as i32)),
        match_fact("lastscoreteam", |s, _| Value::Int(s.arena.last_goal.as_ref().map_or(0, |g| g.team.into()))),
        match_fact("lastscorepoints", |s, _| Value::Int(s.arena.last_goal.as_ref().map_or(0, |g| g.points as i32))),
        match_fact("assistplayernameuserid", |s, _| Value::Symbol(s.arena.last_goal.as_ref().map_or(u32::MAX, |g| g.assister).into())),
        HostStep::ask("R15NetMatchExpression", "gametype", &[], |s, _| Value::Symbol(s.info.mode)),
        HostStep::ask("R15NetMatchExpression", "levelname", &[], |s, _| Value::Symbol(s.info.level)),
        HostStep::act("R15NetGameTypeNode", &[], |s, _| match s.scripts.state.players.kind.1 {
            k if k.is(Kind::ARENA) => Act::Exit(0),
            k if k.is(Kind::COMBAT) => Act::Exit(1),
            k if k.is(Kind::SOCIAL) => Act::Exit(2),
            _ => Act::Exit(3),
        }),
        HostStep::ask("R15NetLobbyExpression", "status", &[], |_, _| Value::Int(IN_GAME)),
        HostStep::ask("R15NetLobbyExpression", "mmgametype", &[], |s, _| Value::Symbol(s.info.mode)),
        HostStep::ask("R15NetLobbyExpression", "channelid", &[], |_, _| Value::Symbol(u64::MAX)),
        HostStep::ask("R15NetLobbyStatusesExpression", "ingame", &[], |_, _| Value::Int(IN_GAME)),
        HostStep::ask("R15NetLobbyStatusExpression", "ingame", &[], yes),
        HostStep::ask("R15GameSettingsExpression", "enablestreamermode", &[], no),
        HostStep::ask("R15GameSettingsExpression", "voipmodeffect", &[], no),
        HostStep::ask("R15NetBalanceQueryExpression", "ioutput", BALANCE, |s, c| balance_value(s, c, 0, |v| Value::Int(v.int()))),
        HostStep::ask("R15NetBalanceQueryExpression", "soutput", BALANCE, |s, c| balance_value(s, c, 1, |v| Value::Symbol(v.symbol()))),
        HostStep::ask("R15NetBalanceQueryExpression", "routput", BALANCE, |s, c| balance_value(s, c, 2, |v| Value::Real(v.real()))),
        HostStep::ask("R15NetBalanceQueryExpression", "foutput", BALANCE, |s, c| balance_value(s, c, 3, |v| Value::Flag(v.flag()))),
        HostStep::act("R15NetLockLobbyNode", &["lock"], |s, c| lock(s, c, true)),
        HostStep::act("R15NetUnLockLobbyNode", &["lock"], |s, c| lock(s, c, false)),
        HostStep::act("R15NetResetGameNode", &[], reset_game),
        HostStep::act("R15NetResetPlayerStatsNode", &[], reset_stats).price(1),
        HostStep::act("R15NetSendGameStatsToClientsNode", &[], send_stats).price(1),
        HostStep::act("R15NetProcessPostMatchRewardsNode", &[], rewards).price(1),
        HostStep::act("R15NetReturnToLobbyNode", &[], return_to_lobby),
        HostStep::act("R15NetCancelMatchNode", &[], nothing),
        HostStep::act("R15NetSetLobbyMemberRealNode", &["key", "val"], nothing),
        HostStep::act("R15NetCustomizationOverrideAlignmentNode", &["actor", "alignment", "component"], nothing),
        // Users.
        user_fact("valid", |s, c| Value::Flag(user(s, c).is_some())),
        user_fact("isplayer", |s, c| Value::Flag(user(s, c).is_some_and(|u| !u.spectates()))),
        user_fact("isspectator", |s, c| Value::Flag(user(s, c).is_some_and(|u| u.spectates()))),
        user_fact("isremote", |s, c| Value::Flag(user(s, c).is_some())),
        user_fact("islocal", no),
        user_fact("joining", no),
        user_fact("ismoderator", |s, c| Value::Flag(user(s, c).is_some_and(|u| u.team == TEAM_MODERATOR))),
        user_fact("bodytype", |s, c| {
            Value::Symbol(user(s, c).map_or(Event::NOBODY, |u| if u.combat_body { symbol("combat") } else { symbol("arena") }))
        }),
        user_fact("loadoutnumber", |s, c| Value::Int(peer_of(s, c).and_then(|p| p.jersey).unwrap_or(0) as i32)),
        user_fact("ping", |s, c| Value::Int(peer_of(s, c).and_then(|p| p.t.ping_us()).map_or(0, |us| ((us + 500) / 1000) as i32))),
        user_fact("isbot", |s, c| Value::Flag(user(s, c).is_some_and(|u| u.platform == PLATFORM_BOT))),
        user_fact("teamid", team),
        user_fact("teamidx", team),
        user_fact("teamslot", |s, c| Value::Int(user(s, c).map_or(NONE, |u| u.team_slot.into()))),
        user_fact("userslot", |s, c| Value::Int(user(s, c).map_or(NONE, |u| u.slot as i32))),
        user_fact("alignment", |s, c| alignment(user(s, c))),
        // Only ever handed to the steps below, which take the user id for it.
        user_fact("xplatformid", |s, c| user(s, c).map_or(NOBODY, |u| u.id_value())),
        HostStep::ask_text("R15NetUserExpression", "username", &["userid"], username),
        HostStep::ask("R15NetUserPlatformExpression", "platform", &["xplatformid"], |s, c| Value::Int(user(s, c).map_or(0, |u| u.platform as i32))),
        HostStep::ask("R15NetUserPlatformsExpression", "demo", &["platform"], |_, c| Value::Flag(c.int(0) == PLATFORM_DEMO)),
        HostStep::ask("R15NetIsLobbyMemberExpression", "output", &["xplatformid"], |s, c| Value::Flag(user(s, c).is_some())),
        HostStep::ask("R15NetIsLobbyMemberExpression", "userid", &["xplatformid"], |s, c| user(s, c).map_or(NOBODY, |u| u.id_value())),
        HostStep::ask("R15NetLoggedInUserExpression", "userid", &[], nobody),
        HostStep::ask("R15NetLoggedInUserExpression", "xplatformid", &[], nobody),
        // Without a player of its own the game goes by what is played.
        HostStep::ask("R15NetLoggedInUserExpression", "bodytype", &[], |s, _| {
            Value::Symbol(symbol(if s.scripts.state.players.kind.1.is(Kind::COMBAT) { "combat" } else { "arena" }))
        }),
        // Exit 1 is "notlocal", whoever is asked about.
        HostStep::act("R15NetLocalPlayerNode", &["specifyactor", "actor"], |_, _| Act::Exit(1)),
        HostStep::ask("R15NetUserIdExpression", "userid", &[], |_, c| user_of(c.sender)),
        HostStep::ask("R15NetPlayerHoldingUserExpression", "output", &["arm"], nobody),
        HostStep::ask("R15NetActorToUserIdExpression", "userid", &["actor"], |s, c| player_input(s, c, 0).map_or(NOBODY, |u| u.id_value())),
        HostStep::ask("R15NetUserIdToActorExpression", "actor", &["userid"], |s, c| actor_of(user(s, c))),
        HostStep::ask("R15NetPlayerByUserIdExpression", "arena", &["userid"], |s, c| actor_of(user(s, c).filter(|u| !u.combat_body))),
        HostStep::ask("R15NetPlayerByUserIdExpression", "combat", &["userid"], |s, c| actor_of(user(s, c).filter(|u| u.combat_body))),
        HostStep::ask("R15NetUserPeerExpression", "peer", &["userid"], |s, c| actor_of(user(s, c))),
        HostStep::ask("R15NetUserSlotToUserIdExpression", "userid", &["userslot"], |s, c| in_slot(s, c.int(0))),
        HostStep::ask("R15NetUserIndexToUserIdExpression", "userid", &["useridx"], at_index),
        HostStep::ask("R15NetUserIdToUserIndexExpression", "useridx", &["userid"], |s, c| Value::Int(user(s, c).map_or(NONE, |u| u.index as i32))),
        HostStep::ask("R15NetTeamSlotToUserIdExpression", "userid", &["teamid", "teamslot"], in_seat),
        HostStep::ask("R15NetActorLookupExpression", "output", &["actor", "anyuser", "remoteuser", "bot", "localplayer", "localbot"], actor_lookup),
        HostStep::ask("R15NetPlayerMatchStatExpression", "intval", &["statname", "userid"], match_stat).price(1),
        // Bodies.
        HostStep::ask("R15NetPlayerExpression", "valid", &["actor"], |s, c| Value::Flag(player_input(s, c, 0).is_some())),
        HostStep::ask("R15NetPlayerExpression", "stunned", &["actor"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| u.stunned()))),
        HostStep::ask("R15NetPlayerExpression", "blocking", &["actor"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| u.blocks()))),
        HostStep::ask("R15NetPlayerExpression", "combat", &["actor"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| u.combat_body))),
        HostStep::ask("R15NetPunchExpression", "blocking", &["actor", "component"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| u.blocks()))),
        // Teams and sides.
        HostStep::ask("R15NetTeamsExpression", "team0", &[], |_, _| Value::Int(0)),
        HostStep::ask("R15NetTeamsExpression", "team1", &[], |_, _| Value::Int(1)),
        HostStep::ask("R15NetTeamsExpression", "team2", &[], |_, _| Value::Int(2)),
        HostStep::ask("R15NetTeamsExpression", "team3", &[], |_, _| Value::Int(3)),
        HostStep::ask("R15NetTeamsExpression", "team4", &[], |_, _| Value::Int(4)),
        HostStep::ask("R15NetAlignmentsExpression", "alignment0", &[], |_, _| Value::Int(0)),
        HostStep::ask("R15NetAlignmentsExpression", "alignment1", &[], |_, _| Value::Int(1)),
        HostStep::ask("R15NetTeamAlignmentExpression", "output", &["teamidx"], side),
        HostStep::ask("R15NetTeamByAlignmentExpression", "output", &["alignment"], side),
        // `customization`: the side whose suit he wears, here always his own.
        HostStep::ask("R15NetAlignmentExpression", "output", &["actor", "component", "customization"], |s, c| Value::Int(side_of(s, c, 0, 1).map_or(NONE, i32::from))),
        HostStep::ask("R15NetOnSameAlignmentExpression", "output", &["actor", "actorb", "component", "componentb"], |s, c| {
            let a = side_of(s, c, 0, 2);
            Value::Flag(a.is_some() && a == side_of(s, c, 1, 3))
        }),
        HostStep::ask("R15NetIsOnAlignmentExpression", "output", &["actor", "team", "teamselect", "component"], is_on_alignment),
        HostStep::act("R15AlignmentSwitchNode", &["actor", "component"], |s, c| Act::Exit(side_of(s, c, 0, 1).map_or(0, |a| a + 1))),
        HostStep::act("R15NetChangeTeamNode", &["newteamid", "userid", "wait"], change_team).price(4),
        HostStep::act("R15NetRealignTeamsNode", &["alignments.0", "alignments.1", "alignments.used", "alignments.padding"], realign).price(16),
        HostStep::ask("R15NetPunchExpression", "lefthandpunching", &["actor", "component"], |s, c| {
            Value::Flag(player_input(s, c, 0).is_some_and(|u| u.does(PUNCHES[0])))
        }),
        HostStep::ask("R15NetPunchExpression", "righthandpunching", &["actor", "component"], |s, c| {
            Value::Flag(player_input(s, c, 0).is_some_and(|u| u.does(PUNCHES[1])))
        }),
    ];
    steps.extend(deeds! {
        "lefthandpunching": |u| u.does(PUNCHES[0]),
        "righthandpunching": |u| u.does(PUNCHES[1]),
        "handattachedstaticleft": |u| u.does(ON_A_WALL[0]),
        "handattachedstaticright": |u| u.does(ON_A_WALL[1]),
        "handattachedplayerleft": |u| u.holds[0],
        "handattachedplayerright": |u| u.holds[1],
        "boosting": |u| u.does(BOOSTS),
        "braking": |u| u.does(BRAKES),
        "leftthrusting": |u| u.does(THRUSTS[0]),
        "rightthrusting": |u| u.does(THRUSTS[1]),
    });
    const ASKS_KIND: [(&str, fn(&mut Session, &Call) -> Value); 13] = [
        ("social", |s, c| kind_is(s, c, Kind::SOCIAL)),
        ("arena", |s, c| kind_is(s, c, Kind::ARENA)),
        ("combat", |s, c| kind_is(s, c, Kind::COMBAT)),
        ("pub", |s, c| kind_is(s, c, Kind::PUBLIC)),
        ("prv", |s, c| kind_is(s, c, Kind::PRIVATE)),
        ("tournament", |s, c| kind_is(s, c, Kind::TOURNAMENT)),
        ("ai", |s, c| kind_is(s, c, Kind::AI)),
        ("publicai", |s, c| kind_is(s, c, Kind::PUBLIC_AI)),
        ("practiceai", |s, c| kind_is(s, c, Kind::PRACTICE_AI)),
        ("privateai", |s, c| kind_is(s, c, Kind::PRIVATE_AI)),
        ("firstmatch", |s, c| kind_is(s, c, Kind::FIRST_MATCH)),
        ("npe", |s, c| kind_is(s, c, Kind::TUTORIAL)),
        ("demo", |s, c| kind_is(s, c, Kind::DEMO)),
    ];
    steps.extend(ASKS_KIND.map(|(what, answer)| HostStep::ask("R15NetGameTypeExpression", what, &["gametype"], answer)));
    // On its way into a match, or kept out of one: never the case for the server that runs it.
    const NOT_THE_LOBBYS_STATE: [&str; 17] = [
        "joined",
        "idle",
        "creating",
        "creationfailed",
        "connectionfailed",
        "joininglobby",
        "lobbyjoinqueued",
        "needsupdate",
        "joinerrorbadrequest",
        "joinerrorinternal",
        "joinerrorlobbyfull",
        "joinerrorlobbyincompatible",
        "joinerrorlobbyinvalid",
        "joinerrorlobbylocked",
        "joinerrormissingentitlement",
        "joinerrorpartychange",
        "joinerrortimeout",
    ];
    steps.extend(NOT_THE_LOBBYS_STATE.map(|state| HostStep::ask("R15NetLobbyStatusExpression", state, &[], no)));
    steps
}

const BALANCE: &[&str] = &["filename", "key", "type", "idef", "sdef", "rdef", "fdef"];

const fn match_fact(output: &'static str, answer: fn(&mut Session, &Call) -> Value) -> HostStep<Session> {
    HostStep::ask("R15NetGameExpression", output, &[], answer)
}

const fn user_fact(output: &'static str, answer: fn(&mut Session, &Call) -> Value) -> HostStep<Session> {
    HostStep::ask("R15NetUserExpression", output, &["userid"], answer)
}

/// What has to be worked out before the first question.
pub fn before(s: &mut Session) {
    if let Some(at) = s.scripts.state.players.rewarded
        && !s.match_over()
        && (!s.script_match.tells_the_end() || s.may_reward_again(at))
    {
        s.scripts.state.players.rewarded = None;
    }
    if s.scripts.state.players.played_since.is_none() && somebody_plays(s) {
        s.scripts.state.players.played_since = Some(s.scripts.now());
    }
    let (mode, load) = (s.info.mode, balance::generation());
    let state = &mut s.scripts.state.players;
    if state.kind.0 != mode {
        state.kind = (mode, Kind::of(mode));
    }
    if state.balance.is_none() || state.balance_load != load {
        let table = s.balance_table(load);
        let state = &mut s.scripts.state.players;
        state.balance = Some(table);
        state.balance_load = load;
        state.balance_version += 1;
    }
}

pub fn after(_: &mut Session) {}

/// Whether `before` has nothing to do.
pub fn settled(s: &Session) -> bool {
    let state = &s.scripts.state.players;
    let balance_read = state.balance.is_some() && state.balance_load == balance::generation();
    state.rewarded.is_none() && balance_read && state.kind.0 == s.info.mode && (state.played_since.is_some() || !somebody_plays(s))
}

fn somebody_plays(s: &Session) -> bool {
    s.peers.values().any(|p| p.stage == Stage::Joined && matches!(p.team, TEAM_BLUE | TEAM_ORANGE) && p.told.is_some_and(|t| t.spawned()))
}

pub fn users_version(s: &mut Session) -> u64 {
    users(s).users_version
}

/// The users, read once in a frame on the first question.
fn users(s: &mut Session) -> &State {
    if s.scripts.state.players.read_in != s.scripts.frames {
        s.read_users();
    }
    &s.scripts.state.players
}

/// The id of the user in a slot.
pub fn user_in(s: &mut Session, slot: usize) -> Option<u32> {
    users(s).users.get(slot).copied().flatten().map(|u| u.id)
}

pub fn user_by_id(s: &mut Session, id: u32) -> Option<User> {
    users(s).users.get((id & 0xffff) as usize).copied().flatten().filter(|u| u.id == id)
}

/// The user an actor or a user id means; a script may have kept the id as an integer.
fn id_in(value: Value) -> Option<u32> {
    match value {
        Value::Int(i) => Some(i as u32),
        Value::Symbol(x) if matches!(x >> 32, 0) || x >> 32 == PLAYER >> 32 => Some(x as u32),
        _ => None,
    }
}

/// The user id of whoever an actor is, there or not.
pub fn user_of(actor: u64) -> Value {
    if actor >> 32 == PLAYER >> 32 { Value::Symbol(actor & 0xffff_ffff) } else { NOBODY }
}

/// The player whose actor or user id is input `k`.
pub fn player_input(s: &mut Session, c: &Call, k: usize) -> Option<User> {
    user_by_id(s, id_in(c.input(k))?)
}

fn user(s: &mut Session, c: &Call) -> Option<User> {
    player_input(s, c, 0)
}

fn peer_of<'s>(s: &'s mut Session, c: &Call) -> Option<&'s Peer> {
    let slot = user(s, c)?.slot;
    s.peers.get(s.slot_addr.get(slot)?.as_ref()?)
}

fn actor_of(user: Option<User>) -> Value {
    user.map_or(Value::Symbol(Event::NOBODY), |u| u.actor())
}

fn team(s: &mut Session, c: &Call) -> Value {
    Value::Int(user(s, c).map_or(NONE, |u| u.team.into()))
}

fn alignment(user: Option<User>) -> Value {
    Value::Int(user.and_then(|u| u.alignment()).map_or(NONE, i32::from))
}

/// The side of the player or object in input `k`: 0 blue, 1 orange. `part`: the input that names the object's component.
/// "Nobody" is on none, though elsewhere it stands for the script's own object.
fn side_of(s: &mut Session, c: &Call, k: usize, part: usize) -> Option<u8> {
    if id_in(c.input(k)).is_some() {
        return player_input(s, c, k)?.alignment();
    }
    if c.symbol(k) == Event::NOBODY {
        return None;
    }
    let (object, part) = (steps_objects::own_if_unset(c, k), steps_values::part(c, part));
    let teams = |field| steps_values::value_of(s, object, part, field);
    match teams(Field::Team).or_else(|| teams(Field::PlainTeam))? {
        SetValue::Int(teams) if teams & 3 != 0 => Some((teams & 3).trailing_zeros() as u8),
        _ => None,
    }
}

fn username(s: &mut Session, c: &Call) -> Text {
    name_of(s, id_in(c.input(0)))
}

/// The name of the player with this user id.
pub fn name_of(s: &mut Session, id: Option<u32>) -> Text {
    let named = id.and_then(|id| user_by_id(s, id)).and_then(|u| s.scripts.state.players.names.get(u.slot).copied());
    named.unwrap_or_else(|| Text::new("[INVALID]"))
}

/// Everybody: players, spectators and bots.
pub fn user_count(s: &mut Session) -> i32 {
    users(s).users.iter().flatten().count() as i32
}

fn in_slot(s: &mut Session, slot: i32) -> Value {
    let user = usize::try_from(slot).ok().and_then(|slot| users(s).users.get(slot).copied().flatten());
    user.map_or(NOBODY, |u| u.id_value())
}

fn at_index(s: &mut Session, c: &Call) -> Value {
    let slot = usize::try_from(c.int(0)).ok().and_then(|k| users(s).by_index.get(k).copied());
    in_slot(s, slot.unwrap_or(NO_SLOT).into())
}

pub fn in_seat(s: &mut Session, c: &Call) -> Value {
    let (Ok(team), Ok(seat)) = (usize::try_from(c.int(0)), usize::try_from(c.int(1))) else {
        return NOBODY;
    };
    let slot = users(s).by_seat.get(team).and_then(|t| t.get(seat)).copied();
    in_slot(s, slot.unwrap_or(NO_SLOT).into())
}

fn actor_lookup(s: &mut Session, c: &Call) -> Value {
    let Some(user) = player_input(s, c, 0) else {
        return Value::Flag(false);
    };
    let bot = user.platform == PLATFORM_BOT;
    // The local player and local bots are never on a server.
    Value::Flag(c.flag(1) || c.flag(2) && !bot || c.flag(3) && bot)
}

/// A player's statistic by its name, times in seconds; 0 if there is none like it.
pub fn stat_value(peer: &Peer, name: u64) -> f32 {
    if let Some(k) = STAT_NAMES.iter().position(|n| symbol(n) == name) {
        let per_second = if k == Stat::PossessionTime as usize { frame_hz() as f32 } else { 1.0 };
        return peer.stats.v.get(k).map_or(0.0, |v| *v as f32) / per_second;
    }
    COMBAT_TEAM_STATS.iter().find(|n| symbol(n) == name).map_or(0.0, |n| peer.cstats.get(n).0)
}

fn match_stat(s: &mut Session, c: &Call) -> Value {
    let name = c.symbol(0);
    let peer = player_input(s, c, 1).and_then(|u| s.peers.get(s.slot_addr.get(u.slot)?.as_ref()?));
    Value::Int(peer.map_or(0.0, |p| stat_value(p, name)) as i32)
}

/// How many are in the team, spectators and the like included.
pub fn team_size(s: &mut Session, team: i32) -> i32 {
    users(s).users.iter().flatten().filter(|u| i32::from(u.team) == team).count() as i32
}

/// Blue is side 0 and orange side 1, both ways round.
pub fn side(_: &mut Session, c: &Call) -> Value {
    let team = c.int(0);
    Value::Int(if matches!(team, 0 | 1) { team } else { NONE })
}

/// `teamselect`: 0 blue, 1 orange, 3 the one in `team`. What 2 asks for isn't known, so it's answered with no.
fn is_on_alignment(s: &mut Session, c: &Call) -> Value {
    let wanted = match c.int(2) {
        k @ (0 | 1) => k,
        3 => c.int(1),
        _ => return Value::Flag(false),
    };
    Value::Flag(side_of(s, c, 0, 3).is_some_and(|a| i32::from(a) == wanted))
}

fn is(s: &Session, what: u16) -> Value {
    Value::Flag(s.scripts.state.players.kind.1.is(what))
}

fn kind_is(s: &mut Session, c: &Call, what: u16) -> Value {
    let mode = c.symbol(0);
    let state = &mut s.scripts.state.players;
    if mode == state.kind.0 {
        return Value::Flag(state.kind.1.is(what));
    }
    if mode != state.other_kind.0 {
        state.other_kind = (mode, Kind::of(mode));
    }
    Value::Flag(state.other_kind.1.is(what))
}

/// `ty` is what this output is for in the step's `type`; asked for another type it stays 0, as in the game.
fn balance_value(s: &mut Session, c: &Call, ty: i32, as_type: fn(Value) -> Value) -> Value {
    if c.input(2) != Value::None && c.int(2) != ty {
        return as_type(Value::None);
    }
    let table = s.scripts.state.players.balance.as_ref();
    as_type(table.and_then(|t| t.get(c.symbol(0), c.symbol(1))).unwrap_or_else(|| c.input(3 + ty as usize)))
}

/// The game's own node moves the player at the machine, so on a server it does nothing. With `userid`, which only this
/// server knows, a script moves anybody, whatever the teams' sizes: that is the mode's business.
fn change_team(s: &mut Session, c: &Call) -> Act {
    let Some(user) = player_input(s, c, 1).filter(|_| !s.scripts.silent) else {
        return Act::Done;
    };
    let team = match u8::try_from(c.int(0)) {
        Ok(t @ (TEAM_BLUE | TEAM_ORANGE | TEAM_SPECTATOR)) => t,
        Ok(TEAM_SOCIAL) if s.social => TEAM_SOCIAL,
        _ => return Act::Done,
    };
    let Some(addr) = s.slot_addr.get(user.slot).copied().flatten().filter(|_| team != user.team) else {
        return Act::Done;
    };
    s.move_team(addr, user.slot, user.team, team);
    let reply = s.assign_team_reply(addr, team);
    s.reliable_to(addr, ASSIGN_TEAM_RESPONSE, &reply);
    s.publish_owner_state();
    s.scripts.state.players.read_in = 0;
    Act::Done
}

/// Puts a player somewhere in the level: `SR15NetGameplayTeleportPlayer`, `[user id u32][turn 4 f32][place 3 f32][scale
/// f32]`. The game whose own player has that id obeys, asked for or not (read in the original's writer and reader, not
/// yet seen in play).
pub fn place(s: &mut Session, actor: u64, at: [f32; 3], turn: [f32; 4]) {
    let Some(user) = user_by_id(s, actor as u32).filter(|_| !s.scripts.silent) else { return };
    let Some(addr) = s.slot_addr.get(user.slot).copied().flatten() else { return };
    if at.iter().any(|x| x.is_nan() || x.abs() >= FARTHEST) || turn.iter().any(|x| !x.is_finite()) {
        return;
    }
    let numbers = turn.iter().chain(&at).chain(&[1.0]).flat_map(|x| x.to_le_bytes());
    let body: Vec<u8> = user.id.to_le_bytes().into_iter().chain(numbers).collect();
    s.reliable_to(addr, crate::engine::gear::TELEPORT, &body);
}

/// The side each of the two teams is on from now, counted from the match's beginning. Here the players change teams
/// instead.
fn realign(s: &mut Session, c: &Call) -> Act {
    let changed = match (c.int(0), c.int(1)) {
        (0, 1) => false,
        (1, 0) => true,
        _ => return Act::Done,
    };
    if !s.scripts.silent && std::mem::replace(&mut s.scripts.state.players.ends_changed, changed) != changed {
        s.swap_teams();
        s.scripts.state.players.read_in = 0;
        // The teams' totals belong to other players from now on.
        if s.counts_combat() {
            s.send_combat_stats();
        }
    }
    Act::Done
}

/// Both steps have the input; what it says counts, not which of the two it is. A private match stays open, as by the
/// built-in rules: the arena's script locks it in its first round and never opens it again, and whoever lost his
/// connection couldn't come back.
fn lock(s: &mut Session, c: &Call, or: bool) -> Act {
    let lock = if c.input(0) == Value::None { or } else { c.flag(0) };
    if s.scripts.silent || s.kind().is(Kind::PRIVATE) {
        return Act::Done;
    }
    s.scripts.state.players.locked = lock;
    if lock != s.join_locked && (lock || !crate::engine::draining()) {
        info!(lobby = %s.info.lobby, locked = lock, "join lock by the map's script");
        s.join_lock(lock);
    }
    Act::Done
}

fn reset_game(s: &mut Session, _: &Call) -> Act {
    if !s.scripts.silent {
        s.send_event(EV_REALLY_RESTART, u64::MAX);
    }
    Act::Done
}

/// The end of a match by the map's own rules: the arena's script does this 15 s after the result. Where the server's rules
/// run, they end the match themselves.
fn return_to_lobby(s: &mut Session, c: &Call) -> Act {
    if s.map.as_ref().is_some_and(|m| m.flow(s.info.mode) == Some(Flow::Scripts)) {
        end_match(s, c, "R15NetReturnToLobbyNode");
    }
    Act::Done
}

/// A script sends everybody the event to return to the lobby. A player's game that hears it leaves without asking
/// anything, in every kind of match, so either the match ends with it or, if this says no, nobody may hear it.
pub fn ends_by_event(s: &mut Session, c: &Call) -> bool {
    end_match(s, c, "R15NetSendEventNode")
}

/// Whether the match ends now, or ends already. A lobby has none to end.
fn end_match(s: &mut Session, c: &Call, node: &str) -> bool {
    if s.social || s.scripts.silent || s.closing() {
        return true;
    }
    let now = s.scripts.now();
    // Who plays a private match chose to: it may be as short as they like.
    let shortest = if s.kind().is(Kind::PRIVATE) { Duration::ZERO } else { SHORTEST_MATCH };
    let state = &mut s.scripts.state.players;
    let (script, object) = (format_args!("{:016x}", c.module), format_args!("{:016x}", c.actor));
    let old_enough = state.played_since.is_some_and(|t| now.duration_since(t) >= shortest);
    if old_enough {
        if !std::mem::replace(&mut state.ends, true) {
            info!(lobby = %s.info.lobby, script, object, node, "a script of the map ends the match");
        }
    } else if !std::mem::replace(&mut state.early_said, true) {
        warn!(lobby = %s.info.lobby, script, object, node, "a script wants to end a match that has only begun: it goes on (said once)");
    }
    old_enough
}

fn reset_stats(s: &mut Session, _: &Call) -> Act {
    if !s.scripts.silent {
        for p in s.peers.values_mut() {
            p.stats = Stats::default();
            p.extra = Default::default();
            p.cstats = CombatStats::default();
        }
    }
    Act::Done
}

fn send_stats(s: &mut Session, _: &Call) -> Act {
    if !s.scripts.silent {
        if s.counts_combat() { s.send_combat_stats() } else { s.send_stats() }
    }
    Act::Done
}

/// Only once this server's own rules say that the match is over. They do the same then: whoever is first gives them.
fn rewards(s: &mut Session, _: &Call) -> Act {
    if !s.scripts.silent && s.match_over() {
        s.give_rewards();
    }
    Act::Done
}

impl Session {
    /// By the built-in rules.
    pub(super) fn match_over(&self) -> bool {
        if self.script_match.tells_the_end() {
            return self.script_over();
        }
        self.combat.as_ref().map_or(self.arena.phase == Phase::Over, |c| c.winner.is_some())
    }

    fn read_users(&mut self) {
        let state = &mut self.scripts.state.players;
        state.read_in = self.scripts.frames;
        let before = std::mem::replace(&mut state.users, [None; MAX_SLOTS]);
        let mut renamed = false;
        state.by_index = [NO_SLOT; MAX_SLOTS];
        state.by_seat = [[NO_SLOT; MAX_SLOTS]; TEAMS];
        state.counts = [[0; 2]; 2];
        state.people = 0;
        let mut index = 0;
        let names = state.names.iter_mut().zip(&mut state.named);
        for (((slot, addr), user), (name, named)) in self.slot_addr.iter().enumerate().zip(&mut state.users).zip(names) {
            let Some((addr, p)) = addr.as_ref().and_then(|a| Some((a, self.peers.get(a)?))) else {
                continue;
            };
            if p.stage != Stage::Joined {
                continue;
            }
            let id = u32::from(p.generation.unwrap_or(p.genidx)) << 16 | slot as u32;
            let pose = p.tape_pose.as_deref().unwrap_or_default();
            let is_here = |held: u32| {
                let other = self.slot_addr.get((held & 0xffff) as usize).copied().flatten().and_then(|a| self.peers.get(&a));
                held != id && other.is_some_and(|o| o.stage == Stage::Joined && u32::from(o.generation.unwrap_or(o.genidx)) == held >> 16)
            };
            let u = User {
                id,
                slot,
                index,
                team: p.team,
                sides: self.scripts.state.more_players.sides_of(id, p.team),
                team_slot: p.team_slot,
                platform: p.xpid.map_or(0, |x| x[0]),
                combat_body: self.combat.is_some() || self.gear.stun_allowed(*addr, &[]),
                act: pose_flags(pose) & ASKED,
                holds: held_players(pose).map(is_here),
            };
            *user = Some(u);
            if let Some(k) = state.by_index.get_mut(index) {
                *k = slot as u8;
            }
            index += 1;
            if let Some(seat) = state.by_seat.get_mut(usize::from(u.team)).and_then(|t| t.get_mut(usize::from(u.team_slot))) {
                *seat = slot as u8;
            }
            let bot = u.platform == PLATFORM_BOT;
            state.people += i32::from(!bot);
            if let Some(n) = state.counts[0].get_mut(usize::from(u.team)) {
                *n += 1;
            }
            if let Some(n) = state.counts[1].get_mut(usize::from(u.team)).filter(|_| bot) {
                *n += 1;
            }
            if *named != (id, p.entrant_states) {
                *named = (id, p.entrant_states);
                let bytes = p.entrant_header.as_deref().and_then(|h| h.get(60..96)).unwrap_or_default();
                *name = Text::new(&String::from_utf8_lossy(bytes));
                renamed = true;
            }
        }
        state.users_version += u64::from(renamed || state.users != before);
    }

    /// This match's balance values for its scripts. Matches on the same level without values of their own share them.
    /// Scripts ask for a combat map's settings by the name of the level they run on.
    fn balance_table(&self, load: u64) -> Arc<balance::Table> {
        type Shared = Vec<((u64, u64), Arc<balance::Table>)>;
        static SHARED: std::sync::Mutex<(u64, Shared)> = std::sync::Mutex::new((0, Vec::new()));
        let level = self.balance_level();
        let blocks = self.blocks();
        let Some((_, body)) = blocks.balance.iter().find(|(l, _)| *l == level) else {
            return Arc::default();
        };
        let own_name = balance::map_settings_name(level).map(|name| (symbol(name), symbol_from("_map_settings", self.info.level)));
        if !self.own_balance.is_empty() {
            let own = balance::overlay(body, &self.own_balance);
            return Arc::new(balance::Table::of(own.as_ref().unwrap_or(body), own_name));
        }
        let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        if shared.0 != load {
            *shared = (load, Vec::new());
        }
        if let Some((_, table)) = shared.1.iter().find(|(of, _)| *of == (self.info.level, level)) {
            return table.clone();
        }
        let table = Arc::new(balance::Table::of(body, own_name));
        shared.1.push(((self.info.level, level), table.clone()));
        table
    }
}

#[cfg(test)]
pub(super) mod tests {
    use echo_script::{Program, Row};

    use super::super::super::server_mute_tests::joined_peer;
    use super::*;

    const FREE: &str = "0000000000000000";

    /// A public arena match with a player in each of these slots, on these teams.
    pub fn match_with(players: &[(usize, u8)]) -> Session {
        let mode = symbol("echo_arena");
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode, level: msg::LEVEL_ARENA }, 1);
        for &(slot, team) in players {
            let a: SocketAddr = format!("10.0.1.{}:1", slot + 1).parse().unwrap();
            let mut p = joined_peer(Uuid::from_u128(100 + slot as u128));
            p.team = team;
            p.slot = Some(slot);
            p.team_slot = players.iter().take_while(|x| x.0 != slot).filter(|x| x.1 == team).count() as u16;
            p.xpid = Some([4, 100 + slot as u64]);
            p.loaded_at = Instant::now().checked_sub(REVEAL_LOADED_WAIT);
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
        }
        s.tell_gear_who_plays();
        s
    }

    pub fn actor(slot: usize) -> u64 {
        player_actor(slot, 0)
    }

    pub fn play(s: &mut Session, program: &str) -> Map<Session> {
        let program = Program::<Session>::load(program, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}\n{program}"));
        assert_eq!(program.missing_steps(), &[] as &[String]);
        let mut map = Map::new(vec![Row::new(Arc::new(program), 7, 8)], 1, Limits::default()).unwrap();
        s.scripts.frames += 1;
        before(s);
        assert_eq!(map.frame(s.scripts.frames as i64 * 8_000, s), None);
        assert_eq!(map.fault(0), None);
        map
    }

    /// Asks `(step, output, inputs)` in one frame of a script. An output may begin with its type: `real axis.y`.
    pub fn answers(s: &mut Session, questions: &[(&str, &str, &str)]) -> Vec<Value> {
        let output = |k: usize| questions[k].1.rsplit(' ').next().unwrap_or_default();
        let types: Vec<&str> = questions
            .iter()
            .map(|(step, output, _)| match (*step, *output) {
                (_, output) if output.contains(' ') => output.split(' ').next().unwrap_or_default(),
                ("R15NetSocketLinkedObjectNodeIDExpression" | "R15SocketLinkedObjectNodeIDExpression", _) => "symbol",
                ("OutputValueExpression" | "PhysicsIsDynamicExpression" | "IsAboveExpression" | "CosExpression" | "SinExpression", _) => "real",
                ("R15MoverDistanceFromOrigExpression" | "R15MoverDistanceToDestExpression" | "GamespaceTimeExpression", _) => "real",
                (_, "radius" | "theta" | "phi" | "tval" | "outpos.x" | "targetposition.x") => "real",
                ("FrameNumberExpression", _) => "int",
                (_, "userid" | "actor" | "arena" | "combat" | "gametype" | "peer") => "symbol",
                ("R15NetDamageableLastHitShooterExpression" | "R15NetCaptureVolumePossessionExpression", _) => "symbol",
                ("R15NetCaptureVolumeAlignmentConversionTimeExpression" | "R15NetPayloadDistAlongTrackExpression", _) => "real",
                ("R15NetCaptureVolumeNumClaimsExpression", _) => "int",
                ("R15MaxHealthExpression" | "R15MaxShieldExpression", _) | (_, "maxhealth" | "maxshield" | "priority" | "mass" | "output.y" | "loddistance") => "real",
                ("SinDegreesExpression" | "CosDegreesExpression" | "R15NetPropertyModifierValueExpression", _) => "real",
                ("R15NetConfigIntExpression", "output") => "int",
                ("R15NetDamageableLastHitGunTypeExpression", _) => "symbol",
                (_, "lastgoaldiscspeed" | "distancethrown" | "goaltime" | "lasthittime" | "lastdeathtime") => "real",
                (_, "lastgoaltype" | "lastpersontoscoreuserid" | "numberofusers") => "int",
                (_, "pos.x" | "pos.y" | "rot.y" | "center.x" | "width" | "height" | "depth" | "centerofmass.x") => "real",
                (_, "routput" | "realval" | "out_current.x" | "out_current.y" | "output.x" | "output.z") | ("realexpblend" | "R15NetServerTimeModExpression" | "R15CurrentHealthExpression" | "R15CurrentShieldExpression", _) | (_, "currenthealth" | "currentshield" | "headpos.x" | "headpos.z" | "velocity.y") => "real",
                (_, "teamid" | "teamslot" | "blueteamcount" | "lastscorepoints" | "ioutput" | "useridx" | "intval" | "size" | "sizem1" | "maxsize") => "int",
                ("R15NetAlignmentExpression" | "R15NetInt" | "R15NetFriendsExpression", _) | (_, "intvalue") => "int",
                _ => "flag",
            })
            .collect();
        let list = |f: &dyn Fn(usize) -> String| (0..questions.len()).map(f).collect::<Vec<_>>().join(", ");
        let vars = list(&|k| format!(r#"{{"name": "v{k}", "type": "{}", "hash": "{:016x}"}}"#, types[k], k + 1));
        let steps = list(&|k| {
            let next = if k + 1 < questions.len() { (k + 1).to_string() } else { String::new() };
            format!(r#"{{"id": "{k:x}", "do": "SetVariable", "var": {k}, "in": {{"value": {{"x": {k}}}}}, "next": [{next}]}}"#)
        });
        let values = list(&|k| format!(r#"["ask", "{}", "{}", {}]"#, questions[k].0, output(k), questions[k].2));
        let map = play(s, &program(&vars, &steps, &values, questions.iter().map(|q| q.0).collect()));
        (0..questions.len()).map(|k| map.variable(0, &format!("v{k}"))).collect()
    }

    pub fn run(s: &mut Session, step: &str, inputs: &str) {
        play(s, &program("", &format!(r#"{{"id": "1", "do": "{step}", "in": {inputs}, "next": []}}"#), "", vec![step]));
    }

    pub fn program(vars: &str, steps: &str, values: &str, mut needs: Vec<&str>) -> String {
        needs.sort();
        needs.dedup();
        format!(
            r#"{{"program": 1, "name": "t", "threads": 4, "vars": [{vars}], "starts": [{{"on": "start", "step": 0}}], "functions": [], "steps": [{steps}], "values": [{values}], "needs": {needs:?}}}"#
        )
    }

    fn id(slot: u64) -> Value {
        Value::Symbol(slot)
    }

    #[test]
    fn users_teams_and_sides() {
        let mut s = match_with(&[(0, TEAM_BLUE), (2, TEAM_ORANGE), (5, TEAM_ORANGE), (6, TEAM_SPECTATOR)]);
        let of = |slot: u64| format!(r#"{{"userid": {{"s": "{slot:016x}"}}}}"#);
        let on = |slot: usize| format!(r#"{{"actor": {{"s": "{:016x}"}}, "actorb": {{"s": "{:016x}"}}}}"#, actor(slot), actor(2));
        let one = |slot: usize| format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, actor(slot));
        let got = answers(
            &mut s,
            &[
                ("R15NetGameExpression", "blueteamcount", "{}"),
                ("R15NetActorToUserIdExpression", "userid", &one(5)),
                ("R15NetActorToUserIdExpression", "userid", &one(9)),
                ("R15NetUserIdToActorExpression", "actor", &of(2)),
                ("R15NetUserIdToActorExpression", "actor", &of(9)),
                ("R15NetTeamSlotToUserIdExpression", "userid", r#"{"teamid": {"i": 1}, "teamslot": {"i": 1}}"#),
                ("R15NetTeamSlotToUserIdExpression", "userid", r#"{"teamid": {"i": -1}, "teamslot": {"i": 99}}"#),
                ("R15NetUserIndexToUserIdExpression", "userid", r#"{"useridx": {"i": 2}}"#),
                ("R15NetUserIdToUserIndexExpression", "useridx", &of(5)),
                ("R15NetUserExpression", "teamid", &of(5)),
                ("R15NetUserExpression", "teamid", &of(9)),
                ("R15NetUserExpression", "isplayer", &of(6)),
                ("R15NetUserExpression", "isspectator", &of(6)),
                ("R15NetUserExpression", "valid", &format!(r#"{{"userid": {{"s": "{FREE}"}}}}"#)),
                ("R15NetAlignmentExpression", "output", &one(6)),
            ],
        );
        assert_eq!(got[..6], [Value::Int(1), id(5), NOBODY, Value::Symbol(actor(2)), Value::Symbol(u64::MAX), id(5)]);
        assert_eq!(got[6..11], [NOBODY, id(5), Value::Int(2), Value::Int(1), Value::Int(NONE)]);
        assert_eq!(got[11..], [Value::Flag(false), Value::Flag(true), Value::Flag(true), Value::Int(NONE)]);
        let same = answers(&mut s, &[("R15NetOnSameAlignmentExpression", "output", &on(5)), ("R15NetOnSameAlignmentExpression", "output", &on(0))]);
        assert_eq!(same, [Value::Flag(true), Value::Flag(false)]);
    }

    /// Guards the two steps that ask who sent an event: a player's user id, and nobody for any other sender.
    #[test]
    fn an_event_s_sender_is_a_user() {
        let program = r#"{"program": 1, "name": "t", "threads": 4, "functions": [], "needs": ["R15NetPeerExpression", "R15NetUserIdExpression"],
            "vars": [{"name": "user", "type": "symbol", "hash": "0000000000000001"}, {"name": "peer", "type": "symbol", "hash": "0000000000000002"}],
            "starts": [{"on": "event", "event": "00000000000000e1", "step": 0}],
            "steps": [{"id": "1", "do": "SetVariable", "var": 0, "in": {"value": {"x": 0}}, "next": [1]},
                      {"id": "2", "do": "SetVariable", "var": 1, "in": {"value": {"x": 1}}, "next": []}],
            "values": [["ask", "R15NetUserIdExpression", "userid", {}], ["ask", "R15NetPeerExpression", "senderuserid", {}]]}"#;
        let program = Program::<Session>::load(program, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
        let mut map = Map::new(vec![Row::new(Arc::new(program), 7, 8)], 1, Limits::default()).unwrap();
        let mut s = match_with(&[(5, TEAM_BLUE)]);
        for (frame, sender, user) in [(1, actor(5), id(5)), (2, 0x4567_89ab_cdef_0123, NOBODY), (3, Event::NOBODY, NOBODY)] {
            map.event(Event::new(0xe1, sender));
            assert_eq!(map.frame(frame * 8_000, &mut s), None);
            assert_eq!([map.variable(0, "user"), map.variable(0, "peer")], [user; 2], "sender {sender:x}");
        }
    }

    /// Guards private payload matches: from round 3 on the wrong team attacked.
    #[test]
    fn teams_change_ends_and_back() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        for (sides, blue_player) in [((0, 1), TEAM_BLUE), ((1, 0), TEAM_ORANGE), ((1, 0), TEAM_ORANGE), ((0, 1), TEAM_BLUE), ((1, 0), TEAM_ORANGE)] {
            run(&mut s, "R15NetRealignTeamsNode", &format!(r#"{{"alignments.0": {{"i": {}}}, "alignments.1": {{"i": {}}}}}"#, sides.0, sides.1));
            assert_eq!(s.peers[&s.slot_addr[0].unwrap()].team, blue_player, "{sides:?}");
        }
    }

    /// Guards the scoreboard after a change of ends: a player who had left came back on the other team, and his kill
    /// counted there; the teams' totals stood in each other's row for up to 3 s.
    #[test]
    fn a_kill_stays_with_its_team_when_teams_change_ends() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE), (2, TEAM_BLUE)]);
        (s.info.mode, s.arena_level, s.combat, s.scripts.on) = (symbol("echo_combat_private"), false, None, true);
        let [mate, killer, returning] = [0, 1, 2].map(|slot| s.slot_addr[slot].unwrap());
        s.peers.get_mut(&killer).unwrap().cstats.kills = 1;
        let left = CombatStats { kills: 2, ..Default::default() };
        s.departed.insert(s.peers[&returning].xpid.unwrap(), Departed { at: Instant::now(), team: TEAM_BLUE, held: true, stats: Default::default(), extra: Default::default(), cstats: left });
        let kills = |s: &Session| {
            let sent = s.peers[&mate].t.queued_reliable.iter().rev().filter(|m| m.0 == msg::TEAM_STAT_UPDATE);
            let mut rows: Vec<(u8, i32)> = sent.take(2).map(|m| {
                let at = m.1.windows(8).position(|w| w == symbol("CombatKills").to_le_bytes()).unwrap();
                (m.1[0], i32::from_le_bytes(m.1[at + 8..at + 12].try_into().unwrap()))
            }).collect();
            rows.sort();
            rows
        };

        run(&mut s, "R15NetRealignTeamsNode", r#"{"alignments.0": {"i": 1}, "alignments.1": {"i": 0}}"#);
        assert_eq!(s.peers[&killer].team, TEAM_BLUE);
        assert_eq!(kills(&s), [(TEAM_BLUE, 1), (TEAM_ORANGE, 0)]);

        // He joins on the side his old team has just left.
        s.peers.get_mut(&returning).unwrap().team = TEAM_BLUE;
        s.restore_rejoiner(returning);
        assert_eq!(s.peers[&returning].team, s.peers[&mate].team);
        s.send_combat_stats();
        assert_eq!(kills(&s), [(TEAM_BLUE, 1), (TEAM_ORANGE, 2)]);
    }

    #[test]
    fn a_script_moves_a_player_and_locks_the_match() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_BLUE)]);
        run(&mut s, "R15NetChangeTeamNode", r#"{"newteamid": {"i": 1}}"#);
        assert_eq!(s.team_counts(), (2, 0), "the game's own form moves nobody on a server");
        run(&mut s, "R15NetChangeTeamNode", r#"{"newteamid": {"i": 1}, "userid": {"s": "0000000000000001"}}"#);
        assert_eq!(s.team_counts(), (1, 1));
        run(&mut s, "R15NetLockLobbyNode", r#"{"lock": {"b": true}}"#);
        assert!(s.join_locked && s.scripts.state.players.holds_lock());
        place(&mut s, actor(1), [1.0, 2.0, -3.0], [0.0, 0.0, 0.0, 1.0]);
        place(&mut s, actor(1), [1.0, f32::NAN, 0.0], [0.0, 0.0, 0.0, 1.0]);
        let told = |slot: usize| s.peers[&s.slot_addr[slot].unwrap()].t.queued_reliable.iter().filter(|m| m.0 == crate::engine::gear::TELEPORT).map(|m| m.1.clone()).collect::<Vec<_>>();
        let whole = [0.0, 0.0, 0.0, 1.0, 1.0, 2.0, -3.0, 1.0f32].map(f32::to_le_bytes).concat();
        assert_eq!(told(1), [[1u32.to_le_bytes().to_vec(), whole].concat()]);
        assert!(told(0).is_empty());
        run(&mut s, "R15NetUnLockLobbyNode", r#"{"lock": {"b": false}}"#);
        assert!(!s.join_locked && !s.scripts.state.players.holds_lock());
        // The games are told as by the built-in rules.
        let locks = s.peers[&s.slot_addr[0].unwrap()].t.queued_reliable.iter().map(|m| m.0).filter(|m| [msg::LOCK_ENTRANTS, msg::UNLOCK_ENTRANTS].contains(m)).collect::<Vec<_>>();
        assert_eq!(locks, [msg::LOCK_ENTRANTS, msg::UNLOCK_ENTRANTS]);
        s.scripts.silent = true;
        run(&mut s, "R15NetLockLobbyNode", r#"{"lock": {"b": true}}"#);
        assert!(!s.join_locked, "only compared, it changes nothing");

        let mut private = match_with(&[(0, TEAM_BLUE)]);
        private.info.mode = symbol("echo_arena_private");
        run(&mut private, "R15NetLockLobbyNode", r#"{"lock": {"b": true}}"#);
        assert!(!private.join_locked, "friends can come and come back");
    }

    #[test]
    fn the_kind_of_match_and_its_settings() {
        let mut s = match_with(&[]);
        for (mode, private, ai) in [("echo_arena", false, false), ("echo_arena_private", true, false), ("echo_arena_public_ai", false, true)] {
            s.info.mode = symbol(mode);
            let asked = format!(r#"{{"gametype": {{"s": "{:016x}"}}}}"#, s.info.mode);
            let got = answers(
                &mut s,
                &[
                    ("R15NetGameExpression", "matchisprivate", "{}"),
                    ("R15NetGameTypeExpression", "prv", &asked),
                    ("R15NetGameTypeExpression", "ai", &asked),
                    ("R15NetGameTypeExpression", "social", &format!(r#"{{"gametype": {{"s": "{:016x}"}}}}"#, symbol("social_2.0"))),
                ],
            );
            assert_eq!(got, [private, private, ai, true].map(Value::Flag), "{mode}");
        }
        let query = |path: &str, ty: i32| {
            format!(r#"{{"filename": {{"s": "{:016x}"}}, "key": {{"s": "{:016x}"}}, "type": {{"i": {ty}}}, "rdef": {{"r": 1.5}}}}"#, symbol("mp_arena_rules"), symbol(path))
        };
        let got = answers(
            &mut s,
            &[
                ("R15NetBalanceQueryExpression", "routput", &query("round_rules|round_time", 2)),
                ("R15NetBalanceQueryExpression", "routput", &query("round_rules|nothing", 2)),
                ("R15NetBalanceQueryExpression", "ioutput", &query("mercy_win_point_spread", 0)),
                ("R15NetBalanceQueryExpression", "ioutput", &query("mercy_win_point_spread", 2)),
                ("R15NetGameExpression", "lastscorepoints", "{}"),
            ],
        );
        let rules = msg::arena_public();
        let spread = Value::Int(rules.mercy_margin as i32);
        assert_eq!(got, [Value::Real(rules.round_secs), Value::Real(1.5), spread, Value::Int(0), Value::Int(0)]);
    }
}
