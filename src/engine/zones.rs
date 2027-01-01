//! Who is inside which of a map's zones.
//!
//! A zone is a box or a ball that scripts know by the object it belongs to.
//! Those of one component are its shapes: whoever is in any of them is in the
//! zone, and going from one into the next tells nobody anything.
//!
//! Each player who moved is looked up once a frame and the result is one bit
//! for each zone, so that a script's question only reads a bit. Discs are
//! looked up the same way, in the zones that notice them.
//!
//! The zones lie in slices along the map's longest side, sorted when the map
//! is loaded: a player is only tested against those in his slice. A zone a
//! script moves leaves the slices and is tested for everybody.

use std::ops::Range;

use echo_server_map::Shape;

use super::objects::{Place, V3, cross, dot, sub, turn, turn_back};

const SLICES: usize = 128;
/// Two places this near (m) are the same position of a zone.
const SAME_PLACE: f32 = 0.01;

/// A box or ball around `at`.
#[derive(Clone, Copy, Debug)]
enum Form {
    Box { at: V3, turn: [f32; 4], half: V3 },
    Ball { at: V3, radius: f32 },
}

impl Form {
    fn of(shape: &Shape) -> Form {
        match shape {
            Shape::Box(b) => Form::Box { at: b.centre.map(|x| x as f32), turn: b.rotation.map(|x| x as f32), half: b.half.map(|x| x as f32) },
            Shape::Sphere { centre, radius } => Form::Ball { at: centre.map(|x| x as f32), radius: *radius as f32 },
        }
    }

    fn place(&self) -> Place {
        match *self {
            Form::Box { at, turn, .. } => Place { at, turn, size: [1.0; 3] },
            Form::Ball { at, .. } => Place { at, ..Place::default() },
        }
    }

    fn at(self, place: &Place) -> Form {
        let grown = place.size.map(f32::abs);
        match self {
            Form::Box { half, .. } => Form::Box { at: place.at, turn: place.turn, half: std::array::from_fn(|k| half[k] * grown[k]) },
            Form::Ball { radius, .. } => Form::Ball { at: place.at, radius: radius * grown[0].max(grown[1]).max(grown[2]) },
        }
    }

    /// Touching counts.
    fn contains(&self, p: V3) -> bool {
        match *self {
            Form::Box { at, turn, half } => {
                let local = turn_back(turn, sub(p, at));
                (0..3).all(|k| local[k].abs() <= half[k])
            }
            Form::Ball { at, radius } => {
                let away = sub(p, at);
                dot(away, away) <= radius * radius
            }
        }
    }

    /// Whether the line from `from` to `from + way` meets it.
    fn meets(&self, from: V3, way: V3) -> bool {
        match *self {
            Form::Box { at, turn, half } => {
                let (from, way) = (turn_back(turn, sub(from, at)), turn_back(turn, way));
                let (mut first, mut last) = (0.0f32, 1.0f32);
                (0..3).all(|k| {
                    if way[k] == 0.0 {
                        return from[k].abs() <= half[k];
                    }
                    let (a, b) = ((-half[k] - from[k]) / way[k], (half[k] - from[k]) / way[k]);
                    (first, last) = (first.max(a.min(b)), last.min(a.max(b)));
                    first <= last
                })
            }
            Form::Ball { at, radius } => {
                let out = sub(at, from);
                let length = dot(way, way);
                let t = if length > 0.0 { (dot(out, way) / length).clamp(0.0, 1.0) } else { 0.0 };
                let miss = sub(out, way.map(|x| t * x));
                dot(miss, miss) <= radius * radius
            }
        }
    }

