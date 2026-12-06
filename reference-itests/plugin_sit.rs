//! `sit` guest (`sit.wasm`): `/sit` and click-sit seat the player on a marker armor stand.
//!
//! R6-78: the seat must go with its rider (the engine's sneak-dismount leaves the stand behind, and
//! the quit cleanup used to look the player's UUID up in a name map), and `/sit` from another
//! vehicle must neither eject the rider nor spawn a seat.
//!
//! The guest is staged from `BEICHEN_PLUGIN_WASM_DIR`; the tests skip when it is not built and
//! `BEICHEN_REQUIRE_PLUGIN_WASM=1` turns that into a failure.

use std::path::{Path, PathBuf};

use beichen_server::gameplay::passengers;
use beichen_testkit::{FakeClient, TestServer};
use mc_data::math::BlockPos;

const WHO: &str = "Sitter";
const STAND: &str = "minecraft:armor_stand";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/profiles")
}

/// Boot the `test-sit` fixture with one player standing on the platform. `None` when the guest is
/// not built.
fn boot() -> Option<(TestServer, FakeClient)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let built = ["release", "debug"]
        .into_iter()
        .any(|p| beichen_testkit::plugin_wasm_dir(&root).join(p).join("sit.wasm").is_file());
    if !built {
        assert!(
            std::env::var("BEICHEN_REQUIRE_PLUGIN_WASM").is_err(),
            "the sit guest is not built and BEICHEN_REQUIRE_PLUGIN_WASM is set: \
             (cd plugins && cargo build --release -p sit --target wasm32-wasip2)"
        );
        eprintln!("skipping: sit.wasm absent");
        return None;
    }
    let mut srv = TestServer::with_profile_dir("test-sit", fixtures_dir()).expect("boot the sit fixture");
    beichen_server::plugins::install(&mut srv.server);
    srv.setup_platform();
    let mut client = FakeClient::connect(&mut srv, WHO);
    client.sync(&mut srv, 5);
    srv.tp(WHO, 0.5, 201.0, 0.5);
    client.sync(&mut srv, 5);
    Some((srv, client))
}

fn said(c: &FakeClient, needle: &str) -> bool {
    c.chat.iter().any(|(_, message)| message.contains(needle))
}

fn vehicle_of(srv: &TestServer) -> Option<i32> {
    srv.player(WHO).vehicle
}

/// `/sit` puts the player on exactly one stand.
fn sit(srv: &mut TestServer, c: &mut FakeClient) -> i32 {
    c.command(srv, "sit");
    let stands = srv.eids_of(STAND);
    assert_eq!(stands.len(), 1, "one seat after /sit: {stands:?}, chat {:?}", c.chat);
    assert_eq!(vehicle_of(srv), Some(stands[0]), "the player rides the seat");
    assert!(said(c, "Te has sentado"), "confirmation: {:?}", c.chat);
    stands[0]
}

/// A sneak-dismount leaves the stand in the world until the plugin sweeps it.
#[test]
fn sneak_dismount_removes_the_seat() {
    let Some((mut srv, mut c)) = boot() else { return };
    sit(&mut srv, &mut c);

    c.input_move(&mut srv, false, false, false, false, false, true, false);
    c.input_move(&mut srv, false, false, false, false, false, false, false);
    assert_eq!(vehicle_of(&srv), None, "sneaking gets the rider off");
    srv.tick_n(20);
    assert!(srv.eids_of(STAND).is_empty(), "the abandoned seat is removed: {:?}", srv.eids_of(STAND));

    // The next /sit works from scratch and leaves one seat again, once the rider's 60-tick
    // boarding cooldown after leaving a vehicle is over (`Entity.removePassenger` sets it,
    // `Entity`; `canRide`, `Entity`). The dismount moves the player, so
    // put them back on the platform first.
    srv.tick_n(60);
    srv.tp(WHO, 0.5, 201.0, 0.5);
    c.sync(&mut srv, 5);
    sit(&mut srv, &mut c);
}

