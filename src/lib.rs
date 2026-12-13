//! sit — Independent Rust/WASM sitting and pose plugin: seats, player sit and poses.
//!
//! Default setup: `/sit`, sitting on stairs, slabs and carpets by right-clicking
//! them (bottom half, empty hand), standing up by sneaking or when the block
//! breaks, `/skin` and `/nick` refused while seated, and a world blacklist.
//!
//! **Seats.** A seat is an invisible marker armor stand (`entity.summon`) the
//! player mounts (`Entity.startRiding`, `Entity`;
//! one passenger per vehicle, `Entity.canAddPassenger`, `Entity`).
//! The marker's passenger attachment is its own position, so the stand goes on
//! the sitting surface:
//!
//! * `/sit` (`default-sit-mode: true`, a toggle) seats the player where they
//!   stand: at the centre of the block under their feet, at their own feet
//!   height, so a player on a slab, a carpet or a snow layer sits on it rather
//!   than inside it. The block under the feet (`blocks::support_y`) must not be
//!   air, unknown or a liquid. `/sit` from one of this plugin's own seats stands
//!   the player up; `/sit` from any other vehicle (a boat, a minecart, a mob) is
//!   refused without touching the ride — never ejecting a player from an existing
//!   vehicle.
//! * Right-clicking the top face of a bottom stair, bottom slab or carpet with
//!   an empty main hand, while not sneaking, sits on it (`blocks::click_seat_height`).
//!   The cell above must be air. The click is cancelled, and so is the off-hand
//!   click the client sends right after an empty main-hand click (it would
//!   place the off-hand block). `/gsit toggle` turns click-sitting off and on
//!   for the player; the choice persists.
//!
//! One seat per block. A spectator does not sit, and neither does a player in a
//! blacklisted world.
//!
//! **Poses.** `/lay`, `/bellyflop` and `/crawl` (`poses.rs`) hold the player's
//! pose through `player.set-forced-pose`; `/sit` from a pose switches to a seat.
//!
//! **Player sit.** An empty-hand right-click on a player (not sneaking, not
//! riding) mounts the clicker on the player's head, or on top of the stack of
//! players already riding there. No seat entity: a player's passenger
//! attachment is the top of its box. Sneaking gets off (the engine's dismount).
//! `/gsit playertoggle` opts a player out of both sides, persisted.
//!
//! **Getting up.** The engine dismounts a sneaking player (`passengers.rs`
//! `tick_riders`) without an event the plugin can see and leaves the vehicle
//! behind, so while any seat exists a 5-tick sweep removes seats whose rider is
//! gone, and stands the rider up when the block under the seat is gone
//! (broken, exploded, pistoned or replaced by a liquid).
//! Seats are keyed by the player's UUID (what `player-quit` carries); a quit
//! drops them too. The player is never re-centred by this plugin: mounting
//! moves them, and the dismount puts them at the vanilla exit spot.

mod bindings;
mod blocks;
mod config;
mod poses;

use std::collections::BTreeSet;

use parking_lot::Mutex;

use bindings::beichenmc::plugin::commands::{CommandSender, SenderKind};
use bindings::beichenmc::plugin::events::{self, BlockFace, EntityRef, Event, EventKind, Hand, InteractAction};
use bindings::beichenmc::plugin::types::{BlockPos, ChatTarget, GameMode, PlayerInfo, Priority, Vec3};
use bindings::beichenmc::plugin::{entity, inventory, log, player, scheduler, server, storage, world};
use bindings::Guest;
use beichen_plugin_fmt::legacy_to_json;

use config::Config;

/// How often the seat sweep runs while at least one seat exists.
const SWEEP_TICKS: u32 = 5;

/// Storage key of the players who turned click-sitting off: one lowercase UUID per line.
const SIT_OFF_KEY: &str = "sit-toggle-off";
/// Storage key of the players who turned player sitting off, the same way.
const PLAYER_SIT_OFF_KEY: &str = "player-sit-toggle-off";

/// How many riders a player stack is followed up through to find its top.
const MAX_STACK: usize = 16;

