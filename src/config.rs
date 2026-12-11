//! `plugins/sit/config.yml`. Every key is optional; a missing key keeps the
//! default setup: click-sit on stairs, slabs and carpets with an empty hand,
//! sitting on players, `/skin` and `/nick` refused while posed, and
//! `blocked_world` as the default blacklisted world.

use serde::Deserialize;

pub const FILE: &str = "config.yml";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Config {
    pub sit: SitConfig,
    pub player_sit: PlayerSitConfig,
    /// Worlds where no pose starts. Matched against the dimension id
    /// (`minecraft:overworld`) and its bare path (`overworld`).
    pub world_blacklist: Vec<String>,
    /// Command roots refused while the player is in a pose (`skin` also
    /// matches `skinsrestorer:skin`).
    pub command_blacklist: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct SitConfig {
    /// Right-clicking the top of a bottom stair, bottom slab or carpet sits.
    pub block_sit: bool,
    /// The click must be made with an empty main hand.
    pub empty_hand_only: bool,
    /// Stand the player up when the block under their seat disappears.
    pub get_up_break: bool,
    /// Stand the player up when they take damage while seated.
    pub get_up_damage: bool,
    /// Maximum distance in blocks for click-sitting (`0.0` = unlimited).
    pub max_distance: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct PlayerSitConfig {
    /// Right-clicking a player with an empty main hand sits on their head (on
    /// top of whoever already sits there: players stack).
    pub enabled: bool,
}

impl Default for PlayerSitConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl Default for SitConfig {
    fn default() -> Self {
        Self {
            block_sit: true,
            empty_hand_only: true,
            get_up_break: true,
            get_up_damage: false,
            max_distance: 0.0,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sit: SitConfig::default(),
            player_sit: PlayerSitConfig::default(),
            world_blacklist: vec!["blocked_world".into()],
            command_blacklist: vec!["skin".into(), "nick".into()],
        }
    }
}

impl Config {
    pub fn from_yaml(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_yaml::from_str(text).map_err(|e| e.to_string())
    }

    /// Whether `world` (a dimension id) is blacklisted.
    pub fn world_blocked(&self, world: &str) -> bool {
        let bare = world.split_once(':').map_or(world, |(_, path)| path);
        self.world_blacklist
            .iter()
            .any(|w| w.eq_ignore_ascii_case(world) || w.eq_ignore_ascii_case(bare))
    }

    /// Whether the command root `name` (no leading `/`, maybe namespaced) is
    /// blacklisted while posed.
    pub fn command_blocked(&self, name: &str) -> bool {
        let bare = name.rsplit_once(':').map_or(name, |(_, root)| root);
        self.command_blacklist
            .iter()
            .any(|c| c.trim_start_matches('/').eq_ignore_ascii_case(bare))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_when_empty_or_partial() {
        assert_eq!(Config::from_yaml("").unwrap(), Config::default());
        let c = Config::from_yaml("sit:\n  block-sit: false\n  get-up-damage: true\n  max-distance: 3.5\n").unwrap();
        assert!(!c.sit.block_sit);
        assert!(c.sit.empty_hand_only, "unset keys keep their default");
        assert!(c.sit.get_up_break);
        assert!(c.sit.get_up_damage);
        assert!((c.sit.max_distance - 3.5).abs() < 1e-9);
        assert!(c.player_sit.enabled);
        assert!(!Config::from_yaml("player-sit:\n  enabled: false\n").unwrap().player_sit.enabled);
        assert_eq!(c.command_blacklist, vec!["skin", "nick"]);
    }

    #[test]
    fn lists() {
        let c = Config::from_yaml("world-blacklist: [world_nether, minecraft:the_end]\ncommand-blacklist:\n  - /disguise\n").unwrap();
        assert!(c.world_blocked("minecraft:world_nether"));
        assert!(c.world_blocked("minecraft:the_end"));
        assert!(!c.world_blocked("minecraft:overworld"));
        assert!(c.command_blocked("disguise"));
        assert!(!c.command_blocked("skin"));
    }

    #[test]
    fn namespaced_commands_match_their_root() {
        let c = Config::default();
        assert!(c.command_blocked("skin"));
        assert!(c.command_blocked("SkinsRestorer:skin"));
        assert!(c.command_blocked("NICK"));
        assert!(!c.command_blocked("sit"));
    }

    #[test]
    fn malformed_is_an_error() {
        assert!(Config::from_yaml("sit: [").is_err());
    }
}