/// `/sit` while seated stands the player up and removes the seat.
#[test]
fn sit_again_toggles_off() {
    let Some((mut srv, mut c)) = boot() else { return };
    sit(&mut srv, &mut c);
    c.command(&mut srv, "sit");
    assert_eq!(vehicle_of(&srv), None, "the toggle dismounts");
    assert!(srv.eids_of(STAND).is_empty(), "and removes the seat");
    assert!(said(&c, "Te has levantado"), "{:?}", c.chat);
}

/// `/sit` from a boat is refused: the player stays in the boat and no stand is left behind.
#[test]
fn sit_from_another_vehicle_does_not_eject() {
    let Some((mut srv, mut c)) = boot() else { return };
    let boat = srv.summon_plain("minecraft:oak_boat", 0.5, 201.0, 0.5);
    let player = srv.eid(WHO);
    assert!(passengers::mount(&mut srv.server, player, boat), "the player boards the boat");
    srv.tick_n(2);
    assert_eq!(vehicle_of(&srv), Some(boat));

    c.command(&mut srv, "sit");
    srv.tick_n(10);
    assert_eq!(vehicle_of(&srv), Some(boat), "the ride is untouched");
    assert!(srv.eids_of(STAND).is_empty(), "no seat is spawned");
    assert!(said(&c, "No puedes sentarte"), "the refusal is spoken: {:?}", c.chat);
}

/// Quitting right after a sneak-dismount leaves no stand behind. The player no longer rides, so the
/// host's quit unload (`unload_quitter_entities`) does not take the seat: only the plugin's own
/// `player-quit` cleanup (keyed by the UUID the event carries) or its sweep can. Whichever runs
/// first, the seat must be gone; the old name-keyed lookup never matched the UUID.
#[test]
fn quit_after_sneak_dismount_leaves_no_seat() {
    let Some((mut srv, mut c)) = boot() else { return };
    sit(&mut srv, &mut c);
    c.input_move(&mut srv, false, false, false, false, false, true, false);
    c.input_move(&mut srv, false, false, false, false, false, false, false);
    assert_eq!(vehicle_of(&srv), None, "sneaking gets the rider off");
    c.quit(&mut srv);
    // The socket EOF reaches the tick thread asynchronously: wait for the roster entry to go.
    srv.tick_until("the quitter is removed", 600, |s| s.find_player(WHO).is_none());
    srv.tick_n(20);
    assert!(srv.eids_of(STAND).is_empty(), "the seat goes with its player: {:?}", srv.eids_of(STAND));
}

/// The `y` of a seat in the entity store (the physics centre: the summon height plus a constant half
/// height), compared between two seats to measure their height difference.
fn seat_y(srv: &TestServer, stand: i32) -> f64 {
    srv.server.entity_of(stand).expect("the seat exists").pos.y
}

/// The face id of `Direction.UP` in `ServerboundUseItemOnPacket`.
const UP: u8 = 1;
/// A stair east of the platform spawn, inside the click reach from (0.5, 201, 0.5).
const STAIR: BlockPos = BlockPos { x: 2, y: 201, z: 0 };

fn set_block(srv: &mut TestServer, c: &mut FakeClient, pos: BlockPos, state: &str) {
    srv.cmd(&format!("setblock {} {} {} {state}", pos.x, pos.y, pos.z));
    c.sync(srv, 2);
}

/// Right-click the top of `pos` with the main hand, without walking.
fn click(srv: &mut TestServer, c: &mut FakeClient, pos: BlockPos) {
    c.place_from_here(srv, pos, UP);
    c.sync(srv, 2);
}

