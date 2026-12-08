//! The request / reply between the client and the server: what the server alone knows about the
//! looked-at block entity or entity (container contents, machine progress, health, owner...).
//! A server without the mod never answers; the client then shows what it can read itself.

use mod_api::*;
use std::sync::OnceLock;

pub const TARGET_BLOCK: u8 = 1;
pub const TARGET_ENTITY: u8 = 2;

/// Client → server: tell me about this block (`x`, `y`, `z`) or entity (`entity`, its network id).
#[derive(PayloadCodec, Clone, Default, Debug)]
pub struct InfoRequest {
    pub kind: u8,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub entity: i32,
    /// Most stacks of a container to send.
    pub max_stacks: u8,
    /// Whether to read container / machine contents at all.
    pub contents: bool,
}

/// Flags of [`InfoReply::flags`].
pub const F_LIVING: i32 = 1;
pub const F_BABY: i32 = 2;
pub const F_TAMED: i32 = 4;
pub const F_TAMEABLE: i32 = 8;
pub const F_MERCHANT: i32 = 16;
pub const F_LOOT: i32 = 32;
pub const F_HAS_ITEMS: i32 = 64;
/// A locked container: its contents are not sent.
pub const F_LOCKED: i32 = 128;

/// Item roles in [`InfoReply::roles`].
pub const ROLE_CONTENT: u8 = 0;
pub const ROLE_INPUT: u8 = 1;
pub const ROLE_FUEL: u8 = 2;
pub const ROLE_OUTPUT: u8 = 3;
pub const ROLE_BOTTLE: u8 = 4;

/// Server → client: what the server knows about the target the request named.
#[derive(PayloadCodec, Clone, Default, Debug)]
pub struct InfoReply {
    pub kind: u8,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub entity: i32,
    pub flags: i32,
    /// The block entity's type id, or the entity's type id.
    pub type_id: String,
    /// A block entity's custom name.
    pub custom_name: String,
    /// Item stacks as SNBT item compounds without their count, with their counts and roles.
    pub stacks: Vec<String>,
    pub counts: Vec<i32>,
    pub roles: Vec<u8>,
    /// Non-empty stacks left out (beyond `max_stacks`).
    pub more: i32,
    /// Machine progress: done of total (0 total: none), and fuel left of total.
    pub progress: i32,
    pub progress_total: i32,
    pub fuel: i32,
    pub fuel_total: i32,
    /// Free-form extras as `key=value` (spawner mob, lectern page, bees, beacon levels...).
    pub extras: Vec<String>,
    // ---- living entities ----
    pub health: f32,
    pub max_health: f32,
    pub absorption: f32,
    pub armor: f32,
    pub owner: String,
    pub profession: String,
    pub merchant_level: i32,
    /// Ticks until a baby grows up (positive), or a breeding cooldown (negative), 0: none.
    pub age: i32,
    pub effects: Vec<String>,
    pub effect_amp: Vec<i32>,
    pub effect_ticks: Vec<i32>,
}

pub static REQUEST: OnceLock<ToServer<InfoRequest>> = OnceLock::new();
pub static REPLY: OnceLock<ToClient<InfoReply>> = OnceLock::new();

pub fn register(r: &mut dyn Registrar) {
    let mut payloads = r.payload_handlers();
    let mut reg = payloads.registrar("1");
    let request = reg.play_to_server_typed::<InfoRequest>(PayloadId("gearbox_waila:request".into()), |req, cx| {
        let player = cx.player().map_err(|e| format!("{e:?}"))?;
        let host = cx.server_host().map_err(|e| format!("{e:?}"))?;
        let reply = crate::server::answer(host, player, &req);
        if let (Some(reply), Some(token)) = (reply, REPLY.get()) {
            if let Err(e) = token.send(host, player, &reply) {
                log::warn!("waila: reply not sent: {e:?}");
            }
        }
        Ok(())
    });
    let reply = reg.play_to_client_typed::<InfoReply>(PayloadId("gearbox_waila:reply".into()), |reply, _| {
        crate::client::on_reply(reply);
        Ok(())
    });
    let _ = REQUEST.set(request);
    let _ = REPLY.set(reply);
}
