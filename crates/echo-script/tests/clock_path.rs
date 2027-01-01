//! Boxes on a repeating path, by the scripts the editor writes: `data/clock_path.json` goes out in 2 s and back in 1 s,
//! `data/clock_path_long.json` has three legs of 600 s. Every player's game runs them by its own uneven frames; the
//! match's clock keeps them together.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use echo_script::{Act, Event, Host, HostStep, Limits, Map, Program, Row, Value};

const ROUND_START: u64 = 0x8fea_3716_c99b_8122;
const SHORT: &str = include_str!("data/clock_path.json");
const LONG: &str = include_str!("data/clock_path_long.json");
const SECOND: i64 = 1_000_000;
/// The game cuts 3.2 s, the sum of the times in 32 bits, to whole microseconds.
const ROUND_US: i64 = 3_199_999;
const LONG_ROUND_US: i64 = 1_800_250_000;
/// So late a round of the short path still begins at once.
const MOST_LATE: i64 = SECOND / 2;

/// One game. `clock` is what the match's clock says; none without a match.
#[derive(Default)]
struct Game<const ASKS: bool> {
    clock: Option<i64>,
    now: i64,
    /// When each leg began.
    legs: Vec<i64>,
}

fn leg<const ASKS: bool>(game: &mut Game<ASKS>) -> Act {
    game.legs.push(game.now);
    Act::Done
}

const LEG: &[&str] = &["actor", "component", "enable", "gamespace", "type"];

impl Host for Game<true> {
    fn steps() -> &'static [HostStep<Self>] {
        const {
            &[
                HostStep::act("EnablePlatformNode", LEG, |game, _| leg(game)),
                HostStep::ask(
                    "R15NetServerTimeModExpression",
                    "output",
                    &["seconds"],
                    |game, call| {
                        let round = (call.real(0) * 1e6) as i64;
                        Value::Real(game.clock.map_or(0.0, |us| (us % round) as f32 * 1e-6))
                    },
                ),
            ]
        }
    }
}

/// A server that doesn't know the clock.
impl Host for Game<false> {
    fn steps() -> &'static [HostStep<Self>] {
        const { &[HostStep::act("EnablePlatformNode", LEG, |game, _| leg(game))] }
    }
}

/// Plays `[from, to)` of the match's time; `frame` gives the length of each frame, `clock` what the clock says.
/// Gives when each leg began.
fn legs<const ASKS: bool>(
    path: &str,
    (from, to): (i64, i64),
    frame: impl Fn(i64) -> i64,
    clock: impl Fn(i64) -> Option<i64>,
) -> Vec<i64>
where
    Game<ASKS>: Host,
{
    let program = Program::<Game<ASKS>>::load(path, &Limits::default())
        .unwrap_or_else(|p| panic!("{p:?}"));
    let rows = vec![Row::new(Arc::new(program), 7, 8)];
    let mut map = Map::new(rows, 1, Limits::default()).unwrap();
    let mut game = Game::<ASKS>::default();
    let (mut now, mut n) = (from, 0);
    while now < to {
        game.now = now;
        game.clock = clock(now);
        assert_eq!(map.frame(now - from, &mut game), None);
        if n == 0 {
            map.event(Event::about(ROUND_START, 7));
        }
        n += 1;
        now += frame(n);
    }
    game.legs
}

/// Every fifth frame lasts half as long again.
fn uneven(frame: i64) -> impl Fn(i64) -> i64 {
    move |n| if n % 5 == 0 { frame * 3 / 2 } else { frame }
}

/// When each round of the short path began.
fn rounds(span: (i64, i64), frame: impl Fn(i64) -> i64) -> Vec<i64> {
    legs::<true>(SHORT, span, frame, Some).into_iter().step_by(2).collect()
}