const SAT: &str = "&aTe has sentado.";
const GOT_UP: &str = "&eTe has levantado.";
const CANT_SIT: &str = "&cNo puedes sentarte aquí.";
const OCCUPIED: &str = "&cAlguien ya está sentado aquí.";
const WORLD_BLOCKED: &str = "&cNo puedes sentarte en este mundo.";
const COMMAND_BLOCKED: &str = "&cNo puedes usar este comando mientras estás sentado.";
const PLAYERS_ONLY: &str = "&cSolo los jugadores pueden sentarse.";
const NO_PERMISSION: &str = "&cNo tienes permiso para hacer esto.";
const CANT_POSE: &str = "&cNo puedes hacer esto ahora.";

/// A seat this plugin spawned.
#[derive(Clone)]
struct Seat {
    /// The rider's UUID, lowercase.
    player: String,
    /// The marker armor stand.
    eid: i32,
    world: String,
    /// The block the seat rests on (get-up-break).
    block: BlockPos,
}

struct State {
    config: Config,
    seats: Vec<Seat>,
    /// The sweep timer's task id; set exactly while `seats` is non-empty.
    sweep: Option<u32>,
    /// Players seated by a main-hand click since the last sweep: their off-hand
    /// click of the same right-click is cancelled too.
    just_clicked: Vec<String>,
    /// Players who turned click-sitting off (`/gsit toggle`), lowercase UUIDs.
    sit_off: BTreeSet<String>,
    /// Players who neither sit on players nor get sat on (`/gsit playertoggle`).
    player_sit_off: BTreeSet<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Run `f` on the plugin state. The lock is never held across a host call that
/// could re-enter the guest: callers copy what they need out and act after.
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock();
    let state = guard.get_or_insert_with(|| State {
        config: Config::default(),
        seats: Vec::new(),
        sweep: None,
        just_clicked: Vec::new(),
        sit_off: BTreeSet::new(),
        player_sit_off: BTreeSet::new(),
    });
    f(state)
}

fn tell(player: &str, legacy: &str) {
    server::send_chat(&ChatTarget::Player(player.to_string()), &legacy_to_json(legacy));
}

/// Permission verdict with explicit-deny precedence: an explicit `false`
/// from the permission backend wins over grants, defaults and OP.
fn perm_granted(player: &str, node: &str) -> bool {
    granted(player::explicit_permission(player, node), player::has_permission(player, node))
}

/// Pure explicit-deny precedence over a tri-state verdict + boolean answer.
fn granted(explicit: Option<bool>, has: bool) -> bool {
    explicit != Some(false) && has
}

fn reply(sender: &CommandSender, legacy: &str) {
    let target = match sender.kind {
        SenderKind::Console => ChatTarget::Console,
        SenderKind::Player => ChatTarget::Player(sender.player.clone().unwrap_or_else(|| sender.name.clone())),
    };
    server::send_chat(&target, &legacy_to_json(legacy));
}

fn load_config() -> Config {
    match storage::read_config(config::FILE) {
        Some(text) => Config::from_yaml(&text).unwrap_or_else(|e| {
            log::log(log::Level::Warn, &format!("sit: {} unreadable ({e}), using the defaults", config::FILE));
            Config::default()
        }),
        None => Config::default(),
    }
}

fn load_set(key: &str) -> BTreeSet<String> {
    storage::get(key)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_ascii_lowercase).collect())
        .unwrap_or_default()
}

fn save_set(key: &str, set: &BTreeSet<String>) {
    let text: Vec<&str> = set.iter().map(String::as_str).collect();
    storage::set(key, text.join("\n").as_bytes());
}

/// Flip `uuid` in one of the two toggle sets and persist it; returns whether
/// the player is now in the set (the feature is off for them).
fn flip(uuid: &str, key: &str, set: impl FnOnce(&mut State) -> &mut BTreeSet<String>) -> bool {
    let uuid = uuid.to_ascii_lowercase();
    let (now_off, snapshot) = with_state(|s| {
        let set = set(s);
        let now_off = if set.remove(&uuid) {
            false
        } else {
            set.insert(uuid);
            true
        };
        (now_off, set.clone())
    });
    save_set(key, &snapshot);
    now_off
}

