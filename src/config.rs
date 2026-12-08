//! The panel's settings: registered with the game, which draws them on the mod's page in
//! Options > Mods (toggles and sliders, in the order below) and keeps them. Read once a world is
//! up and again whenever the player changes one.

use mod_api::*;
use std::sync::Mutex;

enum Kind {
    Toggle(bool),
    /// min, max, step, default.
    Range(f64, f64, f64, f64),
}

/// Every setting, as its page lists them: general, then Jade's "core" lines, blocks, entities.
const SETTINGS: &[(&str, Kind)] = &[
    ("enabled", Kind::Toggle(true)),
    ("scale", Kind::Range(0.5, 2.0, 0.05, 1.0)),
    ("background_alpha", Kind::Range(0.0, 255.0, 1.0, 180.0)),
    ("offset_x", Kind::Range(-400.0, 400.0, 1.0, 0.0)),
    ("offset_y", Kind::Range(0.0, 400.0, 1.0, 4.0)),
    ("shift_details", Kind::Toggle(true)),
    ("show_mod_name", Kind::Toggle(true)),
    ("show_registry_name", Kind::Toggle(false)),
    ("show_coordinates", Kind::Toggle(false)),
    ("relative_coordinates", Kind::Toggle(false)),
    ("show_distance", Kind::Toggle(false)),
    ("show_facing", Kind::Toggle(false)),
    ("show_tool", Kind::Toggle(true)),
    ("tool_unbreakable", Kind::Toggle(false)),
    ("tool_new_line", Kind::Toggle(false)),
    ("tool_in_creative", Kind::Toggle(false)),
    ("tool_effective", Kind::Toggle(true)),
    ("show_states", Kind::Toggle(true)),
    ("show_enchant_power", Kind::Toggle(true)),
    ("show_block_entity", Kind::Toggle(true)),
    ("max_items", Kind::Range(1.0, 54.0, 1.0, 9.0)),
    ("show_health", Kind::Toggle(true)),
    ("health_decimals", Kind::Toggle(false)),
    ("max_hearts", Kind::Range(10.0, 200.0, 10.0, 40.0)),
    ("hearts_per_row", Kind::Range(5.0, 20.0, 1.0, 10.0)),
    ("show_armor", Kind::Toggle(true)),
    ("max_armor", Kind::Range(10.0, 200.0, 10.0, 40.0)),
    ("show_effects", Kind::Toggle(true)),
    ("show_mob_details", Kind::Toggle(true)),
    ("request_interval", Kind::Range(2.0, 40.0, 1.0, 5.0)),
];

fn spec(key: &str, kind: &Kind) -> SettingSpec {
    let label = format!("gearbox_waila.setting.{key}");
    let tooltip = format!("{label}.tooltip");
    let s = match *kind {
        Kind::Toggle(d) => SettingSpec::toggle(key, label, d),
        Kind::Range(min, max, step, d) => SettingSpec::range(key, label, min, max, step, d),
    };
    s.tooltip(tooltip)
}

