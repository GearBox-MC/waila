# GearBox WAILA

A compact "What Am I Looking At" panel for Horizon, at the top centre of the screen.

- **Blocks**: icon, name and the mod it comes from (blue italics); whether the held tool can harvest it and which tool
  (and tier) is right; break progress while mining.
- **Block state**: crop growth, redstone power, repeater delay / lock, comparator mode, note block note and instrument,
  beehive honey, composter and cauldron level, cake slices, respawn anchor charges, farmland moisture, levers and
  buttons, doors, waterlogging.
- **Block entities** (asked of the server, a few times a second, only for the block you look at): furnace, smoker and
  blast furnace input / fuel / output with progress and fuel left; brewing stand; chest, barrel, shulker box, hopper and
  other containers (first stacks, merged); spawner mob; jukebox disc; lectern book and page; bees in a hive; campfire
  food; unopened loot. A locked container (vanilla `lock`, on it or on the other half of a double chest) keeps its
  contents hidden; a command block's command is only sent to operators.
- **Entities**, worded as Jade does ("label: value"): name, health as hearts and a number, armor, owner, villager
  profession and level, active effects in a green / red outlined box, growing time or breeding cooldown, time to a
  chicken's next egg, a zombie villager's conversion time, a horse's (donkey's, llama's, camel's...) jump height and
  speed in blocks per second, a llama's strength, dropped item stacks.
- **Hold Shift** for more: every item of a container, and a horse's jump height and speed beside the best a horse can
  have ("2.89 / 5.29").
- Optional lines, off by default as in Jade: registry name, coordinates (or relative to you), distance, the face of the
  block you look at. Bookshelves show their enchanting power.
- Works on servers without the mod too: then only what the client knows is shown.
- The server answers only for the block or entity the player looks at, within 24 blocks, in the player's own dimension
  and in loaded chunks (asking never loads one), at most 40 times a second per player.
- Hidden with F1, while a screen is open and while the F3 debug screen is up. **K** toggles it (rebind in Controls).
- Settings in game, under Options > Mods > GearBox WAILA > Config: position, size, opacity, Shift details, mod name,
  registry name, coordinates, distance, block face, harvest tool (and its "Unbreakable" text, own line, Creative mode,
  effective tools), block states, enchanting power, contents and how many, health (decimals, most hearts, hearts per
  row), armor, effects, mob details. English and Simplified Chinese.

Inspired by WAILA / Jade; an independent reimplementation for Horizon, sharing no code or assets with them.

## 中文简介

准星信息面板（类似 Jade / WAILA）：显示方块和实体的名称、所属模组、所需工具与能否采集、挖掘进度、作物生长、红石状态，
以及熔炉/酿造台/箱子等容器内容（上锁的容器不显示内容）、刷怪笼生物、唱片机唱片；实体的生命值、护甲、主人、村民职业等级、
状态效果、成长时间、繁殖冷却、下次产蛋、僵尸村民转化时间、马和羊驼的跳跃高度与速度、羊驼强度（文字样式同 Jade）。
按住 Shift 显示更多（容器全部物品、马的速度和跳跃上限）；书架显示附魔能力；注册名、坐标、距离、目标面可在设置中打开。
按 K 开关面板；设置在游戏内：选项 > 模组 > GearBox WAILA > Config。

## Install

Put `gearbox_waila.hmod` in your instance's `horizon-mods/` folder and add `mod.gearbox_waila:true` to
`horizon-mods.txt`. Install it on the server as well for container and entity details.

## Changes in 0.1.2

- Rebuilt for Horizon Nightly 2026-12-25 (0342a42, Minecraft 26.4.1). No change in behaviour.

## Changes in 0.1.1

- Rebuilt for Horizon Nightly 2026-12-06 (11cd443). No change in behaviour.

## Build

```sh
cargo install --locked --git https://github.com/horizon-rust/horizon cargo-horizon-mod
cargo horizon-mod build --wasm      # → target/horizon-mod/gearbox_waila.hmod
```

`Cargo.toml` pins the Horizon SDK build (`[package.metadata.horizon] sdk`); `cargo horizon-mod update --horizon <build>`
moves it to another Nightly.

## License

© 2026 HerculeWu. Licensed under [CC BY-NC-SA 4.0](LICENSE). See [NOTICE.md](NOTICE.md) for the third-party code the
built mod contains.