/// Click-sit: an empty-hand right-click on the top of a bottom stair seats the player half a
/// block above the stair's base, half a block lower than a `/sit` on the full-block platform.
#[test]
fn click_on_a_stair_sits() {
    let Some((mut srv, mut c)) = boot() else { return };
    let platform = sit(&mut srv, &mut c);
    let platform_y = seat_y(&srv, platform);
    c.command(&mut srv, "sit");
    assert_eq!(vehicle_of(&srv), None, "standing again");
    srv.tick_n(60);
    srv.tp(WHO, 0.5, 201.0, 0.5);
    c.sync(&mut srv, 5);

    set_block(&mut srv, &mut c, STAIR, "minecraft:oak_stairs[facing=east]");
    click(&mut srv, &mut c, STAIR);
    let stands = srv.eids_of(STAND);
    assert_eq!(stands.len(), 1, "one seat after the click: {stands:?}");
    assert_eq!(vehicle_of(&srv), Some(stands[0]), "the player rides it");
    let dy = seat_y(&srv, stands[0]) - platform_y;
    assert!((dy - 0.5).abs() < 1e-6, "the stair seat sits on the lower step: dy={dy}");
    let pos = srv.server.entity_of(stands[0]).unwrap().pos;
    assert!((pos.x - 2.5).abs() < 1e-6 && (pos.z - 0.5).abs() < 1e-6, "centred on the stair: {pos:?}");
    assert_eq!(srv.block_name(STAIR), "minecraft:oak_stairs", "the click placed or broke nothing");
}

/// Top-half stairs, top and double slabs and full blocks are not click seats; neither is a click with
/// an item in the hand, a click on a side face, or a stair with a block right above it.
#[test]
fn click_sit_refusals() {
    let Some((mut srv, mut c)) = boot() else { return };
    for state in ["minecraft:oak_stairs[half=top]", "minecraft:oak_slab[type=top]", "minecraft:oak_slab[type=double]", "minecraft:oak_planks"] {
        set_block(&mut srv, &mut c, STAIR, state);
        click(&mut srv, &mut c, STAIR);
        assert_eq!(vehicle_of(&srv), None, "{state} is not a seat");
    }
    set_block(&mut srv, &mut c, STAIR, "minecraft:oak_stairs");
    c.place_from_here(&mut srv, STAIR, 5);
    c.sync(&mut srv, 2);
    assert_eq!(vehicle_of(&srv), None, "a side-face click does not sit");
    let above = BlockPos { x: STAIR.x, y: STAIR.y + 1, z: STAIR.z };
    set_block(&mut srv, &mut c, above, "minecraft:stone");
    click(&mut srv, &mut c, STAIR);
    assert_eq!(vehicle_of(&srv), None, "no room above the stair");
    set_block(&mut srv, &mut c, above, "minecraft:air");
    srv.give(WHO, "minecraft:stick", 1);
    c.sync(&mut srv, 2);
    click(&mut srv, &mut c, STAIR);
    assert_eq!(vehicle_of(&srv), None, "a full hand does not sit");
    assert!(srv.eids_of(STAND).is_empty(), "no seat left behind: {:?}", srv.eids_of(STAND));
}

/// A bottom slab and a carpet are click seats too.
#[test]
fn click_on_a_slab_and_a_carpet_sits() {
    let Some((mut srv, mut c)) = boot() else { return };
    set_block(&mut srv, &mut c, STAIR, "minecraft:smooth_stone_slab");
    click(&mut srv, &mut c, STAIR);
    assert!(vehicle_of(&srv).is_some(), "seated on the slab");
    c.command(&mut srv, "sit");
    assert_eq!(vehicle_of(&srv), None);
    srv.tick_n(60);
    srv.tp(WHO, 0.5, 201.0, 0.5);
    c.sync(&mut srv, 5);
    let carpet = BlockPos { x: -2, y: 201, z: 0 };
    set_block(&mut srv, &mut c, carpet, "minecraft:red_carpet");
    click(&mut srv, &mut c, carpet);
    assert!(vehicle_of(&srv).is_some(), "seated on the carpet");
}

/// Get-up-break: breaking the block under a seat stands the rider up and removes the seat.
#[test]
fn breaking_the_block_stands_the_rider_up() {
    let Some((mut srv, mut c)) = boot() else { return };
    set_block(&mut srv, &mut c, STAIR, "minecraft:oak_stairs");
    click(&mut srv, &mut c, STAIR);
    assert!(vehicle_of(&srv).is_some(), "seated");
    set_block(&mut srv, &mut c, STAIR, "minecraft:air");
    srv.tick_n(10);
    assert_eq!(vehicle_of(&srv), None, "the rider stands up");
    assert!(srv.eids_of(STAND).is_empty(), "the seat goes: {:?}", srv.eids_of(STAND));
}