fn gaps(begun: &[i64]) -> Vec<i64> {
    begun.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

/// How long after its beginning on the clock a round began. The times are 32-bit floats, so it can be a hair early.
fn late(at: i64, round: i64) -> i64 {
    (at + 1000).rem_euclid(round) - 1000
}

#[test]
fn every_round_begins_on_the_clock_whatever_the_frames() {
    let end = 600 * SECOND;
    // The third one joins four minutes later.
    for (from, frame) in [
        (SECOND, SECOND / 72),
        (SECOND, SECOND / 120),
        (240 * SECOND + 777_777, SECOND / 90),
    ] {
        let begun = rounds((from, end), uneven(frame));
        assert!(begun[0] - from <= ROUND_US + 2 * frame, "waits a round at most");
        for &at in &begun {
            let late = late(at, ROUND_US);
            assert!(late <= 2 * frame, "{late} us late at {at} with frames of {frame}");
        }
        let expected = (end - begun[0]) / ROUND_US;
        assert!((begun.len() as i64 - expected).abs() <= 1, "no round is left out");
    }
}

#[test]
fn who_is_a_little_late_goes_on_at_once_and_catches_up() {
    let frame = SECOND / 72;
    // Joins 0.4 s into a round, and once the computer hangs for 0.4 s.
    let from = 75 * ROUND_US + 400_000;
    let hangs = |n| if n == 3000 { 400_000 } else { uneven(frame)(n) };
    let begun = rounds((from, from + 120 * SECOND), hangs);
    assert!(begun[0] - from <= 2 * frame);
    let longest = gaps(&begun).into_iter().max().unwrap();
    assert!(longest <= ROUND_US + 400_000 + 2 * frame, "stood still: {longest}");
    assert!(begun.iter().all(|&at| late(at, ROUND_US) <= MOST_LATE + 2 * frame));
    assert!(late(begun[8], ROUND_US) <= 2 * frame, "caught up after joining");
    assert!(late(*begun.last().unwrap(), ROUND_US) <= 2 * frame, "caught up after hanging");
}

#[test]
fn a_pc_too_slow_for_every_round_stays_within_the_bound() {
    let frame = 190_000;
    let span = (SECOND, 1200 * SECOND);
    let alone = legs::<true>(SHORT, span, uneven(frame), |_| None);
    let own = (alone[alone.len() - 2] - alone[0]) / (alone.len() as i64 / 2 - 1);
    assert!(own > ROUND_US, "it overruns: {own}");

    let begun = rounds(span, uneven(frame));
    for &at in &begun {
        let late = late(at, ROUND_US);
        assert!(late <= MOST_LATE + 2 * frame, "{late} us late at {at}");
    }
    let gaps = gaps(&begun);
    let stood = gaps.iter().filter(|&&gap| gap > ROUND_US + MOST_LATE).count();
    println!("own round {own} us; stood still {stood} of {} rounds, longest {:?}", gaps.len(), gaps.iter().max());
    assert!(stood * 3 <= gaps.len(), "it stands still {stood} of {} times", gaps.len());
}

#[test]
fn a_long_round_may_begin_a_tenth_late() {
    let frame = SECOND / 72;
    let first = |from| legs::<true>(LONG, (from, from + LONG_ROUND_US), uneven(frame), Some)[0];
    assert!(first(170 * SECOND) <= 170 * SECOND + 2 * frame);
    assert!((0..=2 * frame).contains(&late(first(190 * SECOND), LONG_ROUND_US)));
}

/// The game counts the match's time in 64 bits. Where a clock did end with 32 bits, all players would change to its new
/// beginning together.
#[test]
fn the_clock_goes_past_the_end_of_32_bits() {
    let frame = SECOND / 72;
    let begun: Vec<i64> = legs::<true>(LONG, (1700 * SECOND, 3650 * SECOND), uneven(frame), Some).into_iter().step_by(3).collect();
    assert_eq!(begun.len(), 2);
    assert!(begun.iter().all(|&at| late(at, LONG_ROUND_US) <= 2 * frame), "{begun:?}");

    let end = 1i64 << 31;
    for frame in [SECOND / 72, SECOND / 120] {
        let span = (end - 60 * SECOND, end + 60 * SECOND);
        let begun: Vec<i64> = legs::<true>(SHORT, span, uneven(frame), |now| Some(now % end)).into_iter().step_by(2).collect();
        assert!(gaps(&begun).into_iter().all(|gap| gap < 2 * ROUND_US));
        for &at in begun.iter().filter(|&&at| at > end + 5 * ROUND_US) {
            assert!(late(at - end, ROUND_US) <= 2 * frame);
        }
    }
}

#[test]
fn without_a_clock_the_rounds_follow_each_other_at_once() {
    let frame = SECOND / 72;
    let span = (SECOND, 60 * SECOND);
    let alone = legs::<true>(SHORT, span, uneven(frame), |_| None);
    let begun: Vec<i64> = alone.iter().step_by(2).copied().collect();
    assert!(begun[0] - SECOND <= 2 * frame);
    for round in gaps(&begun) {
        assert!((3_100_000..=3_100_000 + 4 * frame).contains(&round), "{round}");
    }
    let old_server = legs::<false>(SHORT, span, uneven(frame), Some);
    assert_eq!(old_server, alone, "a server that can't ask");
}