/// Whether lifecycle listeners (`PlayerDeath`, `DimensionChange`, `GameModeChange`) need to be
/// enabled: required whenever at least one seat OR one pose is active so armor-stand seats and
/// poses are cleaned up immediately.
pub(crate) fn lifecycle_listening(any_seats: bool, any_posed: bool) -> bool {
    any_seats || any_posed
}

/// Coordinate listeners shared between seats and poses (`EntityDamage`, `GameModeChange`,
/// `PlayerDeath`, `DimensionChange`) so an idle server never pays for guest calls.
pub(crate) fn sync_shared_listeners() {
    let (any_seats, get_up_damage) = with_state(|s| (!s.seats.is_empty(), s.config.sit.get_up_damage));
    let any_poses = poses::any_active();
    let any_frozen = poses::any_frozen();
    let lifecycle = lifecycle_listening(any_seats, any_poses);
    events::set_listening(EventKind::EntityDamage, any_frozen || (any_seats && get_up_damage));
    events::set_listening(EventKind::GameModeChange, lifecycle);
    events::set_listening(EventKind::PlayerDeath, lifecycle);
    events::set_listening(EventKind::DimensionChange, lifecycle);
}

/// Start the sweep timer while seats exist, stop it when none are left, and keep shared
/// seat/pose listeners synchronized.
fn sync_sweep() {
    let (start, stop) = with_state(|s| match (s.seats.is_empty(), s.sweep) {
        (false, None) => (true, None),
        (true, Some(task)) => {
            s.sweep = None;
            // No seat left: no click of this right-click is still on its way to be paired.
            s.just_clicked.clear();
            (false, Some(task))
        }
        _ => (false, None),
    });
    if let Some(task) = stop {
        scheduler::cancel_task(task);
    }
    if start {
        let task = scheduler::run_task_timer(SWEEP_TICKS, SWEEP_TICKS);
        with_state(|s| s.sweep = Some(task));
    }
    sync_shared_listeners();
}

/// Partition `player`'s seats out of `seats` (case-insensitive UUID match), returning the removed
/// seats while preserving every other player's seats.
fn drain_seats_of(seats: &mut Vec<Seat>, player: &str) -> Vec<Seat> {
    let key = player.to_ascii_lowercase();
    let (mine, rest): (Vec<Seat>, Vec<Seat>) = seats.drain(..).partition(|seat| seat.player == key);
    *seats = rest;
    mine
}

/// Pop this player's seats.
fn take_seats_of(player: &str) -> Vec<Seat> {
    with_state(|s| drain_seats_of(&mut s.seats, player))
}

fn remove_seats_of(player: &str) {
    for seat in take_seats_of(player) {
        entity::remove(seat.eid);
    }
    sync_sweep();
}

/// Dismount and remove all seats belonging to `player`.
fn stand_up_player(player: &str) -> bool {
    let mine = take_seats_of(player);
    let had = !mine.is_empty();
    for seat in &mine {
        stand_up(seat);
    }
    if had {
        sync_sweep();
    }
    had
}

fn is_seat_of(player: &str, eid: i32) -> bool {
    let key = player.to_ascii_lowercase();
    with_state(|s| s.seats.iter().any(|seat| seat.player == key && seat.eid == eid))
}

fn is_seated(player: &str) -> bool {
    let key = player.to_ascii_lowercase();
    with_state(|s| s.seats.iter().any(|seat| seat.player == key))
}

fn same_block(a: BlockPos, b: BlockPos) -> bool {
    (a.x, a.y, a.z) == (b.x, b.y, b.z)
}

fn occupied(world: &str, block: BlockPos) -> bool {
    with_state(|s| s.seats.iter().any(|seat| seat.world == world && same_block(seat.block, block)))
}

/// Why a seat could not be made.
enum Refusal {
    Occupied,
    Failed,
}

