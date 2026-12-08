//! The server half: answers a client's question about the block entity or entity it looks at.
//! Only targets near the asking player are answered, so the panel can't be used to peek far away.

use crate::nbt;
use crate::net::*;
use mod_api::*;

/// Blocks from the player beyond which a target is not answered.
const MAX_DISTANCE: f64 = 24.0;
/// Permission level of an operator (what vanilla needs to see a command block's command).
const OP_PERMISSION: u8 = 2;
/// Requests answered per player per second (the client asks about 4 times a second, and again
/// at once when the target changes); the rest are dropped.
const MAX_PER_SECOND: u32 = 40;

/// Per player (UUID): the second (game time / 20) and how many requests were answered in it.
static BUDGET: std::sync::Mutex<Option<std::collections::HashMap<u128, (i64, u32)>>> = std::sync::Mutex::new(None);

/// Whether this player may be answered once more this second.
fn within_budget(player: u128, second: i64) -> bool {
    let mut guard = BUDGET.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(Default::default);
    if map.len() > 512 {
        map.retain(|_, (s, _)| *s == second);
    }
    let e = map.entry(player).or_insert((second, 0));
    if e.0 != second {
        *e = (second, 0);
    }
    e.1 += 1;
    e.1 <= MAX_PER_SECOND
}

