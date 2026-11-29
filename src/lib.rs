//! Hits: each hit's damage rises from the mob it hurt, for everyone near. A mob's health is Jade's
//! and a player's is Team's, so Hits shows neither. See `docs/design.md`.
//!
//! - **The look** (`look.rs`): text, colours, rise and the turn to the camera, on plain values.
//! - **The server** (`server.rs`): hits heard, the new health sent to players near.
//! - **The client** (`client.rs`): drawn above each mob after its render.
// Kit (ameliiom/kit), the shared code: the installed Kit mod, or its source in place for
// local builds (`kit_local`, horizon-mods/.cargo/config.toml).
#[cfg(kit_local)]
#[allow(dead_code)]
#[path = "../../kit/src/lib.rs"]
mod kit;
#[cfg(not(kit_local))]
use ::kit;
mod client;
mod dodge;
pub mod look;
mod payloads;
mod server;

pub(crate) const MOD_ID: &str = "hits";

/// Settings (Options > Mods > Hits), for each player's own screen.
pub(crate) mod setting {
    use crate::kit::setting::Toggle;
    pub const NUMBERS: Toggle = Toggle::on("numbers");
}

use mod_api::{
    ClientHost, ClientTickPreEvent, Flow, IPayloadContext, LevelRandomHost, LivingDamagePostEvent, LivingHealEvent,
    LivingIncomingDamageEvent, LoopContext, LoopSide, PayloadId,
    PlayerLoggedOutEvent, Registrar, RegistrationContext, RenderLivingPostEvent, ServerHost, ServerTickEvent, ServerTickPhase,
};
#[allow(unused_imports)]
use mod_api::prelude::*;

fn on_hit(hit: payloads::Hit, _: &mut dyn IPayloadContext) -> Result<(), String> {
    let t = |v: mod_api::VarInt| v.0 as f32 / 10.0;
    client::hit(hit.entity.0.max(0) as u32, t(hit.amount), t(hit.max));
    Ok(())
}

#[derive(Default)]
pub struct Mod;

#[mod_api::horizon_mod]
impl mod_api::Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        for key in [setting::NUMBERS, kit::comforts::ALL] {
            if let Err(e) = r.register_setting(key.spec(MOD_ID)) {
                eprintln!("[hits] setting {}: {e:?}", key.key);
            }
        }
        let mut handlers = r.payload_handlers();
        let mut v2 = handlers.registrar("2").optional();
        let _ = payloads::HIT.set(v2.play_to_client_typed(PayloadId("hits:hit".into()), on_hit));
        let _ = payloads::DODGE.set(v2.play_to_server_typed(PayloadId("hits:dodge".into()), dodge::asked));
    }

    /// A hit is about to land: inside a perfect dodge it misses (no damage, no knockback).
    fn living_incoming_damage(&self, _: &mut dyn LevelRandomHost, event: &mut LivingIncomingDamageEvent<'_>) -> Flow {
        let from_someone = event.source.causing != 0 || event.source.direct != 0;
        if dodge::misses(event.entity, from_someone) { Flow::Cancel } else { Flow::Continue }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        dodge::client_tick(host);
    }

    /// A living entity took a hit (its final damage, after armour and the rest).
    fn living_damage_post(&self, _: &mut dyn LevelRandomHost, event: &mut LivingDamagePostEvent<'_>) {
        server::changed(event.entity, event.container.new_damage());
    }

    /// A living entity heals (on the server's tick: the client's copy isn't told).
    fn living_heal(&self, context: &dyn LoopContext, event: &mut LivingHealEvent) -> Flow {
        if matches!(context.side(), LoopSide::Server)
            && let Ok(id) = i32::try_from(event.entity)
        {
            server::changed(id, -event.amount);
        }
        Flow::Continue
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            server::tick(host);
            dodge::server_tick();
        }
    }

    fn player_logged_out(&self, _: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        server::forget(event.player);
        dodge::forget(event.player);
    }

    fn render_living_post(&self, host: &dyn ClientHost, event: &mut RenderLivingPostEvent<'_>) {
        client::draw(host, event);
    }
}