/// Spawn a seat with its sitting surface at `at`, resting on `block`, and mount
/// the player on it. Any older seat of the player is stale once they ride the
/// new one and is removed.
fn seat(info: &PlayerInfo, at: Vec3, block: BlockPos) -> Result<(), Refusal> {
    if occupied(&info.world, block) {
        return Err(Refusal::Occupied);
    }
    let Some(stand) = entity::summon(&info.world, "minecraft:armor_stand", at) else {
        return Err(Refusal::Failed);
    };
    if !entity::mount(info.eid, stand) {
        // The host refused the mount: drop the fresh seat, change nothing else.
        entity::remove(stand);
        return Err(Refusal::Failed);
    }
    remove_seats_of(&info.uuid);
    with_state(|s| {
        s.seats.push(Seat {
            player: info.uuid.to_ascii_lowercase(),
            eid: stand,
            world: info.world.clone(),
            block,
        })
    });
    sync_sweep();
    Ok(())
}

/// Stand the rider of `seat` up (if it still has one) and remove the seat.
fn stand_up(seat: &Seat) {
    if let Some(info) = entity::get_entity_info(seat.eid) {
        for rider in info.passengers {
            entity::dismount(rider);
        }
    }
    entity::remove(seat.eid);
}

/// Drop every seat nobody sits on any more (a sneak-dismount leaves the armor
/// stand behind), forget seats whose entity is already gone, and stand up the
/// riders whose block is gone (get-up-break).
fn sweep() {
    let (seats, get_up_break): (Vec<Seat>, bool) = with_state(|s| {
        s.just_clicked.clear();
        (s.seats.clone(), s.config.sit.get_up_break)
    });
    let mut gone: Vec<i32> = Vec::new();
    for seat in &seats {
        match entity::get_entity_info(seat.eid) {
            None => gone.push(seat.eid),
            Some(info) if info.passengers.is_empty() => {
                entity::remove(seat.eid);
                gone.push(seat.eid);
            }
            Some(_) => {
                if get_up_break && blocks::no_floor(&world::get_block(&seat.world, seat.block)) {
                    stand_up(seat);
                    gone.push(seat.eid);
                }
            }
        }
    }
    if !gone.is_empty() {
        with_state(|s| s.seats.retain(|seat| !gone.contains(&seat.eid)));
    }
    sync_sweep();
}

/// `/sit`.
fn sit_command(sender: &CommandSender) {
    if let SenderKind::Console = sender.kind {
        // Sitting is player-only: hint the console, touch nothing.
        return reply(sender, PLAYERS_ONLY);
    }
    let Some(info) = server::get_player_info(sender.player.as_deref().unwrap_or(&sender.name)) else {
        return reply(sender, "&cJugador no encontrado.");
    };
    // Already riding: our own seat toggles off; any other vehicle is left alone.
    if let Some(vehicle) = entity::get_entity_info(info.eid).and_then(|e| e.vehicle) {
        if is_seat_of(&info.uuid, vehicle) {
            entity::dismount(info.eid);
            remove_seats_of(&info.uuid);
            reply(sender, GOT_UP);
        } else {
            reply(sender, CANT_SIT);
        }
        return;
    }
    if !perm_granted(&info.uuid, "gsit.sit") {
        return reply(sender, NO_PERMISSION);
    }
    if info.game_mode == "spectator" {
        return reply(sender, CANT_SIT);
    }
    if with_state(|s| s.config.world_blocked(&info.world)) {
        return reply(sender, WORLD_BLOCKED);
    }
    // From a pose straight to a seat.
    poses::end(&info.uuid);
    let block = BlockPos { x: info.x.floor() as i32, y: blocks::support_y(info.y), z: info.z.floor() as i32 };
    if blocks::no_floor(&world::get_block(&info.world, block)) {
        return reply(sender, CANT_SIT);
    }
    let at = Vec3 { x: f64::from(block.x) + 0.5, y: info.y, z: f64::from(block.z) + 0.5 };
    match seat(&info, at, block) {
        Ok(()) => reply(sender, SAT),
        Err(Refusal::Occupied) => reply(sender, OCCUPIED),
        Err(Refusal::Failed) => reply(sender, CANT_SIT),
    }
}

