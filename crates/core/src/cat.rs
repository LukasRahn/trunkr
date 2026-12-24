//! The title-bar cat (#748): a small white cat in the title bar's free middle, for company. She
//! walks, sits, grooms and naps, can be petted, and reacts to how the agents and the user work,
//! as her drawing has her,
//! with real times.
//! She is no status display: nothing she does is all the user learns of an agent.
//!
//! UI-free: [`Cat::step`] moves her on by a time with what the window sees ([`Inputs`]), with a
//! seeded [`Rng`], so a test replays a walk exactly; [`poses`] draws her as flat marks the app
//! paints. Nothing here is saved but the time of the last pet, which the app keeps.

pub mod poses;

pub use poses::{Mark, Paint, Picture};

/// `settings.titleBarCat`: she is shown, on unless `false`. Synced.
pub const KEY: &str = "titleBarCat";
/// `settings.titleBarCatSound`: her meow, on unless `false`. Synced.
pub const SOUND_KEY: &str = "titleBarCatSound";
/// `settings.catPettedAt`: when she was petted last (epoch ms). On this device only: a cat on
/// another device keeps her own mood.
pub const PETTED_KEY: &str = "catPettedAt";

/// The title bar's free middle narrower than this: she hides.
pub const ROOM_MIN: f32 = 120.0;
/// How far her drawing reaches to either side of her x in the title bar, the ball, the cloud and
/// the hearts included.
pub const HALF: f32 = 24.0;
/// The highest a heart's, a "z"'s or a "!"'s middle floats over her base line (#1188): her base
/// line is 2 px over the title bar's bottom, and a particle reaches about 9 px over its middle,
/// so none goes past the window's top edge.
pub const CEILING: f32 = -(crate::window_layout::HEADER_HEIGHT - 2.0 - 9.0);
/// How far her drawing reaches to either side of a gap's middle while she climbs, at full size.
pub const CLIMB_HALF: f32 = 17.5;
/// A gap where she would be smaller than this is too narrow for her.
const MIN_CLIMB_SCALE: f32 = 0.5;
/// How far down a gap she must be able to climb for a stroll there.
const MIN_CLIMB: f32 = 30.0;
/// The deepest she climbs.
const MAX_CLIMB: f32 = 220.0;

/// Not petted for this long (seconds the app runs): grumpy, until petted twice.
pub const GRUMPY_AFTER: f64 = 2.0 * 3600.0;
const PETS_TO_FORGIVE: u8 = 2;
/// Typing over this many keys a minute for [`SLEEPY_AFTER`]: sleepy.
const BUSY_KEYS: u32 = 150;
const SLEEPY_AFTER: f64 = 300.0;
/// Under this many keys a minute the typing has calmed, and she wakes.
const CALM_KEYS: u32 = 60;
/// An agent at work this long without a break: she plays.
const PLAY_AFTER: f64 = 600.0;
/// After a round of play, how long she rests before the next.
const PLAY_REST: f64 = 120.0;
/// At most one stroll down a gap in this long.
const STROLL_EVERY: f64 = 1800.0;
/// A key this recent: the user types, and she takes no stroll.
const TYPING_PAUSE: f64 = 30.0;
/// At most one meow in this long.
const MEOW_EVERY: f64 = 1200.0;
/// A pet after this long without one may meow.
const LONG_UNPETTED: f64 = 1800.0;
/// "Nap for an hour".
pub const NAP: f64 = 3600.0;
/// The longest step her movement takes: a longer one (a window that slept) moves only her moods'
/// clocks on.
const MAX_STEP: f32 = 0.1;
/// The farthest one walk goes: never a long straight line.
const WALK_REACH: f32 = 240.0;

/// A small seeded random source (xorshift64*): the same seed, the same walk.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    /// Between 0 (included) and 1.
    pub fn unit(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let n = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
        (n >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, from: f32, to: f32) -> f32 {
        from + self.unit() * (to - from)
    }

    /// Whether something that happens `rate` times a second happens within `dt` seconds.
    fn chance(&mut self, rate: f32, dt: f32) -> bool {
        self.unit() < rate * dt
    }
}

/// What an agent does, as the cat sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    Working,
    /// A question or an approval for the user.
    Waiting,
    Done,
    Idle,
}

/// An agent of the window: its pane's id, its state, the middle of its pane (x).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Agent {
    pub id: u64,
    pub state: AgentState,
    pub x: Option<f32>,
}

/// The gap between two side-by-side panes: its middle (x), how far below the title bar's base
/// line it runs, and how far either side of its middle she may cover (half the gutter, the cards'
/// border and their padding: never their text).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    pub x: f32,
    pub depth: f32,
    pub reach: f32,
}

/// How big she is in `gap`: as big as fits.
pub fn climb_scale(gap: &Gap) -> f32 {
    (gap.reach / CLIMB_HALF).min(1.0)
}

/// How far down `gap` she climbs.
fn climb_room(gap: &Gap) -> f32 {
    (gap.depth - 4.0 - 44.0 * climb_scale(gap)).min(MAX_CLIMB)
}

/// What the window sees, for one step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inputs {
    /// The title bar's free middle: its left and right end. `None`: not drawn.
    pub room: Option<(f32, f32)>,
    pub gaps: Vec<Gap>,
    pub agents: Vec<Agent>,
    /// The key presses the window took since the last step: counted, never read.
    pub keys: u32,
    /// The pointer is held down on her.
    pub held: bool,
    /// The window is in the back, motion is off, or a menu or dialog is open: she sits still.
    pub still: bool,
    /// Her sound is off: no meow.
    pub muted: bool,
}

/// What a step asks of the app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// A short meow.
    pub meow: bool,
}

/// How she feels, from what she sees; the first that holds wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    /// Window in the back, motion off, a menu or dialog open.
    Still,
    /// "Nap for an hour".
    Napping,
    Grumpy,
    Sleepy,
    Waiting,
    Playful,
    Content,
}

/// What she does now (the mockup's modes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Walk,
    Trot,
    Stand,
    Sit,
    Groom,
    Loaf,
    Sleep,
    Yawn,
    Stretch,
    Petted,
    Grumpy,
    Sulk,
    Perk,
    Watch,
    Attend,
    Play,
    Pounce,
    ToGap,
    ClimbDown,
    Hang,
    ClimbUp,
}

