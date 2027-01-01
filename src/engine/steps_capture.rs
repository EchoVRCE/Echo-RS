//! Steps about a capture point. (See `scripts` for how these files work.)
//!
//! As in the original, the server's engine sees who stands on it and whose it becomes, under any rules. When it opens,
//! what it is worth and who wins is up to the scripts.

use echo_script::{Act, Call, Event, HostStep, Value, symbol};
use echo_server_map::ServerMap;

use super::steps_objects::own_if_unset;
use super::*;
use crate::engine::combat::{CAPTURE_RESET, Capture, Out, course};

const PART: u64 = symbol("R15NetCaptureVolume");
const POSSESSION_CHANGED: u64 = symbol("delegate_OnPossessionChanged");
const LOCKED: u64 = symbol("delegate_OnLocked");
const UNLOCKED: u64 = symbol("delegate_OnUnlocked");
/// Whose it is, by the original's names: blue's, orange's, nobody's.
const HOLDERS: [u64; 3] = [symbol("Blue"), symbol("Orange"), symbol("No Possession")];
/// Teams take it at once when a script asks for no time at all.
const SHORTEST: f32 = 0.001;
/// After a stall no more than this counts.
const LONGEST_FRAME: f32 = 1.0;

#[derive(Default)]
pub struct State {
    volume: Option<Volume>,
}

struct Volume {
    actor: u64,
    /// The level players' games know it by.
    space: u64,
    point: Capture,
    /// Seconds a team needs alone on it.
    takes: f32,
    ran: Option<Instant>,
}

impl State {
    /// `object_at`: the name of the object with a network handle.
    pub fn of_file(map: &ServerMap, object_at: impl Fn(u16) -> Option<u64>) -> State {
        let volume = course::capture(map).and_then(|(handle, point, takes)| Some(Volume { actor: object_at(handle)?, space: map.level, point, takes, ran: None }));
        State { volume }
    }

    pub fn is_there(&self) -> bool {
        self.volume.is_some()
    }

    pub fn holds(&self, at: [f32; 3]) -> bool {
        self.volume.as_ref().is_some_and(|v| v.point.inside(at))
    }

