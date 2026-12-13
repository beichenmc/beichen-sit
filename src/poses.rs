//! Player poses: `/lay`, `/bellyflop` and `/crawl`.
//!
//! Instead of drawing a lying player as a packet NPC and hiding the real one,
//! the real player takes the pose: `player.set-forced-pose` holds it in the
//! server's `updatePlayerPose`, so every viewer sees it and the bounding box
//! follows it (a crawling player has vanilla's 0.6-block crawl box).
//!
//! * `/lay` holds `sleeping`, `/bellyflop` holds `swimming` (face down, out of
//!   water). Both freeze the player: an `add_multiplied_total` -1 modifier on
//!   movement speed and jump strength (`sit:pose`). Sneaking, the command
//!   again, damage, death, a teleport or a world change ends them. The
//!   modifiers are permanent modifiers, which playerdata saves, so a join also
//!   strips any a crash left behind.
//! * `/crawl` holds `swimming` and lets the player move. The player's own
//!   client picks its own pose every tick, so it is sent a barrier in the air
//!   cell above its head (`player.send-block-change`), which
//!   leaves only the crawl pose fitting there; the barrier follows the player's
//!   column on every move and is replaced by the real block when it moves on or
//!   the crawl ends. Sneaking or `/crawl` again ends it. A crawl is not frozen,
//!   so damage does not end it.
//!
//! The pose handlers are muted (`events.set-listening`) while nobody needs
//! them: no per-move, per-hit or per-sneak guest call on an idle server.

use parking_lot::Mutex;

use crate::bindings::beichenmc::plugin::events::{self, EventKind};
use crate::bindings::beichenmc::plugin::types::{AttributeModifier, AttributeOperation, BlockPos, PlayerInfo};
use crate::bindings::beichenmc::plugin::{player, server, world};
use crate::blocks;

/// The freeze modifier's id on movement speed and jump strength.
const FREEZE_ID: &str = "sit:pose";
const FREEZE_ATTRIBUTES: [&str; 2] = ["minecraft:movement_speed", "minecraft:jump_strength"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Lay,
    BellyFlop,
    Crawl,
}

impl Kind {
    /// Permission node gating starting this pose (ending an active pose is
    /// always allowed so a revoked player can still stand up).
    pub fn permission(self) -> &'static str {
        match self {
            Kind::Lay => "gsit.lay",
            Kind::BellyFlop => "gsit.bellyflop",
            Kind::Crawl => "gsit.crawl",
        }
    }

    pub fn command(name: &str) -> Option<Kind> {
        match name {
            "lay" => Some(Kind::Lay),
            "bellyflop" => Some(Kind::BellyFlop),
            "crawl" => Some(Kind::Crawl),
            _ => None,
        }
    }

    fn pose(self) -> &'static str {
        match self {
            Kind::Lay => "sleeping",
            Kind::BellyFlop | Kind::Crawl => "swimming",
        }
    }

    fn frozen(self) -> bool {
        !matches!(self, Kind::Crawl)
    }

    fn started(self) -> &'static str {
        match self {
            Kind::Lay => "&aTe has tumbado. Agáchate para levantarte.",
            Kind::BellyFlop => "&aTe has tumbado boca abajo. Agáchate para levantarte.",
            Kind::Crawl => "&aEstás gateando. Agáchate para levantarte.",
        }
    }
}

struct Posed {
    /// Lowercase UUID.
    player: String,
    kind: Kind,
    world: String,
    /// The crawl barrier this player's client was sent, if any.
    barrier: Option<BlockPos>,
}

static POSED: Mutex<Vec<Posed>> = Mutex::new(Vec::new());

fn key(player: &str) -> String {
    player.to_ascii_lowercase()
}

pub fn kind_of(player: &str) -> Option<Kind> {
    let key = key(player);
    POSED.lock().iter().find(|p| p.player == key).map(|p| p.kind)
}

pub fn any_active() -> bool {
    !POSED.lock().is_empty()
}

/// Listen only for what the current poses (and seats) need: the move handler while someone
/// crawls, damage while someone is frozen, sneak/teleport while anyone is posed, and
/// death/dimension-change while anyone is posed OR seated. An idle server makes no guest call
/// for any of them.
fn sync_listeners() {
    let (any, crawler, frozen) = {
        let all = POSED.lock();
        (
            !all.is_empty(),
            all.iter().any(|p| p.kind == Kind::Crawl),
            all.iter().any(|p| p.kind.frozen()),
        )
    };
    let death_and_dim = crate::lifecycle_listening(crate::any_seats(), any);
    events::set_listening(EventKind::PlayerMove, crawler);
    events::set_listening(EventKind::EntityDamage, frozen);
    events::set_listening(EventKind::Sneak, any);
    events::set_listening(EventKind::PlayerTeleport, any);
    events::set_listening(EventKind::PlayerDeath, death_and_dim);
    events::set_listening(EventKind::DimensionChange, death_and_dim);
}

/// `on-enable`, after the registrations: nobody is posed yet.
pub fn init_listeners() {
    sync_listeners();
}

fn freeze(player: &str, on: bool) {
    for attribute in FREEZE_ATTRIBUTES {
        // `remove` first so a stale modifier from an earlier pose never blocks the add.
        player::remove_attribute_modifier(player, attribute, FREEZE_ID);
        if on {
            let modifier = AttributeModifier {
                id: FREEZE_ID.into(),
                amount: -1.0,
                operation: AttributeOperation::AddMultipliedTotal,
            };
            player::add_attribute_modifier(player, attribute, &modifier);
        }
    }
}