pub fn register(r: &mut dyn Registrar) {
    for (key, kind) in SETTINGS {
        if let Err(e) = r.register_setting(spec(key, kind)) {
            log::warn!("waila: setting {key} refused: {e:?}");
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub scale: f32,
    pub background_alpha: u32,
    pub offset_x: f32,
    pub offset_y: f32,
    /// Holding Shift shows more: all of a container, a horse's best possible stats.
    pub shift_details: bool,
    pub show_mod_name: bool,
    pub show_registry_name: bool,
    pub show_coordinates: bool,
    pub relative_coordinates: bool,
    pub show_distance: bool,
    pub show_facing: bool,
    pub show_tool: bool,
    pub tool_unbreakable: bool,
    pub tool_new_line: bool,
    pub tool_in_creative: bool,
    pub tool_effective: bool,
    pub show_states: bool,
    pub show_enchant_power: bool,
    pub show_block_entity: bool,
    pub max_items: usize,
    pub show_health: bool,
    pub health_decimals: bool,
    pub max_hearts: f32,
    pub hearts_per_row: usize,
    pub show_armor: bool,
    pub max_armor: f32,
    pub show_effects: bool,
    pub show_mob_details: bool,
    pub request_interval: u64,
}

impl Config {
    /// The settings from `value` (a setting's key → what it holds, or its default).
    fn from(value: impl Fn(&str) -> SettingValue) -> Self {
        let b = |k: &str| matches!(value(k), SettingValue::Toggle(true));
        let n = |k: &str| match value(k) {
            SettingValue::Range(v) => v,
            _ => 0.0,
        };
        Self {
            enabled: b("enabled"),
            scale: n("scale") as f32,
            background_alpha: n("background_alpha").round().clamp(0.0, 255.0) as u32,
            offset_x: n("offset_x") as f32,
            offset_y: n("offset_y") as f32,
            shift_details: b("shift_details"),
            show_mod_name: b("show_mod_name"),
            show_registry_name: b("show_registry_name"),
            show_coordinates: b("show_coordinates"),
            relative_coordinates: b("relative_coordinates"),
            show_distance: b("show_distance"),
            show_facing: b("show_facing"),
            show_tool: b("show_tool"),
            tool_unbreakable: b("tool_unbreakable"),
            tool_new_line: b("tool_new_line"),
            tool_in_creative: b("tool_in_creative"),
            tool_effective: b("tool_effective"),
            show_states: b("show_states"),
            show_enchant_power: b("show_enchant_power"),
            show_block_entity: b("show_block_entity"),
            max_items: n("max_items").round().clamp(1.0, 54.0) as usize,
            show_health: b("show_health"),
            health_decimals: b("health_decimals"),
            max_hearts: n("max_hearts") as f32,
            hearts_per_row: n("hearts_per_row").round().clamp(1.0, 40.0) as usize,
            show_armor: b("show_armor"),
            max_armor: n("max_armor") as f32,
            show_effects: b("show_effects"),
            show_mob_details: b("show_mob_details"),
            request_interval: n("request_interval").round().clamp(2.0, 40.0) as u64,
        }
    }

    /// What the game keeps (defaults for what it doesn't).
    pub fn load(host: &dyn Host) -> Self {
        Self::from(|key| {
            SETTINGS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(k, kind)| spec(k, kind).read(host.setting(crate::MOD_ID, k).as_deref()))
                .unwrap_or(SettingValue::Toggle(false))
        })
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::from(|key| {
            SETTINGS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(k, kind)| spec(k, kind).default_value())
                .unwrap_or(SettingValue::Toggle(false))
        })
    }
}

pub static CONFIG: Mutex<Option<Config>> = Mutex::new(None);
/// Bumped on every load, so the client notices a change.
pub static VERSION: Mutex<u32> = Mutex::new(0);
/// A setting changed: read them again at the next tick.
pub static STALE: Mutex<bool> = Mutex::new(true);

pub fn get() -> Config {
    CONFIG.lock().unwrap().clone().unwrap_or_default()
}

pub fn version() -> u32 {
    *VERSION.lock().unwrap()
}

pub fn mark_stale() {
    *STALE.lock().unwrap() = true;
}

/// Reads the settings again if one changed (or none were read yet), in a world.
pub fn refresh(host: &dyn Host) {
    let stale = std::mem::replace(&mut *STALE.lock().unwrap(), false);
    if !stale {
        return;
    }
    let c = Config::load(host);
    log::info!(
        "waila: settings read (enabled {}, scale {}, offset {} {}, background {}, max items {})",
        c.enabled, c.scale, c.offset_x, c.offset_y, c.background_alpha, c.max_items
    );
    *CONFIG.lock().unwrap() = Some(c);
    *VERSION.lock().unwrap() += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_is_valid_and_defaults_match_jade() {
        for (key, kind) in SETTINGS {
            spec(key, kind).check().unwrap_or_else(|e| panic!("{key}: {e:?}"));
        }
        let c = Config::default();
        assert!(c.enabled && c.show_tool && c.tool_effective && !c.tool_unbreakable);
        assert!(!c.show_coordinates && !c.show_distance && !c.show_registry_name);
        assert_eq!((c.max_hearts, c.hearts_per_row, c.max_armor), (40.0, 10, 40.0));
        assert_eq!((c.max_items, c.background_alpha, c.request_interval), (9, 180, 5));
    }
}