    /// How much of this box the upright box from `low` to `high` takes up, as the game counts it: by the upright box
    /// around this one. None: they don't touch, or this is a ball.
    fn share(&self, low: V3, high: V3) -> Option<f32> {
        const WORLD: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let Form::Box { at, turn: q, half } = *self else { return None };
        let axes = WORLD.map(|axis| turn(q, axis));
        let far = |way: V3| (0..3).map(|k| dot(axes[k], way).abs() * half[k]).sum::<f32>();
        let far_of_other = |way: V3| (0..3).map(|k| way[k].abs() * (high[k] - low[k]) / 2.0).sum::<f32>();
        let away: V3 = std::array::from_fn(|k| at[k] - (low[k] + high[k]) / 2.0);
        let apart = |way: V3| dot(away, way).abs() > far(way) + far_of_other(way);
        let edges_apart = || WORLD.iter().any(|a| axes.iter().any(|b| apart(cross(*a, *b))));
        if WORLD.into_iter().chain(axes).any(apart) || edges_apart() {
            return None;
        }
        let common = |k: usize| (at[k] + far(WORLD[k])).min(high[k]) - (at[k] - far(WORLD[k])).max(low[k]);
        let volume = 8.0 * half.iter().product::<f32>();
        Some(if volume * volume <= f32::MIN_POSITIVE { 0.5 } else { (0..3).map(common).product::<f32>() / volume })
    }

    /// From where to where it reaches along `axis`.
    fn reach(&self, axis: usize) -> (f32, f32) {
        let (at, far) = match *self {
            Form::Box { at, turn: q, half } => {
                let far = (0..3)
                    .map(|k| {
                        let mut edge = [0.0; 3];
                        edge[k] = half[k];
                        turn(q, edge)[axis].abs()
                    })
                    .sum::<f32>();
                (at[axis], far)
            }
            Form::Ball { at, radius } => (at[axis], radius),
        };
        // Never narrower than `contains` by rounding.
        let far = far * 1.0001 + 0.001;
        (at - far, at + far)
    }
}

/// One shape of a zone.
struct Zone {
    /// Its component is on, and its object.
    on: bool,
    object_on: bool,
    /// Which of `whole` it is a part of.
    whole: u16,
    /// Where it hangs on its object.
    hung: Place,
    form: Form,
    /// As the file has them; the first is where it starts.
    positions: Vec<Form>,
    /// It was moved: it isn't in the slices any more.
    roams: bool,
    /// Whom it notices.
    players: bool,
    discs: bool,
}

impl Zone {
    fn contains(&self, p: V3) -> bool {
        self.on && self.object_on && self.form.contains(p)
    }
}

/// A zone with all its shapes.
struct Whole {
    /// Its name to scripts, and its component on that object.
    object: u64,
    component: u64,
    enter: Option<u64>,
    leave: Option<u64>,
    /// The players in it, one bit for each.
    who: u32,
}

/// A player went into or out of a zone.
pub struct Crossing {
    pub object: u64,
    pub component: u64,
    pub came_in: bool,
    /// The zone's own event for it.
    pub says: Option<u64>,
}

/// Zones by where they are along the map's longest side.
#[derive(Default)]
struct Slices {
    axis: usize,
    from: f32,
    slices_per_metre: f32,
    /// Slice `k` has the zones `listed[starts[k]..starts[k + 1]]`.
    starts: Vec<u32>,
    listed: Vec<u16>,
    roaming: Vec<u16>,
}

impl Slices {
    fn of(zones: &[Zone], notices: impl Fn(&Zone) -> bool) -> Slices {
        let list: Vec<(u16, &Zone)> = (0..).zip(zones).filter(|(_, z)| notices(z)).collect();
        if list.is_empty() {
            return Slices::default();
        }
        let span = |axis: usize| {
            let reach = list.iter().map(|(_, z)| z.form.reach(axis));
            reach.fold((f32::MAX, f32::MIN), |all, one| (all.0.min(one.0), all.1.max(one.1)))
        };
        let length = |axis: &usize| {
            let (from, to) = span(*axis);
            to - from
        };
        let axis = (0..3).max_by(|a, b| length(a).total_cmp(&length(b))).unwrap_or(0);
        let (from, to) = span(axis);
        let slices_per_metre = SLICES as f32 / (to - from);
        let slice = |x: f32| (((x - from) * slices_per_metre) as usize).min(SLICES - 1);
        let (mut starts, mut listed) = (vec![0], Vec::new());
        for k in 0..SLICES {
            for (i, zone) in &list {
                let (a, b) = zone.form.reach(axis);
                if (slice(a)..=slice(b)).contains(&k) {
                    listed.push(*i);
                }
            }
            starts.push(listed.len() as u32);
        }
        Slices { axis, from, slices_per_metre, starts, listed, roaming: Vec::with_capacity(list.len()) }
    }