    /// The team that has it.
    pub fn owner(&self) -> Option<u8> {
        self.volume.as_ref().and_then(|v| u8::try_from(v.point.holder()).ok()).filter(|t| matches!(*t, TEAM_BLUE | TEAM_ORANGE))
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    const PART: &[&str] = &["actor", "component"];
    const TEAM: &[&str] = &["actor", "component", "alignment"];
    vec![
        HostStep::ask("R15NetCaptureVolumePossessionExpression", "output", PART, |s, c| {
            let holder = volume(s, c).map_or(2, |v| usize::from(v.point.holder()));
            Value::Symbol(HOLDERS[holder.min(2)])
        }),
        HostStep::ask("R15NetCaptureVolumeNumClaimsExpression", "output", TEAM, |s, c| {
            Value::Int(of_team(s, c).map_or(0, |(v, team)| v.point.standing()[team].into()))
        }),
        HostStep::ask("R15NetCaptureVolumeAlignmentConversionTimeExpression", "output", TEAM, |s, c| {
            Value::Real(of_team(s, c).map_or(0.0, |(v, team)| v.point.progress()[team]))
        }),
        HostStep::ask("R15NetCaptureVolumeContestedExpression", "output", PART, |s, c| {
            Value::Flag(volume(s, c).is_some_and(|v| v.point.standing().iter().all(|n| *n > 0)))
        }),
        // The game itself spells it so.
        HostStep::ask("R15NetCaptureVolumeClaimingAlignmenExpression", "output", PART, |s, c| {
            Value::Int(volume(s, c).and_then(|v| v.point.taker()).map_or(-1, |team| team as i32))
        }),
        HostStep::ask("R15NetCaptureVolumeClaimingAlignmentConversionTimeExpression", "output", PART, |s, c| {
            Value::Real(volume(s, c).and_then(|v| v.point.taker().map(|team| v.point.progress()[team])).unwrap_or(0.0))
        }),
        HostStep::ask("R15NetCaptureVolumeConversionTimeExpression", "output", PART, |s, c| Value::Real(volume(s, c).map_or(0.0, |v| v.takes))),
        HostStep::ask("R15NetCaptureVolumeUncontestedClaimExpression", "output", TEAM, |s, c| {
            let team = c.int(2);
            let alone = volume(s, c).is_some_and(|v| match (team, v.point.standing()) {
                (0, [blue, orange]) => blue > 0 && orange == 0,
                (1, [blue, orange]) => orange > 0 && blue == 0,
                (2, standing) => standing == [0, 0],
                _ => false,
            });
            Value::Flag(alone)
        }),
        HostStep::act("R15NetCaptureVolumeLockNode", PART, |s, c| lock(s, c, true)),
        HostStep::act("R15NetCaptureVolumeUnlockNode", PART, |s, c| lock(s, c, false)),
        HostStep::act("R15NetCaptureVolumeResetNode", PART, reset).price(16),
        HostStep::act("R15NetCaptureVolumeSetConversionTimeNode", &["actor", "component", "arg1"], |s, c| {
            let takes = c.real(2).max(SHORTEST);
            if let Some(v) = volume(s, c) {
                v.takes = takes;
            }
            Act::Done
        }),
        HostStep::act("R15NetCaptureVolumeSetPossesionNode", &["actor", "component", "possession"], give),
    ]
}

pub fn before(s: &mut Session) {
    if s.scripts.state.capture.volume.is_none() {
        return;
    }
    let mut standing = [(0, 0, [0.0; 3]); MAX_SLOTS];
    let mut n = 0;
    for (addr, p) in &s.peers {
        // PHASE SHIFT's user can't take or hold the objective.
        if p.stage != Stage::Joined || !matches!(p.team, TEAM_BLUE | TEAM_ORANGE) || !s.gear.alive(*addr) || s.gear.immune(addr, "disable_objectives") {
            continue;
        }
        if let Some(at) = s.gear.body_pos(*addr)
            && let Some(place) = standing.get_mut(n)
        {
            *place = (usize::from(p.team), p.team_slot as u8, at);
            n += 1;
        }
    }
    let now = s.scripts.now();
    run_volume(s, now, &standing[..n]);
}

/// `standing`: team, place in the team and position of everybody who may take it.
fn run_volume(s: &mut Session, now: Instant, standing: &[(usize, u8, [f32; 3])]) {
    let Some(v) = &mut s.scripts.state.capture.volume else { return };
    let dt = v.ran.replace(now).map_or(0.0, |ran| now.saturating_duration_since(ran).as_secs_f32().min(LONGEST_FRAME));
    // The game's engine counts nobody on a locked one (`CR15NetCaptureVolumeCS::Update`).
    if !v.point.locked() {
        v.point.count(standing.iter().copied());
    }
    let taken = v.point.convert(dt, v.takes);
    let (actor, news) = (v.actor, v.point.news(v.space));
    if taken {
        tell(s, POSSESSION_CHANGED, actor);
    }
    if let Some(news) = news.filter(|_| !s.scripts.silent) {
        s.combat_outs(vec![news]);
    }
}

fn tell(s: &mut Session, name: u64, actor: u64) {
    s.tell_scripts(Event { module: PART, ..Event::about(name, actor) });
}

/// The capture point in input 0, or else the one the script sits on.
fn volume<'a>(s: &'a mut Session, c: &Call) -> Option<&'a mut Volume> {
    let actor = own_if_unset(c, 0);
    s.scripts.state.capture.volume.as_mut().filter(|v| v.actor == actor)
}

fn of_team<'a>(s: &'a mut Session, c: &Call) -> Option<(&'a mut Volume, usize)> {
    let team = usize::try_from(c.int(2)).ok().filter(|t| *t < 2)?;
    Some((volume(s, c)?, team))
}