fn within_max_distance(px: f64, py: f64, pz: f64, pos: BlockPos, max_distance: f64) -> bool {
    if max_distance <= 0.0 {
        return true;
    }
    let dx = px - (f64::from(pos.x) + 0.5);
    let dy = py - (f64::from(pos.y) + 0.5);
    let dz = pz - (f64::from(pos.z) + 0.5);
    (dx * dx + dy * dy + dz * dz) <= max_distance * max_distance
}

/// A right-click on a block. Returns whether the click is cancelled.
fn on_click(player: &str, pos: BlockPos, face: Option<BlockFace>, hand: Option<Hand>, item: Option<&[u8]>) -> bool {
    let key = player.to_ascii_lowercase();
    if hand == Some(Hand::OffHand) {
        // Consume the off-hand half of a click that just sat the player.
        return with_state(|s| {
            if let Some(idx) = s.just_clicked.iter().position(|p| p == &key) {
                s.just_clicked.swap_remove(idx);
                true
            } else {
                false
            }
        });
    }
    let (enabled, empty_only, max_distance, toggled_off) = with_state(|s| {
        (
            s.config.sit.block_sit,
            s.config.sit.empty_hand_only,
            s.config.sit.max_distance,
            s.sit_off.contains(&key),
        )
    });
    if !enabled || toggled_off || face != Some(BlockFace::Up) || !perm_granted(player, "gsit.click") {
        return false;
    }
    if empty_only && item.is_some_and(|stack| !stack.is_empty()) {
        return false;
    }
    let Some(info) = server::get_player_info(player) else { return false };
    if info.game_mode == "spectator" || with_state(|s| s.config.world_blocked(&info.world)) {
        return false;
    }
    if !within_max_distance(info.x, info.y, info.z, pos, max_distance) {
        return false;
    }
    let Some(height) = blocks::click_seat_height(&world::get_block(&info.world, pos)) else {
        return false;
    };
    // Sneak-clicking keeps its vanilla meaning (place against the block).
    if player::is_sneaking(player) {
        return false;
    }
    if entity::get_entity_info(info.eid).is_some_and(|e| e.vehicle.is_some()) {
        return false;
    }
    let above = BlockPos { x: pos.x, y: pos.y + 1, z: pos.z };
    if !blocks::is_air(&world::get_block(&info.world, above)) {
        return false;
    }
    let at = Vec3 { x: f64::from(pos.x) + 0.5, y: f64::from(pos.y) + height, z: f64::from(pos.z) + 0.5 };
    match seat(&info, at, pos) {
        Ok(()) => {
            with_state(|s| s.just_clicked.push(key));
            true
        }
        Err(Refusal::Occupied) => {
            tell(player, OCCUPIED);
            true
        }
        Err(Refusal::Failed) => false,
    }
}

/// `/lay`, `/bellyflop` and `/crawl`: start the pose, or end it when the
/// player is already in it.
fn pose_command(sender: &CommandSender, kind: poses::Kind) {
    let Some(uuid) = sender.player.clone().filter(|_| matches!(sender.kind, SenderKind::Player)) else {
        return reply(sender, PLAYERS_ONLY);
    };
    if poses::kind_of(&uuid) == Some(kind) {
        poses::end(&uuid);
        return reply(sender, GOT_UP);
    }
    if !perm_granted(&uuid, kind.permission()) {
        return reply(sender, NO_PERMISSION);
    }
    let Some(info) = poses::online(&uuid) else {
        return reply(sender, "&cJugador no encontrado.");
    };
    if info.game_mode == "spectator" || entity::get_entity_info(info.eid).is_some_and(|e| e.vehicle.is_some()) {
        return reply(sender, CANT_POSE);
    }
    if with_state(|s| s.config.world_blocked(&info.world)) {
        return reply(sender, WORLD_BLOCKED);
    }
    match poses::start(&info, kind) {
        Ok(started) => reply(sender, started),
        Err(poses::Refusal::NoFloor) => reply(sender, CANT_SIT),
        Err(poses::Refusal::Failed) => reply(sender, CANT_POSE),
    }
}