/// A join: strip a freeze a crash or an unclean quit left saved in playerdata.
pub fn on_join(player: &str) {
    freeze(player, false);
}

/// The cell whose barrier keeps a crawling client down: the one above the feet
/// cell, in the player's own column.
fn head_cell(x: f64, y: f64, z: f64) -> BlockPos {
    BlockPos { x: x.floor() as i32, y: y.floor() as i32 + 1, z: z.floor() as i32 }
}

fn same(a: BlockPos, b: BlockPos) -> bool {
    (a.x, a.y, a.z) == (b.x, b.y, b.z)
}

/// Put the client's view of `cell` back to the real block.
fn restore(player: &str, world_id: &str, cell: BlockPos) {
    let real = world::get_block(world_id, cell);
    if !real.is_empty() {
        player::send_block_change(player, cell, &real);
    }
}

/// Send a barrier at `cell` when the real block there is air; returns the cell
/// when one was sent.
fn barrier_at(player: &str, world_id: &str, cell: BlockPos) -> Option<BlockPos> {
    blocks::is_air(&world::get_block(world_id, cell))
        .then(|| player::send_block_change(player, cell, "minecraft:barrier").then_some(cell))
        .flatten()
}

/// Why a pose did not start.
pub enum Refusal {
    /// Not standing on anything (mid-air, in a liquid).
    NoFloor,
    /// The host refused the pose (offline player).
    Failed,
}

/// Start `kind` for the online player `info`, ending any other pose first.
/// The caller has already checked the riding, spectator and world rules.
pub fn start(info: &PlayerInfo, kind: Kind) -> Result<&'static str, Refusal> {
    let support = BlockPos { x: info.x.floor() as i32, y: blocks::support_y(info.y), z: info.z.floor() as i32 };
    if blocks::no_floor(&world::get_block(&info.world, support)) {
        return Err(Refusal::NoFloor);
    }
    end(&info.uuid);
    if !player::set_forced_pose(&info.uuid, Some(kind.pose())) {
        return Err(Refusal::Failed);
    }
    if kind.frozen() {
        freeze(&info.uuid, true);
    }
    let barrier = if kind == Kind::Crawl {
        barrier_at(&info.uuid, &info.world, head_cell(info.x, info.y, info.z))
    } else {
        None
    };
    POSED.lock().push(Posed { player: key(&info.uuid), kind, world: info.world.clone(), barrier });
    sync_listeners();
    Ok(kind.started())
}

/// End the player's pose, if any; returns the pose that ended.
pub fn end(player: &str) -> Option<Kind> {
    let key = key(player);
    let posed = {
        let mut all = POSED.lock();
        let i = all.iter().position(|p| p.player == key)?;
        all.remove(i)
    };
    player::set_forced_pose(player, None);
    if posed.kind.frozen() {
        freeze(player, false);
    }
    if let Some(cell) = posed.barrier {
        restore(player, &posed.world, cell);
    }
    sync_listeners();
    Some(posed.kind)
}

/// End a frozen pose (lay, bellyflop) after damage; a crawl keeps going.
pub fn on_damage(player: &str) {
    if kind_of(player).is_some_and(Kind::frozen) {
        end(player);
    }
}

/// A crawler moved: move the barrier to the new head cell.
pub fn on_move(player: &str, x: f64, y: f64, z: f64) {
    let key = key(player);
    let Some((world_id, old)) = POSED
        .lock()
        .iter()
        .find(|p| p.player == key && p.kind == Kind::Crawl)
        .map(|p| (p.world.clone(), p.barrier))
    else {
        return;
    };
    let cell = head_cell(x, y, z);
    if old.is_some_and(|o| same(o, cell)) {
        return;
    }
    if let Some(o) = old {
        restore(player, &world_id, o);
    }
    let sent = barrier_at(player, &world_id, cell);
    if let Some(p) = POSED.lock().iter_mut().find(|p| p.player == key) {
        p.barrier = sent;
    }
}

/// Plugin disable: release every pose.
pub fn end_all() {
    let players: Vec<String> = POSED.lock().iter().map(|p| p.player.clone()).collect();
    for p in players {
        end(&p);
    }
}

/// The online player for a pose command, by the sender's UUID.
pub fn online(uuid: &str) -> Option<PlayerInfo> {
    server::get_player_info(uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_cell_is_above_the_feet_cell() {
        let c = head_cell(0.5, 201.0, -0.5);
        assert_eq!((c.x, c.y, c.z), (0, 202, -1));
        let c = head_cell(3.99, 64.6, 7.01);
        assert_eq!((c.x, c.y, c.z), (3, 65, 7));
    }

    #[test]
    fn commands() {
        assert_eq!(Kind::command("lay"), Some(Kind::Lay));
        assert_eq!(Kind::command("bellyflop"), Some(Kind::BellyFlop));
        assert_eq!(Kind::command("crawl"), Some(Kind::Crawl));
        assert_eq!(Kind::command("sit"), None);
        assert!(Kind::Lay.frozen() && Kind::BellyFlop.frozen() && !Kind::Crawl.frozen());
    }

    #[test]
    fn pose_permission_nodes() {
        assert_eq!(Kind::Lay.permission(), "gsit.lay");
        assert_eq!(Kind::BellyFlop.permission(), "gsit.bellyflop");
        assert_eq!(Kind::Crawl.permission(), "gsit.crawl");
        assert_eq!(Kind::command("lay").map(|k| k.permission()), Some("gsit.lay"));
    }
}