fn lock(s: &mut Session, c: &Call, on: bool) -> Act {
    let Some(v) = volume(s, c) else { return Act::Done };
    if v.point.set_locked(on) {
        let actor = v.actor;
        tell(s, if on { LOCKED } else { UNLOCKED }, actor);
    }
    Act::Done
}

/// Nobody's again. The scripts hear nothing of it: they asked for it.
fn reset(s: &mut Session, c: &Call) -> Act {
    let Some(v) = volume(s, c) else { return Act::Done };
    v.point.clear();
    let id = Capture::id(v.space);
    if !s.scripts.silent {
        s.combat_outs(vec![Out::Reliable(CAPTURE_RESET, id)]);
    }
    Act::Done
}

fn give(s: &mut Session, c: &Call) -> Act {
    let team = c.int(2);
    let Some(v) = volume(s, c) else { return Act::Done };
    if v.point.give(u16::try_from(team).ok().filter(|t| *t < 2)) {
        let actor = v.actor;
        tell(s, POSSESSION_CHANGED, actor);
    }
    Act::Done
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::*;
    use crate::engine::combat::CAPTURE_UPDATE;

    const POINT: u64 = symbol("capture_point_a");
    const ON_IT: [f32; 3] = [0.0, 1.0, 0.0];

    #[test]
    fn a_point_with_both_teams_on_it_is_contested() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        s.scripts.on = true;
        s.scripts.state.capture.volume = Some(Volume { actor: POINT, space: 7, point: Capture::ball([0.0; 3], 3.0), takes: 4.0, ran: None });
        let on = format!(r#"{{"actor": {{"s": "{POINT:016x}"}}}}"#);
        run(&mut s, "R15NetCaptureVolumeUnlockNode", &on);
        let start = Instant::now();
        for (second, teams, contested) in [(0, &[0, 1][..], true), (1, &[1], false), (2, &[], false), (3, &[0, 1], true)] {
            let all: Vec<_> = teams.iter().map(|t| (*t, 0, ON_IT)).collect();
            run_volume(&mut s, start + Duration::from_secs(second), &all);
            assert_eq!(answers(&mut s, &[("R15NetCaptureVolumeContestedExpression", "output", &on)]), [Value::Flag(contested)], "{teams:?}");
        }
    }

    /// Guards capture points under a map's own scripts: who stands there takes it, only while it is open and he is alone,
    /// and scripts and players' games hear of it once.
    #[test]
    fn a_team_alone_on_the_open_point_takes_it() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        s.scripts.on = true;
        s.scripts.state.capture.volume = Some(Volume { actor: POINT, space: 7, point: Capture::ball([0.0; 3], 3.0), takes: 4.0, ran: None });
        let on = |more: &str| format!(r#"{{"actor": {{"s": "{POINT:016x}"}}{more}}}"#);
        let start = Instant::now();
        let mut at = 0;
        let mut stand = |s: &mut Session, teams: &[usize], secs: u32| {
            let all: Vec<_> = teams.iter().map(|t| (*t, 0, ON_IT)).collect();
            for _ in 0..secs * 10 {
                run_volume(s, start + Duration::from_millis(at), &all);
                at += 100;
            }
            s.scripts.heard.drain(..).map(|e| (e.name, e.object, e.module)).collect::<Vec<_>>()
        };
        let asks = |s: &mut Session| {
            let team = on(r#", "alignment": {"i": 0}"#);
            answers(s, &[
                ("R15NetCaptureVolumePossessionExpression", "output", &on("")),
                ("R15NetCaptureVolumeNumClaimsExpression", "output", &team),
                ("R15NetCaptureVolumeAlignmentConversionTimeExpression", "output", &team),
            ])
        };
        let updates = |s: &mut Session| {
            let addr = s.slot_addr[0].unwrap();
            let mail = std::mem::take(&mut s.peers.get_mut(&addr).unwrap().t.queued_reliable);
            mail.iter().filter(|m| m.0 == CAPTURE_UPDATE).count()
        };

        assert_eq!(stand(&mut s, &[0], 10), [], "locked");
        assert_eq!(asks(&mut s), [Value::Symbol(HOLDERS[2]), Value::Int(0), Value::Real(0.0)], "nobody counts on a locked one");
        assert_eq!(updates(&mut s), 0);

        run(&mut s, "R15NetCaptureVolumeUnlockNode", &on(""));
        run(&mut s, "R15NetCaptureVolumeUnlockNode", &on(""));
        assert_eq!(stand(&mut s, &[0], 3), [(UNLOCKED, POINT, PART)]);
        assert_eq!(asks(&mut s)[..2], [Value::Symbol(HOLDERS[2]), Value::Int(1)], "3 of 4 s");
        let (any, blue, orange) = (on(""), on(r#", "alignment": {"i": 0}"#), on(r#", "alignment": {"i": 1}"#));
        let claim = [
            ("R15NetCaptureVolumeClaimingAlignmenExpression", "int output", &*any),
            ("R15NetCaptureVolumeConversionTimeExpression", "real output", &any),
            ("R15NetCaptureVolumeUncontestedClaimExpression", "output", &blue),
            ("R15NetCaptureVolumeUncontestedClaimExpression", "output", &orange),
        ];
        assert_eq!(answers(&mut s, &claim), [Value::Int(0), Value::Real(4.0), Value::Flag(true), Value::Flag(false)]);
        let so_far = answers(&mut s, &[("R15NetCaptureVolumeClaimingAlignmentConversionTimeExpression", "real output", &any)])[0];
        assert_eq!(so_far, asks(&mut s)[2]);
        assert!((2.5..=3.0).contains(&so_far.real()), "{so_far:?}");
        run(&mut s, "R15NetCaptureVolumeLockNode", &on(""));
        assert_eq!(asks(&mut s), [Value::Symbol(HOLDERS[2]), Value::Int(0), Value::Real(0.0)], "locking it sends him off");
        run(&mut s, "R15NetCaptureVolumeUnlockNode", &on(""));
        assert_eq!(stand(&mut s, &[0], 3), [(LOCKED, POINT, PART), (UNLOCKED, POINT, PART)], "and he begins again");
        assert_eq!(stand(&mut s, &[0, 1], 2), [], "contested: it goes back");
        assert_eq!(stand(&mut s, &[0], 2), []);
        assert_eq!(stand(&mut s, &[0], 2), [(POSSESSION_CHANGED, POINT, PART)]);
        assert_eq!(asks(&mut s)[0], Value::Symbol(HOLDERS[0]));
        assert!(updates(&mut s) > 0);
        assert_eq!(stand(&mut s, &[], 5), []);
        assert_eq!(updates(&mut s), 1, "nobody there any more, and nothing after that");

        run(&mut s, "R15NetCaptureVolumeSetConversionTimeNode", &on(r#", "arg1": {"r": 1.0}"#));
        assert_eq!(stand(&mut s, &[1], 2), [(POSSESSION_CHANGED, POINT, PART)]);
        run(&mut s, "R15NetCaptureVolumeSetPossesionNode", &on(r#", "possession": {"i": 0}"#));
        assert_eq!(asks(&mut s)[0], Value::Symbol(HOLDERS[0]));
        assert_eq!(stand(&mut s, &[], 1), [(POSSESSION_CHANGED, POINT, PART)]);
        run(&mut s, "R15NetCaptureVolumeResetNode", &on(""));
        run(&mut s, "R15NetCaptureVolumeLockNode", &on(""));
        assert_eq!(asks(&mut s), [Value::Symbol(HOLDERS[2]), Value::Int(0), Value::Real(0.0)]);
        assert_eq!(stand(&mut s, &[1], 5), [(LOCKED, POINT, PART)]);
    }
}