/// Player-sit: a main-hand, empty-hand right-click on a player sits on
/// their head, on top of whoever already rides there (players stack). Returns
/// whether the click is consumed.
fn on_player_click(clicker: &str, target: i32) -> bool {
    let key = clicker.to_ascii_lowercase();
    let (enabled, clicker_off) = with_state(|s| (s.config.player_sit.enabled, s.player_sit_off.contains(&key)));
    if !enabled || clicker_off || !perm_granted(clicker, "gsit.player") {
        return false;
    }
    let Some(target_info) = entity::get_entity_info(target) else { return false };
    if target_info.kind != "minecraft:player"
        || with_state(|s| s.player_sit_off.contains(&target_info.uuid.to_ascii_lowercase()))
    {
        return false;
    }
    let Some(info) = server::get_player_info(clicker) else { return false };
    if info.eid == target || info.game_mode == "spectator" || with_state(|s| s.config.world_blocked(&info.world)) {
        return false;
    }
    if inventory::held_item(clicker).is_some_and(|stack| !stack.is_empty()) || player::is_sneaking(clicker) {
        return false;
    }
    if entity::get_entity_info(info.eid).is_some_and(|e| e.vehicle.is_some()) {
        return false;
    }
    // The top of the target's stack; the clicker is not in it (they ride nothing).
    let mut top = target;
    let mut passengers = target_info.passengers;
    for _ in 0..MAX_STACK {
        let Some(&next) = passengers.first() else { break };
        top = next;
        passengers = entity::get_entity_info(next).map(|e| e.passengers).unwrap_or_default();
    }
    if !passengers.is_empty() {
        return false;
    }
    entity::mount(info.eid, top)
}

/// Whether the player rides another player.
fn rides_a_player(player: &str) -> bool {
    server::get_player_info(player)
        .and_then(|info| entity::get_entity_info(info.eid))
        .and_then(|e| e.vehicle)
        .and_then(entity::get_entity_info)
        .is_some_and(|v| v.kind == "minecraft:player")
}

/// `/gsit toggle`, `/gsit playertoggle` and `/gsit reload`.
fn gsit_command(sender: &CommandSender, args: &[String]) {
    match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
        Some("toggle") => {
            let Some(uuid) = sender.player.clone().filter(|_| matches!(sender.kind, SenderKind::Player)) else {
                return reply(sender, PLAYERS_ONLY);
            };
            if !perm_granted(&uuid, "gsit.toggle") {
                return reply(sender, NO_PERMISSION);
            }
            let now_off = flip(&uuid, SIT_OFF_KEY, |s| &mut s.sit_off);
            reply(
                sender,
                if now_off {
                    "&eYa no te sentarás en bloques al hacer clic."
                } else {
                    "&aAhora puedes sentarte en bloques al hacer clic."
                },
            );
        }
        Some("playertoggle") => {
            let Some(uuid) = sender.player.clone().filter(|_| matches!(sender.kind, SenderKind::Player)) else {
                return reply(sender, PLAYERS_ONLY);
            };
            if !perm_granted(&uuid, "gsit.toggle") {
                return reply(sender, NO_PERMISSION);
            }
            let now_off = flip(&uuid, PLAYER_SIT_OFF_KEY, |s| &mut s.player_sit_off);
            reply(
                sender,
                if now_off {
                    "&eYa no te sentarás sobre jugadores ni se sentarán sobre ti."
                } else {
                    "&aAhora puedes sentarte sobre jugadores y ellos sobre ti."
                },
            );
        }
        Some("reload") => {
            let allowed = match sender.kind {
                SenderKind::Console => true,
                SenderKind::Player => sender.player.as_deref().is_some_and(|p| perm_granted(p, "gsit.reload")),
            };
            if !allowed {
                return reply(sender, NO_PERMISSION);
            }
            let config = load_config();
            with_state(|s| s.config = config);
            sync_shared_listeners();
            reply(sender, "&aConfiguración recargada.");
        }
        _ => reply(sender, "&eUso: /gsit <toggle|playertoggle|reload>"),
    }
}

struct Sit;