/// `/gsit toggle` turns click-sitting off for the player and back on; `/sit` keeps working.
#[test]
fn gsit_toggle_turns_click_sit_off_and_on() {
    let Some((mut srv, mut c)) = boot() else { return };
    set_block(&mut srv, &mut c, STAIR, "minecraft:oak_stairs");
    c.command(&mut srv, "gsit toggle");
    assert!(said(&c, "Ya no te sentarás"), "{:?}", c.chat);
    click(&mut srv, &mut c, STAIR);
    assert_eq!(vehicle_of(&srv), None, "toggled off");
    sit(&mut srv, &mut c);
    c.command(&mut srv, "sit");
    srv.tick_n(60);
    srv.tp(WHO, 0.5, 201.0, 0.5);
    c.sync(&mut srv, 5);
    c.command(&mut srv, "gsit toggle");
    assert!(said(&c, "Ahora puedes sentarte"), "{:?}", c.chat);
    click(&mut srv, &mut c, STAIR);
    assert!(vehicle_of(&srv).is_some(), "toggled back on");
}

/// One seat per block: a second player clicking an occupied stair is told so and stays standing.
#[test]
fn one_seat_per_block() {
    let Some((mut srv, mut c)) = boot() else { return };
    set_block(&mut srv, &mut c, STAIR, "minecraft:oak_stairs");
    click(&mut srv, &mut c, STAIR);
    assert!(vehicle_of(&srv).is_some(), "the first player sits");
    let mut other = FakeClient::connect(&mut srv, "Other");
    other.sync(&mut srv, 5);
    srv.tp("Other", 3.5, 201.0, 1.5);
    other.sync(&mut srv, 5);
    other.place_from_here(&mut srv, STAIR, UP);
    other.sync(&mut srv, 2);
    assert_eq!(srv.player("Other").vehicle, None, "the second player stays standing");
    assert!(said(&other, "Alguien ya está sentado"), "{:?}", other.chat);
    assert_eq!(srv.eids_of(STAND).len(), 1, "still one seat");
}

/// `/sit` on a bottom slab sits on the slab (half a block above its base), not inside it.
#[test]
fn sit_command_on_a_slab_sits_on_top() {
    let Some((mut srv, mut c)) = boot() else { return };
    let platform = sit(&mut srv, &mut c);
    let platform_y = seat_y(&srv, platform);
    c.command(&mut srv, "sit");
    srv.tick_n(60);
    let slab = BlockPos { x: 0, y: 201, z: 0 };
    set_block(&mut srv, &mut c, slab, "minecraft:smooth_stone_slab");
    srv.tp(WHO, 0.5, 201.5, 0.5);
    c.sync(&mut srv, 5);
    c.chat.clear();
    let stand = sit(&mut srv, &mut c);
    let dy = seat_y(&srv, stand) - platform_y;
    assert!((dy - 0.5).abs() < 1e-6, "the slab seat is half a block up: dy={dy}");
}

/// Command blacklist: `/skin` and `/nick` are refused while seated, and pass through standing.
#[test]
fn blacklisted_commands_are_refused_while_seated() {
    let Some((mut srv, mut c)) = boot() else { return };
    c.command(&mut srv, "skin set Notch");
    assert!(!said(&c, "mientras estás sentado"), "standing: not refused by sit: {:?}", c.chat);
    sit(&mut srv, &mut c);
    c.command(&mut srv, "skin set Notch");
    assert!(said(&c, "mientras estás sentado"), "seated: refused: {:?}", c.chat);
    c.chat.clear();
    c.command(&mut srv, "nick Someone");
    assert!(said(&c, "mientras estás sentado"), "{:?}", c.chat);
}

