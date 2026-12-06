//! Block-state rules for seats, on the `world.get-block` text
//! (`name[key=value,…]`, only the properties that differ from the block's
//! default state are printed, so a bottom stair or slab carries no `half`/`type`).
//!
//! Pure functions: unit-tested on the host triple.

/// Split `minecraft:oak_stairs[facing=east,half=top]` into the bare block name
/// (`oak_stairs`, namespace dropped when it is `minecraft`) and the property list
/// between the brackets (empty when there is none).
fn split(state: &str) -> (&str, &str) {
    let (name, props) = match state.find('[') {
        Some(i) => (&state[..i], state[i + 1..].trim_end_matches(']')),
        None => (state, ""),
    };
    (name.strip_prefix("minecraft:").unwrap_or(name), props)
}

/// The value of property `key` in a `split` property list.
fn prop<'a>(props: &'a str, key: &str) -> Option<&'a str> {
    props
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim())
}

/// Air of any kind, or "" (the host's answer for an unknown world, an unloaded
/// chunk or an out-of-range position).
pub fn is_air(state: &str) -> bool {
    matches!(split(state).0, "" | "air" | "cave_air" | "void_air")
}

/// Nothing to sit on: air, an unknown block, or a liquid the player would be
/// swimming in rather than standing on.
pub fn no_floor(state: &str) -> bool {
    is_air(state) || matches!(split(state).0, "water" | "lava" | "bubble_column")
}

/// The seat height above the block's own `y` for a block a right-click sits
/// on, `None` for every other block. Click-sit takes the bottom half of
/// stairs and slabs and carpets: the sitting surface is the top of the lower
/// step or of the slab (0.5) and the top of the carpet (1/16). A top-half
/// stair or slab, and a double slab, are full-height on top and are not seats.
pub fn click_seat_height(state: &str) -> Option<f64> {
    let (name, props) = split(state);
    if name.ends_with("_stairs") {
        (prop(props, "half") != Some("top")).then_some(0.5)
    } else if name.ends_with("_slab") {
        (!matches!(prop(props, "type"), Some("top" | "double"))).then_some(0.5)
    } else if name.ends_with("_carpet") {
        Some(1.0 / 16.0)
    } else {
        None
    }
}

/// The `y` of the block a player whose feet are at `y` stands on: the cell
/// just under the feet, so a player on a slab (`y = 200.5`) reads the slab
/// and a player on a full block (`y = 201.0`) reads the block under it.
pub fn support_y(y: f64) -> i32 {
    (y - 1.0e-3).floor() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stairs_bottom_half_only() {
        assert_eq!(click_seat_height("minecraft:oak_stairs"), Some(0.5));
        assert_eq!(click_seat_height("minecraft:stone_brick_stairs[facing=east,shape=outer_left]"), Some(0.5));
        assert_eq!(click_seat_height("minecraft:oak_stairs[half=top]"), None);
        assert_eq!(click_seat_height("minecraft:oak_stairs[facing=south,half=top,waterlogged=true]"), None);
    }

    #[test]
    fn slabs_bottom_only() {
        assert_eq!(click_seat_height("minecraft:smooth_stone_slab"), Some(0.5));
        assert_eq!(click_seat_height("minecraft:waxed_cut_copper_slab[waterlogged=true]"), Some(0.5));
        assert_eq!(click_seat_height("minecraft:smooth_stone_slab[type=top]"), None);
        assert_eq!(click_seat_height("minecraft:oak_slab[type=double]"), None);
    }

    #[test]
    fn carpets_sit_on_top() {
        assert_eq!(click_seat_height("minecraft:red_carpet"), Some(0.0625));
        assert_eq!(click_seat_height("minecraft:moss_carpet"), Some(0.0625));
        assert_eq!(click_seat_height("minecraft:pale_moss_carpet[bottom=false]"), Some(0.0625));
    }

    #[test]
    fn other_blocks_are_not_click_seats() {
        for s in ["minecraft:stone", "minecraft:oak_planks", "minecraft:air", "", "minecraft:white_bed[part=head]"] {
            assert_eq!(click_seat_height(s), None, "{s}");
        }
    }

    #[test]
    fn floors() {
        assert!(no_floor(""));
        assert!(no_floor("minecraft:air"));
        assert!(no_floor("minecraft:cave_air"));
        assert!(no_floor("minecraft:water[level=3]"));
        assert!(no_floor("minecraft:lava"));
        assert!(!no_floor("minecraft:stone"));
        assert!(!no_floor("minecraft:oak_slab"));
        assert!(is_air("minecraft:void_air"));
        assert!(!is_air("minecraft:water"));
    }

    #[test]
    fn support_cell() {
        assert_eq!(support_y(201.0), 200);
        assert_eq!(support_y(200.5), 200);
        assert_eq!(support_y(201.0625), 201);
        assert_eq!(support_y(-0.5), -1);
        assert_eq!(support_y(0.0), -1);
    }
}