impl Guest for Sit {
    fn on_enable() {
        events::register(EventKind::PlayerQuit, Priority::Normal, false);
        // Ignore cancelled: a click another listener (a region guard) refused does not sit.
        events::register(EventKind::PlayerInteract, Priority::Normal, true);
        events::register(EventKind::PlayerCommandPreprocess, Priority::Normal, true);
        events::register(EventKind::EntityInteract, Priority::Normal, true);
        // The poses: join cleanup, the end triggers and the crawl barrier's move handler
        // (each muted while no pose needs it, `poses::sync_listeners`).
        events::register(EventKind::PlayerJoin, Priority::Normal, false);
        events::register(EventKind::Sneak, Priority::Monitor, false);
        events::register(EventKind::EntityDamage, Priority::Monitor, true);
        events::register(EventKind::PlayerDeath, Priority::Monitor, false);
        events::register(EventKind::DimensionChange, Priority::Monitor, false);
        events::register(EventKind::PlayerTeleport, Priority::Monitor, true);
        events::register(EventKind::PlayerMove, Priority::Monitor, true);
        events::register(EventKind::GameModeChange, Priority::Monitor, false);
        poses::init_listeners();
        let config = load_config();
        let sit_off = load_set(SIT_OFF_KEY);
        let player_sit_off = load_set(PLAYER_SIT_OFF_KEY);
        with_state(|s| {
            s.config = config;
            s.sit_off = sit_off;
            s.player_sit_off = player_sit_off;
        });
        log::log(log::Level::Info, "sit loaded: /sit, click-sit on stairs, slabs and carpets, player sit, /lay, /bellyflop, /crawl, /gsit");
    }

    fn on_disable() {
        poses::end_all();
        let seats: Vec<Seat> = with_state(|s| std::mem::take(&mut s.seats));
        for seat in &seats {
            stand_up(seat);
        }
    }

    fn on_event(_handler: u32, event: Event) -> Event {
        match event {
            Event::PlayerQuit(quit) => {
                remove_seats_of(&quit.player);
                poses::end(&quit.player);
                Event::PlayerQuit(quit)
            }
            Event::PlayerJoin(join) => {
                poses::on_join(&join.player);
                Event::PlayerJoin(join)
            }
            Event::Sneak(sneak) => {
                if sneak.sneaking && poses::end(&sneak.player).is_some() {
                    tell(&sneak.player, GOT_UP);
                }
                Event::Sneak(sneak)
            }
            Event::EntityDamage(damage) => {
                if let EntityRef::Player(victim) = &damage.victim {
                    poses::on_damage(victim);
                    if with_state(|s| s.config.sit.get_up_damage) {
                        stand_up_player(victim);
                    }
                }
                Event::EntityDamage(damage)
            }
            Event::GameModeChange(gm) => {
                if matches!(gm.mode, GameMode::Spectator) {
                    stand_up_player(&gm.player);
                    poses::end(&gm.player);
                }
                Event::GameModeChange(gm)
            }
            Event::PlayerDeath(death) => {
                remove_seats_of(&death.player);
                poses::end(&death.player);
                Event::PlayerDeath(death)
            }
            Event::DimensionChange(change) => {
                remove_seats_of(&change.player);
                poses::end(&change.player);
                Event::DimensionChange(change)
            }
            Event::PlayerTeleport(tp) => {
                poses::end(&tp.player);
                Event::PlayerTeleport(tp)
            }
            Event::PlayerMove(mv) => {
                poses::on_move(&mv.player, mv.to.x, mv.to.y, mv.to.z);
                Event::PlayerMove(mv)
            }
            Event::PlayerInteract(mut click) => {
                if matches!(click.action, InteractAction::RightClickBlock)
                    && let Some(pos) = click.pos
                    && on_click(&click.player, pos, click.face, click.hand, click.item.as_deref())
                {
                    click.cancelled = true;
                }
                Event::PlayerInteract(click)
            }
            Event::PlayerCommandPreprocess(mut cmd) => {
                if let Some(p) = cmd.player.as_deref()
                    && with_state(|s| s.config.command_blocked(&cmd.name))
                    && (is_seated(p) || poses::kind_of(p).is_some() || rides_a_player(p))
                {
                    tell(p, COMMAND_BLOCKED);
                    cmd.cancelled = true;
                }
                Event::PlayerCommandPreprocess(cmd)
            }
            Event::EntityInteract(mut click) => {
                if matches!(click.hand, Hand::MainHand) && on_player_click(&click.player, click.entity) {
                    click.cancelled = true;
                }
                Event::EntityInteract(click)
            }
            other => other,
        }
    }

