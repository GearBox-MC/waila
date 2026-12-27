//! GearBox WAILA: a compact "what am I looking at" panel at the top of the screen, in the spirit
//! of WAILA / Jade (an independent reimplementation for Horizon: behaviour and layout only).
//!
//! - Client: reads the crosshair target, the block's state and tags, the held tool and the break
//!   progress itself, lays the panel out once a tick and draws it each frame.
//! - Server: answers the client's throttled question about the looked-at block entity (container
//!   and machine contents, progress, spawner mob...) or entity (health, armor, owner, villager
//!   job, effects). Without the mod on the server the panel shows the client's part only.

mod client;
mod config;
mod nbt;
mod net;
mod server;

use mod_api::*;
use std::collections::HashMap;

pub const MOD_ID: &str = "gearbox_waila";
const DEBUG_PROBE: &str = "gearbox_waila:panel_probe";

#[derive(Default)]
struct Waila;

#[mod_api::horizon_mod]
impl Hooks for Waila {
    fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
        logbuf::init();
        r.register_key_mapping(
            KeyRegistration::new(client::KEY_TOGGLE, "key.keyboard.k")
                .label("key.gearbox_waila.toggle")
                .category("key.category.gearbox_waila")
                .context(KeyConflictContext::InGame),
        );
        net::register(r);
        config::register(r);
        // Namespace → mod name, for the blue line under a name.
        let mut names = HashMap::new();
        for package in cx.mods().iter() {
            let name = if package.name().is_empty() { package.id().to_owned() } else { package.name().to_owned() };
            for ns in package.namespaces() {
                names.entry(ns.to_owned()).or_insert_with(|| name.clone());
            }
        }
        log::info!("waila: {} mod namespaces known", names.len());
        *client::MOD_NAMES.lock().unwrap() = Some(names);
    }

    fn setting_changed(&self, _host: &mut dyn ClientHost, event: &mut SettingChangedEvent<'_>) {
        if event.mod_id == MOD_ID {
            config::mark_stale();
        }
    }

    fn register_debug_entries(&self, _context: &RegistrationContext, event: &mut RegisterDebugEntriesEvent<'_>) {
        // An entry with no lines: asked each frame the F3 overlay is up, which is how the panel
        // knows to step aside.
        event.entries.push(DebugEntry { id: DEBUG_PROBE.to_owned(), group: DebugGroup::Position });
    }

    fn debug_entry_lines(&self, _host: &dyn ClientHost, event: &mut DebugEntryLinesEvent<'_>) {
        if event.id == DEBUG_PROBE {
            client::debug_probe_asked();
        }
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        client::key_event(&*host, event.key, event.action);
    }

    fn player_tick_post(&self, host: HostSide<'_>, event: &mut PlayerTickPostEvent) {
        if let HostSide::Server(host) = host {
            net::answer_pending(host, event.player);
        }
    }

    fn player_logged_in(&self, _host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        net::forget(event.player);
    }

    fn player_logged_out(&self, _host: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        net::forget(event.player);
    }

    fn server_stopped(&self, _host: &mut dyn ServerHost, _event: &mut ServerStoppedEvent) {
        net::clear();
    }

    fn server_tick(&self, _host: &mut dyn ServerHost, _event: &mut ServerTickEvent<'_>) {
        net::expire();
    }

    fn player_respawned(&self, _host: &mut dyn ServerHost, event: &mut PlayerRespawnedEvent<'_>) {
        net::forget(event.player);
    }

    fn player_changed_dimension(&self, _host: &mut dyn ServerHost, event: &mut PlayerChangedDimensionEvent<'_>) {
        net::forget(event.player);
    }

    fn client_player_logging_in(&self, _host: &mut dyn ClientHost, _event: &mut ClientPlayerLoggingInEvent) {
        client::logging_in();
    }

    fn client_player_logging_out(&self, host: &mut dyn ClientHost, _event: &mut ClientPlayerLoggingOutEvent) {
        client::logging_out(host);
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        client::tick(host);
    }

    fn gui_render_post(&self, host: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
        client::draw_hud(host, event);
    }
}

/// The wasm guest has no logger of its own: lines are kept here and written by the client tick to
/// `horizon-mod-data/gearbox_waila/log.txt` (the last 400 lines of this session).
pub mod logbuf {
    use std::sync::Mutex;

    pub static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    pub static DIRTY: Mutex<bool> = Mutex::new(false);

    struct Logger;

    impl log::Log for Logger {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Info
        }
        fn log(&self, r: &log::Record) {
            if !self.enabled(r.metadata()) {
                return;
            }
            if let Ok(mut l) = LINES.lock() {
                l.push(format!("[{}] {}", r.level(), r.args()));
                let n = l.len();
                if n > 400 {
                    l.drain(..n - 400);
                }
            }
            if let Ok(mut d) = DIRTY.lock() {
                *d = true;
            }
        }
        fn flush(&self) {}
    }

    static LOGGER: Logger = Logger;

    pub fn init() {
        if log::set_logger(&LOGGER).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
    }

    /// The text to write, when there are new lines.
    pub fn take() -> Option<String> {
        let mut d = DIRTY.lock().ok()?;
        if !*d {
            return None;
        }
        *d = false;
        Some(LINES.lock().ok()?.join("\n"))
    }
}
