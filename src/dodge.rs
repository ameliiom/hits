//! Dodge, earned in Skills' Combat tree: double-tap left, right or back to hop aside (forward's
//! double tap is the game's own sprint). With the second node, a hit that lands within
//! `PERFECT_TICKS` of the hop does nothing (a perfect dodge). Under water the same double tap is
//! the swim dash (Exploration tree, needs Dodge too): a push the way you look, once every
//! `SWIM_COOLDOWN` ticks. One input, one meaning in each place; shown the game's way, with a
//! whoosh and the motion itself, no text.
//!
//! The client sees the keys (`client_tick`) and asks; the server decides (tags, ground, water,
//! sneaking, flying, cooldown), moves the player and plays the sound for everyone near.
use crate::kit;
use crate::payloads::{self, Dodge};
use mod_api::{ClientHost, IPayloadContext, PlayerRef, ServerHost, SoundSource, VarInt};
#[allow(unused_imports)]
use mod_api::prelude::*;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Two presses of one key within this many client ticks are a double tap (the game's sprint
/// double tap uses the same window).
pub const TAP_TICKS: u32 = 7;
/// Ticks between two dodges, and between two swim dashes.
pub const COOLDOWN: u64 = 20;
pub const SWIM_COOLDOWN: u64 = 40;
/// A hit landing this many ticks after the hop, at most, misses with the perfect dodge.
pub const PERFECT_TICKS: u64 = 6;
/// The hop: sideways speed and lift, in blocks per tick. Measured in the game (2026-11-30): 0.75
/// carried a player about 3.8 blocks, so 0.6 for about 3.
pub const HOP: f64 = 0.6;
pub const LIFT: f64 = 0.25;
/// The swim dash's speed, in blocks per tick, the way the player looks (measured: about 4.5
/// blocks through still water).
pub const DASH: f64 = 1.0;

/// The comfort tags Skills gives (`kit::comforts`).
pub const TAG_DODGE: &str = "hits.dodge.";
pub const TAG_SWIM: &str = "hits.swim_dash";

/// Which way: left, right or back (the client's keys), as sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Left,
    Right,
    Back,
}

impl Way {
    pub fn code(self) -> i32 {
        self as i32
    }
    pub fn of(code: i32) -> Option<Way> {
        [Way::Left, Way::Right, Way::Back].into_iter().find(|w| w.code() == code)
    }
}

/// The hop's velocity for a player facing `yaw` (degrees, the game's: 0 south, 90 west).
pub fn hop(way: Way, yaw: f32) -> [f64; 3] {
    let r = (yaw as f64).to_radians();
    let forward = [-r.sin(), r.cos()];
    // The game's strafe left is the forward vector turned a quarter to the left.
    let left = [forward[1], -forward[0]];
    let [x, z] = match way {
        Way::Left => left,
        Way::Right => [-left[0], -left[1]],
        Way::Back => [-forward[0], -forward[1]],
    };
    [x * HOP, LIFT, z * HOP]
}

/// What a double tap does, from where the player is and what they have earned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Hop,
    Dash,
    Nothing,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Body {
    pub in_water: bool,
    pub on_ground: bool,
    pub crouching: bool,
    pub flying: bool,
    pub riding: bool,
}

/// The one meaning of the double tap here: under water the swim dash (with both nodes), on the
/// ground the hop; never while sneaking, flying or riding, and nothing in the air.
pub fn decide(body: Body, dodge: usize, swim: bool, since: u64, since_dash: u64) -> Move {
    if dodge == 0 || body.crouching || body.flying || body.riding {
        return Move::Nothing;
    }
    if body.in_water {
        return if swim && since_dash >= SWIM_COOLDOWN { Move::Dash } else { Move::Nothing };
    }
    if body.on_ground && since >= COOLDOWN { Move::Hop } else { Move::Nothing }
}

/// A key's double taps: feed whether it is held each tick; true on the second press.
#[derive(Clone, Copy, Debug, Default)]
pub struct Taps {
    held: bool,
    last_press: Option<u32>,
}