/// A second player beside the first, both on the platform.
fn join(srv: &mut TestServer, name: &str, x: f64) -> FakeClient {
    let mut c = FakeClient::connect(srv, name);
    c.sync(srv, 5);
    srv.tp(name, x, 201.0, 0.5);
    c.sync(srv, 5);
    c
}

/// PlayerSit: an empty-hand right-click on a player rides their head, and a third player
/// clicking the bottom one lands on top of the stack.
#[test]
fn click_on_a_player_sits_on_their_head_and_stacks() {
    let Some((mut srv, mut c)) = boot() else { return };
    let mut base = join(&mut srv, "Base", 1.5);
    let base_eid = srv.eid("Base");
    c.interact_entity_from_here(&mut srv, base_eid, 0);
    c.sync(&mut srv, 2);
    assert_eq!(vehicle_of(&srv), Some(base_eid), "the clicker rides the clicked player");
    assert!(srv.eids_of(STAND).is_empty(), "no seat entity for a player sit");

    let mut third = join(&mut srv, "Third", 1.5);
    third.interact_entity_from_here(&mut srv, base_eid, 0);
    third.sync(&mut srv, 2);
    assert_eq!(srv.player("Third").vehicle, Some(srv.eid(WHO)), "the third player stacks on top");

    // Sneaking gets the top rider off.
    third.input_move(&mut srv, false, false, false, false, false, true, false);
    third.input_move(&mut srv, false, false, false, false, false, false, false);
    assert_eq!(srv.player("Third").vehicle, None, "sneaking gets off");
    assert_eq!(vehicle_of(&srv), Some(base_eid), "the rest of the stack stays");
    base.sync(&mut srv, 1);
}

/// No player sit with an item in the hand, while sneaking, or with either side opted out through
/// `/gsit playertoggle`.
#[test]
fn player_sit_refusals_and_playertoggle() {
    let Some((mut srv, mut c)) = boot() else { return };
    let mut base = join(&mut srv, "Base", 1.5);
    let base_eid = srv.eid("Base");

    base.command(&mut srv, "gsit playertoggle");
    assert!(said(&base, "Ya no te sentarás sobre jugadores"), "{:?}", base.chat);
    c.interact_entity_from_here(&mut srv, base_eid, 0);
    c.sync(&mut srv, 2);
    assert_eq!(vehicle_of(&srv), None, "an opted-out player is not sat on");
    base.command(&mut srv, "gsit playertoggle");

    c.command(&mut srv, "gsit playertoggle");
    c.interact_entity_from_here(&mut srv, base_eid, 0);
    c.sync(&mut srv, 2);
    assert_eq!(vehicle_of(&srv), None, "an opted-out clicker does not sit");
    c.command(&mut srv, "gsit playertoggle");

    srv.give(WHO, "minecraft:stick", 1);
    c.sync(&mut srv, 2);
    c.interact_entity_from_here(&mut srv, base_eid, 0);
    c.sync(&mut srv, 2);
    assert_eq!(vehicle_of(&srv), None, "a full hand does not sit");
}

/// The command blacklist also holds while riding a player.
#[test]
fn blacklisted_commands_are_refused_on_a_player() {
    let Some((mut srv, mut c)) = boot() else { return };
    let _base = join(&mut srv, "Base", 1.5);
    let base_eid = srv.eid("Base");
    c.interact_entity_from_here(&mut srv, base_eid, 0);
    c.sync(&mut srv, 2);
    assert_eq!(vehicle_of(&srv), Some(base_eid));
    c.command(&mut srv, "nick Someone");
    assert!(said(&c, "mientras estás sentado"), "{:?}", c.chat);
}

use beichen_player::pose as P;

fn pose_of(srv: &TestServer) -> i32 {
    srv.player(WHO).pose
}

fn speed_of(srv: &TestServer) -> f64 {
    srv.player(WHO).attributes.value_now("movement_speed")
}

fn sneak(srv: &mut TestServer, c: &mut FakeClient) {
    c.input_move(srv, false, false, false, false, false, true, false);
    c.input_move(srv, false, false, false, false, false, false, false);
    c.sync(srv, 2);
}