pub fn answer(host: &mut dyn ServerHost, player: PlayerRef, req: &InfoRequest) -> Option<InfoReply> {
    let me = player.entity().position(&*host)?;
    let level = player.level(&*host)?;
    if !within_budget(player.uuid(), level.game_time(&*host)?.div_euclid(20)) {
        return None;
    }
    let mut reply = InfoReply {
        kind: req.kind,
        x: req.x,
        y: req.y,
        z: req.z,
        entity: req.entity,
        ..Default::default()
    };
    match req.kind {
        TARGET_BLOCK => {
            let c = [req.x as f64 + 0.5, req.y as f64 + 0.5, req.z as f64 + 0.5];
            // Only near, loaded blocks: asking never loads a chunk.
            if dist2(me, c) > MAX_DISTANCE * MAX_DISTANCE || !level.is_loaded(&*host, [req.x, req.y, req.z]) {
                return None;
            }
            block(host, player, req, &mut reply);
        }
        TARGET_ENTITY => {
            let e = host.entity(req.entity as u32)?;
            let p = e.position(&*host)?;
            // Same dimension too: ids are server-wide, positions are not.
            if e.level(&*host)? != level || dist2(me, p) > MAX_DISTANCE * MAX_DISTANCE {
                return None;
            }
            entity(host, e, req, &mut reply);
        }
        _ => return None,
    }
    Some(reply)
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

// ---- blocks ----

fn block(host: &mut dyn ServerHost, player: PlayerRef, req: &InfoRequest, reply: &mut InfoReply) {
    let Some(level) = player.level(&*host) else { return };
    let Some(be) = host.block_entity(level, [req.x, req.y, req.z]) else { return };
    reply.type_id = be.kind(&*host).map(|k| k.id(&*host)).unwrap_or_default();
    reply.custom_name = be.name(&*host).unwrap_or_default();
    if !req.contents {
        return;
    }
    let Some(data) = be.data(&*host) else { return };
    let id = reply.type_id.clone();
    let path = id.rsplit(':').next().unwrap_or(&id);
    // A locked container (vanilla `lock`, on it or on the other half of a double chest) keeps
    // its contents to itself, for every player.
    if is_locked(&data) || other_half_locked(host, level, [req.x, req.y, req.z]) {
        reply.flags |= F_LOCKED;
        return;
    }
    if nbt::get(&data, "LootTable").is_some() {
        reply.flags |= F_LOOT;
    }
    let max = req.max_stacks.clamp(1, 54) as usize;

    if path.ends_with("furnace") || path == "smoker" {
        // Input, fuel, output; cooking and burning progress.
        slots(&data, max, reply, |slot| match slot {
            0 => ROLE_INPUT,
            1 => ROLE_FUEL,
            _ => ROLE_OUTPUT,
        });
        let cook = nbt::int(&data, "cooking_time_spent").or_else(|| nbt::int(&data, "CookTime")).unwrap_or(0);
        let total = nbt::int(&data, "cooking_total_time").or_else(|| nbt::int(&data, "CookTimeTotal")).unwrap_or(0);
        let lit = nbt::int(&data, "lit_time_remaining").or_else(|| nbt::int(&data, "BurnTime")).unwrap_or(0);
        let lit_total = nbt::int(&data, "lit_total_time").unwrap_or(0);
        reply.progress = cook as i32;
        reply.progress_total = total as i32;
        reply.fuel = lit as i32;
        reply.fuel_total = lit_total as i32;
    } else if path == "brewing_stand" {
        slots(&data, max, reply, |slot| match slot {
            0..=2 => ROLE_BOTTLE,
            3 => ROLE_INPUT,
            _ => ROLE_FUEL,
        });
        let brew = nbt::int(&data, "BrewTime").unwrap_or(0);
        if brew > 0 {
            reply.progress = (400 - brew) as i32;
            reply.progress_total = 400;
        }
        reply.fuel = nbt::int(&data, "Fuel").unwrap_or(0) as i32;
        reply.fuel_total = 20;
    } else if path == "campfire" || path == "soul_campfire" {
        slots(&data, max, reply, |_| ROLE_CONTENT);
        if let (Some(Tag::IntArray(t)), Some(Tag::IntArray(tt))) =
            (nbt::get(&data, "CookingTimes"), nbt::get(&data, "CookingTotalTimes"))
        {
            // The slowest item still cooking.
            if let Some((a, b)) = t.iter().zip(tt.iter()).filter(|(_, b)| **b > 0).min_by_key(|(a, b)| **a * 1000 / **b) {
                reply.progress = *a;
                reply.progress_total = *b;
            }
        }
    } else if path == "mob_spawner" || path == "spawner" || path == "trial_spawner" {
        let mob = nbt::compound(&data, "SpawnData")
            .and_then(|d| nbt::compound(d, "entity"))
            .and_then(|e| nbt::string(e, "id"))
            .or_else(|| {
                nbt::compound(&data, "normal_config")
                    .and_then(|c| nbt::list(c, "spawn_potentials"))
                    .and_then(|l| l.first())
                    .and_then(|t| if let Tag::Compound(c) = t { Some(c) } else { None })
                    .and_then(|c| nbt::compound(c, "data"))
                    .and_then(|d| nbt::compound(d, "entity"))
                    .and_then(|e| nbt::string(e, "id"))
            });
        if let Some(mob) = mob {
            reply.extras.push(format!("spawner={mob}"));
        }
    } else if path == "jukebox" {
        if let Some(c) = nbt::compound(&data, "RecordItem") {
            push_stack(c, ROLE_CONTENT, reply);
        }
    } else if path == "lectern" {
        if let Some(c) = nbt::compound(&data, "Book") {
            push_stack(c, ROLE_CONTENT, reply);
            let page = nbt::int(&data, "Page").unwrap_or(0);
            reply.extras.push(format!("page={}", page + 1));
        }
    } else if path == "beehive" || path == "bee_nest" {
        let n = nbt::list(&data, "bees").map(|l| l.len()).unwrap_or(0);
        reply.extras.push(format!("bees={n}"));
    } else if path == "decorated_pot" {
        if let Some(c) = nbt::compound(&data, "item") {
            push_stack(c, ROLE_CONTENT, reply);
        }
    } else if path == "command_block" {
        // Like vanilla, the command is only shown to operators.
        let op = player.permission_level(&*host).is_some_and(|l| l >= OP_PERMISSION);
        if let Some(cmd) = nbt::string(&data, "Command").filter(|c| !c.is_empty() && op) {
            let cmd: String = cmd.chars().take(48).collect();
            reply.extras.push(format!("command={cmd}"));
        }
    } else if nbt::get(&data, "Items").is_some() {
        // Any other container (chests, barrels, shulker boxes, hoppers, droppers, mod machines
        // that save vanilla's `Items` list): the stacks merged by kind, in slot order.
        merged(&data, max, reply);
    }
    if !reply.stacks.is_empty() || reply.more > 0 {
        reply.flags |= F_HAS_ITEMS;
    }
}

/// Whether a block entity's data carries a non-empty vanilla lock (`lock` predicate, or the old
/// `Lock` key string).
fn is_locked(data: &Compound) -> bool {
    ["lock", "Lock"].iter().any(|k| match nbt::get(data, k) {
        Some(Tag::Compound(c)) => !c.is_empty(),
        Some(Tag::String(s)) => !s.0.is_empty(),
        Some(_) => true,
        None => false,
    })
}

/// The other half of a double chest at `pos`, if the block there is one: vanilla's
/// `ChestBlock.getConnectedDirection` (left: the facing turned clockwise, right: counter-clockwise).
fn other_half(facing: &str, kind: &str, pos: [i32; 3]) -> Option<[i32; 3]> {
    const CW: [(&str, [i32; 2]); 4] = [("north", [0, -1]), ("east", [1, 0]), ("south", [0, 1]), ("west", [-1, 0])];
    let i = CW.iter().position(|(n, _)| *n == facing)?;
    let j = match kind {
        "left" => (i + 1) % 4,
        "right" => (i + 3) % 4,
        _ => return None,
    };
    let d = CW[j].1;
    Some([pos[0] + d[0], pos[1], pos[2] + d[1]])
}

fn other_half_locked(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    let Some(state) = level.block_state(host, pos) else { return false };
    let bs = host.block_states();
    let (Some(facing), Some(kind)) = (
        state.property(&bs, "facing").ok().flatten(),
        state.property(&bs, "type").ok().flatten(),
    ) else {
        return false;
    };
    let Some(other) = other_half(facing, kind, pos) else { return false };
    host.block_entity(level, other)
        .and_then(|be| be.data(host))
        .is_some_and(|d| is_locked(&d))
}

/// The `Items` list's stacks by slot, each with the role `role` gives its slot.
fn slots(data: &Compound, max: usize, reply: &mut InfoReply, role: impl Fn(i64) -> u8) {
    let Some(items) = nbt::list(data, "Items") else { return };
    let mut list: Vec<(i64, &Compound)> = items
        .iter()
        .filter_map(|t| if let Tag::Compound(c) = t { Some(c) } else { None })
        .map(|c| (nbt::int(c, "Slot").unwrap_or(0), c))
        .collect();
    list.sort_by_key(|(s, _)| *s);
    for (slot, c) in list {
        if reply.stacks.len() >= max {
            reply.more += 1;
            continue;
        }
        push_stack(c, role(slot), reply);
    }
}

fn push_stack(c: &Compound, role: u8, reply: &mut InfoReply) {
    let count = nbt::int(c, "count").or_else(|| nbt::int(c, "Count")).unwrap_or(1).max(1);
    let mut s = String::new();
    nbt::compound_snbt_without(c, &["Slot", "count", "Count"], &mut s);
    reply.stacks.push(s);
    reply.counts.push(count.min(i32::MAX as i64) as i32);
    reply.roles.push(role);
}

fn merged(data: &Compound, max: usize, reply: &mut InfoReply) {
    let Some(items) = nbt::list(data, "Items") else { return };
    let mut keys: Vec<String> = Vec::new();
    let mut counts: Vec<i64> = Vec::new();
    let mut list: Vec<(i64, &Compound)> = items
        .iter()
        .filter_map(|t| if let Tag::Compound(c) = t { Some(c) } else { None })
        .map(|c| (nbt::int(c, "Slot").unwrap_or(0), c))
        .collect();
    list.sort_by_key(|(s, _)| *s);
    for (_, c) in list {
        let count = nbt::int(c, "count").or_else(|| nbt::int(c, "Count")).unwrap_or(1).max(1);
        let mut s = String::new();
        nbt::compound_snbt_without(c, &["Slot", "count", "Count"], &mut s);
        if let Some(i) = keys.iter().position(|k| *k == s) {
            counts[i] += count;
        } else {
            keys.push(s);
            counts.push(count);
        }
    }
    for (i, (k, n)) in keys.into_iter().zip(counts).enumerate() {
        if i >= max {
            reply.more += 1;
            continue;
        }
        reply.stacks.push(k);
        reply.counts.push(n.min(i32::MAX as i64) as i32);
        reply.roles.push(ROLE_CONTENT);
    }
}

// ---- entities ----

fn entity(host: &mut dyn ServerHost, e: EntityRef, req: &InfoRequest, reply: &mut InfoReply) {
    reply.type_id = e.kind(&*host).map(|k| k.id(&*host)).unwrap_or_default();
    if let Some(item) = host.item_entity(e) {
        if let Some(stack) = item.stack(&*host) {
            if let Some(c) = stack.to_nbt(&*host) {
                push_stack(&c, ROLE_CONTENT, reply);
                reply.flags |= F_HAS_ITEMS;
            }
        }
        return;
    }
    if let Some(living) = host.living(e) {
        reply.flags |= F_LIVING;
        reply.health = living.health(&*host).unwrap_or(0.0);
        reply.max_health = living.max_health(&*host).unwrap_or(0.0);
        reply.absorption = living.absorption(&*host).unwrap_or(0.0);
        reply.armor = living.attribute_value(&*host, "minecraft:armor").unwrap_or(0.0) as f32;
        if living.baby(&*host) == Some(true) {
            reply.flags |= F_BABY;
        }
        if let Some(tamed) = living.is_tamed(&*host) {
            reply.flags |= F_TAMEABLE;
            if tamed {
                reply.flags |= F_TAMED;
            }
        }
        if let Some(owner) = living.owner(&*host) {
            reply.owner = host
                .player(owner)
                .and_then(|p| p.name(&*host))
                .unwrap_or_else(|| short_uuid(owner));
        }
        if let Some(effects) = living.effects(&*host) {
            for fx in effects.iter().filter(|f| f.visible || f.show_icon).take(6) {
                reply.effects.push(fx.id.id(&*host));
                reply.effect_amp.push(fx.amplifier);
                reply.effect_ticks.push(fx.duration);
            }
        }
    }
    if let Some(m) = host.merchant(e) {
        reply.flags |= F_MERCHANT;
        reply.profession = m.profession(&*host).unwrap_or_default();
        reply.merchant_level = m.level(&*host).unwrap_or(0);
    }
    if reply.flags & F_LIVING != 0 && req.contents {
        // Ageable mobs: how long until a baby grows up, or the parents may breed again.
        if let Some(data) = e.nbt(host) {
            if let Some(age) = nbt::int(&data, "Age") {
                reply.age = -(age as i32);
            }
            mob_extras(&reply.type_id.clone(), &data, reply);
        }
        if let Some(living) = host.living(e) {
            if is_mount(&reply.type_id) {
                // Blocks per second at full gallop, and how high a fully charged jump goes.
                if let Some(v) = living.attribute_value(&*host, "minecraft:movement_speed") {
                    reply.extras.push(format!("speed={:.2}", v * SPEED_TO_BLOCKS));
                }
                if let Some(j) = living.attribute_value(&*host, "minecraft:jump_strength") {
                    reply.extras.push(format!("jump={:.2}", jump_height(j)));
                }
            }
        }
    }
}

/// Movement speed attribute → blocks per second for a ridden horse (as Jade and the wiki give it).
const SPEED_TO_BLOCKS: f64 = 42.16;

fn is_mount(type_id: &str) -> bool {
    matches!(
        type_id.rsplit(':').next().unwrap_or(type_id),
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "llama" | "trader_llama" | "camel"
    )
}

/// The jump height in blocks of a jump strength attribute (the wiki's fitted curve).
fn jump_height(j: f64) -> f64 {
    -0.181_758_495_2 * j.powi(3) + 3.689_713_992 * j.powi(2) + 2.128_599_134 * j - 0.343_930_367
}

/// Mob details only the entity's saved data holds: time to the next egg, a zombie
/// villager's cure, a llama's strength.
fn mob_extras(type_id: &str, data: &Compound, reply: &mut InfoReply) {
    let path = type_id.rsplit(':').next().unwrap_or(type_id);
    if path == "chicken" && reply.flags & F_BABY == 0 {
        if let Some(t) = nbt::int(data, "EggLayTime").filter(|t| *t > 0) {
            reply.extras.push(format!("egg={t}"));
        }
    }
    if path == "zombie_villager" {
        if let Some(t) = nbt::int(data, "ConversionTime").filter(|t| *t > 0) {
            reply.extras.push(format!("cure={t}"));
        }
    }
    if path == "llama" || path == "trader_llama" {
        if let Some(n) = nbt::int(data, "Strength").filter(|n| *n > 0) {
            reply.extras.push(format!("strength={n}"));
        }
    }
}

fn short_uuid(u: u128) -> String {
    let s = format!("{u:032x}");
    format!("{}-{}-{}-{}-{}", &s[0..8], &s[8..12], &s[12..16], &s[16..20], &s[20..32])
}

#[cfg(test)]
mod tests {
    #[test]
    fn requests_beyond_the_budget_are_dropped_until_the_next_second() {
        let p = 0xfeed;
        assert!((0..MAX_PER_SECOND).all(|_| super::within_budget(p, 7)));
        assert!(!super::within_budget(p, 7));
        assert!(super::within_budget(0xbeef, 7));
        assert!(super::within_budget(p, 8));
    }

    use super::*;

    #[test]
    fn double_chest_halves() {
        // Facing north, the left half's partner is to the east (vanilla: clockwise).
        assert_eq!(other_half("north", "left", [0, 64, 0]), Some([1, 64, 0]));
        assert_eq!(other_half("north", "right", [0, 64, 0]), Some([-1, 64, 0]));
        assert_eq!(other_half("east", "left", [0, 64, 0]), Some([0, 64, 1]));
        assert_eq!(other_half("west", "right", [5, 1, 5]), Some([5, 1, 6]));
        assert_eq!(other_half("north", "single", [0, 0, 0]), None);
    }

    #[test]
    fn jump_heights() {
        // The weakest and strongest horse jumps: about 1.1 and 5.3 blocks.
        assert!((jump_height(0.4) - 1.09).abs() < 0.05);
        assert!((jump_height(1.0) - 5.29).abs() < 0.05);
    }
}