    fn on_command(sender: CommandSender, name: String, args: Vec<String>) -> bool {
        match name.to_ascii_lowercase().as_str() {
            "sit" => sit_command(&sender),
            "gsit" => gsit_command(&sender, &args),
            other => match poses::Kind::command(other) {
                Some(kind) => pose_command(&sender, kind),
                None => return false,
            },
        }
        true
    }

    fn on_tab_complete(sender: CommandSender, label: String, args: Vec<String>) -> Vec<String> {
        if !label.eq_ignore_ascii_case("gsit") || args.len() > 1 {
            return Vec::new();
        }
        let typed = args.first().map(|a| a.to_ascii_lowercase()).unwrap_or_default();
        let can_reload = match sender.kind {
            SenderKind::Console => true,
            SenderKind::Player => sender.player.as_deref().is_some_and(|p| perm_granted(p, "gsit.reload")),
        };
        let can_toggle = match sender.kind {
            SenderKind::Console => true,
            SenderKind::Player => sender.player.as_deref().is_some_and(|p| perm_granted(p, "gsit.toggle")),
        };
        ["toggle", "playertoggle", "reload"]
            .into_iter()
            .filter(|sub| *sub != "reload" || can_reload)
            .filter(|sub| (*sub != "toggle" && *sub != "playertoggle") || can_toggle)
            .filter(|sub| sub.starts_with(&typed))
            .map(String::from)
            .collect()
    }

    fn on_task(_task: u32) {
        sweep();
    }
}

bindings::export!(Sit with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_deny_wins_over_grants_and_op_defaults() {
        assert!(!granted(Some(false), true));
        assert!(!granted(Some(false), false));
        assert!(granted(Some(true), true));
        assert!(granted(None, true));
        assert!(!granted(None, false));
    }

    #[test]
    fn death_and_dimension_change_clear_player_seats_and_keep_listeners_active_while_seated() {
        let mut seats = vec![
            Seat {
                player: "00000000-0000-0000-0000-00000000000a".into(),
                eid: 101,
                world: "minecraft:overworld".into(),
                block: BlockPos { x: 1, y: 64, z: 2 },
            },
            Seat {
                player: "00000000-0000-0000-0000-00000000000b".into(),
                eid: 202,
                world: "minecraft:overworld".into(),
                block: BlockPos { x: 5, y: 64, z: 6 },
            },
        ];

        // While seated with zero poses active, PlayerDeath and DimensionChange must remain enabled.
        assert!(lifecycle_listening(true, false));
        assert!(lifecycle_listening(false, true));
        assert!(!lifecycle_listening(false, false));

        // PlayerDeath clears player A's seat immediately (case-insensitive UUID), leaving player B seated.
        let removed_on_death = drain_seats_of(&mut seats, "00000000-0000-0000-0000-00000000000A");
        assert_eq!(removed_on_death.len(), 1);
        assert_eq!(removed_on_death[0].eid, 101);
        assert_eq!(seats.len(), 1);
        assert_eq!(seats[0].eid, 202);

        // DimensionChange clears player B's seat immediately.
        let removed_on_dim = drain_seats_of(&mut seats, "00000000-0000-0000-0000-00000000000b");
        assert_eq!(removed_on_dim.len(), 1);
        assert_eq!(removed_on_dim[0].eid, 202);
        assert!(seats.is_empty());
    }

    #[test]
    fn max_distance_zero_is_unlimited_and_positive_enforces_radius() {
        let block = BlockPos { x: 10, y: 64, z: 10 };
        assert!(within_max_distance(100.0, 64.0, 100.0, block, 0.0));
        assert!(within_max_distance(10.5, 64.5, 13.5, block, 3.0));
        assert!(!within_max_distance(10.5, 64.5, 13.6, block, 3.0));
    }
}