impl Taps {
    pub fn tick(&mut self, held: bool, now: u32) -> bool {
        let pressed = held && !self.held;
        self.held = held;
        if !pressed {
            return false;
        }
        let double = self.last_press.is_some_and(|t| now.wrapping_sub(t) <= TAP_TICKS);
        // A double tap starts a fresh count: a third press doesn't fire again at once.
        self.last_press = if double { None } else { Some(now) };
        double
    }
}

// --- Client -----------------------------------------------------------------------------------

struct Keys {
    taps: [Taps; 3],
    tick: u32,
}

static KEYS: Mutex<Keys> = Mutex::new(Keys { taps: [Taps { held: false, last_press: None }; 3], tick: 0 });

/// Each client tick: a double tap of left, right or back asks the server for a dodge.
pub fn client_tick(host: &mut dyn ClientHost) {
    let mut keys = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    keys.tick = keys.tick.wrapping_add(1);
    let now = keys.tick;
    let playing = host.playing();
    let held = |name: &str| playing && host.mapping(name).ok().flatten().is_some_and(|m| m.down);
    let sneaking = held("key.sneak");
    let mut asked = None;
    for (i, (way, key)) in [(Way::Left, "key.left"), (Way::Right, "key.right"), (Way::Back, "key.back")].into_iter().enumerate() {
        if keys.taps[i].tick(held(key), now) && !sneaking {
            asked = Some(way);
        }
    }
    drop(keys);
    if let (Some(way), Some(token)) = (asked, payloads::DODGE.get()) {
        // A server without Hits only means no dodge.
        let _ = token.send(host, &Dodge { way: VarInt(way.code()) });
    }
}

// --- Server -----------------------------------------------------------------------------------

/// The server's tick count, for cooldowns and the perfect dodge's window.
static TICK: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Player {
    hop: Option<u64>,
    dash: Option<u64>,
    /// The perfect dodge's last tick, if it is on.
    perfect_until: Option<u64>,
    entity: u32,
}

static PLAYERS: Mutex<BTreeMap<u128, Player>> = Mutex::new(BTreeMap::new());

