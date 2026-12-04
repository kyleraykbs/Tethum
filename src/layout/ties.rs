//! Ties between free windows, and the physics that arranges tied windows.
//!
//! A tie is a spring between two windows. It wants them next to each other: side by side or one
//! above the other, whichever they already are closer to, a gap apart and with their centers
//! lined up. Windows in one tied group never overlap: they are kept a gap apart, so a window
//! whose spot is taken settles beside the one that took it.
//!
//! The simulation is plain: unit masses, damped springs, positions corrected after each step so
//! nothing overlaps. It runs only while something moves and goes to sleep once the group is still.

use smithay::utils::{Logical, Point, Rectangle};

/// Spring stiffness: acceleration per logical pixel of error, in 1/s².
const STIFFNESS: f64 = 250.;
/// Velocity damping, in 1/s.
///
/// A little over critical for a window following a held one (`2 * sqrt(STIFFNESS)` is critical),
/// a little under for two free windows meeting each other, where the pull is twice as strong.
/// Either way a tied window arrives in under half a second and barely overshoots.
const DAMPING: f64 = 36.;
/// Longest step the integrator takes, in seconds. Frames are cut into steps of at most this.
const MAX_STEP: f64 = 1. / 240.;
/// Longest stretch of time one frame simulates, in seconds. A stalled compositor does not make
/// windows jump: the simulation just falls behind.
const MAX_FRAME: f64 = 0.05;
/// Bounds of the speed setting: 0 would freeze tied windows mid-swing, and far above 1 the
/// steps get long enough to make the springs jittery.
const MIN_SPEED: f64 = 0.05;
const MAX_SPEED: f64 = 4.;
/// Passes over the overlapping pairs after each step.
const SEPARATION_PASSES: usize = 8;
/// Windows slower than this, in logical pixels per second, count as still.
const REST_SPEED: f64 = 3.;
/// How long, in seconds, everything has to be still before the simulation goes to sleep. A
/// window turning around at the end of a swing is still for an instant; this outlasts that.
const REST_TIME: f64 = 0.1;

/// One tied window, as the simulation sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    pub rect: Rectangle<f64, Logical>,
    pub velocity: Point<f64, Logical>,
    /// Held in place by something else: a drag, a resize, maximize. It pushes and pulls the
    /// others and is not moved itself.
    pub pinned: bool,
}

impl Body {
    pub fn new(rect: Rectangle<f64, Logical>, pinned: bool) -> Self {
        Self {
            rect,
            velocity: Point::from((0., 0.)),
            pinned,
        }
    }

    fn center(&self) -> Point<f64, Logical> {
        self.rect.loc + self.rect.size.to_point().downscale(2.)
    }
}

/// Where the center of `b` wants to be, relative to the center of `a`.
///
/// Beside `a` or above/below it, on the side it already is, `gap` apart, centers lined up. The
/// side is the one `b` is furthest out on, measured in units of how far apart the two would sit.
pub fn rest_offset(
    a: Rectangle<f64, Logical>,
    b: Rectangle<f64, Logical>,
    gap: f64,
) -> Point<f64, Logical> {
    let center = |r: Rectangle<f64, Logical>| r.loc + r.size.to_point().downscale(2.);
    let offset = center(b) - center(a);

    let reach_x = (a.size.w + b.size.w) / 2. + gap;
    let reach_y = (a.size.h + b.size.h) / 2. + gap;
    let side = |d: f64| if d < 0. { -1. } else { 1. };

    if offset.x.abs() * reach_y >= offset.y.abs() * reach_x {
        Point::from((reach_x * side(offset.x), 0.))
    } else {
        Point::from((0., reach_y * side(offset.y)))
    }
}