    /// The zones that may hold `p`: those of its slice, and those that roam.
    fn near(&self, p: V3) -> (&[u16], &[u16]) {
        let along = (p[self.axis] - self.from) * self.slices_per_metre;
        let k = if (0.0..=SLICES as f32).contains(&along) { (along as usize).min(SLICES - 1) } else { SLICES };
        let bounds = self.starts.get(k).zip(self.starts.get(k + 1));
        let slice = bounds.and_then(|(a, b)| self.listed.get(*a as usize..*b as usize)).unwrap_or_default();
        (slice, &self.roaming)
    }
}

#[derive(Default)]
pub struct Zones {
    zones: Vec<Zone>,
    whole: Vec<Whole>,
    for_players: Slices,
    for_discs: Slices,
    players: usize,
    /// Words of bits for each player, then for each disc.
    words: usize,
    inside: Vec<u64>,
    now: Vec<u64>,
    /// A zone was moved or switched: everybody has to be looked up again.
    pub changed: bool,
    /// Units of the scripts' work since somebody took them, one for each zone and position looked at.
    pub work: u32,
}

impl Zones {
    /// `players`: how many are looked up, at most 32.
    pub fn new<'a>(zones: impl Iterator<Item = &'a echo_server_map::Zone>, players: usize) -> Result<Zones, String> {
        let (mut list, mut whole) = (Vec::new(), Vec::new());
        let mut known = std::collections::HashMap::new();
        for zone in zones {
            let positions: Vec<Form> = zone.positions.iter().map(Form::of).collect();
            let first = *positions.first().ok_or_else(|| format!("the zone \"{}\" has no position", zone.id))?;
            let object = zone.object.map_or(u64::MAX, |o| o.actor);
            let (enter, leave) = (zone.says_enter, zone.says_leave);
            let mut add = || {
                whole.push(Whole { object, component: zone.component.unwrap_or(u64::MAX), enter, leave, who: 0 });
                whole.len() - 1
            };
            // Without a component's name nobody can say which shapes belong together.
            let of = match zone.component {
                Some(component) => *known.entry((object, component, enter, leave)).or_insert_with(add),
                None => add(),
            };
            list.push(Zone { on: zone.on, object_on: true, whole: of as u16, hung: Place::default(), form: first, positions, roams: false, players: zone.players, discs: zone.discs });
        }
        if list.len() > usize::from(u16::MAX) {
            return Err(format!("{} zones; at most {} can be used", list.len(), u16::MAX));
        }
        let words = whole.len().div_ceil(64);
        Ok(Zones {
            for_players: Slices::of(&list, |z| z.players),
            for_discs: Slices::of(&list, |z| z.discs),
            players,
            words,
            inside: vec![0; words * players],
            now: vec![0; words],
            changed: false,
            work: 0,
            zones: list,
            whole,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }

    pub fn notice_discs(&self) -> bool {
        self.zones.iter().any(|z| z.discs)
    }

    /// From now on so many discs are looked up. Their numbers follow those of the players.
    pub fn watch_discs(&mut self, discs: usize) {
        self.inside.resize(self.words * (self.players + discs), 0);
    }

    pub fn say(&self, event: u64) -> bool {
        self.whole.iter().any(|z| z.enter == Some(event) || z.leave == Some(event))
    }

    /// Where zone `z` stands.
    pub fn place(&self, z: usize) -> Place {
        self.zones.get(z).map_or_else(Place::default, |zone| zone.form.place())
    }

    /// Zone `z` keeps its distance to its object, which stands at `object` now.
    pub fn hang(&mut self, z: usize, object: &Place) {
        if let Some(zone) = self.zones.get_mut(z) {
            zone.hung = zone.form.place().seen_from(object);
        }
    }

    /// Its object is on or off.
    pub fn switch_object(&mut self, z: usize, on: bool) {
        self.work = self.work.saturating_add(1);
        if let Some(zone) = self.zones.get_mut(z) {
            self.changed |= std::mem::replace(&mut zone.object_on, on) != on;
        }
    }

    /// Switches the components of an object with these zones that `which` picks by their names.
    pub fn switch_parts(&mut self, zones: Range<usize>, which: impl Fn(u64) -> bool, on: bool) {
        let Some(zones) = self.zones.get_mut(zones) else { return };
        self.work = self.work.saturating_add(zones.len() as u32);
        for zone in zones {
            if self.whole.get(usize::from(zone.whole)).is_some_and(|w| which(w.component)) {
                self.changed |= std::mem::replace(&mut zone.on, on) != on;
            }
        }
    }

    /// Gives the components of an object with these zones that `which` picks another size. The object stands at `object`.
    pub fn scale(&mut self, zones: Range<usize>, which: impl Fn(u64) -> bool, size: V3, object: &Place) {
        for z in zones {
            let Some(zone) = self.zones.get_mut(z) else { return };
            let picked = self.whole.get(usize::from(zone.whole)).is_some_and(|w| which(w.component));
            if picked && zone.hung.size != size {
                zone.hung.size = size;
                self.put(z, object);
            }
        }
    }

    /// Moves zone `z` with its object, which stands at `object` now. Where the file has a position of its own for the
    /// zone there, it takes that one's size.
    pub fn put(&mut self, z: usize, object: &Place) {
        let Some(zone) = self.zones.get_mut(z) else { return };
        let place = zone.hung.under(object);
        let near = |form: &&Form| {
            let away = sub(form.place().at, place.at);
            dot(away, away) <= SAME_PLACE * SAME_PLACE
        };
        self.work = self.work.saturating_add(4 + zone.positions.len() as u32);
        let position = zone.positions.iter().find(near).or(zone.positions.first());
        if let Some(position) = position {
            zone.form = position.at(&place);
        }
        self.roam(z);
    }

    /// Zone `z` has changed its place or size: the slices don't know it any more.
    fn roam(&mut self, z: usize) {
        self.changed = true;
        let Some(zone) = self.zones.get_mut(z).filter(|zone| !zone.roams) else { return };
        zone.roams = true;
        for slices in [(zone.players, &mut self.for_players), (zone.discs, &mut self.for_discs)].into_iter().filter_map(|(noticed, s)| noticed.then_some(s)) {
            slices.roaming.push(z as u16);
        }
    }

    /// Gives the balls among these zones another radius: those of the component `which` picks that say one of `events`.
    pub fn set_radius(&mut self, zones: Range<usize>, which: impl Fn(u64) -> bool, events: [u64; 2], to: f32) {
        self.work = self.work.saturating_add(zones.len() as u32);
        for z in zones {
            let Some(zone) = self.zones.get_mut(z) else { return };
            let says = |w: &Whole| [w.enter, w.leave].iter().flatten().any(|e| events.contains(e));
            if !self.whole.get(usize::from(zone.whole)).is_some_and(|w| which(w.component) && says(w)) {
                continue;
            }
            let mut is_ball = false;
            for form in zone.positions.iter_mut().chain([&mut zone.form]) {
                if let Form::Ball { radius, .. } = form {
                    (*radius, is_ball) = (to, true);
                }
            }
            if is_ball {
                self.roam(z);
            }
        }
    }

    /// Changes where those components of an object with these zones hang on it that `which` picks. The object stands at
    /// `object`.
    pub fn shift(&mut self, zones: Range<usize>, which: impl Fn(u64) -> bool, change: impl Fn(&mut Place), object: &Place) {
        for z in zones {
            let Some(zone) = self.zones.get_mut(z) else { return };
            if self.whole.get(usize::from(zone.whole)).is_some_and(|w| which(w.component)) {
                change(&mut zone.hung);
                self.put(z, object);
            }
        }
    }

    pub fn meets(&self, z: usize, from: V3, way: V3) -> bool {
        self.zones.get(z).is_some_and(|zone| zone.form.meets(from, way))
    }

    pub fn share(&self, z: usize, low: V3, high: V3) -> Option<f32> {
        self.zones.get(z)?.form.share(low, high)
    }

    /// Whether `p` is in zone `z` now.
    pub fn holds(&self, z: usize, p: V3) -> bool {
        self.zones.get(z).is_some_and(|zone| zone.contains(p))
    }

    /// The players in the zone that `z` is a shape of, one bit for each, as they were last looked up.
    pub fn who(&self, z: usize) -> u32 {
        self.zones.get(z).and_then(|zone| self.whole.get(usize::from(zone.whole))).map_or(0, |whole| whole.who)
    }

    /// Looks `player`, or a disc, up at `p` (none: he is dead or gone). `crossed` gets the zones he left and came into.
    pub fn look(&mut self, player: usize, p: Option<V3>, mut crossed: impl FnMut(Crossing)) {
        self.now.fill(0);
        if let Some(p) = p {
            let (slice, roaming) = if player < self.players { self.for_players.near(p) } else { self.for_discs.near(p) };
            self.work = self.work.saturating_add((slice.len() + roaming.len()) as u32);
            for (z, roams) in slice.iter().map(|z| (z, false)).chain(roaming.iter().map(|z| (z, true))) {
                let Some(zone) = self.zones.get(usize::from(*z)).filter(|z| z.roams == roams) else { continue };
                let whole = usize::from(zone.whole);
                if let Some(word) = self.now.get_mut(whole / 64)
                    && *word >> (whole % 64) & 1 == 0
                    && zone.contains(p)
                {
                    *word |= 1 << (whole % 64);
                }
            }
        }
        let Some(before) = self.inside.get_mut(player * self.words..(player + 1) * self.words) else { return };
        for (w, (before, now)) in before.iter_mut().zip(&self.now).enumerate() {
            let mut differ = *before ^ now;
            while differ != 0 {
                let bit = differ.trailing_zeros() as usize;
                differ &= differ - 1;
                let Some(zone) = self.whole.get_mut(w * 64 + bit) else { continue };
                if player < self.players {
                    zone.who ^= 1 << player;
                }
                let came_in = now >> bit & 1 == 1;
                let says = if came_in { zone.enter } else { zone.leave };
                crossed(Crossing { object: zone.object, component: zone.component, came_in, says });
            }
            *before = *now;
        }
    }
}

#[cfg(test)]
mod tests {
    /// Guards a glance that ends before the zone, and the share of a zone that a body fills.
    #[test]
    fn a_zone_is_seen_filled_and_moved() {
        let mut zones = Zones::new([zone([5.0, 0.0, 0.0], [1.0; 3])].iter(), 1).expect("a good zone");
        let looks = |zones: &Zones, way: V3| zones.meets(0, [0.0; 3], way);
        assert_eq!([[9.0, 0.0, 0.0], [3.0, 0.0, 0.0], [9.0, 9.0, 0.0]].map(|way| looks(&zones, way)), [true, false, false]);
        assert_eq!(zones.share(0, [5.0, -1.0, -1.0], [9.0, 1.0, 1.0]), Some(0.5));
        assert_eq!(zones.share(0, [7.0, -1.0, -1.0], [9.0, 1.0, 1.0]), None);
        let object = Place::default();
        zones.hang(0, &object);
        zones.shift(0..1, |_| true, |place| place.at = [0.0, 8.0, 0.0], &object);
        assert!(looks(&zones, [0.0, 9.0, 0.0]) && !looks(&zones, [9.0, 0.0, 0.0]));
    }

    use echo_server_map::Cuboid;

    use super::*;

    fn zone(centre: [f64; 3], half: [f64; 3]) -> echo_server_map::Zone {
        echo_server_map::Zone {
            id: "z".into(),
            on: true,
            positions: vec![Shape::Box(Cuboid { centre, half, ..Cuboid::default() })],
            target: None,
            object: None,
            component: None,
            says_enter: Some(1),
            says_leave: Some(2),
            players: true,
            discs: false,
        }
    }

    #[test]
    fn a_zone_grows_and_shrinks_back_where_it_stands() {
        let mut zones = Zones::new([zone([5.0, 0.0, 0.0], [1.0; 3])].iter(), 1).expect("a good zone");
        let object = Place::default();
        zones.hang(0, &object);
        let mut holds = |size: V3| {
            zones.scale(0..1, |_| true, size, &object);
            (zones.holds(0, [7.0, 0.0, 0.0]), zones.holds(0, [5.0, 1.5, 0.0]))
        };
        assert_eq!([holds([3.0; 3]), holds([3.0, 1.0, 1.0]), holds([1.0; 3])], [(true, true), (true, false), (false, false)]);
    }

    /// Guards the slices: for hundreds of zones, moved and switched ones among them, they answer what testing every zone
    /// answers; and each crossing is told once.
    #[test]
    fn the_slices_answer_like_testing_every_zone() {
        let n = 300;
        let list: Vec<_> = (0..n).map(|i| zone([f64::from(i) * 0.7 - 90.0, f64::from(i % 7), f64::from(i % 11)], [1.5, 2.0, 0.5 + f64::from(i % 3)])).collect();
        let mut zones = Zones::new(list.iter(), 2).expect("good zones");
        zones.switch_object(20, false);
        zones.put(30, &Place { at: [5.0, 1.0, 1.0], ..Place::default() });
        let mut steps = 0;
        for i in 0..2000 {
            let p = [i as f32 * 0.11 - 100.0, (i % 9) as f32, (i % 13) as f32];
            let before: Vec<bool> = (0..n as usize).map(|z| zones.who(z) == 0b10).collect();
            let mut told = [0, 0, 0];
            zones.look(1, Some(p), |crossing| told[crossing.says.expect("both have a name") as usize] += 1);
            let after: Vec<bool> = (0..n as usize).map(|z| zones.who(z) == 0b10).collect();
            assert!((0..n as usize).all(|z| after[z] == zones.holds(z, p)), "at {p:?}");
            let crossed = |to: bool| before.iter().zip(&after).filter(|(b, a)| b != a && **a == to).count();
            assert_eq!([told[1], told[2]], [crossed(true), crossed(false)]);
            steps += told[1];
        }
        assert!(steps > n as usize / 2, "the walk goes through the zones");
        zones.look(1, None, |_| ());
        assert!((0..n as usize).all(|z| zones.who(z) == 0));
    }

    /// What discs cost: `cargo test --release discs_in_zones -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement; run it alone, in a release build"]
    fn times_of_discs_in_zones() {
        for (discs, count, what) in [(8, 20, "8 discs, 20 zones"), (50, 1000, "50 discs, 1,000 zones: the most a file may have"), (256, 195, "256 discs, 195 zones: the most a file may have")] {
            for apart in [0.0, 1.0] {
                let list: Vec<_> = (0..count).map(|i| echo_server_map::Zone { discs: true, ..zone([f64::from(i) * apart, 0.0, 0.0], [2.0; 3]) }).collect();
                let mut zones = Zones::new(list.iter(), 16).expect("good zones");
                zones.watch_discs(discs);
                let (begin, mut told) = (std::time::Instant::now(), 0);
                for frame in 0..1000 {
                    for disc in 0..discs {
                        zones.look(16 + disc, Some([disc as f32 * 0.7, (frame % 40) as f32 * 0.1, 0.0]), |_| told += 1);
                    }
                }
                println!("{what}, {apart} m apart: {:.1} µs a frame, {told} told", begin.elapsed().as_secs_f64() * 1e3);
            }
        }
    }
}
