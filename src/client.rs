//! The client half: finds what the crosshair is on, asks the server for what only it knows
//! (throttled, only for the target), lays the panel out once per tick and draws it each frame.

use crate::config::{self, Config};
use crate::nbt;
use crate::net::*;
use mod_api::*;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const KEY_TOGGLE: &str = "toggle";

// Jade-sized layout, in GUI pixels at scale 1.0: a 1 px border, 4 px of padding inside it,
// tooltip-sized text one font line (9) plus 1 px apart, a 16 px icon.
const PAD: f32 = 4.0;
const BORDER: f32 = 1.0;
const ICON: f32 = 16.0;
const GAP: f32 = 4.0;
const LINE_H: f32 = 10.0;
const STACK_H: f32 = 18.0;
const HEART_ROW: f32 = 10.0;
/// A horse's best possible jump height and speed (jump strength 1.0, speed 0.3375), shown
/// beside its own with Shift held, as Jade does.
const HORSE_MAX_JUMP: &str = "5.29";
const HORSE_MAX_SPEED: &str = "14.23";
/// The harvest tool's icon on the title row (Jade draws it at 0.75 of a slot).
const TOOL_ICON: f32 = 12.0;

const WHITE: u32 = 0xFFFF_FFFF;
const INFO: u32 = 0xFFD0_D0D0;
const DIM: u32 = 0xFF9A_9A9A;
const GOOD: u32 = 0xFF6E_E06E;
const BAD: u32 = 0xFFFF_6A6A;
const GOLD: u32 = 0xFFFF_C850;
const REDSTONE: u32 = 0xFFFF_5050;
/// Status effects in the effects box: good ones green, harmful ones red (as Jade).
const BENEFICIAL: u32 = 0xFF55_FF55;
const HARMFUL: u32 = 0xFFFF_5555;

/// Frames drawn, and the last frame the debug overlay asked for our probe entry.
static FRAME: AtomicU64 = AtomicU64::new(0);
static DEBUG_FRAME: AtomicU64 = AtomicU64::new(0);
/// Namespace → mod display name, from the loaded packages.
pub static MOD_NAMES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    None,
    Block { pos: [i32; 3], state: BlockState, face: [i32; 3] },
    Entity { id: u32 },
}

enum Line {
    Text { s: String, color: u32 },
    /// Hearts in rows of `per_row`, or one heart and the numbers (`as_text`, above the most
    /// hearts drawn).
    Hearts { health: f32, max: f32, absorption: f32, per_row: usize, as_text: bool, decimals: bool },
    Armor { armor: f32, per_row: usize, as_text: bool },
    /// The harvest tool on a row of its own (the setting "tool on its own line").
    Tool { label: String, mark: ToolMark },
    /// A row of stacks; `arrow` puts a progress arrow before stack `arrow.0`.
    Stacks { items: Vec<(ItemStack, i32)>, arrow: Option<(usize, f32)>, label: Option<String> },
    /// Lines inside a thin outline of the first line's colour (status effects, as in Jade).
    Boxed { lines: Vec<(String, u32)> },
}

/// Padding inside a [`Line::Boxed`] outline.
const BOX_PAD: f32 = 2.0;

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Text { .. } => LINE_H,
            Line::Hearts { max, absorption, per_row, as_text, .. } => {
                if *as_text {
                    return HEART_ROW;
                }
                let n = ((max + absorption) / 2.0).ceil() as usize;
                n.max(1).div_ceil((*per_row).max(1)) as f32 * HEART_ROW
            }
            Line::Armor { .. } => HEART_ROW,
            Line::Tool { .. } => TOOL_ICON + 1.0,
            Line::Stacks { .. } => STACK_H,
            Line::Boxed { lines } => lines.len() as f32 * LINE_H + 2.0 * BOX_PAD + 2.0,
        }
    }
}

/// The harvest tool shown at the right of the title row: the tool and, when it matters, whether
/// the held item harvests the block (a green tick or a red cross over the tool).
struct ToolMark {
    icon: ItemStack,
    ok: Option<bool>,
}

#[derive(Default)]
struct Panel {
    icon: Option<ItemStack>,
    lines: Vec<Line>,
    widths: Vec<f32>,
    tool: Option<ToolMark>,
    /// Break progress of the looked-at block (0..1) and whether it will drop: a line along the
    /// bottom edge.
    progress: Option<(f32, bool)>,
    /// Where the icon and the lines start, in panel pixels.
    icon_y: f32,
    text_x: f32,
    w: f32,
    h: f32,
}

struct State {
    tick: u64,
    enabled: Option<bool>,
    cfg_version: u32,
    target: Target,
    /// Shift held (with the setting on): the panel shows more.
    shift: bool,
    since_request: u64,
    requests_unanswered: u32,
    server_has_mod: bool,
    send_failed_logged: bool,
    reply: Option<InfoReply>,
    panel: Option<Panel>,
    /// Translations by key, cleared when the language changes.
    lang: HashMap<String, String>,
    lang_probe: String,
    /// Stacks read from the server's SNBT.
    stacks: HashMap<String, Option<ItemStack>>,
    /// Block → its state definition (for the age property's range).
    definitions: HashMap<BlockKey, Vec<StateProperty>>,
    /// The last tool decision: (held item, block) → correct for drops.
    tool_cache: Option<((Option<ItemKey>, BlockKey), Option<bool>)>,
    logged: Vec<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            tick: 0,
            enabled: None,
            cfg_version: 0,
            target: Target::None,
            shift: false,
            since_request: 0,
            requests_unanswered: 0,
            server_has_mod: false,
            send_failed_logged: false,
            reply: None,
            panel: None,
            lang: HashMap::new(),
            lang_probe: String::new(),
            stacks: HashMap::new(),
            definitions: HashMap::new(),
            tool_cache: None,
            logged: Vec::new(),
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn log_once(s: &mut State, key: &str, msg: impl FnOnce() -> String) {
    if s.logged.len() < 200 && !s.logged.iter().any(|k| k == key) {
        s.logged.push(key.to_owned());
        log::info!("{}", msg());
    }
}

// ---- lifecycle ----

pub fn logging_in() {
    F3_SHOWN.store(0, Ordering::Relaxed);
    *STATE.lock().unwrap() = Some(State::default());
}

pub fn logging_out(host: &mut dyn ClientHost) {
    *STATE.lock().unwrap() = None;
    write_log(host);
}

pub fn write_log(host: &dyn ClientHost) {
    if let Some(text) = crate::logbuf::take() {
        if let Ok(path) = ConfigPath::new("log.txt") {
            let _ = host.data_files().write(&path, text.as_bytes());
        }
    }
}

pub fn on_reply(reply: InfoReply) {
    let mut g = STATE.lock().unwrap();
    let Some(s) = g.as_mut() else { return };
    if !s.server_has_mod {
        log::info!("waila: the server answers (it has the mod)");
    }
    s.server_has_mod = true;
    s.requests_unanswered = 0;
    let matches = match s.target {
        Target::Block { pos, .. } => reply.kind == TARGET_BLOCK && [reply.x, reply.y, reply.z] == pos,
        Target::Entity { id } => reply.kind == TARGET_ENTITY && reply.entity == id as i32,
        Target::None => false,
    };
    if matches {
        if !s.logged.iter().any(|k| *k == reply.type_id) && !reply.type_id.is_empty() {
            let id = reply.type_id.clone();
            log_once(s, &id, || {
                format!(
                    "waila: first reply for {}: {} stacks ({:?}), progress {}/{}, fuel {}/{}, extras {:?}, flags {}",
                    reply.type_id,
                    reply.stacks.len(),
                    reply.stacks.first(),
                    reply.progress,
                    reply.progress_total,
                    reply.fuel,
                    reply.fuel_total,
                    reply.extras,
                    reply.flags
                )
            });
        }
        s.reply = Some(reply);
    }
}

/// The F3 overlay as its key toggles it: F3 pressed and let go with no other key between
/// (F3 + another key is a debug shortcut, which leaves the overlay as it was). Used only when the
/// probe entry is never asked (the player switched it off in the debug options).
static F3_DOWN: AtomicU64 = AtomicU64::new(0); // 0 up, 1 down, 2 down with a combo
static F3_SHOWN: AtomicU64 = AtomicU64::new(0);
static PROBE_SEEN: AtomicU64 = AtomicU64::new(0);


pub fn key_event(host: &dyn ClientHost, key: &str, action: KeyAction) {
    if key == "key.keyboard.f3" {
        match action {
            KeyAction::Press => F3_DOWN.store(1, Ordering::Relaxed),
            KeyAction::Release => {
                if F3_DOWN.swap(0, Ordering::Relaxed) == 1 && host.playing() {
                    F3_SHOWN.fetch_xor(1, Ordering::Relaxed);
                }
            }
            KeyAction::Repeat => {}
        }
    } else if matches!(action, KeyAction::Press) && F3_DOWN.load(Ordering::Relaxed) == 1 {
        F3_DOWN.store(2, Ordering::Relaxed);
    }
}

fn debug_overlay_shown(frame: u64) -> bool {
    let debug = DEBUG_FRAME.load(Ordering::Relaxed);
    if PROBE_SEEN.load(Ordering::Relaxed) != 0 {
        debug != 0 && frame.saturating_sub(debug) <= 2
    } else {
        F3_SHOWN.load(Ordering::Relaxed) != 0
    }
}

pub fn debug_probe_asked() {
    PROBE_SEEN.store(1, Ordering::Relaxed);
    DEBUG_FRAME.store(FRAME.load(Ordering::Relaxed), Ordering::Relaxed);
}

// ---- translations ----

fn tr(host: &dyn ClientHost, s: &mut State, key: &str) -> String {
    if let Some(v) = s.lang.get(key) {
        return v.clone();
    }
    let v = host.text_string(&Text::translate(key, vec![])).unwrap_or_else(|_| key.to_owned());
    s.lang.insert(key.to_owned(), v.clone());
    v
}

/// A translation, or None when the language has no such key.
fn tr_opt(host: &dyn ClientHost, s: &mut State, key: &str) -> Option<String> {
    let v = tr(host, s, key);
    (v != key).then_some(v)
}

fn fmt(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    let mut i = 0;
    while let Some(p) = rest.find("%s") {
        out.push_str(&rest[..p]);
        out.push_str(args.get(i).copied().unwrap_or(""));
        i += 1;
        rest = &rest[p + 2..];
    }
    out.push_str(rest);
    out
}

fn trf(host: &dyn ClientHost, s: &mut State, key: &str, args: &[&str]) -> String {
    let t = tr(host, s, key);
    fmt(&t, args)
}

fn split_id(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("minecraft", id))
}