/// Group index of every body: bodies connected through ties share one.
pub fn groups(count: usize, ties: &[(usize, usize)]) -> Vec<usize> {
    let mut group: Vec<usize> = (0..count).collect();

    // Small graphs: relabel until nothing changes.
    loop {
        let mut changed = false;
        for &(a, b) in ties {
            let low = group[a].min(group[b]);
            if group[a] != low || group[b] != low {
                group[a] = low;
                group[b] = low;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    group
}

/// The clock of a simulation: how long its bodies have been still.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rest {
    still_for: f64,
}

impl Rest {
    /// Whether the bodies have been still long enough to stop simulating.
    pub fn is_asleep(&self) -> bool {
        self.still_for >= REST_TIME
    }

    /// Something disturbed the bodies: simulate again.
    pub fn wake(&mut self) {
        self.still_for = 0.;
    }

    /// Advances the simulation by `dt` seconds, cut into short steps.
    ///
    /// `ties` index into `bodies`. Does nothing while asleep.
    pub fn simulate(&mut self, bodies: &mut [Body], ties: &[(usize, usize)], gap: f64, dt: f64) {
        let dt = dt.clamp(0., MAX_FRAME);
        if dt == 0. || self.is_asleep() {
            return;
        }

        let group = groups(bodies.len(), ties);
        let steps = (dt / MAX_STEP).ceil().max(1.);
        let step_dt = dt / steps;

        for _ in 0..steps as usize {
            if step(bodies, ties, &group, gap, step_dt) > REST_SPEED {
                self.still_for = 0.;
            } else {
                self.still_for += step_dt;
            }
        }
    }
}

/// One integration step. Returns the speed of the fastest body, measured from where it started
/// the step to where it ended up after the overlap correction.
fn step(
    bodies: &mut [Body],
    ties: &[(usize, usize)],
    group: &[usize],
    gap: f64,
    dt: f64,
) -> f64 {
    let start: Vec<_> = bodies.iter().map(|body| body.rect.loc).collect();

    // Springs.
    let mut pull = vec![Point::<f64, Logical>::from((0., 0.)); bodies.len()];
    for &(a, b) in ties {
        let offset = bodies[b].center() - bodies[a].center();
        let error = offset - rest_offset(bodies[a].rect, bodies[b].rect, gap);
        pull[a] += error.upscale(STIFFNESS);
        pull[b] -= error.upscale(STIFFNESS);
    }

    for (body, pull) in bodies.iter_mut().zip(pull) {
        if body.pinned {
            body.velocity = Point::from((0., 0.));
            continue;
        }
        // Damping is taken implicitly, which keeps the step stable whatever the frame time.
        body.velocity = (body.velocity + pull.upscale(dt)).downscale(1. + DAMPING * dt);
        body.rect.loc += body.velocity.upscale(dt);
    }

    // Nothing in a group overlaps: push pairs apart along the axis they overlap least on.
    for _ in 0..SEPARATION_PASSES {
        let mut separated = false;

        for i in 0..bodies.len() {
            for j in (i + 1)..bodies.len() {
                if group[i] != group[j] || (bodies[i].pinned && bodies[j].pinned) {
                    continue;
                }

                let offset = bodies[j].center() - bodies[i].center();
                let (a, b) = (bodies[i].rect.size, bodies[j].rect.size);
                let depth_x = (a.w + b.w) / 2. + gap - offset.x.abs();
                let depth_y = (a.h + b.h) / 2. + gap - offset.y.abs();
                if depth_x <= 1e-6 || depth_y <= 1e-6 {
                    continue;
                }
                separated = true;

                let side = |d: f64| if d < 0. { -1. } else { 1. };
                let push: Point<f64, Logical> = if depth_x < depth_y {
                    Point::from((depth_x * side(offset.x), 0.))
                } else {
                    Point::from((0., depth_y * side(offset.y)))
                };

                // A pinned window does not give way; two free ones meet in the middle.
                let (share_i, share_j) = match (bodies[i].pinned, bodies[j].pinned) {
                    (true, _) => (0., 1.),
                    (_, true) => (1., 0.),
                    _ => (0.5, 0.5),
                };
                bodies[i].rect.loc -= push.upscale(share_i);
                bodies[j].rect.loc += push.upscale(share_j);

                // They stop moving into each other: the contact takes the speed out.
                let (vi, vj) = (bodies[i].velocity, bodies[j].velocity);
                let closing = if push.x != 0. {
                    (vi.x - vj.x) * side(offset.x)
                } else {
                    (vi.y - vj.y) * side(offset.y)
                };
                if closing > 0. {
                    let shared = |a: f64, b: f64| match (share_i, share_j) {
                        (0., _) => (0., 0.),
                        (_, 0.) => (0., 0.),
                        _ => ((a + b) / 2., (a + b) / 2.),
                    };
                    if push.x != 0. {
                        let (a, b) = shared(vi.x, vj.x);
                        bodies[i].velocity.x = a;
                        bodies[j].velocity.x = b;
                    } else {
                        let (a, b) = shared(vi.y, vj.y);
                        bodies[i].velocity.y = a;
                        bodies[j].velocity.y = b;
                    }
                }
            }
        }

        if !separated {
            break;
        }
    }

    let mut fastest: f64 = 0.;
    for (body, start) in bodies.iter().zip(start) {
        if body.pinned {
            continue;
        }
        let moved = body.rect.loc - start;
        fastest = fastest.max(moved.x.hypot(moved.y) / dt);
    }
    fastest
}

/// The ties of a layout: which windows are tied, and the state of their simulation.
#[derive(Debug)]
pub struct Ties<Id> {
    /// Tied pairs, unordered.
    pairs: Vec<(Id, Id)>,
    /// Every window that has a tie.
    windows: Vec<TiedWindow<Id>>,
    rest: Rest,
    /// Clock time of the previous simulated frame; `None` while asleep.
    last_time: Option<std::time::Duration>,
    /// Gap the windows were last arranged with.
    gap: f64,
}

#[derive(Debug)]
struct TiedWindow<Id> {
    id: Id,
    velocity: Point<f64, Logical>,
    /// Geometry this window had when the simulation last looked. Anything else moving or
    /// resizing the window shows up as a difference, and wakes the simulation.
    seen: Option<(Rectangle<f64, Logical>, bool)>,
}

impl<Id> Default for Ties<Id> {
    fn default() -> Self {
        Self {
            pairs: Vec::new(),
            windows: Vec::new(),
            rest: Rest::default(),
            last_time: None,
            gap: 0.,
        }
    }
}

impl<Id: PartialEq + Clone> Ties<Id> {
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    pub fn pairs(&self) -> &[(Id, Id)] {
        &self.pairs
    }

    pub fn are_tied(&self, a: &Id, b: &Id) -> bool {
        self.position(a, b).is_some()
    }

    fn position(&self, a: &Id, b: &Id) -> Option<usize> {
        self.pairs
            .iter()
            .position(|(x, y)| (x == a && y == b) || (x == b && y == a))
    }

    /// Ties two windows, or unties them if they are tied. Returns whether they are tied now.
    pub fn toggle(&mut self, a: &Id, b: &Id) -> bool {
        let tied = match self.position(a, b) {
            Some(idx) => {
                self.pairs.remove(idx);
                false
            }
            None => {
                self.pairs.push((a.clone(), b.clone()));
                true
            }
        };
        self.sync_windows();
        self.rest.wake();
        tied
    }

    /// Drops every tie of a window.
    pub fn remove_window(&mut self, id: &Id) {
        let before = self.pairs.len();
        self.pairs.retain(|(a, b)| a != id && b != id);
        if self.pairs.len() != before {
            self.sync_windows();
            self.rest.wake();
        }
    }

    /// The windows reachable from `id` through ties, `id` included.
    pub fn group_of(&self, id: &Id) -> Vec<Id> {
        let mut group = vec![id.clone()];
        let mut next = 0;
        while next < group.len() {
            let current = group[next].clone();
            next += 1;
            for (a, b) in &self.pairs {
                let other = if *a == current {
                    b
                } else if *b == current {
                    a
                } else {
                    continue;
                };
                if !group.contains(other) {
                    group.push(other.clone());
                }
            }
        }
        group
    }

    /// Whether the simulation has work to do: frames should keep coming.
    pub fn is_settling(&self) -> bool {
        !self.pairs.is_empty() && !self.rest.is_asleep()
    }

    /// Keeps `windows` to exactly the windows that have a tie.
    fn sync_windows(&mut self) {
        let pairs = &self.pairs;
        self.windows
            .retain(|win| pairs.iter().any(|(a, b)| *a == win.id || *b == win.id));
        for (a, b) in &self.pairs {
            for id in [a, b] {
                if !self.windows.iter().any(|win| win.id == *id) {
                    self.windows.push(TiedWindow {
                        id: id.clone(),
                        velocity: Point::from((0., 0.)),
                        seen: None,
                    });
                }
            }
        }
    }

    /// Looks at the tied windows and wakes the simulation if anything about them changed since
    /// it last looked: one was moved or resized by something else, picked up or let go.
    ///
    /// `lookup` gives a window's geometry and whether it is pinned, or `None` if it is gone.
    /// Returns whether the simulation has work to do.
    pub fn observe(
        &mut self,
        gap: f64,
        mut lookup: impl FnMut(&Id) -> Option<(Rectangle<f64, Logical>, bool)>,
    ) -> bool {
        if self.pairs.is_empty() {
            return false;
        }

        let mut gone = Vec::new();
        let mut disturbed = self.gap != gap;
        self.gap = gap;

        for win in &mut self.windows {
            let now = lookup(&win.id);
            if now.is_none() {
                gone.push(win.id.clone());
            }
            if win.seen != now {
                win.seen = now;
                disturbed = true;
            }
        }
        for id in gone {
            self.remove_window(&id);
        }

        if disturbed {
            self.rest.wake();
        }
        self.is_settling()
    }

    /// Simulates up to the clock time `now` and returns the windows that moved, with their new
    /// positions. The caller places them there.
    ///
    /// `speed` scales the simulation's clock: at 0.5 everything (the springs, the damping, the
    /// wait before sleeping) plays out over twice the time, along the same path.
    pub fn advance(
        &mut self,
        now: std::time::Duration,
        gap: f64,
        speed: f64,
        lookup: impl FnMut(&Id) -> Option<(Rectangle<f64, Logical>, bool)>,
    ) -> Vec<(Id, Point<f64, Logical>)> {
        if !self.observe(gap, lookup) {
            self.last_time = None;
            return Vec::new();
        }

        // The first frame after waking only starts the clock.
        let dt = self
            .last_time
            .map_or(0., |last| now.saturating_sub(last).as_secs_f64())
            * speed.clamp(MIN_SPEED, MAX_SPEED);
        self.last_time = Some(now);

        let mut bodies: Vec<Body> = self
            .windows
            .iter()
            .map(|win| {
                // `observe` just dropped every window without geometry.
                let (rect, pinned) = win.seen.unwrap();
                Body {
                    rect,
                    velocity: win.velocity,
                    pinned,
                }
            })
            .collect();

        let index = |id: &Id| self.windows.iter().position(|win| win.id == *id).unwrap();
        let ties: Vec<_> = self
            .pairs
            .iter()
            .map(|(a, b)| (index(a), index(b)))
            .collect();

        self.rest.simulate(&mut bodies, &ties, gap, dt);
        if self.rest.is_asleep() {
            // Whenever it wakes, it starts from a fresh clock rather than one long frame.
            self.last_time = None;
        }

        let mut moved = Vec::new();
        for (win, body) in self.windows.iter_mut().zip(bodies) {
            win.velocity = body.velocity;
            let (rect, pinned) = win.seen.unwrap();
            if body.rect.loc != rect.loc {
                moved.push((win.id.clone(), body.rect.loc));
                win.seen = Some((body.rect, pinned));
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use smithay::utils::Size;

    use super::*;

    const GAP: f64 = 16.;

    fn body(x: f64, y: f64, w: f64, h: f64) -> Body {
        Body::new(
            Rectangle::new(Point::from((x, y)), Size::from((w, h))),
            false,
        )
    }

    /// Runs frames of 1/60 s until the bodies rest. Returns the simulated time in seconds.
    fn settle(bodies: &mut [Body], ties: &[(usize, usize)]) -> f64 {
        let mut rest = Rest::default();
        for frame in 0..600 {
            rest.simulate(bodies, ties, GAP, 1. / 60.);
            if rest.is_asleep() {
                return f64::from(frame) / 60.;
            }
        }
        panic!("the bodies never came to rest: {bodies:?}");
    }

    fn gap_x(left: &Body, right: &Body) -> f64 {
        right.rect.loc.x - (left.rect.loc.x + left.rect.size.w)
    }

    fn overlap(a: &Body, b: &Body) -> bool {
        a.rect.overlaps(b.rect)
    }

    #[test]
    fn tied_windows_settle_side_by_side() {
        // Far apart, and not level.
        let mut bodies = [body(0., 0., 400., 300.), body(1500., 220., 600., 500.)];
        let time = settle(&mut bodies, &[(0, 1)]);

        // Next to each other, a gap apart, centers level.
        assert!((gap_x(&bodies[0], &bodies[1]) - GAP).abs() < 0.5);
        assert!((bodies[0].center().y - bodies[1].center().y).abs() < 0.5);
        // "They should settle rather quickly."
        assert!(time < 1., "took {time} s");
    }

    #[test]
    fn a_tie_keeps_the_side_the_window_is_on() {
        // Mostly below: it goes underneath, not beside.
        let mut bodies = [body(0., 0., 400., 300.), body(100., 900., 400., 300.)];
        settle(&mut bodies, &[(0, 1)]);

        let gap = bodies[1].rect.loc.y - (bodies[0].rect.loc.y + 300.);
        assert!((gap - GAP).abs() < 0.5);
        assert!((bodies[0].center().x - bodies[1].center().x).abs() < 0.5);
    }

    #[test]
    fn two_free_windows_meet_in_the_middle() {
        let mut bodies = [body(0., 0., 400., 300.), body(2000., 0., 400., 300.)];
        let middle = (bodies[0].center().x + bodies[1].center().x) / 2.;
        settle(&mut bodies, &[(0, 1)]);

        let now = (bodies[0].center().x + bodies[1].center().x) / 2.;
        assert!((now - middle).abs() < 0.5);
    }

    #[test]
    fn a_pinned_window_stays_and_the_other_comes_to_it() {
        let mut bodies = [body(0., 0., 400., 300.), body(2000., 0., 400., 300.)];
        bodies[0].pinned = true;
        settle(&mut bodies, &[(0, 1)]);

        assert_eq!(bodies[0].rect.loc, Point::from((0., 0.)));
        assert!((gap_x(&bodies[0], &bodies[1]) - GAP).abs() < 0.5);
    }

    #[test]
    fn windows_wanting_the_same_spot_do_not_overlap() {
        // Two windows tied to the same one, both to its right.
        let mut bodies = [
            body(0., 0., 400., 300.),
            body(900., -200., 400., 300.),
            body(1100., 250., 400., 300.),
        ];
        settle(&mut bodies, &[(0, 1), (0, 2)]);

        for (i, j) in [(0, 1), (0, 2), (1, 2)] {
            assert!(!overlap(&bodies[i], &bodies[j]), "{i} overlaps {j}: {bodies:?}");
        }
    }

    #[test]
    fn untied_groups_ignore_each_other() {
        // Two pairs, one drawn right through the other.
        let mut bodies = [
            body(0., 0., 400., 300.),
            body(1000., 0., 400., 300.),
            body(500., 0., 200., 200.),
            body(500., 900., 200., 200.),
        ];
        bodies[2].pinned = true;
        bodies[3].pinned = true;
        settle(&mut bodies, &[(0, 1), (2, 3)]);

        // The first pair closed up as if the pinned pair was not there.
        assert!((gap_x(&bodies[0], &bodies[1]) - GAP).abs() < 0.5);
        assert_eq!(bodies[2].rect.loc, Point::from((500., 0.)));
    }

    #[test]
    fn settled_windows_stay_asleep() {
        let mut bodies = [body(0., 0., 400., 300.), body(900., 100., 400., 300.)];
        settle(&mut bodies, &[(0, 1)]);

        // Woken with nothing changed, they go straight back to sleep without moving.
        let before = bodies;
        let mut rest = Rest::default();
        for _ in 0..30 {
            rest.simulate(&mut bodies, &[(0, 1)], GAP, 1. / 60.);
        }
        assert!(rest.is_asleep());
        for (now, before) in bodies.iter().zip(before) {
            let moved = now.rect.loc - before.rect.loc;
            assert!(moved.x.hypot(moved.y) < 0.5);
        }
    }

    #[test]
    fn a_long_frame_does_not_blow_up() {
        let mut bodies = [body(0., 0., 400., 300.), body(5000., 3000., 400., 300.)];
        let mut rest = Rest::default();
        for _ in 0..200 {
            rest.simulate(&mut bodies, &[(0, 1)], GAP, 10.);
        }
        assert!(bodies.iter().all(|body| body.rect.loc.x.is_finite()));
        assert!((gap_x(&bodies[0], &bodies[1]) - GAP).abs() < 0.5);
    }

    #[test]
    fn groups_follow_the_ties() {
        assert_eq!(groups(5, &[(0, 1), (3, 4), (1, 4)]), vec![0, 0, 2, 0, 0]);
        assert_eq!(groups(3, &[]), vec![0, 1, 2]);
    }
}
