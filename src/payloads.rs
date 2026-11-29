//! What crosses the network: the server tells players near a hurt mob what the hit did, and a
//! player asks for a dodge. Registered (version "2", optional: 2 added the dodge) in `register`.
use mod_api::{PayloadCodec, ToClient, VarInt};
use std::sync::OnceLock;

/// Server → client: entity `entity` (its network id) lost `amount` health (a heal is negative)
/// and has `health` of `max` left; all three in tenths, so half hearts and odd hits survive whole
/// numbers.
#[derive(PayloadCodec, Clone, Debug, PartialEq)]
pub struct Hit {
    pub entity: VarInt,
    pub amount: VarInt,
    pub health: VarInt,
    pub max: VarInt,
}

pub static HIT: OnceLock<ToClient<Hit>> = OnceLock::new();

/// Client → server: the player double-tapped a direction (`dodge::Way`'s code).
#[derive(PayloadCodec, Clone, Debug, PartialEq)]
pub struct Dodge {
    pub way: VarInt,
}

pub static DODGE: OnceLock<mod_api::ToServer<Dodge>> = OnceLock::new();