/// `snake_case_path` in words: `Snake Case Path`.
fn words(path: &str) -> String {
    let path = path.rsplit('/').next().unwrap_or(path);
    path.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn mod_name(namespace: &str) -> String {
    if namespace == "minecraft" {
        return "Minecraft".to_owned();
    }
    if let Some(n) = MOD_NAMES.lock().unwrap().as_ref().and_then(|m| m.get(namespace)).filter(|n| !n.is_empty()) {
        return n.clone();
    }
    words(namespace)
}

fn block_name(host: &dyn ClientHost, s: &mut State, block: BlockKey) -> String {
    let id = block.id(host);
    let (ns, path) = split_id(&id);
    let key = format!("block.{ns}.{}", path.replace('/', "."));
    if let Some(v) = tr_opt(host, s, &key) {
        return v;
    }
    if let Some(item) = host.block_item(block).filter(|i| i.id(host) != "minecraft:air") {
        let name = host.hover_name(&ItemStack::of(item));
        if !name.is_empty() {
            return name;
        }
    }
    words(path)
}

fn entity_type_name(host: &dyn ClientHost, s: &mut State, id: &str) -> String {
    let (ns, path) = split_id(id);
    let key = format!("entity.{ns}.{}", path.replace('/', "."));
    tr_opt(host, s, &key).unwrap_or_else(|| words(path))
}

fn roman(n: i32) -> String {
    const R: [&str; 10] = ["I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X"];
    if (1..=10).contains(&n) { R[n as usize - 1].to_owned() } else { n.to_string() }
}

fn clock(ticks: i32) -> String {
    let secs = (ticks.max(0) + 19) / 20;
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

fn item_stack(host: &dyn ClientHost, id: &str) -> Option<ItemStack> {
    let ident = Identifier::parse(id).ok()?;
    let key = host.item_key(&ident)?;
    if key.id(host) == "minecraft:air" {
        return None;
    }
    Some(ItemStack::of(key))
}

fn stack_from(host: &dyn ClientHost, s: &mut State, snbt: &str) -> Option<ItemStack> {
    if let Some(v) = s.stacks.get(snbt) {
        return v.clone();
    }
    if s.stacks.len() > 512 {
        s.stacks.clear();
    }
    let v = host.item_from_snbt(snbt);
    if v.is_none() {
        let key = format!("snbt:{snbt}");
        log_once(s, &key, || format!("waila: item SNBT not read: {snbt}"));
    }
    s.stacks.insert(snbt.to_owned(), v.clone());
    v
}

// ---- the tick ----

pub fn tick(host: &mut dyn ClientHost) {
    if host.local_player().is_some() {
        config::refresh(&*host);
    }
    let cfg = config::get();
    let mut g = STATE.lock().unwrap();
    let s = g.get_or_insert_with(State::default);
    s.tick += 1;
    let v = config::version();
    if s.enabled.is_none() || v != s.cfg_version {
        s.enabled = Some(cfg.enabled);
        s.cfg_version = v;
    }
    while host.consume_click(crate::MOD_ID, KEY_TOGGLE) {
        let on = !s.enabled.unwrap_or(true);
        s.enabled = Some(on);
        log::info!("waila: panel {}", if on { "on" } else { "off" });
    }
    // The language may change: probe one key now and then.
    if s.tick % 40 == 0 {
        let probe = host.text_string(&Text::translate("block.minecraft.stone", vec![])).unwrap_or_default();
        if probe != s.lang_probe {
            s.lang.clear();
            s.lang_probe = probe;
        }
    }
    if s.tick % 100 == 0 {
        drop(g);
        write_log(&*host);
        g = STATE.lock().unwrap();
    }
    let Some(s) = g.as_mut() else { return };
    if !s.enabled.unwrap_or(true) || host.local_player().is_none() {
        s.panel = None;
        s.target = Target::None;
        return;
    }

    // The target.
    let mut target = match host.crosshair_target() {
        Some(CrosshairTarget::Block { pos, state, hit }) => Target::Block { pos: [pos.x, pos.y, pos.z], state, face: hit.face },
        Some(CrosshairTarget::Entity { entity, .. }) => Target::Entity { id: entity.id() },
        _ => Target::None,
    };
    // Dropped items are no crosshair target in vanilla (not pickable): look for one along the
    // view, nearer than the block, as Jade does.
    if !matches!(target, Target::Entity { .. }) {
        let block_point = match host.crosshair_target() {
            Some(CrosshairTarget::Block { hit, .. }) => Some(hit.point),
            _ => None,
        };
        if let Some(id) = pick_item_entity(&*host, block_point) {
            target = Target::Entity { id };
        }
    }
    let block_target_moved = match (s.target, target) {
        // Another block at the same place (broken, replaced) is a new target too; a state change
        // of the same block (a furnace lighting up) is not.
        (Target::Block { pos: a, state: sa, .. }, Target::Block { pos: b, state: sb, .. }) => a != b || sa.block() != sb.block(),
        (a, b) => a != b,
    };
    if block_target_moved {
        s.reply = None;
        s.since_request = u64::MAX / 2; // ask at once
    }
    // Shift pressed or let go: ask again at once, for all of a container or the usual part.
    let shift = cfg.shift_details && host.modifiers().shift();
    if shift != s.shift {
        s.shift = shift;
        s.since_request = u64::MAX / 2;
    }
    s.target = target;

    // Ask the server (only for what it alone knows).
    let wants_server = match target {
        Target::Block { state, .. } => {
            cfg.show_block_entity && host.block_states().has_block_entity(state).unwrap_or(false)
        }
        Target::Entity { .. } => true,
        Target::None => false,
    };
    s.since_request = s.since_request.saturating_add(1);
    // A server that never answered is asked less often.
    let interval = if s.server_has_mod || s.requests_unanswered < 4 { cfg.request_interval } else { 40 };
    if wants_server && s.since_request >= interval {
        s.since_request = 0;
        let req = match target {
            Target::Block { pos, .. } => InfoRequest {
                kind: TARGET_BLOCK,
                x: pos[0],
                y: pos[1],
                z: pos[2],
                entity: -1,
                max_stacks: if shift { 54 } else { cfg.max_items as u8 },
                contents: cfg.show_block_entity,
            },
            Target::Entity { id } => InfoRequest {
                kind: TARGET_ENTITY,
                entity: id as i32,
                max_stacks: 1,
                contents: true,
                ..Default::default()
            },
            Target::None => unreachable!(),
        };
        if let Some(token) = REQUEST.get() {
            match token.send(host, &req) {
                Ok(_) => {
                    if !s.server_has_mod {
                        s.requests_unanswered = s.requests_unanswered.saturating_add(1);
                    }
                }
                Err(e) => {
                    if !s.send_failed_logged {
                        s.send_failed_logged = true;
                        log::info!("waila: request not sent (server without the mod?): {e:?}");
                    }
                }
            }
        }
    }

    // Lay the panel out.
    let panel = match target {
        Target::Block { pos, state, face } => block_panel(&*host, s, &cfg, pos, state, face),
        Target::Entity { id } => entity_panel(&*host, s, &cfg, id),
        Target::None => None,
    };
    s.panel = panel.map(|mut p| {
        measure(&*host, &mut p);
        p
    });
}

/// The nearest dropped item the view ray meets within reach (and before `block_point`).
fn pick_item_entity(host: &dyn ClientHost, block_point: Option<[f64; 3]>) -> Option<u32> {
    let cam = host.camera()?;
    let eye = cam.position;
    let (yaw, pitch) = ((cam.yaw as f64).to_radians(), (cam.pitch as f64).to_radians());
    let dir = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
    let mut reach = 4.5f64;
    if let Some(p) = block_point {
        let d = ((p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2)).sqrt();
        reach = reach.min(d);
    }
    let end = [eye[0] + dir[0] * reach, eye[1] + dir[1] * reach, eye[2] + dir[2] * reach];
    let min = [eye[0].min(end[0]) - 0.5, eye[1].min(end[1]) - 0.5, eye[2].min(end[2]) - 0.5];
    let max = [eye[0].max(end[0]) + 0.5, eye[1].max(end[1]) + 0.5, eye[2].max(end[2]) + 0.5];
    let level = host.local_player()?.level(host)?;
    let list = level.entities_in(host, min, max)?;
    let mut best: Option<(f64, u32)> = None;
    for e in list.into_iter().take(64) {
        let is_item = host.item_entity(e).is_some()
            || e.kind(host).is_some_and(|k| k.id(host) == "minecraft:item");
        if !is_item {
            continue;
        }
        let Some([lo, hi]) = e.bounding_box(host) else { continue };
        // Slab test against the box grown a little, as items are small.
        let (mut t0, mut t1) = (0.0f64, reach);
        let mut hit = true;
        for a in 0..3 {
            let (l, h) = (lo[a] - 0.1, hi[a] + 0.1);
            if dir[a].abs() < 1e-9 {
                if eye[a] < l || eye[a] > h {
                    hit = false;
                    break;
                }
            } else {
                let (mut ta, mut tb) = ((l - eye[a]) / dir[a], (h - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
                if t0 > t1 {
                    hit = false;
                    break;
                }
            }
        }
        if hit && best.is_none_or(|(d, _)| t0 < d) {
            best = Some((t0, e.id()));
        }
    }
    best.map(|(_, id)| id)
}

fn measure(host: &dyn ClientHost, p: &mut Panel) {
    let tw = |t: &str| host.text_width(&Text::literal(t)).unwrap_or(t.chars().count() as i32 * 6) as f32;
    p.widths = p
        .lines
        .iter()
        .map(|l| match l {
            Line::Text { s, .. } => tw(s),
            Line::Hearts { health, max, absorption, per_row, as_text, decimals } => {
                if *as_text {
                    10.0 + tw(&heart_text(*health, *max, *absorption, *decimals))
                } else {
                    let n = ((max + absorption) / 2.0).ceil() as usize;
                    n.clamp(1, (*per_row).max(1)) as f32 * 8.0 + 1.0
                }
            }
            Line::Armor { armor, per_row, as_text } => {
                if *as_text {
                    10.0 + tw(&format!("{armor}"))
                } else {
                    ((armor / 2.0).ceil() as usize).clamp(1, (*per_row).max(1)) as f32 * 8.0 + 1.0
                }
            }
            Line::Tool { label, .. } => tw(label) + 2.0 + TOOL_ICON,
            Line::Stacks { items, arrow, label } => {
                let mut w = items.len() as f32 * 18.0 - 1.0;
                if arrow.is_some() {
                    w += 28.0;
                }
                if let Some(l) = label {
                    w += 3.0 + tw(l);
                }
                w
            }
            Line::Boxed { lines } => {
                lines.iter().map(|(l, _)| tw(l)).fold(0.0f32, f32::max) + 2.0 * BOX_PAD + 2.0
            }
        })
        .collect();
    // The title row has the harvest tool at its right.
    if p.tool.is_some() {
        if let Some(w) = p.widths.first_mut() {
            *w += 4.0 + TOOL_ICON;
        }
    }
    let text_w = p.widths.iter().copied().fold(0.0f32, f32::max);
    // The last line's 1 px gap below it is not part of the content.
    let text_h = (p.lines.iter().map(Line::height).sum::<f32>() - 1.0).max(0.0);
    let inset = BORDER + PAD;
    p.text_x = inset;
    p.icon_y = inset;
    let mut content_h = text_h;
    if p.icon.is_some() {
        p.text_x += ICON + GAP;
        // Centred beside the first two lines, taken as text lines however tall they are (a row
        // of stacks under the name leaves the icon by the name, as Jade does).
        let first_two: f32 =
            p.lines.iter().take(2).map(|l| l.height().min(LINE_H)).sum::<f32>().max(2.0 * LINE_H) - 1.0;
        let off = ((first_two - ICON) / 2.0).floor().max(0.0);
        p.icon_y = inset + off;
        content_h = content_h.max(off + ICON);
    }
    p.w = (p.text_x + text_w + inset).ceil();
    p.h = (inset + content_h + inset).ceil();
}

/// The text beside the single heart drawn for a large health pool.
fn heart_text(health: f32, max: f32, absorption: f32, decimals: bool) -> String {
    let num = |v: f32| {
        if decimals && v.fract().abs() >= 0.05 { format!("{:.1}", v) } else { format!("{:.0}", v.ceil()) }
    };
    if absorption > 0.0 {
        format!("{}/{} +{}", num(health), num(max), num(absorption))
    } else {
        format!("{}/{}", num(health), num(max))
    }
}

/// The mod the target comes from, in blue italics: always the panel's last line.
fn mod_name_line(cfg: &Config, p: &mut Panel, namespace: &str) {
    if cfg.show_mod_name {
        p.lines.push(Line::Text { s: format!("\u{a7}9\u{a7}o{}", mod_name(namespace)), color: 0xFF55_55FF });
    }
}

/// Jade's "core" lines, each off by default: the target's coordinates (or where it is from the
/// player), its distance, and the face of the block looked at.
fn core_lines(host: &dyn ClientHost, s: &mut State, cfg: &Config, p: &mut Panel, pos: [i32; 3], center: [f64; 3], face: Option<[i32; 3]>) {
    let me = host.local_player().and_then(|pl| pl.entity().position(host));
    if cfg.show_coordinates {
        let t = match me.filter(|_| cfg.relative_coordinates) {
            Some(m) => {
                let rel = [pos[0] - m[0].floor() as i32, pos[1] - m[1].floor() as i32, pos[2] - m[2].floor() as i32];
                trf(host, s, "gearbox_waila.relative_coordinates", &[&format!("{}, {}, {}", rel[0], rel[1], rel[2])])
            }
            None => trf(host, s, "gearbox_waila.coordinates", &[&format!("{}, {}, {}", pos[0], pos[1], pos[2])]),
        };
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if cfg.show_distance {
        if let Some(eye) = host.camera().map(|c| c.position).or(me) {
            let d = ((center[0] - eye[0]).powi(2) + (center[1] - eye[1]).powi(2) + (center[2] - eye[2]).powi(2)).sqrt();
            let t = trf(host, s, "gearbox_waila.distance", &[&format!("{d:.1}")]);
            p.lines.push(Line::Text { s: t, color: INFO });
        }
    }
    if cfg.show_facing {
        if let Some(f) = face {
            let dir = match f {
                [0, 1, 0] => "up",
                [0, -1, 0] => "down",
                [0, 0, -1] => "north",
                [0, 0, 1] => "south",
                [1, 0, 0] => "east",
                _ => "west",
            };
            let name = tr(host, s, &format!("gearbox_waila.dir.{dir}"));
            let t = trf(host, s, "gearbox_waila.face", &[&name]);
            p.lines.push(Line::Text { s: t, color: INFO });
        }
    }
}

// ---- blocks ----

fn block_panel(host: &dyn ClientHost, s: &mut State, cfg: &Config, pos: [i32; 3], state: BlockState, face: [i32; 3]) -> Option<Panel> {
    let block = state.block();
    let id = block.id(host);
    if id == "minecraft:air" || id.is_empty() {
        return None;
    }
    let mut p = Panel::default();
    p.icon = block_icon(host, block, &id);
    let name = block_name(host, s, block);
    let (ns, _) = split_id(&id);
    let ns = ns.to_owned();
    p.lines.push(Line::Text { s: name, color: WHITE });

    // The server's view of its block entity (a late reply about a block entity no longer there
    // is left out).
    let reply = s.reply.take();
    let has_entity = host.block_states().has_block_entity(state).unwrap_or(false);
    let reply = if has_entity { reply } else { None };
    if let Some(r) = &reply {
        if !r.custom_name.is_empty() {
            p.lines.insert(1, Line::Text { s: format!("\u{a7}o\"{}\"", r.custom_name), color: GOLD });
        }
    }
    if cfg.show_registry_name {
        p.lines.push(Line::Text { s: id.clone(), color: DIM });
    }

    if cfg.show_states {
        state_lines(host, s, &mut p, block, state, &id);
    }
    if cfg.show_enchant_power {
        // Bookshelves (and what a mod puts in the tag) give an enchanting table one level each.
        if id == "minecraft:bookshelf" || host.block_in_tag(block, "minecraft:enchantment_power_provider").unwrap_or(false) {
            let t = trf(host, s, "gearbox_waila.enchant_power", &["1"]);
            p.lines.push(Line::Text { s: t, color: INFO });
        }
    }
    if let Some(r) = &reply {
        block_entity_lines(host, s, cfg, &mut p, r, &id);
    }
    s.reply = reply;

    let harvests = if cfg.show_tool { tool_mark(host, s, cfg, &mut p, block, state, &id) } else { None };
    let center = [pos[0] as f64 + 0.5, pos[1] as f64 + 0.5, pos[2] as f64 + 0.5];
    core_lines(host, s, cfg, &mut p, pos, center, Some(face));
    mod_name_line(cfg, &mut p, &ns);
    // Break progress while mining it: a line along the bottom edge.
    if let Some(player) = host.local_player() {
        if let Some(BlockBreakingState::Breaking { position, progress, .. }) = player.block_breaking(host) {
            if [position.x, position.y, position.z] == pos && progress > 0.0 {
                p.progress = Some((progress.clamp(0.0, 1.0), harvests != Some(false)));
            }
        }
    }
    Some(p)
}

fn block_icon(host: &dyn ClientHost, block: BlockKey, id: &str) -> Option<ItemStack> {
    match id {
        "minecraft:water" => return item_stack(host, "minecraft:water_bucket"),
        "minecraft:lava" => return item_stack(host, "minecraft:lava_bucket"),
        _ => {}
    }
    let item = host.block_item(block)?;
    if item.id(host) == "minecraft:air" {
        return None;
    }
    Some(ItemStack::of(item))
}

fn prop<'a>(bs: &'a BlockStates<'_>, state: BlockState, name: &str) -> Option<&'a str> {
    state.property(bs, name).ok().flatten()
}

fn state_lines(host: &dyn ClientHost, s: &mut State, p: &mut Panel, block: BlockKey, state: BlockState, id: &str) {
    let bs = host.block_states();
    if !s.definitions.contains_key(&block) {
        let def = bs.definition(block).unwrap_or_default();
        s.definitions.insert(block, def);
    }
    let path = split_id(id).1;
    // Growth: an `age` property (crops, stems, nether wart, cocoa, berries, saplings' `stage`).
    if let Some(age) = prop(&bs, state, "age").and_then(|v| v.parse::<i32>().ok()) {
        let max = s.definitions[&block]
            .iter()
            .find(|d| d.name == "age")
            .and_then(|d| d.values.iter().filter_map(|v| v.parse::<i32>().ok()).max())
            .unwrap_or(age);
        if max > 0 && !matches!(path, "fire" | "soul_fire" | "frosted_ice" | "kelp" | "cave_vines" | "twisting_vines" | "weeping_vines" | "sugar_cane" | "cactus" | "bamboo") {
            if age >= max {
                let t = tr(host, s, "gearbox_waila.growth.mature");
                p.lines.push(Line::Text { s: t, color: GOOD });
            } else {
                let pct = (age as f32 * 100.0 / max as f32).round() as i32;
                let t = trf(host, s, "gearbox_waila.growth", &[&format!("{pct}%"), &age.to_string(), &max.to_string()]);
                p.lines.push(Line::Text { s: t, color: INFO });
            }
        }
    }
    if let Some(v) = prop(&bs, state, "power") {
        let t = trf(host, s, "gearbox_waila.power", &[v]);
        p.lines.push(Line::Text { s: t, color: REDSTONE });
    }
    if let Some(v) = prop(&bs, state, "delay") {
        let t = trf(host, s, "gearbox_waila.delay", &[v]);
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if let Some(v) = prop(&bs, state, "mode") {
        if path == "comparator" {
            let t = tr(host, s, if v == "subtract" { "gearbox_waila.mode.subtract" } else { "gearbox_waila.mode.compare" });
            p.lines.push(Line::Text { s: t, color: INFO });
        }
    }
    if prop(&bs, state, "locked") == Some("true") && path == "repeater" {
        let t = tr(host, s, "gearbox_waila.locked");
        p.lines.push(Line::Text { s: t, color: GOLD });
    }
    if let Some(note) = prop(&bs, state, "note").and_then(|v| v.parse::<i32>().ok()) {
        const NAMES: [&str; 12] = ["F#", "G", "G#", "A", "A#", "B", "C", "C#", "D", "D#", "E", "F"];
        let octave = 3 + (note + 6) / 12;
        let name = format!("{}{} ({})", NAMES[(note.rem_euclid(12)) as usize], octave, note);
        let mut t = trf(host, s, "gearbox_waila.note", &[&name]);
        if let Some(inst) = prop(&bs, state, "instrument") {
            let key = format!("gearbox_waila.instrument.{inst}");
            let iname = tr_opt(host, s, &key).unwrap_or_else(|| words(inst));
            t.push_str(" \u{b7} ");
            t.push_str(&iname);
        }
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if let Some(v) = prop(&bs, state, "honey_level") {
        let t = trf(host, s, "gearbox_waila.honey", &[v, "5"]);
        p.lines.push(Line::Text { s: t, color: GOLD });
    }
    if let Some(v) = prop(&bs, state, "level") {
        let max = match path {
            "composter" => Some("8"),
            "water_cauldron" | "powder_snow_cauldron" => Some("3"),
            "light" => Some("15"),
            _ => None,
        };
        if let Some(max) = max {
            let t = trf(host, s, "gearbox_waila.level", &[v, max]);
            p.lines.push(Line::Text { s: t, color: INFO });
        }
    }
    if let Some(v) = prop(&bs, state, "bites").and_then(|v| v.parse::<i32>().ok()) {
        let t = trf(host, s, "gearbox_waila.slices", &[&(7 - v).to_string()]);
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if let Some(v) = prop(&bs, state, "charges") {
        let t = trf(host, s, "gearbox_waila.charges", &[v, "4"]);
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if let Some(v) = prop(&bs, state, "moisture") {
        let t = trf(host, s, "gearbox_waila.moisture", &[v, "7"]);
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if matches!(path, "lever") || path.ends_with("_button") || path.ends_with("_pressure_plate") || path == "daylight_detector" {
        if let Some(v) = prop(&bs, state, "powered") {
            let on = v == "true";
            let t = tr(host, s, if on { "gearbox_waila.state.on" } else { "gearbox_waila.state.off" });
            p.lines.push(Line::Text { s: t, color: if on { REDSTONE } else { DIM } });
        }
    }
    if path.ends_with("_door") || path.ends_with("_trapdoor") || path.ends_with("_fence_gate") || path == "barrel" {
        if let Some(v) = prop(&bs, state, "open") {
            let t = tr(host, s, if v == "true" { "gearbox_waila.state.open" } else { "gearbox_waila.state.closed" });
            p.lines.push(Line::Text { s: t, color: DIM });
        }
    }
    if prop(&bs, state, "waterlogged") == Some("true") {
        let t = tr(host, s, "gearbox_waila.waterlogged");
        p.lines.push(Line::Text { s: t, color: 0xFF60_A0FF });
    }
}

fn block_entity_lines(host: &dyn ClientHost, s: &mut State, cfg: &Config, p: &mut Panel, r: &InfoReply, _id: &str) {
    let path = split_id(&r.type_id).1.to_owned();
    if r.flags & F_LOCKED != 0 {
        let t = tr(host, s, "gearbox_waila.contents_locked");
        p.lines.push(Line::Text { s: t, color: DIM });
        return;
    }
    let mut stacks: Vec<(ItemStack, i32, u8)> = Vec::new();
    for (i, snbt) in r.stacks.iter().enumerate() {
        if let Some(st) = stack_from(host, s, snbt) {
            stacks.push((st, r.counts.get(i).copied().unwrap_or(1), r.roles.get(i).copied().unwrap_or(ROLE_CONTENT)));
        }
    }
    let frac = if r.progress_total > 0 { (r.progress as f32 / r.progress_total as f32).clamp(0.0, 1.0) } else { 0.0 };
    let by_role = |role: u8| -> Vec<(ItemStack, i32)> {
        stacks.iter().filter(|(_, _, r)| *r == role).map(|(st, n, _)| (st.clone(), *n)).collect()
    };
    let is_furnace = path.ends_with("furnace") || path == "smoker";
    if is_furnace || path == "brewing_stand" {
        let mut items = by_role(ROLE_INPUT);
        items.extend(by_role(ROLE_FUEL));
        let at = items.len();
        items.extend(by_role(ROLE_OUTPUT));
        items.extend(by_role(ROLE_BOTTLE));
        if !items.is_empty() || r.progress_total > 0 {
            p.lines.push(Line::Stacks { items, arrow: Some((at, frac)), label: None });
        }
        if is_furnace && r.fuel > 0 {
            let t = trf(host, s, "gearbox_waila.burn_time", &[&clock(r.fuel)]);
            p.lines.push(Line::Text { s: t, color: 0xFFFF_A040 });
        } else if path == "brewing_stand" {
            let t = trf(host, s, "gearbox_waila.brew_fuel", &[&r.fuel.to_string(), "20"]);
            p.lines.push(Line::Text { s: t, color: 0xFFFF_A040 });
        }
        if r.progress_total > 0 && r.progress > 0 {
            let pct = (frac * 100.0).round() as i32;
            let t = trf(host, s, "gearbox_waila.progress", &[&format!("{pct}%")]);
            p.lines.push(Line::Text { s: t, color: INFO });
        }
        return;
    }
    // Single-item holders: a jukebox's disc, a lectern's book, a pot's item.
    if matches!(path.as_str(), "jukebox" | "lectern" | "decorated_pot") {
        if let Some((st, n, _)) = stacks.first() {
            let mut label = host.hover_name(st);
            // A disc: its song (`jukebox_song.<ns>.<name>`), as the disc's tooltip shows it.
            let item_id = st.item().id(host);
            if let Some(song) = item_id.strip_prefix("minecraft:music_disc_") {
                if let Some(t) = tr_opt(host, s, &format!("jukebox_song.minecraft.{song}")) {
                    label = t;
                }
            }
            if *n > 1 {
                label = format!("{label} \u{d7}{n}");
            }
            p.lines.push(Line::Stacks { items: vec![(st.clone(), 1)], arrow: None, label: Some(label) });
        } else if path == "jukebox" {
            let t = tr(host, s, "gearbox_waila.empty");
            p.lines.push(Line::Text { s: t, color: DIM });
        }
    }
    for extra in &r.extras {
        let Some((k, v)) = extra.split_once('=') else { continue };
        let t = match k {
            "spawner" => {
                let name = entity_type_name(host, s, v);
                trf(host, s, "gearbox_waila.spawner", &[&name])
            }
            "page" => trf(host, s, "gearbox_waila.page", &[v]),
            "bees" => trf(host, s, "gearbox_waila.bees", &[v]),
            "command" => format!("/{}", v.trim_start_matches('/')),
            _ => continue,
        };
        p.lines.push(Line::Text { s: t, color: INFO });
    }
    if path == "campfire" || path == "soul_campfire" {
        if !stacks.is_empty() {
            let items: Vec<(ItemStack, i32)> = stacks.iter().map(|(st, n, _)| (st.clone(), *n)).collect();
            p.lines.push(Line::Stacks { items, arrow: None, label: None });
            if r.progress_total > 0 {
                let pct = (frac * 100.0).round() as i32;
                let t = trf(host, s, "gearbox_waila.progress", &[&format!("{pct}%")]);
                p.lines.push(Line::Text { s: t, color: 0xFFFF_A040 });
            }
        }
        return;
    }
    if matches!(path.as_str(), "jukebox" | "lectern" | "decorated_pot") {
        return;
    }
    // Containers.
    if r.flags & F_LOOT != 0 && stacks.is_empty() {
        let t = tr(host, s, "gearbox_waila.loot");
        p.lines.push(Line::Text { s: t, color: 0xFFAA_AAAA });
        return;
    }
    if !stacks.is_empty() {
        let per_row = 9usize;
        let all: Vec<(ItemStack, i32)> = stacks.iter().map(|(st, n, _)| (st.clone(), *n)).collect();
        let rows = all.len().div_ceil(per_row);
        for (i, chunk) in all.chunks(per_row).enumerate() {
            let label = (i + 1 == rows && r.more > 0).then(|| trf(host, s, "gearbox_waila.more", &[&r.more.to_string()]));
            p.lines.push(Line::Stacks { items: chunk.to_vec(), arrow: None, label });
        }
    } else if r.flags & F_HAS_ITEMS == 0 && cfg.show_block_entity && is_container(&path) {
        let t = tr(host, s, "gearbox_waila.empty");
        p.lines.push(Line::Text { s: t, color: DIM });
    }
}

fn is_container(path: &str) -> bool {
    matches!(
        path,
        "chest" | "trapped_chest" | "barrel" | "shulker_box" | "hopper" | "dispenser" | "dropper" | "crafter" | "chiseled_bookshelf" | "shelf"
    ) || path.ends_with("shulker_box")
}

// ---- tools ----

const TOOLS: [(&str, &str); 4] = [
    ("pickaxe", "minecraft:mineable/pickaxe"),
    ("axe", "minecraft:mineable/axe"),
    ("shovel", "minecraft:mineable/shovel"),
    ("hoe", "minecraft:mineable/hoe"),
];

/// Sets the harvest tool shown on the title row (Jade's harvest tool icon): the lowest tool that
/// harvests the block, ticked when the held item is a right tool for it and crossed when the
/// block needs a tool the held item isn't. Answers whether the block will drop (None: no rule).
fn tool_mark(host: &dyn ClientHost, s: &mut State, cfg: &Config, p: &mut Panel, block: BlockKey, state: BlockState, id: &str) -> Option<bool> {
    let hardness = host.block_states().destroy_speed(state).unwrap_or(0.0);
    if hardness < 0.0 {
        if cfg.tool_unbreakable {
            let t = tr(host, s, "gearbox_waila.unbreakable");
            p.lines.push(Line::Text { s: t, color: BAD });
        }
        return Some(false);
    }
    let creative = host.local_player().and_then(|pl| pl.is_creative(host)).unwrap_or(false);
    if creative && !cfg.tool_in_creative {
        return None;
    }
    let tool = TOOLS.iter().find(|(_, tag)| host.block_in_tag(block, tag).unwrap_or(false)).map(|(t, _)| *t)?;
    let tier = if host.block_in_tag(block, "minecraft:needs_diamond_tool").unwrap_or(false) {
        3
    } else if host.block_in_tag(block, "minecraft:needs_iron_tool").unwrap_or(false) {
        2
    } else if host.block_in_tag(block, "minecraft:needs_stone_tool").unwrap_or(false) {
        1
    } else {
        0
    };
    // Vanilla's `requiresCorrectToolForDrops` isn't readable: blocks needing a tier, and
    // pickaxe blocks, are taken to need the tool to drop anything.
    let requires = tier > 0 || tool == "pickaxe";
    let held = host
        .local_player()
        .and_then(|pl| host.living(pl.entity()))
        .and_then(|l| l.hand_item(host, Hand::Main));
    let held_key = held.as_ref().map(|h| h.item());
    let correct = match &s.tool_cache {
        Some((k, v)) if *k == (held_key, block) => *v,
        _ => {
            let v = held_key.and_then(|k| tool_correct(host, s, k, block, id));
            s.tool_cache = Some(((held_key, block), v));
            v
        }
    };
    let tier_name = ["wooden", "stone", "iron", "diamond"][tier];
    let ok = if correct == Some(true) {
        Some(true)
    } else if requires {
        Some(false)
    } else {
        None
    };
    // Without "effective tools", only a tool the block needs to drop anything is shown.
    if !requires && !cfg.tool_effective {
        return None;
    }
    if let Some(icon) = item_stack(host, &format!("minecraft:{tier_name}_{tool}")) {
        let mark = ToolMark { icon, ok };
        if cfg.tool_new_line {
            let label = tr(host, s, "gearbox_waila.tool_line");
            p.lines.push(Line::Tool { label, mark });
        } else {
            p.tool = Some(mark);
        }
    }
    Some(ok != Some(false))
}

/// Whether held item `item` drops `block`, by its `minecraft:tool` component's rules
/// (`Tool.isCorrectForDrops`): the first rule naming the block with `correct_for_drops` decides.
/// None for an item without the component.
fn tool_correct(host: &dyn ClientHost, s: &mut State, item: ItemKey, block: BlockKey, id: &str) -> Option<bool> {
    let tool = host.item_default_component(item, "minecraft:tool")?;
    let Tag::Compound(c) = &tool else { return None };
    let rules = nbt::list(c, "rules")?;
    {
        let key = format!("tool:{}", item.id(host));
        let mut text = String::new();
        nbt::snbt(&tool, &mut text);
        log_once(s, &key, || format!("waila: tool component of {}: {}", item.id(host), text.chars().take(400).collect::<String>()));
    }
    for rule in rules {
        let Tag::Compound(r) = rule else { continue };
        let Some(correct) = nbt::get(r, "correct_for_drops").and_then(nbt::as_int) else { continue };
        let matches = match nbt::get(r, "blocks") {
            Some(Tag::String(b)) => block_matches(host, block, id, &b.to_string_lossy()),
            Some(Tag::List(l)) => l.iter().any(|t| match t {
                Tag::String(b) => block_matches(host, block, id, &b.to_string_lossy()),
                _ => false,
            }),
            _ => false,
        };
        if matches {
            return Some(correct != 0);
        }
    }
    Some(false)
}

fn block_matches(host: &dyn ClientHost, block: BlockKey, id: &str, spec: &str) -> bool {
    if let Some(tag) = spec.strip_prefix('#') {
        host.block_in_tag(block, tag).unwrap_or(false)
    } else {
        let spec_full = if spec.contains(':') { spec.to_owned() } else { format!("minecraft:{spec}") };
        spec_full == id
    }
}

// ---- entities ----

fn entity_panel(host: &dyn ClientHost, s: &mut State, cfg: &Config, id: u32) -> Option<Panel> {
    let e = host.entity(id)?;
    let reply = s.reply.take();
    let type_id = e
        .kind(host)
        .map(|k| k.id(host))
        .filter(|k| !k.is_empty())
        .or_else(|| reply.as_ref().map(|r| r.type_id.clone()).filter(|t| !t.is_empty()))
        .unwrap_or_default();
    let mut p = Panel::default();
    let item_stack_entity = reply
        .as_ref()
        .filter(|r| r.kind == TARGET_ENTITY && !r.stacks.is_empty() && r.flags & F_LIVING == 0)
        .and_then(|r| stack_from(host, s, &r.stacks[0]).map(|st| (st, r.counts.first().copied().unwrap_or(1))));
    let mut name = e.name(host).filter(|n| !n.is_empty()).unwrap_or_else(|| {
        if type_id.is_empty() { "?".to_owned() } else { entity_type_name(host, s, &type_id) }
    });
    if let Some((st, n)) = &item_stack_entity {
        p.icon = Some(st.clone());
        name = host.hover_name(st);
        if *n > 1 {
            name = format!("{name} \u{d7}{n}");
        }
    }
    let ns = if type_id.is_empty() { "minecraft".to_owned() } else { split_id(&type_id).0.to_owned() };
    p.lines.push(Line::Text { s: name, color: WHITE });
    if cfg.show_registry_name && !type_id.is_empty() {
        p.lines.push(Line::Text { s: type_id.clone(), color: DIM });
    }

    if let Some(r) = &reply {
        if r.flags & F_LIVING != 0 {
            let per_row = cfg.hearts_per_row;
            if cfg.show_health && r.max_health > 0.0 {
                let as_text = r.max_health > cfg.max_hearts;
                p.lines.push(Line::Hearts {
                    health: r.health,
                    max: r.max_health,
                    absorption: r.absorption,
                    per_row,
                    as_text,
                    decimals: cfg.health_decimals,
                });
            }
            if cfg.show_armor && r.armor > 0.0 {
                p.lines.push(Line::Armor { armor: r.armor, per_row, as_text: r.armor > cfg.max_armor });
            }
            // Jade's order: owner, effects, then the timers and a mount's stats.
            if !r.owner.is_empty() || r.flags & F_TAMED != 0 {
                let owner = if r.owner.is_empty() { "?".to_owned() } else { r.owner.clone() };
                let t = trf(host, s, "gearbox_waila.owner", &[&owner]);
                p.lines.push(Line::Text { s: t, color: DIM });
            }
            if r.flags & F_MERCHANT != 0 && !r.profession.is_empty() {
                let prof = r.profession.rsplit(':').next().unwrap_or(&r.profession).to_owned();
                if prof != "none" {
                    let pname = tr_opt(host, s, &format!("entity.minecraft.villager.{prof}")).unwrap_or_else(|| words(&prof));
                    let lvl = tr_opt(host, s, &format!("merchant.level.{}", r.merchant_level))
                        .unwrap_or_else(|| r.merchant_level.to_string());
                    p.lines.push(Line::Text { s: format!("{pname} - {lvl}"), color: DIM });
                }
            }
            if cfg.show_effects && !r.effects.is_empty() {
                let mut fx_lines = Vec::new();
                for (i, fx) in r.effects.iter().enumerate() {
                    let (fns, fpath) = split_id(fx);
                    let fname = tr_opt(host, s, &format!("effect.{fns}.{fpath}")).unwrap_or_else(|| words(fpath));
                    let amp = r.effect_amp.get(i).copied().unwrap_or(0);
                    let ticks = r.effect_ticks.get(i).copied().unwrap_or(0);
                    let lvl = if amp > 0 { format!(" {}", roman(amp + 1)) } else { String::new() };
                    let dur = if ticks < 0 { "\u{221e}".to_owned() } else { mmss(ticks) };
                    let color = if harmful_effect(fpath) { HARMFUL } else { BENEFICIAL };
                    fx_lines.push((format!("{fname}{lvl} ({dur})"), color));
                }
                p.lines.push(Line::Boxed { lines: fx_lines });
            }
            if cfg.show_mob_details {
                let shift = s.shift;
                mob_extra_lines(host, s, &mut p, r, shift);
            }
        }
    }
    s.reply = reply;
    if let Some([lo, hi]) = e.bounding_box(host) {
        let center = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
        let feet = [center[0].floor() as i32, lo[1].floor() as i32, center[2].floor() as i32];
        core_lines(host, s, cfg, &mut p, feet, center, None);
    }
    mod_name_line(cfg, &mut p, &ns);
    Some(p)
}

/// Growing time, breeding cooldown, the next egg, a zombie villager's cure, then a mount's jump
/// height, speed and a llama's strength, as Jade words them ("label: value").
fn mob_extra_lines(host: &dyn ClientHost, s: &mut State, p: &mut Panel, r: &InfoReply, shift: bool) {
    let secs = |s: &mut State, ticks: i32| trf(host, s, "gearbox_waila.seconds", &[&((ticks.max(0) + 19) / 20).to_string()]);
    let mut push = |s: &mut State, key: &str, v: &str| {
        let t = trf(host, s, key, &[v]);
        p.lines.push(Line::Text { s: t, color: DIM });
    };
    if r.flags & F_BABY != 0 && r.age > 0 {
        let v = secs(s, r.age);
        push(s, "gearbox_waila.grow_time", &v);
    } else if r.flags & F_BABY == 0 && r.age < 0 {
        let v = secs(s, -r.age);
        push(s, "gearbox_waila.breed_cooldown", &v);
    }
    let extra = |k: &str| r.extras.iter().find_map(|e| e.strip_prefix(k).and_then(|v| v.strip_prefix('=')));
    let ticks = |v: &str| v.parse::<i32>().unwrap_or(0);
    if let Some(v) = extra("egg") {
        let v = secs(s, ticks(v));
        push(s, "gearbox_waila.next_egg", &v);
    }
    if let Some(v) = extra("cure") {
        let v = secs(s, ticks(v));
        push(s, "gearbox_waila.cure_time", &v);
    }
    if let Some(v) = extra("strength") {
        push(s, "gearbox_waila.strength", v);
    }
    // With Shift, a horse's stats beside the best a horse can have.
    let horse = shift && r.type_id == "minecraft:horse";
    if let Some(v) = extra("jump") {
        let v = if horse { format!("{v} / {HORSE_MAX_JUMP}") } else { v.to_owned() };
        push(s, "gearbox_waila.jump", &v);
    }
    if let Some(v) = extra("speed") {
        let v = if horse { format!("{v} / {HORSE_MAX_SPEED}") } else { v.to_owned() };
        push(s, "gearbox_waila.speed", &v);
    }
}

/// Minutes and seconds with two digits each, as Jade shows effect durations ("02:54").
fn mmss(ticks: i32) -> String {
    let secs = (ticks.max(0) + 19) / 20;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Vanilla's harmful effects (drawn red; the rest green).
fn harmful_effect(path: &str) -> bool {
    matches!(
        path,
        "slowness" | "mining_fatigue" | "instant_damage" | "nausea" | "blindness" | "hunger" | "weakness"
            | "poison" | "wither" | "levitation" | "unluck" | "bad_omen" | "darkness" | "wind_charged"
            | "weaving" | "oozing" | "infested" | "raid_omen" | "trial_omen"
    )
}

// ---- drawing ----

pub fn draw_hud(host: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
    let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    if event.gui_hidden || !host.playing() {
        return;
    }
    // The debug screen covers the top of the screen: stay out of its way.
    if debug_overlay_shown(frame) {
        return;
    }
    let cfg = config::get();
    let g = STATE.lock().unwrap();
    let Some(s) = g.as_ref() else { return };
    if !s.enabled.unwrap_or(true) {
        return;
    }
    let Some(p) = s.panel.as_ref() else { return };
    let draw = &mut *event.batch;
    let screen = draw.size();
    let scale = cfg.scale;
    let x = ((screen[0] - p.w * scale) / 2.0 + cfg.offset_x).round();
    let y = cfg.offset_y.round();
    let mut t = Painter { draw, x, y, s: scale };
    draw_panel(&mut t, p, &cfg);
}

/// Draws in panel-local GUI pixels, placed at (`x`, `y`) and scaled by `s`. Fills, quads, items
/// and sprites are placed by hand; text is scaled through the GUI pose (`gui_paint`).
struct Painter<'a> {
    draw: &'a mut dyn DrawContext,
    x: f32,
    y: f32,
    s: f32,
}

impl Painter<'_> {
    fn scaled(&self) -> bool {
        (self.s - 1.0).abs() > 0.01
    }
    fn pt(&self, p: [f32; 2]) -> [f32; 2] {
        [self.x + p[0] * self.s, self.y + p[1] * self.s]
    }
    fn fill(&mut self, r: [f32; 4], argb: u32) {
        let [x, y] = self.pt([r[0], r[1]]);
        self.draw.fill([x, y, r[2] * self.s, r[3] * self.s], argb);
    }
    fn quad(&mut self, q: [[f32; 2]; 4], argb: u32) {
        let q = [self.pt(q[0]), self.pt(q[1]), self.pt(q[2]), self.pt(q[3])];
        self.draw.quad(q, argb);
    }
    fn text(&mut self, text: &str, at: [f32; 2], argb: u32) {
        if !self.scaled() {
            self.draw.text(text, [self.x + at[0], self.y + at[1]], argb, true);
            return;
        }
        let [x, y] = self.pt(at);
        let _ = self.draw.gui_paint(&[
            GuiDraw::Push(vec![PoseOp::Translate(x, y), PoseOp::Scale(self.s, self.s)]),
            GuiDraw::Text { text: Text::literal(text), x: 0, y: 0, color: argb, shadow: true },
            GuiDraw::Pop,
        ]);
    }
    fn item(&mut self, st: &ItemStack, at: [f32; 2], size: f32) {
        let p = self.pt(at);
        self.draw.item_stack(st, p, size * self.s);
    }
    fn sprite(&mut self, sprite: &'static str, at: [f32; 2], size: [f32; 2]) {
        use mod_api::client::hud_layout::Blend;
        let [x, y] = self.pt(at);
        let _ = self.draw.gui_paint(&[GuiDraw::Sprite {
            sprite: sprite.into(),
            x: x.round() as i32,
            y: y.round() as i32,
            w: (size[0] * self.s).round() as i32,
            h: (size[1] * self.s).round() as i32,
            region: None,
            color: 0xFFFF_FFFF,
            blend: Blend::Textured,
        }]);
    }
    fn clip(&mut self, r: [f32; 4]) {
        let [x, y] = self.pt([r[0], r[1]]);
        let _ = self.draw.push_clip([x, y, r[2] * self.s, r[3] * self.s]);
    }
    fn unclip(&mut self) {
        let _ = self.draw.pop_clip();
    }
}

use mod_api::client::hud_layout::PoseOp;

fn draw_panel(t: &mut Painter<'_>, p: &Panel, cfg: &Config) {
    let alpha = cfg.background_alpha.min(255);
    let bg = (alpha << 24) | 0x0012_1212;
    let border = (alpha.max(1) << 24) | 0x0034_3434;
    frame(t, [0.0, 0.0, p.w, p.h], bg, border);

    if let Some(icon) = &p.icon {
        t.item(icon, [BORDER + PAD, p.icon_y], ICON);
    }
    let cx = p.text_x;
    let mut ly = BORDER + PAD;
    for (li, line) in p.lines.iter().enumerate() {
        let h = line.height();
        match line {
            Line::Text { s, color } => match kv_split(s, *color) {
                // "Label: value" lines: a grey label and a white value, as Jade draws them.
                Some((label, value)) => {
                    t.text(label, [cx, ly], DIM);
                    let x = cx + t.draw.text_width(label) as f32;
                    t.text(value, [x, ly], WHITE);
                }
                None => t.text(s, [cx, ly], *color),
            },
            Line::Hearts { health, max, absorption, per_row, as_text, decimals } => {
                draw_hearts(t, [cx, ly], *health, *max, *absorption, *per_row, *as_text, *decimals)
            }
            Line::Armor { armor, per_row, as_text } => draw_armor(t, [cx, ly], *armor, *per_row, *as_text),
            Line::Tool { label, mark } => {
                t.text(label, [cx, ly + 2.0], DIM);
                let tx = cx + t.draw.text_width(label) as f32 + 2.0;
                draw_tool(t, mark, [tx, ly]);
            }
            Line::Stacks { items, arrow, label } => {
                let mut ix = cx;
                for (i, (st, n)) in items.iter().enumerate() {
                    if let Some((at, frac)) = arrow {
                        if *at == i {
                            draw_arrow(t, [ix + 2.0, ly + 1.0], *frac);
                            ix += 28.0;
                        }
                    }
                    draw_stack(t, st, *n, [ix, ly]);
                    ix += 18.0;
                }
                if let Some((at, frac)) = arrow {
                    if *at >= items.len() {
                        draw_arrow(t, [ix + 2.0, ly + 1.0], *frac);
                        ix += 28.0;
                    }
                }
                if let Some(l) = label {
                    t.text(l, [ix + 2.0, ly + 4.0], INFO);
                }
            }
            Line::Boxed { lines } => {
                let w = p.widths.get(li).copied().unwrap_or(0.0);
                let color = lines.first().map(|l| l.1).unwrap_or(BENEFICIAL);
                let edge = (color & 0x00FF_FFFF) | 0xC000_0000;
                let bh = h - 1.0;
                t.fill([cx, ly, w, 1.0], edge);
                t.fill([cx, ly + bh - 1.0, w, 1.0], edge);
                t.fill([cx, ly, 1.0, bh], edge);
                t.fill([cx + w - 1.0, ly, 1.0, bh], edge);
                for (k, (l, c)) in lines.iter().enumerate() {
                    t.text(l, [cx + 1.0 + BOX_PAD, ly + 1.0 + BOX_PAD + k as f32 * LINE_H], *c);
                }
            }
        }
        ly += h;
    }

    // The harvest tool, right-aligned on the title row, with its tick or cross.
    if let Some(tool) = &p.tool {
        let tx = p.w - BORDER - PAD - TOOL_ICON + 1.0;
        let ty = BORDER + PAD - 2.0;
        draw_tool(t, tool, [tx, ty]);
    }

    // Break progress: a 1 px line along the bottom edge.
    if let Some((frac, drops)) = p.progress {
        let w = ((p.w - 2.0) * frac).round();
        if w > 0.0 {
            t.fill([1.0, p.h - 1.0, w, 1.0], if drops { 0xFFE6_E6E6 } else { 0xFFFF_5555 });
        }
    }
}

/// Small pixel marks over the tool icon, with a dark shadow as text has.
const TICK: [(f32, f32); 7] = [(0.0, 2.0), (1.0, 3.0), (2.0, 4.0), (3.0, 3.0), (4.0, 2.0), (5.0, 1.0), (6.0, 0.0)];
const CROSS: [(f32, f32); 9] =
    [(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0), (4.0, 4.0), (4.0, 0.0), (3.0, 1.0), (1.0, 3.0), (0.0, 4.0)];

fn draw_pixels(t: &mut Painter<'_>, at: [f32; 2], px: &[(f32, f32)], argb: u32) {
    for &(x, y) in px {
        t.fill([at[0] + x + 1.0, at[1] + y + 1.0, 1.0, 1.0], 0xFF20_2020);
        t.fill([at[0] + x + 1.0, at[1] + y, 1.0, 1.0], 0xFF20_2020);
    }
    for &(x, y) in px {
        t.fill([at[0] + x, at[1] + y, 1.0, 1.0], argb);
    }
}

fn draw_tool(t: &mut Painter<'_>, tool: &ToolMark, [tx, ty]: [f32; 2]) {
    t.item(&tool.icon, [tx, ty], TOOL_ICON);
    match tool.ok {
        Some(true) => draw_tick(t, [tx + 6.0, ty + 7.0]),
        Some(false) => draw_cross(t, [tx + 7.0, ty + 7.0]),
        None => {}
    }
}

fn draw_tick(t: &mut Painter<'_>, at: [f32; 2]) {
    draw_pixels(t, at, &TICK, 0xFF55_FF55);
}

fn draw_cross(t: &mut Painter<'_>, at: [f32; 2]) {
    draw_pixels(t, at, &CROSS, 0xFFFF_5555);
}

/// The panel's box: a 1 px border round a translucent fill, its corner pixels left out (a
/// rounding of one). Every pixel is filled once, so translucent colours blend evenly.
fn frame(t: &mut Painter<'_>, r: [f32; 4], bg: u32, border: u32) {
    let [x, y, w, h] = r;
    if w < 4.0 || h < 4.0 {
        t.fill(r, bg);
        return;
    }
    t.fill([x + 1.0, y, w - 2.0, 1.0], border);
    t.fill([x + 1.0, y + h - 1.0, w - 2.0, 1.0], border);
    t.fill([x, y + 1.0, 1.0, h - 2.0], border);
    t.fill([x + w - 1.0, y + 1.0, 1.0, h - 2.0], border);
    t.fill([x + 1.0, y + 1.0, w - 2.0, h - 2.0], bg);
}

fn draw_stack(t: &mut Painter<'_>, st: &ItemStack, n: i32, at: [f32; 2]) {
    if !t.scaled() {
        // The slot's own count text, as in an inventory.
        let p = t.pt(at);
        if n > 1 {
            t.draw.gui_draw_item_with(st, p, Some(&count_label(n)));
        } else {
            t.draw.gui_draw_item_with(st, p, None);
        }
        return;
    }
    t.item(st, at, 16.0);
    if n > 1 {
        let label = count_label(n);
        let w = t.draw.text_width(&label);
        t.text(&label, [at[0] + 17.0 - w, at[1] + 9.0], WHITE);
    }
}

fn count_label(n: i32) -> String {
    if n >= 10_000 {
        format!("{}k", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}k", n as f32 / 1000.0)
    } else {
        n.to_string()
    }
}

fn draw_arrow(t: &mut Painter<'_>, at: [f32; 2], frac: f32) {
    // A grey arrow, filled white as far as the progress.
    let full = 22.0;
    arrow_shape(t, at, full, 0x9060_6060);
    if frac > 0.0 {
        t.clip([at[0], at[1], (full * frac).max(1.0), 16.0]);
        arrow_shape(t, at, full, 0xFFFF_FFFF);
        t.unclip();
    }
}

/// A right-pointing arrow `len` long, 14 high, at `at`.
fn arrow_shape(t: &mut Painter<'_>, at: [f32; 2], len: f32, argb: u32) {
    let [x, y] = at;
    let shaft = len - 7.0;
    t.fill([x, y + 5.0, shaft, 4.0], argb);
    t.quad([[x + shaft, y], [x + shaft, y + 14.0], [x + len, y + 7.0], [x + len, y + 7.0]], argb);
}

#[allow(clippy::too_many_arguments)]
fn draw_hearts(t: &mut Painter<'_>, at: [f32; 2], health: f32, max: f32, absorption: f32, per_row: usize, as_text: bool, decimals: bool) {
    let per_row = per_row.max(1);
    if as_text {
        t.sprite("hud/heart/container", at, [9.0, 9.0]);
        t.sprite("hud/heart/full", at, [9.0, 9.0]);
        t.text(&heart_text(health, max, absorption, decimals), [at[0] + 10.0, at[1] + 1.0], WHITE);
        return;
    }
    let containers = (max / 2.0).ceil() as usize;
    let extra = (absorption / 2.0).ceil() as usize;
    let half_points = health.ceil() as usize;
    for i in 0..containers + extra {
        let p = [at[0] + (i % per_row) as f32 * 8.0, at[1] + (i / per_row) as f32 * HEART_ROW];
        t.sprite("hud/heart/container", p, [9.0, 9.0]);
        if i < containers {
            let pts = half_points.saturating_sub(i * 2);
            if pts >= 2 {
                t.sprite("hud/heart/full", p, [9.0, 9.0]);
            } else if pts == 1 {
                t.sprite("hud/heart/half", p, [9.0, 9.0]);
            }
        } else {
            let pts = (absorption.ceil() as usize).saturating_sub((i - containers) * 2);
            if pts >= 2 {
                t.sprite("hud/heart/absorbing_full", p, [9.0, 9.0]);
            } else if pts == 1 {
                t.sprite("hud/heart/absorbing_half", p, [9.0, 9.0]);
            }
        }
    }
}

/// Splits a "label: value" line (full-width or ASCII colon) into its label, colon included, and
/// value. The title (white) and commands are drawn whole.
fn kv_split(s: &str, color: u32) -> Option<(&str, &str)> {
    if color == WHITE || s.starts_with('/') {
        return None;
    }
    let end = s.find('\u{ff1a}').map(|i| i + '\u{ff1a}'.len_utf8()).or_else(|| s.find(": ").map(|i| i + 2))?;
    (end < s.len()).then(|| s.split_at(end))
}

fn draw_armor(t: &mut Painter<'_>, at: [f32; 2], armor: f32, per_row: usize, as_text: bool) {
    if as_text {
        t.sprite("hud/armor_full", at, [9.0, 9.0]);
        t.text(&format!("{armor}"), [at[0] + 10.0, at[1] + 1.0], INFO);
        return;
    }
    let pts = armor.round() as usize;
    let n = pts.div_ceil(2).clamp(1, per_row.max(1));
    for i in 0..n {
        let p = [at[0] + i as f32 * 8.0, at[1]];
        let left = pts.saturating_sub(i * 2);
        t.sprite(if left >= 2 { "hud/armor_full" } else { "hud/armor_half" }, p, [9.0, 9.0]);
    }
}

#[cfg(test)]
mod tests {
    use super::heart_text;

    #[test]
    fn heart_text_rounds_up_unless_decimals_are_on() {
        assert_eq!(heart_text(7.5, 20.0, 0.0, false), "8/20");
        assert_eq!(heart_text(7.5, 20.0, 0.0, true), "7.5/20");
        assert_eq!(heart_text(53.0, 53.0, 0.0, true), "53/53");
        assert_eq!(heart_text(19.25, 20.0, 4.0, true), "19.2/20 +4");
    }
}