impl Mode {
    /// How long it lasts at most, between two bounds (seconds); a walk ends at its target first.
    fn duration(self) -> (f32, f32) {
        match self {
            Mode::Walk | Mode::Trot | Mode::Sulk | Mode::ToGap => (30.0, 30.0),
            Mode::ClimbDown | Mode::ClimbUp | Mode::Play => (99.0, 99.0),
            Mode::Stand => (1.0, 3.0),
            Mode::Sit => (3.0, 8.0),
            Mode::Groom => (2.5, 5.0),
            Mode::Loaf => (5.0, 11.0),
            Mode::Sleep => (6.0, 12.0),
            Mode::Yawn => (1.4, 1.4),
            Mode::Stretch => (1.5, 1.5),
            Mode::Petted => (2.2, 2.2),
            Mode::Grumpy => (5.0, 10.0),
            Mode::Perk => (2.0, 2.0),
            Mode::Watch => (5.0, 11.0),
            Mode::Attend => (4.0, 8.0),
            Mode::Pounce => (0.85, 0.85),
            Mode::Hang => (2.0, 3.0),
        }
    }

    /// On a stroll or in a jump: a change of mood waits until it is over.
    fn special(self) -> bool {
        matches!(self, Mode::ToGap | Mode::ClimbDown | Mode::Hang | Mode::ClimbUp | Mode::Pounce)
    }

    /// Down in a gap between two panes.
    pub fn in_gap(self) -> bool {
        matches!(self, Mode::ClimbDown | Mode::Hang | Mode::ClimbUp)
    }

    /// Nothing about her moves while she does it, but a blink.
    fn calm(self) -> bool {
        matches!(
            self,
            Mode::Sit
                | Mode::Loaf
                | Mode::Watch
                | Mode::Attend
                | Mode::Grumpy
                | Mode::Hang
                | Mode::Sleep
        )
    }
}

/// The ball of yarn she plays with: x, its speed, its height, its turn.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ball {
    x: f32,
    vx: f32,
    y: f32,
    vy: f32,
    rot: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Heart,
    Z,
    Bang,
}

/// A heart, a "z" or a "!" floating off her. `y` from the base line, up is negative; it stays
/// between `lo` and `hi` (x).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Particle {
    kind: Kind,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    life: f32,
    max: f32,
    size: f32,
    lo: f32,
    hi: f32,
}

/// The cat: what she does, where, and her moods' clocks.
#[derive(Clone, Debug)]
pub struct Cat {
    x: f32,
    /// How high she is off the base line: a hop, a pounce.
    lift: f32,
    dir: f32,
    mode: Mode,
    t: f32,
    dur: f32,
    target: f32,
    speed: f32,
    leg: f32,
    moving: bool,
    blink_in: f32,
    blink: f32,
    ear_flick: f32,
    meowing: f32,
    /// A hop: its time, length and height.
    hop: Option<(f32, f32, f32)>,
    /// How far down the gap she is.
    depth: f32,
    gap: Option<Gap>,
    gaps: Vec<Gap>,
    resume: Option<Mode>,
    queue: Option<Mode>,
    softening: bool,
    pounce: (f32, f32),
    ball: Option<Ball>,
    particles: Vec<Particle>,
    z_in: f32,
    heart_in: f32,
    /// Her animation's clock: only what moves reads it.
    time: f32,
    clock: f64,
    unpetted: f64,
    owed: u8,
    nap_until: f64,
    play_until: f64,
    rest_until: f64,
    last_stroll: f64,
    last_meow: f64,
    /// Keys a second over the last minute, by second.
    keys: [u32; 60],
    second: i64,
    last_key: f64,
    busy_for: f64,
    sleepy: bool,
    /// Each agent's id, state, and since when it has that state.
    agents: Vec<(u64, AgentState, f64)>,
    working: bool,
    working_for: f64,
    waiting: bool,
    mood: Mood,
    /// Where her x may go.
    room: (f32, f32),
    shown: bool,
    placed: bool,
    still: bool,
}