fn with<R>(f: impl FnOnce(&mut BTreeMap<u128, Player>) -> R) -> R {
    f(&mut PLAYERS.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn server_tick() {
    TICK.fetch_add(1, Ordering::Relaxed);
}

fn body(host: &dyn ServerHost, p: PlayerRef) -> Body {
    let e = p.entity();
    Body {
        in_water: e.is_in_water(host) == Some(true),
        on_ground: e.on_ground(host) == Some(true),
        crouching: e.is_crouching(host) == Some(true),
        flying: p.abilities(host).is_some_and(|a| a.flying) || p.is_spectator(host) == Some(true),
        riding: e.is_passenger(host) == Some(true),
    }
}

/// `hits:dodge`: a player double-tapped.
pub fn asked(value: Dodge, cx: &mut dyn IPayloadContext) -> Result<(), String> {
    let p = cx.player().map_err(|e| format!("{e:?}"))?;
    let host = cx.server_host().map_err(|e| format!("{e:?}"))?;
    let Some(way) = Way::of(value.way.0) else { return Ok(()) };
    let (dodge, swim) = kit::comforts::read(&*host, crate::MOD_ID, p, |tags, all| {
        if all { (2, true) } else { (kit::comforts::best(tags, TAG_DODGE, 2), kit::comforts::has(tags, TAG_SWIM)) }
    });
    let now = TICK.load(Ordering::Relaxed);
    let (since, since_dash) = with(|m| {
        let s = m.entry(p.uuid()).or_default();
        (s.hop.map_or(u64::MAX, |t| now - t), s.dash.map_or(u64::MAX, |t| now - t))
    });
    let e = p.entity();
    let Some(at) = e.position(&*host) else { return Ok(()) };
    let kind = decide(body(&*host, p), dodge, swim, since, since_dash);
    let (velocity, sound, pitch) = match kind {
        Move::Nothing => return Ok(()),
        Move::Hop => {
            let yaw = e.rotation(&*host).map_or(0.0, |[yaw, _]| yaw);
            (hop(way, yaw), "minecraft:entity.player.attack.nodamage", 1.2)
        }
        Move::Dash => {
            let Some(look) = e.view_vector(&*host) else { return Ok(()) };
            (look.map(|v| v * DASH), "minecraft:item.trident.riptide_1", 1.4)
        }
    };
    if !p.set_velocity(host, velocity) {
        return Ok(());
    }
    with(|m| {
        let s = m.entry(p.uuid()).or_default();
        s.entity = e.id();
        if kind == Move::Hop {
            s.hop = Some(now);
            s.perfect_until = (dodge >= 2).then_some(now + PERFECT_TICKS);
        } else {
            s.dash = Some(now);
        }
    });
    if let Some(level) = e.level(&*host) {
        level.play_sound(host, sound, at, SoundSource::Players, 0.6, pitch);
    }
    Ok(())
}

/// A hit is about to land on `entity`: true when it is a player inside their perfect dodge's
/// window and the hit comes from someone or something (not a fall, fire or drowning).
pub fn misses(entity: i32, from_someone: bool) -> bool {
    let Ok(entity) = u32::try_from(entity) else { return false };
    let now = TICK.load(Ordering::Relaxed);
    from_someone && with(|m| m.values().any(|s| s.entity == entity && s.perfect_until.is_some_and(|t| now <= t)))
}

pub fn forget(player: u128) {
    with(|m| m.remove(&player));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9)
    }

    #[test]
    fn the_hop_goes_aside_or_back_of_where_you_face() {
        // Facing south (+z): left is east (+x), as the game's strafe.
        assert!(close(hop(Way::Left, 0.0), [HOP, LIFT, 0.0]));
        assert!(close(hop(Way::Right, 0.0), [-HOP, LIFT, 0.0]));
        assert!(close(hop(Way::Back, 0.0), [0.0, LIFT, -HOP]));
        // Facing west (yaw 90, -x): left is south (+z).
        assert!(close(hop(Way::Left, 90.0), [0.0, LIFT, HOP]));
    }

    #[test]
    fn one_double_tap_one_meaning_in_each_place() {
        let ground = Body { on_ground: true, ..Body::default() };
        let water = Body { in_water: true, ..Body::default() };
        let far = u64::MAX;
        assert_eq!(decide(ground, 1, false, far, far), Move::Hop);
        assert_eq!(decide(ground, 0, true, far, far), Move::Nothing, "not earned");
        assert_eq!(decide(water, 1, true, far, far), Move::Dash);
        assert_eq!(decide(water, 1, false, far, far), Move::Nothing, "no hop under water");
        assert_eq!(decide(Body::default(), 1, true, far, far), Move::Nothing, "in the air");
        assert_eq!(decide(Body { crouching: true, ..ground }, 1, true, far, far), Move::Nothing);
        assert_eq!(decide(Body { flying: true, ..ground }, 1, true, far, far), Move::Nothing);
        assert_eq!(decide(Body { riding: true, ..ground }, 1, true, far, far), Move::Nothing);
        assert_eq!(decide(ground, 1, false, COOLDOWN - 1, far), Move::Nothing, "cooling down");
        assert_eq!(decide(water, 1, true, far, SWIM_COOLDOWN - 1), Move::Nothing, "once every 2 s");
    }

    #[test]
    fn two_presses_close_together_are_a_double_tap() {
        let mut t = Taps::default();
        assert!(!t.tick(true, 1));
        assert!(!t.tick(false, 2));
        assert!(t.tick(true, 4), "second press within the window");
        assert!(!t.tick(false, 5));
        assert!(!t.tick(true, 6), "a third press starts again");
        let mut slow = Taps::default();
        assert!(!slow.tick(true, 1));
        assert!(!slow.tick(false, 2));
        assert!(!slow.tick(true, 1 + TAP_TICKS + 1), "too slow");
        let mut held = Taps::default();
        assert!(!held.tick(true, 1));
        assert!(!held.tick(true, 2), "holding is one press");
    }

    #[test]
    fn ways_cross_the_network_and_back() {
        for w in [Way::Left, Way::Right, Way::Back] {
            assert_eq!(Way::of(w.code()), Some(w));
        }
        assert_eq!(Way::of(9), None);
    }
}