/// `/lay` holds the sleeping pose through the per-tick pose update and freezes the player; sneaking
/// stands them up and lifts the freeze.
#[test]
fn lay_holds_the_pose_until_a_sneak() {
    let Some((mut srv, mut c)) = boot() else { return };
    let speed = speed_of(&srv);
    assert!(speed > 0.0);
    c.command(&mut srv, "lay");
    assert!(said(&c, "Te has tumbado"), "{:?}", c.chat);
    srv.tick_n(20);
    assert_eq!(pose_of(&srv), P::SLEEPING, "the pose survives the pose updates");
    assert_eq!(speed_of(&srv), 0.0, "frozen");
    c.chat.clear();
    sneak(&mut srv, &mut c);
    srv.tick_n(2);
    assert!(said(&c, "Te has levantado"), "{:?}", c.chat);
    assert_ne!(pose_of(&srv), P::SLEEPING, "released");
    assert_eq!(speed_of(&srv), speed, "the freeze is lifted");
}

/// `/bellyflop` holds the swimming pose out of water; the command again ends it, and damage ends a lay.
#[test]
fn bellyflop_toggles_and_damage_ends_a_lay() {
    let Some((mut srv, mut c)) = boot() else { return };
    c.command(&mut srv, "bellyflop");
    srv.tick_n(10);
    assert_eq!(pose_of(&srv), P::SWIMMING);
    c.command(&mut srv, "bellyflop");
    srv.tick_n(2);
    assert_eq!(pose_of(&srv), P::STANDING, "the command again stands up");

    c.command(&mut srv, "lay");
    srv.tick_n(2);
    assert_eq!(pose_of(&srv), P::SLEEPING);
    srv.cmd(&format!("damage {WHO} 1"));
    srv.tick_n(2);
    assert_ne!(pose_of(&srv), P::SLEEPING, "damage gets a lying player up");
    assert!(speed_of(&srv) > 0.0);
}

/// `/crawl` holds the crawl pose and sends the client a barrier above its head, which follows the
/// player's column and is put back to air when the crawl ends. The world itself never changes.
#[test]
fn crawl_sends_a_barrier_that_follows_the_player() {
    let Some((mut srv, mut c)) = boot() else { return };
    let head = BlockPos { x: 0, y: 202, z: 0 };
    c.command(&mut srv, "crawl");
    assert!(said(&c, "Estás gateando"), "{:?}", c.chat);
    srv.tick_n(5);
    assert_eq!(pose_of(&srv), P::SWIMMING);
    assert!(speed_of(&srv) > 0.0, "a crawler is not frozen");
    assert_eq!(c.block_at(head), Some("minecraft:barrier"), "the client sees a barrier above its head");
    assert_eq!(srv.block_name(head), "minecraft:air", "the world does not");

    c.move_to(&mut srv, 1.5, 201.0, 0.5, true);
    c.sync(&mut srv, 2);
    let next = BlockPos { x: 1, y: 202, z: 0 };
    assert_eq!(c.block_at(next), Some("minecraft:barrier"), "the barrier follows the player");
    assert_eq!(c.block_at(head), Some("minecraft:air"), "the old cell is put back");

    c.command(&mut srv, "crawl");
    srv.tick_n(2);
    assert_eq!(c.block_at(next), Some("minecraft:air"), "ending the crawl removes the barrier");
    assert_ne!(pose_of(&srv), P::SWIMMING);
}

/// The command blacklist holds while lying too, and `/sit` from a pose switches to a seat.
#[test]
fn poses_block_commands_and_sit_switches() {
    let Some((mut srv, mut c)) = boot() else { return };
    c.command(&mut srv, "lay");
    c.command(&mut srv, "skin set Notch");
    assert!(said(&c, "mientras estás sentado"), "{:?}", c.chat);
    c.chat.clear();
    sit(&mut srv, &mut c);
    srv.tick_n(2);
    assert_ne!(pose_of(&srv), P::SLEEPING, "the lay ended");
    assert!(speed_of(&srv) > 0.0);
}