impl Cat {
    /// A cat last petted `unpetted` seconds of use ago.
    pub fn new(unpetted: f64) -> Cat {
        Cat {
            x: 0.0,
            lift: 0.0,
            dir: 1.0,
            mode: Mode::Sit,
            t: 0.0,
            dur: 3.0,
            target: 0.0,
            speed: 0.0,
            leg: 0.0,
            moving: false,
            blink_in: 2.0,
            blink: 0.0,
            ear_flick: 0.0,
            meowing: 0.0,
            hop: None,
            depth: 0.0,
            gap: None,
            gaps: Vec::new(),
            resume: None,
            queue: None,
            softening: false,
            pounce: (0.0, 0.0),
            ball: None,
            particles: Vec::new(),
            z_in: 0.0,
            heart_in: 0.0,
            time: 0.0,
            clock: 0.0,
            unpetted: unpetted.clamp(0.0, GRUMPY_AFTER),
            owed: 0,
            nap_until: 0.0,
            play_until: 0.0,
            rest_until: 0.0,
            last_stroll: 0.0,
            last_meow: f64::NEG_INFINITY,
            keys: [0; 60],
            second: 0,
            last_key: f64::NEG_INFINITY,
            busy_for: 0.0,
            sleepy: false,
            agents: Vec::new(),
            working: false,
            working_for: 0.0,
            waiting: false,
            mood: Mood::Content,
            room: (0.0, 0.0),
            shown: false,
            placed: false,
            still: false,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn mood(&self) -> Mood {
        self.mood
    }

    /// Her x in the title bar (window coordinates).
    pub fn x(&self) -> f32 {
        self.x
    }

    /// Whether she is drawn: the title bar has room for her.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Seconds of use since she was petted last.
    pub fn unpetted(&self) -> f64 {
        self.unpetted
    }

    /// Whether she needs frames: something about her moves. Never while she sits still or is
    /// hidden.
    pub fn animating(&self) -> bool {
        let busy = !self.mode.calm() || self.moving || self.hop.is_some() || self.ball.is_some();
        let fading = !self.particles.is_empty() || self.ear_flick > 0.0 || self.meowing > 0.0;
        self.shown && !self.still && (busy || fading)
    }

    /// Seconds until she looks different while nothing moves: her blink, or the end of what she
    /// does. Hidden: never.
    pub fn wake_in(&self) -> f32 {
        if !self.shown {
            return f32::INFINITY;
        }
        let blink = if self.blink > 0.0 { self.blink } else { self.blink_in };
        blink.min(self.dur - self.t).max(0.0)
    }

    /// Where her x may go in the free middle `room`: her drawing stays in it. `None`: too narrow.
    pub fn walk_range(room: (f32, f32)) -> Option<(f32, f32)> {
        (room.1 - room.0 >= ROOM_MIN).then_some((room.0 + HALF, room.1 - HALF))
    }

    /// Moves her on by `dt` seconds with what the window sees.
    pub fn step(&mut self, inputs: &Inputs, dt: f32, rng: &mut Rng) -> Step {
        let mut out = Step::default();
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.clock += f64::from(dt);
        self.unpetted += f64::from(dt);
        self.count_keys(inputs.keys, dt);
        let finished = self.track_agents(&inputs.agents);
        if self.unpetted >= GRUMPY_AFTER && self.owed == 0 {
            self.owed = PETS_TO_FORGIVE;
        }
        let Some(range) = inputs.room.and_then(Cat::walk_range) else {
            self.shown = false;
            return out;
        };
        self.shown = true;
        self.room = range;
        self.gaps = inputs.gaps.iter().copied().filter(|g| self.usable(g)).collect();
        if !self.placed {
            self.placed = true;
            self.x = (range.0 + range.1) / 2.0;
        }
        self.still = inputs.still;
        self.follow_gap();
        let dt = dt.min(MAX_STEP);
        self.time += dt;
        let mood = self.mood_now();
        if mood != self.mood {
            self.mood = mood;
            self.react(rng);
        }
        if let Some(x) = finished {
            self.curious(x, inputs.muted, rng, &mut out);
        }
        self.blinking(dt, rng);
        self.ear_flick = (self.ear_flick - dt).max(0.0);
        self.meowing = (self.meowing - dt).max(0.0);
        if inputs.held && self.mode == Mode::Petted {
            self.t = 0.0;
            self.heart_in -= dt;
            if self.heart_in <= 0.0 {
                self.heart_in = 0.3;
                self.hearts(1, rng);
            }
        }
        self.t += dt;
        self.tick(dt, rng);
        if self.t >= self.dur {
            self.next(rng);
        }
        self.hopping(dt);
        self.roll_ball(dt);
        for p in &mut self.particles {
            p.x = (p.x + p.vx * dt).clamp(p.lo, p.hi);
            p.y = (p.y + p.vy * dt).max(CEILING);
            p.life -= dt;
        }
        self.particles.retain(|p| p.life > 0.0);
        out
    }

    /// A click on her: she purrs. Grumpy, she needs two. Whether she meows.
    pub fn pet(&mut self, muted: bool, rng: &mut Rng) -> bool {
        let long = self.unpetted >= LONG_UNPETTED;
        if !self.still {
            self.hearts(4, rng);
        }
        if self.owed > 0 {
            self.owed -= 1;
            if self.owed > 0 {
                if !self.mode.special() {
                    self.set_mode(Mode::Grumpy, rng);
                    self.dur = 2.5;
                }
                self.softening = true;
                return false;
            }
        }
        self.unpetted = 0.0;
        self.mood = self.mood_now();
        if self.mode.special() || self.mode == Mode::Play {
            return false;
        }
        if self.mode == Mode::Sleep {
            self.set_mode(Mode::Stretch, rng);
            self.queue = Some(Mode::Petted);
        } else {
            self.resume = None;
            self.set_mode(Mode::Petted, rng);
        }
        let meow = long && !muted && self.may_meow();
        if meow {
            self.meow();
        }
        meow
    }

    /// "Nap for an hour": she sleeps where she is (back in the title bar first, from a gap).
    pub fn nap(&mut self, rng: &mut Rng) {
        self.nap_until = self.clock + NAP;
        if !self.mode.special() {
            self.ball = None;
            self.set_mode(Mode::Sleep, rng);
        }
        self.mood = self.mood_now();
    }

    fn mood_now(&self) -> Mood {
        if self.still {
            Mood::Still
        } else if self.clock < self.nap_until {
            Mood::Napping
        } else if self.owed > 0 {
            Mood::Grumpy
        } else if self.sleepy {
            Mood::Sleepy
        } else if self.waiting {
            Mood::Waiting
        } else if self.working_for >= PLAY_AFTER {
            Mood::Playful
        } else {
            Mood::Content
        }
    }

    /// Counts the keys of this step in their second; typing over [`BUSY_KEYS`] a minute for
    /// [`SLEEPY_AFTER`] makes her sleepy, until it falls under [`CALM_KEYS`].
    fn count_keys(&mut self, keys: u32, dt: f32) {
        let second = self.clock.floor() as i64;
        let passed = (second - self.second).clamp(0, 60);
        for i in 1..=passed {
            self.keys[(self.second + i).rem_euclid(60) as usize] = 0;
        }
        self.second = second;
        if keys > 0 {
            self.keys[second.rem_euclid(60) as usize] += keys;
            self.last_key = self.clock;
        }
        let minute: u32 = self.keys.iter().sum();
        self.busy_for = if minute > BUSY_KEYS { self.busy_for + f64::from(dt) } else { 0.0 };
        if self.busy_for >= SLEEPY_AFTER {
            self.sleepy = true;
        }
        if minute < CALM_KEYS {
            self.sleepy = false;
        }
    }

    /// Follows the agents: who works since when, whether one waits. The x of the pane of one that
    /// has just finished, if one did.
    fn track_agents(&mut self, agents: &[Agent]) -> Option<f32> {
        let mut finished = None;
        let mut now = Vec::with_capacity(agents.len());
        for a in agents {
            let before = self.agents.iter().find(|(id, ..)| *id == a.id).copied();
            let since = match before {
                Some((_, state, since)) if state == a.state => since,
                _ => self.clock,
            };
            let was_working = before.is_some_and(|(_, state, _)| state == AgentState::Working);
            if a.state == AgentState::Done && was_working {
                finished = Some(a.x.unwrap_or(self.x));
            }
            now.push((a.id, a.state, since));
        }
        self.agents = now;
        self.waiting = agents.iter().any(|a| a.state == AgentState::Waiting);
        let working = self.agents.iter().filter(|a| a.1 == AgentState::Working);
        let clock = self.clock;
        self.working_for = working.clone().map(|a| clock - a.2).fold(0.0, f64::max);
        self.working = working.count() > 0;
        finished
    }

    /// A gap she fits into, under her room.
    fn usable(&self, gap: &Gap) -> bool {
        let under = (self.room.0..=self.room.1).contains(&gap.x);
        under && climb_scale(gap) >= MIN_CLIMB_SCALE && climb_room(gap) >= MIN_CLIMB
    }

    /// On a stroll: the gap as it is now, or back in the title bar if it went (a pane closed, the
    /// window narrowed).
    fn follow_gap(&mut self) {
        if !(self.mode.in_gap() || self.mode == Mode::ToGap) {
            return;
        }
        let Some(gap) = self.gap else { return };
        match self.gaps.iter().find(|g| (g.x - gap.x).abs() < 1.0) {
            Some(g) => {
                self.gap = Some(*g);
                self.depth = self.depth.min(climb_room(g));
            }
            None => {
                self.gap = None;
                self.depth = 0.0;
                self.x = self.x.clamp(self.room.0, self.room.1);
                self.mode = Mode::Sit;
                self.t = 0.0;
                self.dur = 3.0;
            }
        }
    }

    /// Her mood changed: what she does follows at once, but a stroll or a jump ends first, unless
    /// she must keep still.
    fn react(&mut self, rng: &mut Rng) {
        if self.mode.special() && !self.still {
            return;
        }
        self.resume = None;
        self.next(rng);
    }

    /// What she does next, by her mood.
    fn next(&mut self, rng: &mut Rng) {
        let prev = self.mode;
        self.lift = 0.0;
        if self.still {
            let mode = match prev {
                Mode::Sleep => Mode::Sleep,
                m if m.in_gap() => Mode::Hang,
                _ => Mode::Sit,
            };
            self.ball = None;
            self.hop = None;
            return self.set_mode(mode, rng);
        }
        if let Some(queued) = self.queue.take() {
            return self.set_mode(queued, rng);
        }
        if prev == Mode::Stand
            && let Some(walk) = self.resume.take()
        {
            self.mode = walk;
            self.t = 0.0;
            self.dur = 30.0;
            return;
        }
        self.resume = None;
        if prev == Mode::Hang {
            return self.set_mode(Mode::ClimbUp, rng);
        }
        if prev == Mode::Pounce
            && let Some(ball) = &mut self.ball
        {
            ball.vx = self.dir * rng.range(130.0, 240.0);
            ball.vy = rng.range(40.0, 80.0);
            if self.clock < self.play_until && self.mood == Mood::Playful {
                return self.set_mode(Mode::Play, rng);
            }
        }
        let mood = self.mood;
        let mode = match mood {
            Mood::Still => Mode::Sit,
            Mood::Napping => Mode::Sleep,
            Mood::Sleepy if matches!(prev, Mode::Yawn | Mode::Loaf | Mode::Sleep) => Mode::Sleep,
            Mood::Sleepy => Mode::Yawn,
            _ if prev == Mode::Sleep => Mode::Stretch,
            Mood::Grumpy if prev == Mode::Grumpy && rng.unit() < 0.2 => Mode::Sulk,
            Mood::Grumpy => Mode::Grumpy,
            Mood::Waiting => Mode::Attend,
            Mood::Playful => self.playful(prev, rng),
            Mood::Content => self.content(rng),
        };
        if !matches!(mode, Mode::Play | Mode::Pounce) {
            self.ball = None;
        }
        self.set_mode(mode, rng);
    }

    /// An agent at work for long: rounds of play with the ball, a rest between them.
    fn playful(&mut self, prev: Mode, rng: &mut Rng) -> Mode {
        if matches!(prev, Mode::Play | Mode::Pounce) {
            self.rest_until = self.clock + PLAY_REST;
            return pick(rng, &[(Mode::Sit, 2.0), (Mode::Groom, 1.0), (Mode::Trot, 1.0)]);
        }
        if self.clock < self.rest_until {
            return self.watching(rng);
        }
        self.play_until = self.clock + f64::from(rng.range(14.0, 20.0));
        Mode::Play
    }

    /// While an agent works: mostly watching it.
    fn watching(&mut self, rng: &mut Rng) -> Mode {
        let picks = [(Mode::Watch, 4.0), (Mode::Walk, 2.0), (Mode::Sit, 1.0), (Mode::Groom, 1.0)];
        pick(rng, &picks)
    }

    fn content(&mut self, rng: &mut Rng) -> Mode {
        if self.working {
            return self.watching(rng);
        }
        let stroll = if self.may_stroll() { 0.9 } else { 0.0 };
        let picks = [
            (Mode::Walk, 5.0),
            (Mode::Trot, 1.0),
            (Mode::Sit, 3.0),
            (Mode::Groom, 2.0),
            (Mode::Loaf, 2.0),
            (Mode::Stand, 1.5),
            (Mode::ToGap, stroll),
        ];
        pick(rng, &picks)
    }

    /// A stroll down a gap: there is one, the last was long ago, and the user does not type.
    fn may_stroll(&self) -> bool {
        let rested = self.clock - self.last_stroll >= STROLL_EVERY;
        let quiet = self.clock - self.last_key >= TYPING_PAUSE;
        rested && quiet && !self.gaps.is_empty()
    }

    fn may_meow(&self) -> bool {
        self.clock - self.last_meow >= MEOW_EVERY
    }

    fn meow(&mut self) {
        self.last_meow = self.clock;
        self.meowing = 0.6;
    }

    /// An agent finished, in a pane at `at`: she perks up and looks there; asleep, an ear
    /// twitches.
    fn curious(&mut self, at: f32, muted: bool, rng: &mut Rng, out: &mut Step) {
        if self.still || self.mode.special() {
            return;
        }
        if self.mode == Mode::Sleep {
            self.ear_flick = 0.6;
            return;
        }
        self.resume = None;
        self.ball = None;
        if (at - self.x).abs() > 1.0 {
            self.dir = (at - self.x).signum();
        }
        self.set_mode(Mode::Perk, rng);
        if !muted && self.may_meow() {
            self.meow();
            out.meow = true;
        }
    }

    /// A target for a walk: somewhere else in her room, at most `reach` away.
    fn walk_target(&self, reach: f32, rng: &mut Rng) -> f32 {
        let lo = self.room.0.max(self.x - reach);
        let hi = self.room.1.min(self.x + reach);
        let mut target = rng.range(lo, hi);
        for _ in 0..10 {
            if (target - self.x).abs() >= 60.0 {
                break;
            }
            target = rng.range(lo, hi);
        }
        target
    }

    fn set_mode(&mut self, mode: Mode, rng: &mut Rng) {
        self.mode = mode;
        self.t = 0.0;
        let (lo, hi) = mode.duration();
        self.dur = rng.range(lo, hi);
        if mode != Mode::Grumpy {
            self.softening = false;
        }
        if !mode.in_gap() && mode != Mode::ToGap {
            self.gap = None;
            self.depth = 0.0;
        }
        match mode {
            Mode::Walk | Mode::Trot | Mode::Sulk => {
                let reach = if mode == Mode::Sulk { WALK_REACH / 2.0 } else { WALK_REACH };
                self.target = self.walk_target(reach, rng);
                self.speed = match mode {
                    Mode::Trot => rng.range(70.0, 95.0),
                    Mode::Sulk => rng.range(14.0, 20.0),
                    _ => rng.range(24.0, 38.0),
                };
            }
            Mode::ToGap => {
                let i = (rng.unit() * self.gaps.len() as f32) as usize;
                let Some(gap) = self.gaps.get(i).copied() else {
                    return self.set_mode(Mode::Sit, rng);
                };
                self.gap = Some(gap);
                self.target = gap.x.clamp(self.room.0, self.room.1);
                self.speed = rng.range(28.0, 36.0);
                self.last_stroll = self.clock;
            }
            Mode::Play if self.ball.is_none() => {
                let x = self.x + self.dir * rng.range(50.0, 90.0);
                let x = x.clamp(self.room.0, self.room.1);
                let vx = self.dir * rng.range(30.0, 70.0);
                self.ball = Some(Ball { x, vx, y: 0.0, vy: 0.0, rot: 0.0 });
            }
            Mode::Perk => {
                let x = self.x + self.dir * 18.0;
                self.particle(Kind::Bang, x, -24.0, (0.0, -6.0), 1.4, 0.0);
            }
            Mode::Pounce => {
                let to = self.ball.map_or(self.x + self.dir * 40.0, |b| b.x);
                let to = to.clamp(self.room.0, self.room.1);
                self.pounce = (self.x, to);
                if (to - self.x).abs() > 0.5 {
                    self.dir = (to - self.x).signum();
                }
            }
            Mode::Grumpy => {
                // Her back to the window's middle.
                let middle = (self.room.0 + self.room.1) / 2.0;
                self.dir = if self.x < middle { -1.0 } else { 1.0 };
            }
            Mode::Sleep => self.z_in = 0.5,
            _ => {}
        }
    }

    /// What moves in this step, by what she does.
    fn tick(&mut self, dt: f32, rng: &mut Rng) {
        self.moving = false;
        if !self.still {
            self.act(dt, rng);
        }
        // Still too: her room moves with a resize or a new tab, and she never covers what it frees.
        if !self.mode.in_gap() {
            self.x = self.x.clamp(self.room.0, self.room.1);
        }
    }

    /// What she does in this step, while she may move.
    fn act(&mut self, dt: f32, rng: &mut Rng) {
        match self.mode {
            Mode::Walk | Mode::Trot | Mode::Sulk | Mode::ToGap => self.walk(dt, rng),
            Mode::ClimbDown => {
                let room = self.gap.map_or(0.0, |g| climb_room(&g));
                self.depth = (self.depth + 30.0 * dt).min(room);
                self.moving = true;
                self.leg += 9.0 * dt;
                if self.depth >= room {
                    self.set_mode(Mode::Hang, rng);
                }
            }
            Mode::ClimbUp => {
                self.depth = (self.depth - 34.0 * dt).max(0.0);
                self.moving = true;
                self.leg += 10.0 * dt;
                if self.depth <= 0.0 {
                    self.set_mode(Mode::Walk, rng);
                }
            }
            Mode::Play => self.chase(dt, rng),
            Mode::Pounce => {
                let k = self.t / self.dur;
                if k >= 0.4 {
                    let j = ((k - 0.4) / 0.6).min(1.0);
                    let (from, to) = self.pounce;
                    self.x = from + (to - from) * j;
                    self.lift = (std::f32::consts::PI * j).sin() * 6.0;
                }
            }
            Mode::Sleep => {
                self.z_in -= dt;
                if self.z_in <= 0.0 {
                    self.z_in = 6.0;
                    let x = self.x + self.dir * 16.0;
                    self.particle(Kind::Z, x, -20.0, (self.dir * 8.0, -7.0), 2.0, 0.0);
                }
            }
            _ => {}
        }
    }

    /// A step of a walk: on to the target at a speed that never stays the same; now and then a
    /// hop, a stop, a change of mind.
    fn walk(&mut self, dt: f32, rng: &mut Rng) {
        let dx = self.target - self.x;
        if dx.abs() < 2.0 {
            self.x = self.target;
            if self.mode == Mode::ToGap {
                self.set_mode(Mode::ClimbDown, rng);
            } else {
                self.t = self.dur;
            }
            return;
        }
        self.dir = dx.signum();
        let speed = self.speed * (1.0 + 0.18 * (self.leg * 0.21).sin());
        self.x += self.dir * dx.abs().min(speed * dt);
        self.moving = true;
        self.leg += speed * dt * 0.3;
        if !matches!(self.mode, Mode::Walk | Mode::Trot) {
            return;
        }
        if self.hop.is_none() && rng.chance(0.12, dt) {
            self.hop = Some((0.0, 0.42, rng.range(3.0, 5.0)));
        }
        if rng.chance(0.07, dt) {
            let walk = self.mode;
            self.set_mode(Mode::Stand, rng);
            self.dur = rng.range(0.6, 1.8);
            self.resume = Some(walk);
        } else if rng.chance(0.04, dt) {
            // She changes her mind: back the other way.
            let back = self.x - self.dir * rng.range(40.0, 120.0);
            self.target = back.clamp(self.room.0, self.room.1);
        }
    }

    /// Play: after the ball, a pounce once it is near and slow.
    fn chase(&mut self, dt: f32, rng: &mut Rng) {
        if self.clock > self.play_until || self.mood != Mood::Playful {
            self.t = self.dur;
            return;
        }
        let Some(ball) = self.ball else { return };
        let dx = ball.x - self.x;
        if dx.abs() < 20.0 && ball.vx.abs() < 60.0 {
            self.set_mode(Mode::Pounce, rng);
        } else if dx.abs() > 6.0 {
            self.dir = dx.signum();
            self.x += self.dir * (dx.abs() - 4.0).min(85.0 * dt);
            self.moving = true;
            self.leg += 85.0 * dt * 0.3;
        }
    }

    fn hopping(&mut self, dt: f32) {
        let Some((t, dur, h)) = self.hop else { return };
        let t = t + dt;
        let k = t / dur;
        if k >= 1.0 || self.still || !matches!(self.mode, Mode::Walk | Mode::Trot) {
            self.hop = None;
            if self.mode != Mode::Pounce {
                self.lift = 0.0;
            }
        } else {
            self.hop = Some((t, dur, h));
            self.lift = (std::f32::consts::PI * k).sin() * h;
        }
    }

    /// The ball rolls, slows, bounces off her room's ends and the ground.
    fn roll_ball(&mut self, dt: f32) {
        let (lo, hi) = (self.room.0 - 14.0, self.room.1 + 14.0);
        let Some(ball) = &mut self.ball else { return };
        ball.x += ball.vx * dt;
        ball.vx *= 0.3f32.powf(dt);
        ball.rot += ball.vx * dt / 5.0;
        if ball.x < lo {
            ball.x = lo;
            ball.vx = ball.vx.abs() * 0.6;
        }
        if ball.x > hi {
            ball.x = hi;
            ball.vx = -ball.vx.abs() * 0.6;
        }
        ball.y += ball.vy * dt;
        ball.vy -= 300.0 * dt;
        if ball.y < 0.0 {
            ball.y = 0.0;
            ball.vy = if ball.vy < -20.0 { -ball.vy * 0.35 } else { 0.0 };
        }
    }

    fn blinking(&mut self, dt: f32, rng: &mut Rng) {
        self.blink = (self.blink - dt).max(0.0);
        self.blink_in -= dt;
        if self.blink_in <= 0.0 {
            self.blink = 0.15;
            self.blink_in = rng.range(2.0, 6.0);
        }
    }

    /// `n` hearts off her head, or off her in a gap.
    fn hearts(&mut self, n: usize, rng: &mut Rng) {
        let (x, y) = match (self.mode.in_gap(), self.gap) {
            (true, Some(g)) => (g.x, self.depth + 10.0),
            _ => (self.x + self.dir * 8.0, -22.0 - self.lift),
        };
        for _ in 0..n {
            let (dx, dy) = (rng.range(-8.0, 8.0), rng.range(-4.0, 4.0));
            let v = (rng.range(-12.0, 12.0), rng.range(-16.0, -8.0));
            let size = rng.range(3.5, 5.5);
            let life = rng.range(0.9, 1.3);
            self.particle(Kind::Heart, x + dx, y + dy, v, life, size);
        }
    }

    /// A particle, kept inside her room or her gap.
    fn particle(&mut self, kind: Kind, x: f32, y: f32, v: (f32, f32), life: f32, size: f32) {
        let (lo, hi) = match (self.mode.in_gap(), self.gap) {
            // A heart is drawn up to 3.4 px to either side of its middle.
            (true, Some(g)) => (g.x - g.reach + 4.0, g.x + g.reach - 4.0),
            _ => (self.room.0 - HALF + 8.0, self.room.1 + HALF - 8.0),
        };
        let x = x.clamp(lo, hi);
        let max = if kind == Kind::Heart { 1.2 } else { life };
        let (vx, vy) = v;
        self.particles.push(Particle { kind, x, y, vx, vy, life, max, size, lo, hi });
    }

    /// Her picture for a title bar whose base line is at `base` (window coordinates).
    pub fn picture(&self, base: f32) -> Picture {
        if !self.shown {
            return Picture::default();
        }
        poses::draw(self, base)
    }
}

/// One of `picks` by its weight.
fn pick(rng: &mut Rng, picks: &[(Mode, f32)]) -> Mode {
    let sum: f32 = picks.iter().map(|p| p.1).sum();
    let mut r = rng.unit() * sum;
    for &(mode, weight) in picks {
        r -= weight;
        if weight > 0.0 && r <= 0.0 {
            return mode;
        }
    }
    picks[0].0
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: (f32, f32) = (300.0, 900.0);
    const FRAME: f32 = 1.0 / 30.0;
    const BASE: f32 = 37.0;

    fn inputs() -> Inputs {
        Inputs { room: Some(ROOM), ..Inputs::default() }
    }

    fn agent(state: AgentState) -> Inputs {
        let agents = vec![Agent { id: 1, state, x: Some(700.0) }];
        Inputs { agents, ..inputs() }
    }

    /// `seconds` of steps a frame long.
    fn run(cat: &mut Cat, inputs: &Inputs, seconds: f32, rng: &mut Rng) -> Vec<Step> {
        let frames = (seconds / FRAME).round() as usize;
        (0..frames).map(|_| cat.step(inputs, FRAME, rng)).collect()
    }

    fn cat() -> (Cat, Rng) {
        let mut rng = Rng::new(7);
        let mut cat = Cat::new(0.0);
        cat.step(&inputs(), FRAME, &mut rng);
        (cat, rng)
    }

    #[test]
    fn a_seed_replays_her_walk() {
        let walk = |seed: u64| {
            let mut rng = Rng::new(seed);
            let mut cat = Cat::new(0.0);
            (0..3000)
                .map(|_| {
                    cat.step(&inputs(), FRAME, &mut rng);
                    cat.x()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(walk(3), walk(3));
        assert_ne!(walk(3), walk(4));
    }

    #[test]
    fn a_pet_makes_her_purr() {
        let (mut cat, mut rng) = cat();
        assert!(!cat.pet(false, &mut rng), "no meow: she was petted a moment ago");
        assert_eq!(cat.mode(), Mode::Petted);
        run(&mut cat, &inputs(), 2.0, &mut rng);
        assert_eq!(cat.mode(), Mode::Petted);
        run(&mut cat, &inputs(), 0.5, &mut rng);
        assert_ne!(cat.mode(), Mode::Petted, "a pet lasts its moment");
    }

    /// #1188: a long pet's hearts stay under the window's top edge.
    #[test]
    fn hearts_float_no_higher_than_the_title_bar() {
        let (mut cat, mut rng) = cat();
        cat.pet(false, &mut rng);
        let held = Inputs { held: true, ..inputs() };
        for _ in 0..90 {
            cat.step(&held, FRAME, &mut rng);
            assert!(cat.particles.iter().all(|p| p.y >= CEILING), "{:?}", cat.particles);
        }
        assert!(!cat.particles.is_empty(), "she made hearts");
    }

    #[test]
    fn a_held_pet_lasts() {
        let (mut cat, mut rng) = cat();
        cat.pet(false, &mut rng);
        run(&mut cat, &Inputs { held: true, ..inputs() }, 6.0, &mut rng);
        assert_eq!(cat.mode(), Mode::Petted);
        run(&mut cat, &inputs(), 2.5, &mut rng);
        assert_ne!(cat.mode(), Mode::Petted);
    }

    #[test]
    fn two_hours_alone_make_her_grumpy_until_two_pets() {
        let (mut cat, mut rng) = cat();
        for _ in 0..7190 {
            cat.step(&inputs(), 1.0, &mut rng);
        }
        assert_ne!(cat.mood(), Mood::Grumpy, "not yet two hours");
        for _ in 0..20 {
            cat.step(&inputs(), 1.0, &mut rng);
        }
        assert_eq!(cat.mood(), Mood::Grumpy);
        assert!(matches!(cat.mode(), Mode::Grumpy | Mode::Sulk), "{:?}", cat.mode());
        // She stays so: an hour on, still.
        for _ in 0..3600 {
            cat.step(&inputs(), 1.0, &mut rng);
        }
        assert_eq!(cat.mood(), Mood::Grumpy);
        assert!(!cat.pet(true, &mut rng));
        run(&mut cat, &inputs(), 1.0, &mut rng);
        assert_eq!(cat.mood(), Mood::Grumpy, "one pet is not enough");
        assert_eq!(cat.mode(), Mode::Grumpy);
        cat.pet(true, &mut rng);
        assert_eq!(cat.mode(), Mode::Petted, "the second forgives her");
        run(&mut cat, &inputs(), 1.0, &mut rng);
        assert_eq!(cat.mood(), Mood::Content);
        assert!(cat.unpetted() < 2.0);
    }

    #[test]
    fn a_long_unpetted_start_is_grumpy_and_a_short_one_not() {
        let mut rng = Rng::new(1);
        let mut cat = Cat::new(9.0 * 3600.0);
        cat.step(&inputs(), FRAME, &mut rng);
        assert_eq!(cat.mood(), Mood::Grumpy);
        let mut cat = Cat::new(600.0);
        cat.step(&inputs(), FRAME, &mut rng);
        assert_eq!(cat.mood(), Mood::Content);
    }

    #[test]
    fn ten_minutes_of_work_make_her_play() {
        let (mut cat, mut rng) = cat();
        let working = agent(AgentState::Working);
        for _ in 0..598 {
            cat.step(&working, 1.0, &mut rng);
        }
        assert_ne!(cat.mood(), Mood::Playful);
        // A break starts the ten minutes again.
        cat.step(&agent(AgentState::Waiting), 1.0, &mut rng);
        for _ in 0..300 {
            cat.step(&working, 1.0, &mut rng);
        }
        assert_ne!(cat.mood(), Mood::Playful, "the break counted as work");
        for _ in 0..305 {
            cat.step(&working, 1.0, &mut rng);
        }
        assert_eq!(cat.mood(), Mood::Playful);
        let mut seen = false;
        for _ in 0..1200 {
            cat.step(&working, FRAME, &mut rng);
            seen |= matches!(cat.mode(), Mode::Play | Mode::Pounce);
        }
        assert!(seen, "she never played");
        // The agent stops: so does the play.
        run(&mut cat, &agent(AgentState::Done), 30.0, &mut rng);
        assert!(!matches!(cat.mode(), Mode::Play | Mode::Pounce));
    }

    #[test]
    fn five_minutes_of_typing_make_her_sleepy_until_it_calms() {
        let (mut cat, mut rng) = cat();
        let typing = Inputs { keys: 3, ..inputs() };
        for _ in 0..340 {
            cat.step(&typing, 1.0, &mut rng);
        }
        assert_ne!(cat.mood(), Mood::Sleepy, "not five minutes over 150 a minute yet");
        for _ in 0..30 {
            cat.step(&typing, 1.0, &mut rng);
        }
        assert_eq!(cat.mood(), Mood::Sleepy);
        let mut slept = false;
        for i in 0..200 {
            let keys = if i % 10 == 0 { 30 } else { 0 };
            cat.step(&Inputs { keys, ..inputs() }, FRAME, &mut rng);
            slept |= cat.mode() == Mode::Sleep;
        }
        assert!(slept, "she yawned but never slept: {:?}", cat.mode());
        // The typing calms: she wakes.
        for _ in 0..70 {
            cat.step(&inputs(), 1.0, &mut rng);
        }
        assert_eq!(cat.mood(), Mood::Content);
        assert_ne!(cat.mode(), Mode::Sleep);
    }

    #[test]
    fn a_waiting_agent_makes_her_attend() {
        let (mut cat, mut rng) = cat();
        let waiting = agent(AgentState::Waiting);
        cat.step(&waiting, FRAME, &mut rng);
        assert_eq!(cat.mode(), Mode::Attend);
        let x = cat.x();
        for _ in 0..600 {
            cat.step(&waiting, FRAME, &mut rng);
            assert_eq!(cat.mode(), Mode::Attend);
        }
        assert_eq!(cat.x(), x, "she walked off");
        assert!(!cat.animating(), "she sits still");
        run(&mut cat, &inputs(), 1.0, &mut rng);
        cat.step(&inputs(), 10.0, &mut rng);
        assert_eq!(cat.mood(), Mood::Content);
    }

    #[test]
    fn a_finished_agent_makes_her_curious() {
        let (mut cat, mut rng) = cat();
        cat.step(&agent(AgentState::Working), FRAME, &mut rng);
        cat.step(&agent(AgentState::Done), FRAME, &mut rng);
        assert_eq!(cat.mode(), Mode::Perk);
        assert!(cat.dir > 0.0, "she looks toward the pane");
        // Asleep, only an ear.
        cat.nap(&mut rng);
        cat.step(&agent(AgentState::Working), FRAME, &mut rng);
        cat.step(&agent(AgentState::Done), FRAME, &mut rng);
        assert_eq!(cat.mode(), Mode::Sleep);
        assert!(cat.ear_flick > 0.0);
    }

    #[test]
    fn a_nap_lasts_an_hour() {
        let (mut cat, mut rng) = cat();
        cat.nap(&mut rng);
        assert_eq!(cat.mode(), Mode::Sleep);
        for _ in 0..3590 {
            cat.step(&inputs(), 1.0, &mut rng);
            assert_eq!(cat.mode(), Mode::Sleep);
        }
        run(&mut cat, &inputs(), 20.0, &mut rng);
        assert_ne!(cat.mood(), Mood::Napping);
    }

    #[test]
    fn still_means_sitting() {
        let (mut cat, mut rng) = cat();
        run(&mut cat, &inputs(), 5.0, &mut rng);
        let still = Inputs { still: true, ..inputs() };
        cat.step(&still, FRAME, &mut rng);
        assert_eq!(cat.mode(), Mode::Sit);
        let x = cat.x();
        for _ in 0..1800 {
            cat.step(&still, FRAME, &mut rng);
            assert!(!cat.animating());
            assert_eq!(cat.x(), x);
        }
        // An agent waiting or done, petted: still she sits.
        cat.step(&Inputs { still: true, ..agent(AgentState::Working) }, FRAME, &mut rng);
        cat.step(&Inputs { still: true, ..agent(AgentState::Done) }, FRAME, &mut rng);
        assert_eq!(cat.mode(), Mode::Sit);
        assert!(!cat.animating());
        assert!(cat.wake_in() <= 8.0);
    }

    #[test]
    fn still_she_stays_in_her_room_as_it_moves() {
        let (mut cat, mut rng) = cat();
        run(&mut cat, &inputs(), 5.0, &mut rng);
        let x = cat.x();
        // Motion off, and a resize or a new tab moves the free middle off her, either way.
        for room in [(x + 40.0, x + 400.0), (x - 400.0, x - 40.0)] {
            let still = Inputs { still: true, room: Some(room), ..inputs() };
            run(&mut cat, &still, 3.0, &mut rng);
            for [px, _] in points(&cat) {
                assert!((room.0..=room.1).contains(&px), "{px} outside {room:?}");
            }
        }
    }

    #[test]
    fn muted_she_never_meows() {
        let mut rng = Rng::new(5);
        let mut cat = Cat::new(LONG_UNPETTED + 1.0);
        cat.step(&inputs(), FRAME, &mut rng);
        assert!(!cat.pet(true, &mut rng), "muted");
        let mut cat = Cat::new(LONG_UNPETTED + 1.0);
        cat.step(&inputs(), FRAME, &mut rng);
        assert!(cat.pet(false, &mut rng), "a pet after a long time meows");
        // An agent done within the twenty minutes: no second meow.
        cat.step(&agent(AgentState::Working), FRAME, &mut rng);
        run(&mut cat, &agent(AgentState::Working), 3.0, &mut rng);
        let meows = run(&mut cat, &agent(AgentState::Done), 3.0, &mut rng);
        assert!(meows.iter().all(|s| !s.meow));
        // Muted, an agent done after them: none either.
        for _ in 0..1300 {
            cat.step(&agent(AgentState::Working), 1.0, &mut rng);
        }
        let muted = Inputs { muted: true, ..agent(AgentState::Done) };
        assert!(run(&mut cat, &muted, 1.0, &mut rng).iter().all(|s| !s.meow));
    }

    /// Every point of her picture.
    fn points(cat: &Cat) -> Vec<[f32; 2]> {
        cat.picture(BASE).marks.iter().flat_map(|m| m.points.clone()).collect()
    }

    #[test]
    fn she_never_leaves_her_room() {
        let mut rng = Rng::new(11);
        let mut cat = Cat::new(0.0);
        let moods = [inputs(), agent(AgentState::Working), agent(AgentState::Waiting)];
        let mut frame = 0usize;
        for (i, inputs) in moods.iter().cycle().take(9).enumerate() {
            // The third round: play.
            let seconds = if i == 1 { 700.0 } else { 120.0 };
            for _ in 0..(seconds / FRAME) as usize {
                cat.step(inputs, FRAME, &mut rng);
                frame += 1;
                if !frame.is_multiple_of(7) {
                    continue;
                }
                for [x, _] in points(&cat) {
                    assert!((ROOM.0..=ROOM.1).contains(&x), "{x} outside, {:?}", cat.mode());
                }
            }
        }
    }

    fn gap() -> Gap {
        Gap { x: 600.0, depth: 400.0, reach: 13.0 }
    }

    /// A cat that may stroll now.
    fn strolling() -> (Cat, Rng, Inputs) {
        let (mut cat, rng) = cat();
        cat.last_stroll = -STROLL_EVERY;
        (cat, rng, Inputs { gaps: vec![gap()], ..inputs() })
    }

    #[test]
    fn a_stroll_stays_inside_the_gap_and_comes_back() {
        let (mut cat, mut rng, inputs) = strolling();
        let (mut down, mut back) = (false, false);
        for i in 0..(1200.0 / FRAME) as usize {
            cat.step(&inputs, FRAME, &mut rng);
            if cat.mode().in_gap() {
                down = true;
                let g = gap();
                for [x, y] in points(&cat) {
                    let off = (x - g.x).abs();
                    assert!(off <= g.reach + 0.01, "over a pane: {x}, {:?}", cat.mode());
                    assert!(y <= BASE + g.depth, "below the gap: {y}");
                }
            } else if down && i % 5 == 0 {
                back = true;
                for [x, _] in points(&cat) {
                    assert!((ROOM.0..=ROOM.1).contains(&x), "{x} outside");
                }
            }
            if back {
                break;
            }
        }
        assert!(down && back, "no stroll down and back ({down}, {back})");
        // The next waits half an hour.
        let mut again = false;
        for _ in 0..(600.0 / FRAME) as usize {
            cat.step(&inputs, FRAME, &mut rng);
            again |= cat.mode() == Mode::ToGap;
        }
        assert!(!again, "a second stroll within half an hour");
    }

    #[test]
    fn a_stroll_only_in_a_gap_and_never_while_typing() {
        let (mut cat, mut rng, _) = strolling();
        for _ in 0..(900.0 / FRAME) as usize {
            cat.step(&inputs(), FRAME, &mut rng);
            assert_ne!(cat.mode(), Mode::ToGap, "a stroll with no gap");
        }
        let (mut cat, mut rng, with_gap) = strolling();
        for i in 0..(900.0 / FRAME) as usize {
            let keys = u32::from(i % 30 == 0);
            cat.step(&Inputs { keys, ..with_gap.clone() }, FRAME, &mut rng);
            assert_ne!(cat.mode(), Mode::ToGap, "a stroll while the user types");
        }
        // Too narrow or too short a gap: none either.
        let narrow = Gap { reach: 7.0, ..gap() };
        let short = Gap { depth: 60.0, ..gap() };
        let (mut cat, mut rng, _) = strolling();
        let bad = Inputs { gaps: vec![narrow, short], ..inputs() };
        for _ in 0..(900.0 / FRAME) as usize {
            cat.step(&bad, FRAME, &mut rng);
            assert_ne!(cat.mode(), Mode::ToGap);
        }
    }

    #[test]
    fn a_gap_that_goes_brings_her_back() {
        let (mut cat, mut rng, inputs) = strolling();
        for _ in 0..(1200.0 / FRAME) as usize {
            cat.step(&inputs, FRAME, &mut rng);
            if cat.mode() == Mode::ClimbDown && cat.depth > 10.0 {
                break;
            }
        }
        assert_eq!(cat.mode(), Mode::ClimbDown);
        cat.step(&Inputs { gaps: Vec::new(), ..inputs.clone() }, FRAME, &mut rng);
        assert!(!cat.mode().in_gap());
        assert!((ROOM.0 + HALF..=ROOM.1 - HALF).contains(&cat.x()));
    }

    #[test]
    fn never_a_long_straight_line() {
        let mut rng = Rng::new(21);
        let mut cat = Cat::new(0.0);
        let (mut run_for, mut longest, mut last_x, mut last_dir) = (0.0f32, 0.0f32, None, 0.0);
        let mut speeds: Vec<f32> = Vec::new();
        for _ in 0..(1800.0 / FRAME) as usize {
            cat.step(&inputs(), FRAME, &mut rng);
            let moved = last_x.map_or(0.0, |x: f32| cat.x() - x);
            last_x = Some(cat.x());
            if cat.moving && moved != 0.0 && moved.signum() == last_dir {
                run_for += FRAME;
                speeds.push(moved.abs());
            } else {
                if run_for > 2.0 {
                    let lo = speeds.iter().copied().fold(f32::MAX, f32::min);
                    let hi = speeds.iter().copied().fold(0.0, f32::max);
                    assert!(hi - lo > 0.05, "{run_for} s at one speed");
                }
                run_for = 0.0;
                speeds.clear();
                last_dir = moved.signum();
            }
            longest = longest.max(run_for);
        }
        assert!(longest < 20.0, "a straight line of {longest} s");
        assert!(longest > 1.0, "she never walked");
    }

    #[test]
    fn no_room_hides_her() {
        let mut rng = Rng::new(2);
        let mut cat = Cat::new(0.0);
        let narrow = Inputs { room: Some((300.0, 300.0 + ROOM_MIN - 1.0)), ..inputs() };
        cat.step(&narrow, FRAME, &mut rng);
        assert!(!cat.shown());
        assert!(cat.picture(BASE).marks.is_empty());
        assert!(!cat.animating());
        cat.step(&inputs(), FRAME, &mut rng);
        assert!(cat.shown());
        assert!(!cat.picture(BASE).marks.is_empty());
    }

    #[test]
    fn her_hit_box_is_her_own_shape() {
        let (mut cat, mut rng) = cat();
        run(&mut cat, &inputs(), 3.0, &mut rng);
        let picture = cat.picture(BASE);
        let [x, y, w, h] = picture.hit.expect("a shown cat takes clicks");
        assert!(w < 2.0 * HALF && h < BASE, "{w} x {h}");
        assert!(x >= ROOM.0 && x + w <= ROOM.1 && y + h <= BASE + 1.0, "{x} {y} {w} {h}");
    }
}
