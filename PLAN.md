# rustjeeves — Live Plan

Milestone checklist. Check items off as they land. See `SPEC.md` for the what/why and `AGENTS.md`
for conventions.

## Milestones

- [x] **Subwave archive and link radio.** Opt-in music capture, scoped archive queries, jukebox,
      weighted radio, and community reports. See [SUBWAVE_PLAN.md](SUBWAVE_PLAN.md) for review,
      verification, and staged follow-up work. Vesper deployment is pending review.

- [x] **Exposure encounter variety.** Added more fictional subjects and activities, bespoke
      epic-through-mythical scenes, and missed shots. Original album IDs, theme keys, rarity odds,
      rewards, and career rules are unchanged.

- [x] **Gacha single-pull affordability reply.** Batch-pull validation now retains the singular
      insufficient-funds response for one egg. The old integration failure was a response-text
      regression (`1 eggs cost` versus `An egg costs`), not unlimited brass or a sandbox error.
      Full unfiltered workspace/module tests, formatting, clippy, and all WASM builds pass.


- [x] **Opt-in channel-only Fishing / Exposure cameos.** The host exchanges bounded, volatile
      public highlights after successful domain-state commits. Fishing can retrieve real photo
      newspapers; Exposure can photograph real catch highlights. Both modules must opt in and
      be enabled; there are no cross-game rewards or private KV reads. Settings default off,
      with a two-percent configurable cameo chance. Highlights expire after three hours and
      respect erasure/ignore and module pauses. Native tests (Fishing 79, Exposure 10), cache
      isolation/bounds/erasure tests, real WASM cameo/disabled-source integration, clippy, and
      both WASM builds pass. Not deployed or enabled live.


- [x] **Exposure automatic camera upgrades.** Completed snaps spend the post-sale balance on
      at most one next camera, with a themed purchase announcement and cycle rollover notice.
      Manual buying remains available; the finished photograph retains its assignment camera.
      Photo payout, consumed assignment, and upgrade share one persisted domain-state commit.

- [x] **Reboot module queue spam.** Dispatch skips absent guest hooks, keeping raw IRC startup
      traffic out of message-only workers. Worker queue failures are aggregated by module and
      rate-limited to one error summary per 30 seconds, preserving event-loss visibility.
      Regression coverage exercises startup bursts and summary counts.
      Formatting and workspace clippy pass. Module tests: 45 passed; the then-current Exposure exclusive-shot,
      cosmetic brass exhaustion, and admin ping timeout checks failed with installed WASM.

- [x] **Exposure empty-award recovery.** Ordinary hides skip empty achievement awards;
      zero-increment pending records from earlier builds clear on the next command without
      changing career progress or assignments. Exposure tests (eight), clippy, and WASM build pass.

- [x] **Retired-module deletion repair.** Retirement clears stale lifecycle registrations
      and completes obsolete deletion steps after purging retired KV. Regression coverage
      verifies repeat migrations preserve active-module data and pending steps. Oddities now
      exports pure lifecycle hooks preserving shared timers and rejecting unknown state.
      Triggers hooks likewise preserve validated operator-authored channel books.

- [x] **Complete module controls through the admin router.** `module <name> status|enable|disable`
      persists a global host-owned flag and gates messages, captured commands, timers, module-admin
      calls, startup init, and achievement backfill. Per-module operation locks drain active work;
      queued work rechecks at execution. Lifecycle export/deletion and all stored data remain
      available. Existing Fluxer forwarding needs no change. Career selection and operator pause
      now use host configuration rather than module KV, avoiding phantom lifecycle dependencies.
      Tests cover persistence, in-flight drain, unknown names, fail-closed flags, disabled gameplay,
      and privacy export while paused. Workspace tests: 277 passed, four ignored; formatting
      and clippy with warnings denied pass. No live control was changed.

- [x] **Exposure waiting curve corrected.** Snap unlocks after one hour; rare-or-better
      odds increase from 5% to 20% at 24 hours and cap there. Existing assignments count
      elapsed hiding time. Minimum wait is a scoped setting; early snaps retain the assignment.

- [x] **Exposure and Fishing run side by side.** Both games can be active in the same
      channel with independent progress and controls. The host ignores old career selections
      and uses each game's existing scoped settings and operator pause. Production rollout is pending.

- [x] **M0 — Scaffold.** Cargo workspace; `jeeves` binary + `jeeves-abi` crates;
      `modules-src/admin` plugin crate; `modules/` runtime dir. Deps: `tokio`, `irc`, `rusqlite`,
      `ratatui`, `crossterm`, `extism`, `serde`, `serde_json`, `clap`, `anyhow`. `cargo build`
      clean.
- [x] **M1 — Config + DB.** `db.rs` rusqlite actor + schema migrations; `config.rs` load/save;
      sane defaults when the DB is empty.
- [x] **M2 — IRC connect (headless first).** `irc` actor: TLS, CAP, SASL PLAIN, NickServ-message
      fallback, join channels, stream events → log bus. `--headless` connects and sits.
      *Verified live: TLS + RPL_WELCOME against irc.libera.chat; **SASL PLAIN end-to-end** against
      a local ergo container (CAP ACK → AUTHENTICATE → 900 logged-in → join). Regression test
      `cap_acks_sasl` guards the CAP-field parsing bug found during that test.*
- [x] **M3 — Log bus.** Broadcast `LogEvent` (levels + categories ERROR/DEBUG/MESSAGE/COMMAND);
      stdout + DB sink.
- [x] **M4 — TUI.** ratatui app; Settings screen (edit → save to SQLite); Logs screen (scroll +
      filter by category). `--interactive` launches it. *Verified under a pty: renders, edits,
      Ctrl-S persists to SQLite, clean exit.*
- [x] **M5 — Module host.** extism loader over `modules/`; ABI dispatch of events to guest hooks;
      host functions wired to the Action channel + DB actor; `reload` re-reads the folder.
      *Verified by integration test (`modules::tests`).*
- [x] **M6 — Admin module.** Build `admin.wasm`; parses `!reload`/`!refresh`/`!shutdown` (+
      `!ping`/`!help`); calls privileged host fns; logs under `COMMAND`. *Verified by integration
      test and a live headless run (auto-load + COMMAND log).*

## Per-network IRC TCP proxy

- [x] Independent enable/host/port controls in the server editor and SQLite migrations;
      existing profiles connect directly. Disabled profiles retain their proxy settings.
- [x] Raw TCP forwarding compatible with HAProxy passthrough; TLS authenticates the real
      IRC hostname, bounded connection setup, connection-scoped cleanup, no direct fallback.
- [x] Verified persistence/isolation, bidirectional relay and cleanup, real-host TLS SNI,
      and failure without downgrade. Workspace build, formatting, Clippy with warnings
      denied, and tests pass (271 passed, 4 ignored across the workspace). Socket tests
      require running outside the sandbox. Live VPS connection has not been tested.

## Daily brass participation allowance

- [x] Quiet 50-brass allowance after UTC midnight for actual play in `#games`, once per
      network/profile/day across Wordle/Tower, Darts, fishing, Trivia, Scramble, Hunt and Pirate.
      Valid losing attempts count; help, balance checks, shopping and gambling do not.
- [x] Operator settings `gacha.allowance_channel` and `gacha.allowance_brass` (0 disables new
      eligibility); durable eligibility, atomic payment/consumption, restart catch-up, ledger
      history, and personal data export/deletion coverage.
- [x] Verification: workspace build, formatting and Clippy with warnings denied; affected
      module formatting, Clippy, 318 native tests and release WASM builds. Workspace tests
      passed (268 tests, 4 ignored) outside the sandbox for the IRC local socket test. Extended
      WASM integration coverage passed for channel filtering/casemapping, valid play versus
      status/invalid/PM use, configured amount/channel, disabling, and lifecycle export/delete;
      DB tests cover UTC boundaries, shared daily eligibility, catch-up, and payment rollback.
      Rebuilt host and installed affected WASMs; running bot needs a host restart.
      Full pre-commit checks also passed: workspace/all-module formatting and Clippy,
      `./test-all.sh`, and `./build-modules.sh`.

## AI private menu replies

- [x] Reserve whitespace-separated numeric PM replies (including pirate's `3 6` choice/crew
      format) for menus; the previous guard only recognized a single number. Regression coverage
      includes multiple numbers, whitespace, ordinary text, and channel isolation.
      Verified all 18 AI native tests, module Clippy with warnings denied, formatting, and the
      release WASM build using the installed Rust sources (`-Z build-std=std,panic_abort`);
      installed the rebuilt `modules/ai.wasm` for auto-reload.
      Pre-commit workspace/module formatting, Clippy, and native tests passed except the
      IRC QUIT socket test, which the sandbox blocks with `Operation not permitted`;
      the remaining workspace tests passed with that test skipped. All module release WASM
      builds passed using the same source-build fallback.

## Botany — a gentle shared garden

- [x] Agree the experience: one free seed, no withering or missed-day penalties, 28 daily
      waterings, gradual trait reveals, optional harvest and a fresh seed.
- [x] Implement `!botany plant/water/look [user]/harvest/save/photo [1-5]/discard <1-5>/garden`;
      removable `!plant`, `!water`, `!harvest`, and `!photo` shortcuts.
- [x] Persist one network-wide plant and five stable photo slots per UUID; capture growth pace
      at planting; sample channel garden scenery only from present members' revealed traits.
- [x] Add rare traits, cumulative achievements/backfill, typed settings, themed output,
      and pure personal-data export/delete hooks.
- [x] Verify native tests (7 botany tests passing), full `./test-all.sh`, workspace and every
      standalone module Clippy with warnings denied, and the dedicated WASM host command-flow
      integration test.
      Formatting and diff checks pass. Built and installed `modules/botany.wasm`; this machine
      lacks the prebuilt WASM std target, so verification used the installed Rust sources with
      `RUSTC_BOOTSTRAP=1 cargo build --manifest-path modules-src/botany/Cargo.toml --release
      --target wasm32-unknown-unknown -Z build-std=std,panic_abort`. Normal toolchains can use
      `./build-modules.sh botany`.

### Future botany additions — committed direction, deferred implementation

The first version is live. **Wait for at least one complete live plant growth cycle before
starting these additions**, so the core experience can prove itself first. All additions below
are intended to land eventually, rather than being a shortlist to choose from. Keep the garden
gentle and unhurried: make plants feel known and loved, with surprises that never become chores.

- [x] First observe and review a complete live growth cycle, including daily watering and
      gradual trait reveals through maturity. Completed live from seed to harvest; harvest/replant
      and preserved photos confirmed working.
- [ ] Water someone else's plant as a small kindness. This never advances growth; it adds a
      cosmetic shine, with more visits making the plant shinier. When the owner next waters
      their own plant, tell them about the care it received in one gentle, collected message.
- [ ] Sing to your own plant. Songs could gradually add pleasant, desirable plant adjectives
      to its descriptions, making it feel especially loved.
- [ ] After enough singing, give that plant a little music-note emoji beside its descriptions.
- [x] Name your plant. `!botany name <name>` (up to 24 letters, spaces, hyphens, apostrophes) or
      `!botany name` to recall it. The name appears naturally in look/water/harvest/photo replies
      and is preserved in saved photos after harvesting; the next seed starts unnamed, so each
      little plant has its own remembered identity.
- [x] Tiny visitors occasionally appear when looking and when watering: a sleepy bee, a ladybird
      beneath a leaf, a resting moth, a wren, a butterfly, a snail, a dragonfly, or a beetle.
      They are simply visiting, with no catching, collecting, or obligation. Chance is the
      `visitor_chance` setting (40% default, 0 disables); photos stay clean snapshots.
- [ ] Little gestures: sit beside your plant, say something kind, or turn its pot toward the
      sunshine. A gentle response is the whole reward: "You sit together for a while. Nothing
      needs doing."
- [ ] A favorite song develops through singing: leaves can rustle with a familiar little tune.
      Preserve the earned music note in photos, alongside the plant's appearance.
- [ ] Choose a freely available pot for its personality: a chipped teacup, terracotta pot, or
      old blue watering can. No purchases or progression gates.
- [ ] Time-of-day garden atmosphere: morning dew, afternoon warmth, evening fireflies. Visits
      at different times change the scenery gently, without changing growth or requiring visits
      at particular hours.
- [ ] A shared garden bench (`!botany sit`) offers a brief peaceful scene drawn from the
      garden's actual visible plants: a bee having a good afternoon among silver flowers,
      for example. Sitting is its own reward.
- [ ] Keep these touches optional and purely happy: no decay, streaks, competition, required
      social participation, or effect on growth speed. Bound repeated actions and notification
      volume so small kindnesses stay pleasant.

## Oddities — random, meaningless achievements

- [x] Add `modules-src/oddities`: 26 secret, optional achievements ("BEEEEEEES", "A Dark Shadow
      Behind Their Head", "Forbidden Lasagna") that unlock for no reason when someone speaks.
- [x] One hidden due time per network, drawn as a six-hour floor plus a capped exponential so
      about `per_week` (2) arrive a week with no rhythm. Once due, each ordinary channel line has a
      1-in-`claim_odds` (15) chance, so frequent talkers are likelier to win and nobody wins by
      being first in after a quiet night. Commands and PMs never count; each person gets each
      oddity once; only a real unlock spends the drop. Off by default (`enabled`, per channel).
- [x] Verify 4 native tests, the WASM host integration test (arm on first sight, commands never
      claim, a due line unlocks and re-arms), workspace tests, and Clippy with warnings denied.
      Built with `RUSTC_BOOTSTRAP=1 ... -Z build-std=std,panic_abort` on this machine.

## Hunt claim award fix

- [x] Omit the rare-claim increment for ordinary animals so host validation accepts the whole
      achievement award; regression coverage includes ordinary and rare hunts and hugs.

## Verification

- `cargo build --workspace` and `cargo clippy` clean.
- **Headless connect:** point config at a test network (local `ergo`/`ngircd`, or libera in a
  throwaway channel); `jeeves --headless` negotiates CAP, completes SASL, joins, and stays up.
- **Interactive:** `jeeves --interactive` → edit + save settings; confirm the row persists in
  `bot.db`; watch the Logs screen populate and filter.
- **Modules:** empty `modules/` → runs with no plugins; drop in `admin.wasm` → loads, `COMMAND`
  category appears, `!shutdown`/`!reload` work.
- **Per-module storage:** a module `kv_set` then `kv_get` round-trips through `module_kv`.

## Current status

**All milestones (M0–M6) complete and verified.** Headless connects live (TLS + SASL-capable),
the TUI edits/saves config, and the admin WASM module auto-loads and drives the bot. `cargo build
--workspace`, `cargo clippy`, and `cargo test -p jeeves` are clean.

SASL PLAIN is verified end-to-end against a local ergo IRCd over **both plaintext and TLS**. An
`accept-invalid-certs` toggle (off by default; settable in the TUI) allows TLS against self-signed
certs for local testing.

## v2 milestones — complete & verified

- [x] **Multi-server.** One IRC actor per enabled profile; connect to all networks simultaneously.
      Events carry the originating server label (`EventEnvelope`); host functions target a network
      by label via a shared registry. *Verified against two ergo containers: a `!ping` on each
      network is answered on that same network.*
- [x] **Graceful QUIT.** Shutdown sends QUIT to every connection and waits for close (2s grace),
      not an abrupt abort. *Verified: an observer client sees the QUIT on SIGINT.*
- [x] **Hot reload.** `notify` watches `modules/`; debounced auto-reload on add/change/remove;
      `!reload` still works. *Verified by dropping/modifying `.wasm` files live.*
- [x] **Permissions (per-network admin / super-admin).** Host-side resolver (`perms.rs` +
      `db::resolve_role`) stamps the sender's role onto each message; the admin module enforces
      (`!shutdown`=super-admin, `!reload`/`!refresh`=admin). Identity: services account
      (`account-tag`) preferred, hostmask trust-on-first-use fallback. *Verified against ergo:
      hostmask-TOFU admin granted; non-admin denied; SASL-account super-admin shutdown. 5 unit
      tests cover the policy branches.*
- [x] **TUI overhaul.** Servers list (add/edit/delete/enable), per-profile edit form, per-server
      Admins screen, multi-server logs. TUI reads/writes SQLite directly (blocking DB API);
      Ctrl-R applies/reconnects. *Verified under a pty: lists servers, drills into admins, adds a
      persisted server.*

At completion of v2, `cargo build --workspace`, `cargo clippy --workspace`, and the then-current
7-test host suite were clean.

## v3 — modules & integrations

- [x] **Themes.** `theme.toml` + `theme(key, default, vars)` host fn (lazy registration, list
      random-choice, `{var}` substitution, live reload, global scope).
- [x] **Module output labels.** Every module reply receives a readable `[Module]` prefix whose
      mIRC color is configurable per module globally, per network, or per channel. Clients without
      color support retain the plain label; `none` disables it.
- [x] **User profiles (host service).** `profiles` table + `profile_*` host fns; `users.wasm`
      (`!title`/`!birthday`/`!pronouns`/`!location`/`!whoami`/`!clear`). A set title makes the host
      stamp `display = "{title} {nick}"` so every module addresses the user that way.
- [x] **Weather.** `geocode`/`weather` host fns (keyless Open-Meteo); `weather.wasm` (`!weather`
      via a saved location or ad-hoc query), with a local-day forecast liquid-rain total and
      concise default-on CAMS US AQI plus a per-profile `!weather aqi on|off` preference. After the
      normal report, significant active US National Weather Service alerts produce a second warning
      line. The former WeatherLink `!local` command now lives in the standalone
      `local-weather-bot/`, with SASL, TLS, `+B`, reconnects, a 30-second provider cache, and a
      per-nick command cooldown.
- [x] **Per-server user modes.** `servers.umodes` (e.g. `+B`), applied to ourselves on connect.
- [x] **Discord admin bridge.** Localhost token-gated HTTP API (`adminapi.rs`) matching
      `ircbot_core/discord_admin.py`'s contract (`/v1/command`, `/v1/events`), including a generic
      module-owned admin export used by person-scoped Wordle recovery commands. Its unauthenticated
      `/health` response exposes connected/configured network and loaded-module details and returns
      503 when any configured network is disconnected or no module is loaded for direct Uptime
      Kuma monitoring.
- [x] **Discord admin ignore controls.** `ignore`/`unignore` persist per-network stable profile
      blocks; ignored inbound messages are dropped before module dispatch and owned scheduled work
      remains stored but suspended.
- [x] **Operator-local dispatch rules.** An optional external TOML policy can silently drop selected
      targeted module commands by stable profile, network, channel, module, and probability before
      WASM execution; the normal repository configuration has no active rules.
- [x] **`build-modules.sh`.** Builds every `modules-src/*` to wasm and installs into `modules/`;
      detects a missing wasm `std` and prints the distro-specific fix.
- [x] **Fishing XP overflow protection (2026-12-03).** Cap nested catch payouts, including
      all bonuses, at one quarter of the cast location's level requirement. Saturate XP ledger
      additions, migration totals, and quest/dynamite reward arithmetic; regression tests cover
      the runaway trout reward and an overflowing deep-Void reward. Operator repair of the
      affected live save was repaired with operator approval: styx restored to level 111,
      zero spendable XP, and 5,010,132 seasonal XP reconstructed from season start level 32.
      Only those three fields changed; catches, records, titles, and other statistics remain.
      A private SQLite online backup preceded the transactional repair. All 79 fishing tests
      and Clippy pass; release WASM installed and live reload confirmed, with the previous
      module backed up.
      Reconciled with the ranked aquarium changes from Tenebrae; all 36 module native test
      suites, workspace/module Clippy, formatting checks, and release WASM builds pass.
      Serial workspace verification on Vesper: 266 passed, 4 ignored, with the unchanged
      `theme::tests::resolve_seeds_default_and_persists` test failing to detect a file edit.
      Both fishing WASM integration tests pass separately and in the serial workspace run.
- [x] **Fishing mini-game** (`fishing.wasm`, full `fish_database.json`). Added a `now()` host fn
      (wasm has no clock); host-entropy-seeded game PRNG; one namespaced kv state blob.
  - [x] **Phase 1 — core loop.** `!cast`/`!reel` (10 locations Puddle→The Void, distance,
        rarity-by-wait, junk, line-breaks, weight, XP + bonuses, level-ups) and the read-only
        displays (`!fishing`/`top`/`location`/`fishinfo`/`aquarium`/`help`).
        `!aquarium top` ranks up to five retained catches by weight, and `!aquarium full` sends
        up to twenty privately.
  - [x] **Phase 2 — events, artifacts, lures, chum.** 5%-on-cast timed/location events;
        artifacts via the junk path (+`!discard`); `!lure` (30 XP); `!chum` (250 XP, server-wide).
  - [x] **Phase 3 — champions, seasonal reset, risk toys, admin.** Per-server champions
        (Traveler/Caster/Collector, +20% bonuses + in-message titles); lazy quarterly
        reset/announce/wipe (civil-date math, no scheduler);
        `!dynamite` (chicken / glorious haul / lose-hands; hands regrow after 7 days and `!hands`
        reports recovery); expensive XP-funded `!heal` restores dynamite/DANGER limbs and clears
        their bans; `!fish bless` gated on
        `role == SuperAdmin`. *Verified live against ergo: bless denied for non-admins and forces a
        legendary for a super-admin; champion title + bonus surface in catches; a forced past
        boundary crowns champions, announces, and wipes the season. 42 module unit tests
        (xp/rarity/weight/PRNG/db + civil-date round-trip, quarter boundaries, champion tie-break,
        reset) clean.*
  - [x] **Phase 4 — Q3 2026 Void expansion and XP sink.** Reset-gated levels 10–19 unlock ten
        coloured Void locations generated from one fish-template list, with tier-scaled weights and
        distances. Optional cast bait spends 100–1,700 XP to advance rarity timing by 1–17 hours
        for that cast only; it does not bypass the minimum reel time, increase weight, or reduce
        post-24-hour danger. The expansion activates at the July 1, 2026 UTC season boundary even
        when its WASM is built or deployed earlier.
  - [x] **Phase 5 — opt-in DANGER MODE.** `!danger` opens a 60-second `!yes`/`!no` confirmation;
        `!safety` ends the resulting personal ceasefire violation. The ordinary cast/reel engine
        remains authoritative while successful catches receive hostile narration, occasional
        cosmetic weapon drops, and occasional limb loss. The first three missing limbs have no
        mechanical effect; each returns three days after its own injury, and losing all four blocks
        fishing until the first returns. `!limbs` reports equipment/recovery; while DANGER MODE is active, `!hands`
        shows that same status, including temporary injury deadlines. `!heal` can buy back missing limbs at a
        configurable 10,000 XP per limb by default, and optional achievements cover backing
        out, enlisting, and becoming insufficiently limbed. DANGER state transitions live in
        `danger.rs`; configurable danger/chum/lure/rod/dynamite limits are exposed through the
        module settings manifest and `setting_get`. DANGER MODE now has more frequent incidents,
        independent configurable weapon swaps, expiring cosmetic arm/leg injuries, and prohibits
        `!dynamite`; the fishing module suite has 51 passing tests.
  - [x] **Phase 6 — endless levels; expeditions retired.** The parallel-universe expedition
        system (`!fish jump`/`universe`/`expedition`, Deep Stars at the level-19 cap) confused
        more than it entertained, so it is gone. Levels no longer cap: catch payouts stay fixed
        while each level's XP requirement keeps growing, and past 19 catches sometimes wear one
        of ten colour epithets unlocked one per ten levels (Verdant at 20, Ashen at 30, …).
        On first load, every stashed world's lifetime XP merges into the single Prime save and
        the level is re-derived on the endless curve; surviving Deep Stars remain as permanent
        badges, and the retired subcommands answer with a short signpost instead of erroring.
  - [x] **Phase 7 — wormhole quests.** About one successful landing in fifty snags a wormhole
        instead of a fish: the angler is assigned one task (catch one of twelve oddly named
        wormhole fish, or find one of twelve odd junk items, all wormhole-only) and casts/reels
        inside until it's done. Wormhole casts ignore location, bait, and wait-time rules, the
        target appears at a flat 2-in-6 rate, and near misses surface detritus for +5 XP.
        Completion pays three levels' worth of XP via the shared `xp_for_next_levels` helper
        (now also used by `!dynamite`), the task is restated on every cast, miss, and in
        `!fishing` stats, and a non-secret achievement (catalog bumped to 5) marks the first
        completion. Module suite: 55 tests.
  - [x] **Phase 8 — nested voids.** Past level 19 the world
        recurses inside the Void. Nest *k* (displayed with ordinal names: First Void, Second
        Void, …) spans ten levels, one per base location in world order — level 20 is
        "Puddle in the First Void", 29 is "The Void in the First Void", 30 begins the Second
        Void, and so on, infinitely. Nest locations are computed by formula
        (`nest = (level − 20) / 10`, `base = (level − 20) % 10`), not stored in a static table,
        so there is no new level cap and no "final frontier". Nest fish are the base
        location's fish renamed via a data-driven template (e.g. "Carp of the Puddle in the
        First Void"), with per-nest weight and distance scaling. Agreed design decisions:
    - [x] **No level migration.** The XP curve is unchanged, so existing players keep their
          level and simply land in the matching nest (live check on vesper: level 40 →
          Puddle in the Third Void, 27 → Jupiter in the First Void, 23 → River in the First
          Void, 22 → Lake in the First Void). `lifetime_xp` re-derivation is not needed and
          seasonal Traveler counters are unaffected.
    - [x] **Time gate.** A `NESTED_VOID_START` constant (2026-11-09 05:00:00 UTC = midnight EST
          on the day change, moved up from the original Q1 2027 boundary at operator request)
          mirrors `VOID_EXPANSION_START`; before it, `max_level` stays 19 and named casts past
          it stay dormant.
    - [x] **Data-driven scaling.** `fish_database.json` gains a `void_nests` block: start
          level, per-nest weight multiplier, per-nest distance multiplier, per-nest XP
          multiplier, and the location/fish name templates. XP pace is decoupled from weight
          via the separate XP multiplier, so the unchanged curve stays beatable without
          pinning every catch at the 0.95 natural break cap.
    - [x] **Passive rod.** Effective strength = min(`rod_max_strength`, `rod_strength_per_level`
          × (level − 15)) minus a wear counter that regenerates automatically over time — no
          `!fix` waiting. `!rod` still inspects, `!fix` answers with a short signpost like the
          retired expedition commands. `effective_break_chance` and its guaranteed-landable
          floor are untouched, so no fish can ever auto-break every rod.
    - [x] **Bounded listings and lookups.** `find_location` matches exactly, then unique
          prefix only (the loose `contains` fallback goes away); the "You can fish: …" cast
          error and bare `!fishinfo` are capped at current + next + "…and N more".
    - [x] **Bounded per-player state.** `locations_fished` migrates from location names to
          encoded (nest, base) indices hard-capped at 256 entries (old field kept for serde
          compat, marked retired), and `species_careers` is capped at 200 with stale-first
          eviction (not fished in 30 days, then oldest, then fewest catches) so actively
          fished new species still accumulate mastery. Rare-catch history is already capped
          (`MAX_RARE_CATCHES_KEPT`). Nest names are validated (`1..=100_000`, checked level
          arithmetic) so forged names can neither panic nor bypass the time gate.
    - [x] **Explicit void checks.** Event location gating uses an explicit is-void test
          instead of the `ends_with(" Void")` accident; wormholes are location-agnostic and
          untouched.
    - [x] **Achievements.** "The Compleat Angler" stays at level 19; a new level-20 milestone
          marks entering the First Void (catalog version bump). No `achievement_backfill`
          changes — levels never move. Catch epithets from level 20 onward are unchanged and
          now coexist with nest locations in the level-up narration.
    - [x] **Text and tests.** `!fish location` shows the next nest location instead of "final
          frontier"; help text updated; all new IRC strings use namespaced `fishing.*` theme
          keys; unit tests cover the nest formula, ordinal naming, rod derivation, location
          lookup, list capping, and the time gate.
        Implemented in `modules-src/fishing` (formula-generated nest locations and fish, a
        `void_nests` block in `fish_database.json`, passive level-derived rod with
        auto-regenerating wear and a `!fix` signpost, encoded location ids, capped species
        maps and location listings, explicit void-event checks, the level-20 achievement,
        catalog version 6). Module suite: 74 tests; workspace 240 tests; clippy and fmt clean
        for both scopes. The WASM artifact itself builds on vesper (`./build-modules.sh
        fishing`) — this machine has no wasm toolchain. The expansion activates at the
        2026-11-09 05:00:00 UTC boundary (midnight EST) even when its WASM is built or deployed
        earlier.

## v4 — reliability, security, and identity

- [x] **Reconnect supervision.** Every enabled network reconnects with capped exponential backoff;
      refresh and shutdown remain graceful.
- [x] **Long outbound messages wrap instead of truncating.** Any PRIVMSG/NOTICE whose text
      exceeds the wire budget (450 bytes) is split into several lines at the last whitespace
      inside each window — UTF-8-safe, with a hard cut only for a single word longer than the
      limit — and each line flows through the rate limiter and pending queue individually, so
      long replies (e.g. fishing) arrive whole instead of losing their tails. The old hard
      truncate remains only as a defensive backstop.
- [x] **Stable user identity.** Per-network profile UUIDs with nick and services-account aliases;
      IRC `NICK` events retain identity and fishing state migrates from legacy nick keys.
- [x] **Module capabilities.** `module-capabilities.toml` is enforced by every host function;
      privileged lifecycle controls are granted only to the trusted admin module by default.
- [x] **Module isolation/backpressure.** One bounded worker per plugin, bounded dispatch queues,
      explicit drop logging, and a 20-second Extism execution deadline.
- [x] **Theme hardening.** Invalid or structurally incompatible TOML is never overwritten and cannot
      panic module execution. Fishing routes all posted output through named theme keys.
- [x] **Database durability.** Server updates/deletes are transactional; logs retain 30 days with a
      100,000-row cap and supporting indexes.
- [x] **CLI/docs.** `--headless` and `--interactive` conflict correctly; README/SPEC/PLAN reflect
      current behavior.

Current verification: 29 host tests plus 13 standalone module tests pass; strict Clippy passes for
the workspace and every standalone module; all four release WASM artifacts build and install.

## v5 — utility modules

- [x] **Web search.** Tavily-backed `search.wasm` (`!g`/`!google`/`!search`) through a dedicated
      capability that keeps HTTP access and the API key in the host. Includes query limits,
      per-user cooldowns, bounded requests/responses, themed output, and a search-URL fallback.
- [x] **Integration credentials UI.** Global masked Tavily and DeepL key editing under TUI F3,
      persisted in SQLite with immediate application and environment-variable fallback for
      headless use.
- [x] **Translation.** DeepL-backed `translate.wasm` (`!tr`/`!translate`) with automatic source
      detection, optional explicit source language, common language names, request limits,
      cooldowns, themed output/errors, English-default text translation, and bare-command
      translation from bounded per-channel recent history. Its masked key is managed alongside
      Tavily under TUI F3.
- [x] **Seen and quotes.** Channel-local `history.wasm` with stable-profile identity,
      `!seen <nick>`, capture-last-line and manual self-quotes, random/ID retrieval, controlled
      deletion, themed output, and strict exclusion of private messages.
- [x] **Memos.** Channel-local `memos.wasm` with `!tell`, stable-profile delivery across nick
      changes, bounded queues and delivery batches, configurable 30-day-default expiry,
      private-message isolation,
      waiting-count and clear commands, and fully themed output.
- [x] **Custom command aliases.** Versioned command metadata exported by every bundled module;
      collision-safe host registry; global SQLite overrides; immediate TUI editing under F4;
      owner-only canonicalization that preserves original text for passive modules; defaults such
      as `!w`, `!g`, and `!tr`; and retention of overrides for temporarily absent modules.
- [x] **Sed corrections.** `history.wasm` keeps a channel-local, per-user ten-line cache and
      corrects the most recent matching line with `s/pattern/replacement` (optional final `/`),
      escaped slashes, `g`/`i` flags, bounded Rust regexes, capture replacements, chained
      corrections, cooldowns, private-message isolation, and themed output. Global replacements
      stay within the selected line.

Current verification: all 40 workspace tests and every standalone module test pass; strict Clippy
passes across the workspace and modules; and all eight release WASM modules build and install.

## v6 — clock

- [x] **Local time.** Geocoding now records IANA timezones in shared profiles; the host exposes a
      narrow daylight-saving-aware `local_time` capability; and `clock.wasm` provides `!time`
      for the caller, another saved user, or an ad-hoc location. All responses are themed and the
      command manifest makes `time`/`clock` available in the TUI alias editor.

## v7 — module settings foundation

- [x] **Typed scoped settings.** Modules may advertise versioned boolean, bounded integer,
      duration, bounded string, and choice settings. SQLite overrides resolve channel → network →
      global → default, remain stored while modules are absent, and update a shared runtime cache
      immediately.
- [x] **Operator UI and enablement.** TUI F5 lists module settings and edits validated scoped
      overrides. Every module receives a standard host-enforced `enabled` setting, and memos proves
      module-owned settings with configurable global/network/channel retention.

## v8 — durable self-reminders

- [x] **Durable scheduler.** Host-owned, SQLite-backed jobs are namespaced by module, bounded by
      quota/payload/horizon, restored after restart, replaceable/cancellable, and delivered only to
      the owning loaded module. An absent module leaves its due jobs pending for retry.
- [x] **Reminders.** `reminders.wasm` implements themed channel-local `!remind me in … to …`,
      `!reminders`, and `!remind cancel <id>` using stable profile identity, bounded queues and
      text, configurable limits, natural/compact durations, and durable timer delivery.

## v9 — randomness capability

- [x] **Host randomness.** A `random_bytes` host function fills up to 64 bytes directly from the
      operating system CSPRNG, gated on the `random_bytes` capability in
      `module-capabilities.toml`. Modules request a count and receive a `Vec<u8>` JSON payload;
      they can combine bytes into a `u64`, use multiple calls for sequences, or treat them as direct
      indices. New game modules must use this instead of seeding their own PRNG from `now()`.

## v10 — games

- [x] **Darts.** Asynchronous channel-local 301 race based on the original Jeeves module. Players
      may throw up to three sequentially evaluated darts before a configurable rest; another
      player's throw releases resting players. Double-out checkout and beginning-of-turn bust
      rollback are enabled by default. Leaving one under double-out busts, and existing players
      stranded on one resume from two on their next throw. Permanent skill is separate from
      temporary form, which loses configurable fatigue per dart, can be hit by rare non-injury pub
      mishaps, and recovers after a completed rest. Exact zero ends and clears the match. Active
      state and lifetime results use stable profile IDs; board-weighted randomness comes from `random_bytes`.
      `!darts wins` reports the top five lifetime winners and `!dartsstats` shows skill and form.
      Channel-scoped free play provides independent matches, stats, and leaderboards with no daily
      cap or between-turn cooldown; the normal room remains unchanged. Normal darts now use the
      network-level `game_room` (default `#games`), redirect commands from other rooms, and lazily
      migrate the active normal match from legacy `#transience` while retaining the old key.
- [x] **Wordle.** Daily personal six-letter puzzle based on the original Jeeves module. Each
      stable user has an independent answer and discovery board; words may repeat between users,
      preserving the social hint-sharing aspect. An unsolved puzzle carries across UTC days for one
      additional fully failed daily round; after the second fully failed round, the bot quietly
      returns the answer to that player's recent circulation and assigns a fresh word on the next
      UTC day without revealing the old answer. `!word` lists today's solvers; stable-ID stats,
      leaderboard, completion-attempt totals/averages, cross-day `!previous` guess history, admin reset, compatibility commands,
      bounded per-user used-word history, legacy shared-game migration, and `random_bytes` answer
      selection are included.
      Discord admins can assign one profile a fresh puzzle or set its exact remaining chances
      without changing another player's board. The module also includes a persistent personal
      Wordle Tower: Floors 5–10 use five- through ten-letter lexicons, six guesses per puzzle,
      four-solve promotions, three-strike demotions, resumable active puzzles across UTC days,
      next-day recovery after death, stable-ID Tower statistics, IRC-safe plain-text feedback, and
      bounded answer pools. `!wordle tower` is canonical, with `!tower` and `!wt` aliases; Floor 10
      is an explicit cap. Channel-scoped free play provides independent Wordle/Tower state
      and leaderboards, immediate next puzzles, optional full six-letter answers, and Tower runs
      without the next-day death lock while retaining six guesses and three strikes.
- [x] **High/low cards.** `cards.wasm` provides `!hl`, `!high`, and `!low` in the configured game
      room. Each player draws without replacement from a standard 52-card deck, with strict rank
      comparisons and tied ranks ending the run. Stable profile and room-scoped state records
      active runs, personal bests, room records, and streak achievements; `!hl score` and
      `!hl <user>` expose the room leaderboard without taking over Tarot's `!cards` alias. Normal
      runs award 10/15/20 brass at 5/10/20 streaks, once per threshold per run.
- [x] **Batch gacha pulls.** `!pull [count|all]` with bounded configurable batches, starting-balance
      affordability, grouped ordinary rarities, named mythics/wearables, and refund/balance totals.
- [x] **Brass economy and gacha.** Host-owned, idempotent economy transactions back the normal
      `#games` reward loop: Wordle wins award 10 brass, Darts wins award 20, Tower solves award
      5 brass plus 10 per floor promotion, and high/low streak
      thresholds award 10/15/20. `gacha.wasm` provides `!brass`, 50-brass eggs, free `!hatch`,
      fixed 50-item curated-chaos pulls at 90/5/4/1 rarity odds, three-item shelves, room top
      shelves, and `!trade` for 100 common items to 10 brass. Mythic pulls announce in
      `#transience`; fishing remains server-wide and outside this economy. Free-play namespaces
      remain available for a future `#freeplay` room and never award brass.
- [x] **Hunt.** Spontaneous per-channel animal appearances on a durable scheduler. At a random
      scheduled time a themed animal appears; the first `!hunt` or bare `!hug` resolves it and
      records a count on the user's board. Animal pool and announcement text are theme-configurable
      (`hunt.animals`); counts are stable across theme changes and strictly owned by profile UUID,
      never by nickname fallback. Scores retain per-animal hunted/hugged counts in addition to
      aggregate totals; pre-breakdown history remains visible as an untracked remainder. Animals
      remain until claimed or administratively dismissed, with a configurable five-hour reminder
      by default. Per-channel `enabled = false` default ensures spontaneous output is opt-in.
- [x] **Roadtrip.** Victorian excursion game with optional spontaneous initiation. Jeeves proposes
      a themed destination; a signup window (60 s) collects `!me` passengers; then he
      announces departure and schedules a return job (30–60 min). Passengers are stored as stable
      profile IDs with current display names. Destination pool is theme-configurable
      (`roadtrip.destinations`). Manual `!roadtrip` always works regardless of `enabled`; admin
      cancel gated on `Role::Admin`. Passenger ownership is UUID-only, and both persisted party
      size and rendered name lists are bounded. Repeated bare `!roadtrip` commands are silent until
      the active trip completes. Per-channel `enabled = false` default.
      The default destination pool is the legacy 20-location roadtrip roster; on return,
      a theme-editable story is selected by exact destination and party size — solo for one
      passenger, duo for two, group for three or more — under the independently-seeded
      `roadtrip.story.<slug>.{solo,duo,group}` keys and wrapped by `roadtrip.return_report`.
      An operator-configured destination not in the catalog uses the generic party-size
      fallback (`roadtrip.story.fallback.*`); existing operator-edited destination lists are
      not migrated and select the fallback until a catalog location is chosen.

Current verification: all core host tests pass; strict Clippy clean; darts, hunt, and roadtrip
build to WASM via `build-modules.sh`.

Production-candidate smoke test: the uploaded bot connects and the reviewed command/module flows
work in private IRC rooms. Broader public-room and long-running operational testing remains an
operator rollout step rather than an unfinished implementation milestone.

Future module designs and implementation order are tracked in `MODULES_TODO.md`.

## v11 — data lifecycle foundation

- [x] **Versioned operator export.** `--export-profile SERVER:NICK` writes a private JSON file
      containing the stable shared profile, nick/account identity bindings, and explicitly owned
      scheduler jobs. Unknown profiles fail without creating an export, and module-private KV is
      excluded until lifecycle hooks define its ownership.
- [x] **Scheduler ownership.** Durable jobs accept an optional stable `owner_profile_id`;
      reminders populate it while channel/system timers remain unowned. The field is migrated,
      persisted, restored, and backward-compatible in serialized requests.
- [x] **User and administrator controls.** PM-only self-service summary/export/confirmed erasure,
      super-admin equivalents, pure module lifecycle hooks, transactional mutation validation, and
      a resumable/redacted deletion journal form Stage 2. Missing modules and malformed state block
      completion safely; legacy aliases and cross-network isolation are handled explicitly.
- [x] **Backups.** Stage 3 provides verified SQLite snapshots, 3 daily/4 weekly/3 monthly local
      retention, encrypted and credential-scrubbed weekly Backblaze replication, remote retention,
      manifests/checksums, F7 controls/status, and offline verification/decryption commands.

## v12 — context-aware AI responder

- [x] **Narrow host provider.** `ai_chat` owns OpenAI-compatible HTTP, credentials, endpoint/model
      selection, bounded `SOUL.md` loading, request/response limits, timeout, and concurrency guard.
      The `compatible` provider requests `reasoning_effort: "none"` to preserve the IRC answer budget.
- [x] **Addressed WASM module.** Private messages and opt-in channel aliases invoke bounded chat;
      explicit punctuation prevents ambient mentions from triggering it. Stable UUID cooldowns,
      lifecycle hooks, theming, self-loop suppression, and scoped settings are included. Enabled
      conversations retain an isolated, age-limited 0–30-line transcript (25 by default), with
      lifecycle export/deletion and host-enforced untrusted-context labelling.
- [x] **Grounded current-information answers.** A default-off scoped setting detects
      time-sensitive questions and makes one bounded Tavily search before the AI call. Results are
      injected as untrusted reference material, source-linked in the IRC response, and never fall
      back to an ungrounded answer when search has no usable result.
- [x] **Live command guidance.** Obvious command/how-to questions receive a bounded, host-generated
      command catalog with effective aliases as trusted system context. The AI is instructed not to
      invent syntax and to fall back to `!help` when the catalog is insufficient.

## v13 — safe profile repair

- [x] **F8 profile inspection.** Filter stable profiles and inspect UUID, network, aliases, account
      bindings, timestamps, validated host fields, and lifecycle-aware module exports.
- [x] **Guarded repair.** Host fields support atomic validated replacement; module data supports
      whole-subject reset only through the owning module's lifecycle hook. Dry runs, confirmation,
      verified pre-repair snapshots, privacy-safe audit logs, and optimistic concurrency checks
      prevent silent overwrites. Generic opaque JSON/KV editing remains prohibited.

## v14 — YouTube search and link metadata

- [x] **Narrow host provider.** Host-owned API credentials, bounded HTTP, safe error categories,
      parsed video metadata, and a short-lived bounded cache back `youtube_lookup` and
      `youtube_search`; search resolves its result through `videos.list` for full metadata.
- [x] **Opt-in WASM module.** `!yt` searches with stable-profile cooldowns while disabled modules
      still accept explicitly targeted commands. Passive canonical-link announcements remain off
      by default and use bounded per-channel repeat suppression, lifecycle hooks, scoped settings,
      capability policy, and themed output. Search and announcement summaries reconstruct canonical
      `youtube.com/watch?v=` links from validated video IDs without share-link tracking parameters.

## v15 — channel banter rituals

- [x] **Sailing response.** In enabled channels, a whole-word `sail` from the configurable
      `witeshark2` nick selects one of twenty theme-editable sailing lines grounded in real sail
      trim, wind, tactics, and seamanship terminology.
- [x] **Crow response.** A whole-word `caw` or `kaw` from any non-bot user selects one of twenty
      theme-editable pieces of crow lore. Both triggers are punctuation/case tolerant, substring
      safe, channel-only, independently cooldown-limited, and bounded to one reply per message.

## v16 — negotiated IRC casemapping

- [x] **Network-aware identity.** Parse `CASEMAPPING` from `RPL_ISUPPORT` (`005`), default safely to
      `rfc1459`, and partition the negotiated mapping by network. Profile aliases, administrator
      matching, bound hostmasks, and self JOIN/PART recognition use the selected folding rules.
- [x] **Module nickname lookup.** A narrow capability exposes host case-folding without leaking
      other network state. Fishing statistics/blessings and legacy identity migration, hunt score
      lookup, and memo fallback delivery now respect the network's mapping.

## v17 — persistent fishing careers and seasonal play

- [x] **Non-destructive seasons.** Separate permanent career progress from quarterly competition.
      Levels, XP, catches, aquarium entries, artifacts, records, active casts, and lifetime totals
      survive the boundary; only dedicated seasonal counters reset. Traveler is awarded for XP
      earned during the quarter, Caster for the furthest seasonal cast, and Collector for seasonal
      rare/legendary catches. Legacy pre-change saves migrate from their lifetime totals so an
      operator can safely restore a backup from the final destructive season.
- [x] **Species mastery and personal records.** Bronze/Silver/Gold/Iridescent mastery derives from
      permanent catch counts at 5/25/100/250. Location-qualified species careers preserve legacy
      counts, store landed-weight records separately from unboosted specimen quality, recognize
      natural catches above 95% of the species maximum, and announce records/mastery through named
      theme keys. `!mastery [nick]` and `!records [nick]` expose permanent career progress.
- [x] **Reinforced rod skill (level 15+).** A permanent time-sink for endgame anglers that lowers
      line-break chance and opens up the Void megafauna that were previously unlandable (any fish
      above ~6,500 lb guaranteed a snap under the uncapped `0.02 + weight/1000*0.15` formula).
      `!rod` inspects strength and any in-progress fix; `!fix [1-24h]` commits time to gain +1
      strength per hour. Strength 0–50, each point a 1% flat break reduction, floored at 50% of the
      fish's natural risk. The raw break chance is clamped to 95% before strength is applied
      (`MAX_NATURAL_BREAK_CHANCE`), so **every fish in the game is landable** — design intent is
      "harder, not impossible." A Prismatic Kraken (raw ~422%) caps at 95%, flooring to ~47.5% at
      max rod strength, roughly a coin-flip that still demands a fully-maintained rod. This also
      future-proofs against heavier fish or chum+lure size combos silently recreating an impossible
      catch. Protects both the weight-snap and the 24h danger-zone break. Decays only on big fish
      (over 2,000 lb): every 10th such catch costs 1 strength, so the rod is a maintenance loop,
      not a one-time unlock; small fish and offline time never wear it. While fixing, `!cast` is
      refused. State rides `#[serde(default)]` on four new `Player` fields (no migration, host,
      ABI, DB, or capability changes); seven unit tests pass and the WASM rebuilds clean.
- [x] **Community casts for dynamite bans.** `!cast <nick>` lets any user put out a standard
      cast for another angler only while that target has an active seven-day `!dynamite` ban.
      The cast is keyed to the target's stable profile, so their later `!reel` receives all
      fishing state, rewards, records, and achievements; the helper receives none.
- [ ] **Weekly contracts.** Offer three rotating objectives per player from a bounded catalog,
      derive rollover from UTC weeks, track progress without scheduler polling, and reward useful
      consumables, cosmetics, or bait credit rather than creating a pure XP loop.
- [ ] **Collectible variants and dock shop.** Add rare cosmetic fish variants and a small set of XP
      purchases that create new situations (record bait, location charts, strange chum). The
      reinforced rod shipped separately as a time-sink skill rather than an XP purchase.
- [ ] **Recovery events and voluntary voyages.** Add temporary setbacks with explicit recovery
      paths, then offer an opt-in level/location restart that preserves collections, records,
      mastery, titles, lifetime statistics, and permanent voyage rank.

## v18 — premium fish couture and ambient-room safety

- [x] **Premium fish couture.** Super-admins can grant, revoke, and inspect a cosmetic DLC flag by
      stable profile with `!fish dlc grant|revoke|status <nick>`. Successful catches receive a
      random theme-editable outfit without changing species, rarity, weight, XP, records, or any
      other mechanic; the entitlement follows existing fishing lifecycle export and deletion.
- [x] **Channel-only ambient activation.** Hunt and roadtrip no longer accept network/global
      `enabled` overrides. Both default off and require an explicit channel override, while manual
      roadtrip commands remain available. Hunt release, escape, catch, and hug lines are randomized
      theme pools.

## v19 — everyday utility modules

Ordered by implementation. Each is a small, standalone WASM module that delivers value on its own
and follows the module contract (command manifest, theming, stable-profile state where relevant,
scoped settings, capability policy, per-user cooldowns on any expensive path).

1. [x] **`!calc` / `!convert` (calc.wasm).** Safe arithmetic and unit conversion: `!calc 2+2*5`,
      `!convert 72F to C`, `!convert 5 km to mi`. Arithmetic uses a bounded, dependency-light
      hand-rolled shunting-yard evaluator (no `eval`, no untrusted crates) covering `+ - * / %`,
      parentheses, and `sqrt pow abs round min max`, with overflow and division-by-zero guards.
      Unit conversion covers temperature (affine), length, mass, volume, speed, data (base-1024),
      area, and time via a fixed, hand-reviewed unit table with case-insensitive aliases.
      Strict input length limits, themed output, PM-allowed, no external network access.
      Capabilities: `send_message`, `theme` only — the most locked-down module in the bot.
      No KV, no profiles — fully stateless. 26 unit tests pass; WASM builds and installs clean.
2. [x] **Karma (karma.wasm).** `nick++` / `nick--` in channel adjusts a per-channel score keyed on
      stable profile UUID (not the voter's nick). `!karma [nick]` shows a score; `!karma top` /
      `!karma bottom` shows the channel leaderboard — the social surface is the point, not the raw
      counter. Cooldown per voter-target pair prevents rapid-fire inflation; self-karma is rejected.
      Scores are channel-local and exportable/deletable via lifecycle hooks; ledger and cooldown
      state are explicitly bounded per channel. 13 unit tests pass; WASM builds and installs clean.
      Capabilities: `send_message`, `theme`, `kv_get`, `kv_set`, `profile_get`, `irc_casefold`,
      `now`, `setting_get`.
3. [x] **`!define` (define.wasm).** Dictionary lookups via a keyless, SFW API (Free Dictionary API,
      which fits the existing host-owned-HTTP pattern of search/translate/youtube). `!define word`
      returns a short definition; multiple senses are bounded to the first 2-3. Per-user cooldown,
      input length limit, themed output, graceful "no match" handling. Host-owned HTTP behind a
      `dictionary_lookup` capability so the module never sees raw network access; the endpoint is
      not configurable to a non-dictionary service. This deliberately replaces the old bot's
      Urban Dictionary feature, which was retired as a spam/NSFW vector. Cooldowns are configurable
      by scope and keyed on stable profile UUIDs with lifecycle export/deletion. Three module tests
      pass; host parser tests, workspace tests, clippy, and the release WASM build all pass.
4. [x] **`!pug` (pug.wasm).** Sends a theme-editable link to `https://pug.im`, whose page serves a
      fresh random pug photo each time it is opened. Stateless, PM-allowed, and limited to
      `send_message`, `theme`, and achievement tracking capabilities.
5. [x] **`!wiki` (wiki.wasm).** Searches English Wikipedia and returns a bounded two-sentence
      introduction plus a stable attribution link. Public MediaWiki HTTP stays behind the
      host-owned `wikipedia_lookup` capability with a descriptive bot User-Agent, response bounds,
      and a ten-minute cache. The module provides themed errors and output, a scoped per-user
      cooldown, lifecycle-safe cooldown state, and lookup achievements.

## v20 — cross-game achievements

Completed 2026-07-03. The host owns atomic per-network stats, finite unlocks, prestige, dynamic
completion, deduplication, catalog-versioned `set_max` backfills, lifecycle export/deletion, and
three-second themed announcement bundles. Every applicable bundled module advertises a validated
manifest and awards only at committed success points; Darts, Fishing, Hunt, Karma, and Wordle
silently import reliable historical totals. `!achievements` provides bounded profile, module, and
catalog views with secret redaction and Roman prestige ranks. Full native tests, strict Clippy,
release WASM builds, and a fresh-database load of all 21 module workers pass.

- [x] **Host-owned achievement store.** A cross-module stat and achievement store (host-owned, like
      profiles and the scheduler) that game and utility modules report events into via a new
      `award_stats` host function. Stats accumulate silently; achievements fire themed announcements
      on threshold crossings. This is the connective tissue that lets the non-winner majority get a
      payoff — solving the winner-take-all problem identified across the games without diluting the
      drama of actually winning.
- [x] **Game-specific achievement tracks.** Seed the system with the tracks we already designed:
      Wordle letter-finding assists (one point per confirmed letter, more for an exact-position
      letter) and Darts "Almost Was" (a point when you finish a game within one good throw of the
      winner). Each track has a small ladder of achievements (e.g. 10/50/200 assists). Other games
      (fishing mastery milestones already exist; hunt/roadtrip) opt in as natural.
- [x] **Achievement surface.** `!achievements [nick]` and `!achievements list` show a player's
      earned achievements and progress toward the next tier. Announcements are throttled and
      theme-editable so a busy session doesn't flood the channel.
- [x] **Per-user opt-out.** `!achievements optout` wipes your achievement progress and suppresses
      all future awards — both self-caused (fishing, wordle) and other-caused (karma received) —
      via a one-query enforcement check in `award_stats` driven by a new `achievements_opt_out`
      profile column. `!achievements optin` resumes earning from zero. The wipe is atomic with the
      flag set (one DB-actor transaction reusing the existing achievement-table deletion logic).
      Default is opted-in: using the bot implies consent, and the opt-out is the off-ramp for users
      who find the feature noisy.

## v21 — public achievement gallery (deferred until v20 is complete)

- [x] **Read-only public web surface.** Add a small host-owned Rust HTTP service with its own
      localhost bind/enable configuration, separate from the bearer-token admin API. It reads
      achievement snapshots through the DB actor and the live manifest registry; it never opens
      SQLite directly and exposes no commands, mutations, profile details, accounts, hostmasks,
      activity history, or module KV. Serve the gallery and a narrow versioned JSON API from the
      same origin. Keep it suitable for a Cloudflare Tunnel pointed at the localhost listener;
      document the tunnel setup but do not make cloudflared a bot dependency.
- [x] **Dynamic catalog landing page.** The default page shows every current non-secret finite
      achievement grouped by module, with name and description, plus prestige tracks and catalog
      totals. Build the display from loaded achievement manifests so module additions and catalog
      version changes appear without editing website data. Omit undiscovered secrets entirely and
      never send their names, descriptions, stat IDs, or thresholds in the public catalog payload.
- [x] **Achievement-holder selector.** Provide a network-aware dropdown containing only profiles
      that own at least one finite achievement, labelled with their current/main nick. Selecting a
      user makes earned cards prominent, visually subdues locked visible cards, shows module and
      overall collection totals, and includes earned prestige ranks. Stable profile UUIDs remain
      internal opaque route/query identifiers; duplicate nicks on different networks must be
      distinguishable without exposing aliases or account data.
- [x] **Earned-secret presentation.** A selected user's earned secrets may appear by achievement
      name, marked as secret, but the public response and page must omit the unlock condition,
      threshold, underlying stat, and explanatory description. Secrets remain absent for users who
      have not earned them. Optional/social achievements may be displayed but must remain visually
      distinct from completion-required achievements.
- [x] **Safe public API and operations.** Add bounded endpoints for catalog, eligible users, and one
      user's sanitized collection; enforce response-size limits, request timeouts, security headers,
      HTML escaping, method allowlists, and conservative caching/ETags. Add a configurable public
      display control. The implemented policy is default-private explicit opt-in via
      `!achievements publish`; `!achievements hide` reverses it and achievement opt-out always
      hides the profile. Rate-limit abusive clients,
      and avoid CORS unless a separate frontend origin is deliberately chosen. Bind to
      `127.0.0.1` by default and provide health/readiness endpoints for tunnel supervision.
- [x] **Responsive gallery and acceptance tests.** Create an accessible mobile/desktop card grid
      with module navigation/filtering and progressive enhancement (the catalog remains useful
      without JavaScript). Test secret non-disclosure at the JSON and HTML boundaries, network and
      profile isolation, opt-out behavior, removed/added catalog entries, escaping, empty state,
      large catalogs, caching, and read-only routing. Verify locally, then document a supervised
      cloudflared deployment and capture browser screenshots before release.

## Maintenance hardening

- [x] **Configurable command prefixes.** Operators can persist one or more punctuation prefixes
      from the F4 Commands page (`p`); `!` remains the default and alternate prefixes are
      canonicalized for existing modules while passive modules retain the original message.
- [x] **Review follow-up.** Fishing randomness is seeded from the host OS CSPRNG; self-service
      exports have stable-profile cooldowns plus seven-day/100-file retention; disconnect events
      have one owner; migrations fail on real errors; IRC channel detection honors negotiated
      `CHANTYPES`; and backup-key recovery requirements are explicit in both TUI and docs.
- [x] **Automated quality gates.** `test-all.sh` covers the root workspace and every standalone
      module. GitHub Actions enforces formatting, strict Clippy, all native tests, and release WASM
      builds.
- [x] **Cooldown flood recovery.** Cooldown templates accept legacy variables where needed and
      every bundled command that reports an active cooldown warns once, then silently drops repeat
      attempts until expiry; ambient modules already drop cooldowned events silently. A self-KICK
      triggers a rate-limited channel rejoin after one minute.

## v22 — operator controls

- [x] **Channel operator module.** `operator.wasm` exposes admin-gated, channel-only `!ban`
      (durable timed expiry), `!unban`, `!kick`, `!op`/`!deop`, `!hop`/`!dehop`,
      `!voice`/`!devoice`, and `!topic` commands. A new capability-gated host function validates
      the limited action vocabulary and does not allow modules to send arbitrary raw IRC commands.

## v23 — ridiculous social hugs

- [x] **Rejectable social hug incidents.** Hunt retains canonical ownership of `!hug`: bare
      `!hug` still claims a loose animal, while `!hug <nick>` targets a known stable profile.
      Self-hugs and random misses resolve immediately; other attempts receive a durable,
      configurable rejection window in which only the target may use `!reject`, followed by a
      themed counter or completion. Stable-ID cooldowns, one-active-attempt limits, bounded state,
      independent operator enablement, channel-only validation, and lifecycle export/deletion keep
      the joke safe and operationally honest. Social incidents do not affect hunt scores or
      achievements.

## v24 — GIF search

- [x] **Free provider-backed GIF links.** A provider-neutral `gif_search` capability keeps the
      KLIPY key and bounded HTTP access in the host. The channel-only `!gif <search terms>` module
      validates input, randomly chooses from a configurable top-result pool, enforces stable-profile
      cooldowns plus a host request gate, validates HTTPS KLIPY media URLs, attributes the provider,
      themes every reply, participates in lifecycle export/deletion, and awards successful posts.

## v25 — ambient pop

- [x] **Periodic decorated pop.** `pop.wasm` emits a themed `*pop*` into opted-in channels on a
      durable, self-re-arming scheduler job per channel, with scoped `interval_mins` and
      `jitter_secs` and a delay floor that prevents flooding. Admin-gated `!pop on`/`!pop off`
      store a per-channel KV override that wins over the operator-owned `enabled` setting (modules
      cannot write settings), and every firing re-checks the effective toggle before posting or
      re-arming. A `style` setting selects plain, single-colour, rainbow, or chaos decoration;
      oversized escape sequences fall back to plain text so no half-written colour code reaches the
      wire. Flourishes are a theme-editable list and no personal data is stored.

## v26 — serverwide Pirate Isles

- [x] **Extra-crew voyage rewards.** Ordinary PM voyages scale loot to +50% at twice minimum
      crew and +75% at three times (capped), with fractional reward chances and explicit crew
      prompt thresholds. Risk and duration stay unchanged; raids/scouts retain their own rules.
      PM replies such as `1 4` combine selection and crew commitment; the guided flow remains.

- [x] **One game per network, playable from any enabled room.** Pirate state moved from
      per-channel games (keyed `{server}/{channel}`) to a single serverwide game per network
      (keyed `{server}`), fishing-style: a captain signs on once and plays from any room, and the
      per-game voyage budget can no longer split across duplicate isles. Scheduler job ids bumped
      to a `pirate:v2:{server}:` prefix so legacy per-channel jobs can never dispatch again; the
      v1 recurring trio is cancelled and unresolved voyages re-armed by a one-time structural
      migration in `load_state` (schema 2, idempotent, also applied purely inside the
      achievement-backfill and data-lifecycle hooks). Timed announcements (voyage returns, raid
      reports, navy sightings and blockades, daily wages and mutinies, season end) broadcast to
      every remembered played room — rooms are learned from eligible commands, capped, and pruned
      when stale, since modules cannot enumerate channels. Command replies still answer in the
      room where they were typed, and the PM menu gates on the game being open anywhere.
- [x] **Channel blacklist with a note.** A channel-scoped `blacklisted` setting refuses pirate
      commands outright with a themed note, regardless of how `enabled` resolves, and excluded
      rooms never receive broadcasts. Gameplay knobs now resolve at network scope so one shared
      game cannot behave differently per room.

## v27 — the brothel

- [x] **A business and a scandal.** The Brothel is a new two-level building (250g/500g, 15/25
      daily upkeep) that earns `brothel_income_gold` gold per level every payday — whether or not
      the crew are paid — while accruing `brothel_notoriety` Notoriety per level per day. The gold
      is passive income; the Notoriety is the catch: the Royal Navy blockades the most notorious
      captain, so easy gold paints a target on the harbour. It behaves like every other building
      (listed in the shop and `!crew`, degrades on missed payday, resets at season end), and both
      knobs are operator-tunable settings.

## Pirate Isles follow-up — inactive captain retirement (phase 1)

- [x] **Retire inactive captains safely.** `retire_after_days` defaults to 90 (0 disables); player
      actions update persistent activity, rollover parks overdue captains through the existing
      absence path, frees their sign-on slot, and `!unpark` restores them. Legacy saves receive a
      full grace interval. Active roster is capped at 32; stored captain history has a separate
      128-player ceiling to keep retired-slot turnover bounded.

## Pirate Isles follow-up — earned specialists (phase 2)

- [x] **Three earned roles.** Raid Leader unlocks at 5 career player-raid wins for +10% PvP attack;
      Defense Specialist unlocks at 5 successful career defenses for +10% PvP defense; Strategic
      Alcoholic unlocks at 30 career rum collected and adds a conditional 50% Rum Runners offer
      chance without duplicating or rerolling cached offers. One active role, free first recruitment,
      then at most one switch per season. Career totals unlock legacy captains; role persists across
      seasons while the switch allowance resets.

## Cross-cutting follow-up

- [x] **Phase H — consistency.** wordle and memos refuse callers without a stable profile instead
      of keying on nicknames (legacy `nick:` records still resolve); a host test sends every built
      module its own aliases and shortcuts raw and fails if any answers.
- [x] **Phase J — storage.** The AI's context comes from the host recent-lines buffer (now three
      hours) plus in-memory bot answers and PM exchanges; nothing is written per line any more,
      unaddressed chat is ignored outright, and legacy `context:` KV is emptied lazily. Fishing
      stores each angler under `player:{key}` with shared state in `data` (one `kv_list` read,
      changed entries written), migrating old blobs on save; `rare_catches` keeps the last 50 plus
      a lifetime total.
- [x] **Phase K — brass.** `!brass flip` (48% to double) and `!brass slots`/`!slots` (~94% return)
      under a daily net-loss cap and a `gambling_enabled` switch; `!brass give` with a daily cap; `!brass history` from the host ledger, which now timestamps entries
      and keeps each person's newest 200. `kv_list` takes an optional key prefix.
- [x] **Dice & choices.** New `dice` module: `!roll` dice notation (keep highest/lowest, `d%`,
      labels), `!coin`, `!choose`, and `!8ball` with a themeable answer list; stateless, with
      achievements.
- [x] **Birthday greetings.** New `birthdays` module: per-channel opt-in, greets on the first
      line someone speaks on their birthday (their timezone), once per network per year, with a
      `birthday_brass` gift and an optional achievement. `!brass give` no longer claims a refund
      path: a failing host call aborts the guest call, so delivery is simply idempotent.
- [x] **Phase I — theming debt.** Fishing's ~45 `say_text` replies (catch line, stats, boards,
      lures, chum, dynamite, casts, seasons, and their fragments) are real sentences with named
      values; dynamite's variants are theme lists; champion names no longer ping. Pirate's
      `!crew`/`!here`/`!captain`, admin's command help, and youtube's link announcements likewise.
      The host upgrades untouched legacy `"{text}"` keys, and modules still supply the old
      variable for wrapped ones. Also: `!fish bless` finds profile-keyed anglers; youtube says
      "1 day ago".
- [x] **Phase L — shared guest helpers.** New `crates/jeeves-guest` (a workspace member, tested
      natively): `themed`, `reply`, `timestamp`, `setting`/`setting_bool`/`setting_i64`,
      `kv_load`/`kv_save`/`kv_list_prefix`, `encode`, `no_highlight`, `display`/`honorific`,
      `fill`, `Entropy`, and `cooldown_check`/`cooldown_start`. Every module now uses it in place
      of its own copies (about 1,250 fewer lines in modules, for a 300-line crate); settings helpers moved only where the argument
      order matched exactly, and gacha/wordle share only the pure helpers because their tests
      stub host calls.
- [ ] **Channel stats.** A `stats` module counting who talks, when, and how, in channels an
      operator opts in (`enabled`, off by default), in the channel's `timezone` (default
      America/New_York). Counts only, never text; `!stats private` opts a person out and wipes
      them; data hooks cover everything. Counts batch in memory and flush about once a minute.
  - [x] S1 — core: counting (lines, words, questions, exclamations, shouting, links, `/me`
        actions, hour profile, 35 days of daily counts, streaks, this/last week), `!stats`,
        `!stats top [today|week|month|all]` (`!top`), `!stats me|<nick>`, `!stats hours`
        sparkline, opt-out, achievements (Chatterbox, Pillar of the Community, A Regular, optional
        Night Owl / Early Bird), backfill. Host: `/me` actions reach modules holding
        `action_events`.
  - [x] S2 — fun: `!stats awards` superlatives, a weekly digest (opt-in) with a "remember this?"
        line from the quote book, new faces, busiest-day-ever callouts.
  - [x] S3 — web: a channel stats subpage on the public achievements site (heatmap, daily
        chart, top talkers; only publicly opted-in people named).
- [x] **`!recast`.** One command to reel in and cast again (same water, no bait, unless named);
      a line under an hour old is left to soak rather than reeled in empty. `!recast lure` /
      `!recast chum` (or both) rig the lure and chum the water just before the reel.
- [x] **Fishing seasons, levelled out.** Champions no longer carry +20% XP, distance, or rarity
      blessings into the next season (each win made the next one easier); titles stay as
      honours and each pays `champion_brass` (100) once at the crowning. The Traveler now goes to
      whoever climbed the most levels that season, which favours newer anglers, rather than to the
      most XP, which favoured the highest level.
- [x] **Games.** Room games that use brass, achievements, and the scheduler.
  - [x] G1 — Trivia (`trivia` module): rounds of questions answered by just typing, hints,
        speed-scored points and streaks, weekly/all-time boards per channel, brass per answer
        (`brass_per_answer`, 3) and for the round win (`round_bonus`, 15); allowed anywhere and
        switched off per channel with `enabled`. Questions from an original bundled pack plus an
        Open Trivia DB top-up through a host capability that only fetches opentdb.com.
  - [x] G2 — Word scramble (`scramble` module): first to unscramble a common word wins, using
        wordle's lists; optional pop-ups in active channels (off by default); record times.
  - [x] G3 — Heist (gacha, `!heist`): stake brass, crew joins within two minutes, scheduled story
        beats, individual escapes; ~90% return, counts toward the daily loss cap.

## Module review follow-up — games (phase E)

- [x] **gacha.** Near-duplicate buttons and receipts replaced by five new pieces of junk (owned
      copies keep their stored names); the legendary pull now counts toward completion, the 0.5%
      mythic stays an optional secret.
- [x] **Fishing pays brass.** Uncommon 2, rare 5, legendary 15, a new record 10, 5 per level,
      scaled by `brass_percent`; paid after the catch is saved, deduplicated per cast, shown as
      "(+N brass)".
- [x] **hunt.** Miss chance with a short lockout (animal stays for others), reaction times with
      channel records and personal bests, `!hunt fastest`, rare animals from a themeable list worth
      three on `!hunt top`, a secret rare achievement.
- [x] **wordle (phase F).** Coloured tiles or plain text per player (`!word style`, channel
      default `feedback_style`), "Out:" letters on every guess, word histories split into
      per-player records (shared save stays small; malformed saves fail loudly), legacy
      shared-game fields removed.
- [x] **fishing (phase G).** Milestones (records, trophies, mastery, level-ups, brass) on a ★
      second line; staged tips by level with use tracking, weekly gentle reminders, veterans
      exempt, and `!fish tips off|on`. (The `!fish <sub>` namespace move was done earlier.)
- [ ] Later: brass gambling (a coin flip or slots with a small house edge and a daily cap) as a
      sink to balance the new faucets.

## Module review follow-up — cleanup and the AI (phase C)

- [x] **Retired cards and roadtrip.** Sources, wasm, and capability entries removed; both are in
      the startup purge of retired modules (timers, KV, setting overrides). `!high`, `!low`, and
      `!me` are free.
- [x] **Small fixes.** tarot refuses unresolved profiles; YouTube awards only explicit `!yt`
      searches; hunt claim awards carry dedup ids; fishing `!yes`/`!no` no longer create phantom
      players. (Earlier rounds already fixed the AI double-question and failed-search refusal,
      YouTube's split theme key and silent passive failures, hunt's board parsing, bootstrap,
      casefolding, and optional achievements, and the fishing/wordle namespaces.)
- [x] **AI.** `!ai` / `!ai privacy` (provider and privacy-policy settings), name-prefixed channel
      answers with command-prefix defusing, `<name>, tl;dr` summaries since you last spoke, and a
      per-person daily PM allowance.
- [x] **Phase D — AI command lookups.** `AiChatRequest.tools` (host-described, trusted),
      `RUN: !command` replies, host `run_command` with thread-local reply capture, allow-list and
      module denylist, one lookup per question, 60s guest timeout for AI modules.
- [x] **Phase D — link titles.** Host `link_title` with a public-address-only resolver (redirects
      and rebinding covered), bounded HTML reads, caching and a global rate limit; new `links`
      module (opt-in passive titles, `!link`, ignore list, repeat window).

## Module review follow-up — history and karma

- [x] **history.** Quotes are read-first (`!quote`, `#N`, by person, by words) and adding is
      explicit: `!quote add <nick> [words]` only saves a whole line the person really said here in
      the last hour (host buffer), `!quote add "text"` quotes yourself; 1,000 quotes per channel.
      `!seen` mentions activity in another room without naming it; the per-line `last` record is
      replaced by a network-wide last-active record (same two writes per line), legacy `last`
      records are cleared lazily. Earlier fixes already covered random quotes, colour-code
      stripping, and hour-bounded `s///` history.
- [x] **karma.** First-word votes with reasons, rate-limited channel announcements (`announce`),
      a one-time cooldown notice, `!karma reasons` and `!karma given`, lifecycle coverage for
      reasons and tallies. (The award-order bug and unpinged leaderboards were fixed earlier.)
- [x] **Host join events.** `Event::UserJoined` for other users' joins, dispatched only to
      modules with the `join_events` capability.
- [x] **memos.** Pending flag per book, unknown-recipient warning, `!memos sent`/`unsend`,
      delivery on join by NOTICE, private memos by PM, singular/plural time fix.
- [x] **reminders.** Forgiving phrasing in either order on the shared `when.rs` grammar (bare
      and compact times, weekdays, dates, "in a week"), owner's timezone, PM reminders and PM
      fallback when the owner has left, one-line list, `!snooze`, consent-based reminders for
      others (`!remind accept|decline`, one hour), recurring reminders with a per-person cap.

## Module expansion — phase 6 (achievements and cosmetics)

- [x] **Achievement board.** Host `achievement_board` (under `achievements_get`): top holders,
      rarest achievements, and unlocks since a time, over current catalogues, excluding opted-out
      profiles and meta milestones, secrets masked. `!achievements top [module]`,
      `!achievements rare [module]`, and an admin-started weekly channel digest
      (`!achievements digest on|off`, weekday/hour settings, silent on quiet weeks).
- [x] **Achievement review fixes.** No more "Recent: . Closest: ." for newcomers; case-insensitive
      module names with a themed unknown-module reply; `!achievements list <module> <nick>`;
      started modules first with untouched ones folded into a count.
- [x] **Cosmetics store.** Host tables for owned and worn badges/flourishes; `cosmetics` capability
      (grant idempotent per event, list, wear) and read-only `cosmetics_read` (worn values);
      included in profile exports and erasure.
- [x] **Gacha.** Odds fixed to 85/11/3.5/0.5; 8% of eggs hold a cosmetic (19 badges and
      flourishes, duplicates refund 20 brass); `!egg` noun with `hatch`/`pull`/`recycle`/`odds`/
      `shelf` shortcuts; `!trade` renamed `!recycle`; `!wardrobe` and `!wear`; per-reply theme keys
      (the catch-all `gacha.response` is retired); consistent item articles; new "Dressed for
      Dinner" achievement.
- [x] **Wearing them.** Badges in `!whoami` and achievement summaries/leaderboards; flourishes after
      Wordle solves, Darts wins, and fishing catches.
- [ ] Later: player-to-player trading of duplicates (`!trade` is now free), more brass sinks,
      badges on other modules' leaderboards.

## Module expansion — phase 5 (knowledge and translation)

- [x] **`!etym`** in define: English etymology sections from Wiktionary's plain-text extracts
      (host `etymology_lookup`, under the `dictionary_lookup` capability), trying the word as
      typed, lower case, and capitalised. Two new achievements.
- [x] **`!wq`** in wiki: a random quote from the best-matching Wikiquote page, attributed to its
      work heading, skipping about/disputed/misattributed/cast sections and anything too long for
      IRC; bare `!wq` is the quote of the day. New host `wikiquote` capability with day-long
      parsed-page caching; randomness comes from the module's `random_bytes`. Two new achievements.
- [x] **Auto-translate** (translate `enabled`, default off per channel): confident non-target
      lines of `auto_min_words`+ words, `auto_skip_languages`, `!tr auto off` personal opt-out,
      `auto_hourly_limit` (60) and `auto_daily_chars` (20,000/UTC day) per channel, silent when
      DeepL says the line was already in the target language, non-highlighting speaker names.
- [x] **translate settings**: `target_language` (default EN-US) and `cooldown_seconds` (10).

## Module expansion — phase 4 (clock & weather)

- [x] **Host time and membership.** `local_time` accepts any-case IANA ids, common abbreviations
      (PST/BST/IST/JST…, still DST-aware), and UTC offsets, and can resolve a wall-clock time to an
      instant (skipped DST times move forward). A new host member registry (NAMES, JOIN, PART,
      KICK, QUIT, NICK; rebuilt per connection) is exposed read-only as `channel_members`.
- [x] **clock** gained `!time a, b, c`, `!time #channel`/`here` (members grouped by local time,
      no highlights, counts people without a timezone), `!time 3pm PST in London`, zone names and
      offsets as places, a per-profile `!time format 12|24`, and `!until <date|event|weekday>`
      countdowns in the caller's timezone.
- [x] **clock** supports per-profile Gregorian and Discordian calendars via `!time gregorian`
      and `!time discord`, including St. Tib's Day on February 29.
- [x] **weather** reports wind direction and notable gusts, UV when high in daylight, and names
      the geocoded place actually found; new `!forecast` (`!fc`) three-day line with sunrise and
      sunset; per-profile `!weather units metric|imperial|both` (default both); `!weather daily
      HH:MM|off` PMs a morning forecast scheduled in the person's own timezone. Host provider
      responses cached 10 minutes per ~1 km cell, and NWS alerts are only queried inside the US.
      Retired theme keys: `report` and `weather.report_with_*` (now `weather.now` plus fragments).
- [x] **Severe-weather channel broadcasts** — added after phase 6: NWS plus MeteoAlarm (Germany via
      DWD warn cells, Sweden and the UK via polygons), admin-started per channel, everyone with a
      saved location watched unless they opt out, area-only posts, orange-and-up by default,
      quiet hours, "ended" notices that survive provider outages and members leaving.

## Module expansion — phase 3 (calc, convert, money)

- [x] **calc** rewritten as a recursive-descent evaluator: `^` (right-assoc), `**`, `x`/`×`/`÷`,
      implicit multiplication, scientific and separated numbers, constants, argument-checked
      functions (logs, trig, degrees, rounding, min/max/avg/sum, gcd/lcm, factorial), `ans`,
      nesting bound, and large results in scientific notation.
- [x] **convert** gained flexible separators, compound amounts, degree symbols, absolute-zero
      checks, UK/US volumes with a `pint_system` setting, stone, fl oz, nautical miles, knots,
      weeks/years, bits vs bytes, data rates, pressure, energy, and power.
- [x] **Currency and crypto** through a new host `money` capability (ECB via Frankfurter, CoinGecko),
      with caching and rate gates; `!convert 50 usd to gbp`, `!convert 0.5 btc to eur`, and a new
      `!crypto` command. Optional achievements for both.

## Module expansion — phase 2 (animals)

- [x] **`!animal` replaces pug.** Host-owned catalogue behind `animal_image`: capy.lol, randomfox,
      random.dog, dog.ceo breeds, thecatapi, random-d.uk, bunnies.io, and Wikimedia Commons species
      categories (file lists cached a day), HTTPS-only bounded URLs, 30 requests/minute. Shortcuts
      `!pug !cat !dog !fox !capy !capybara !duck !bunny`; `!animal list` by PM; per-user cooldown
      setting. Achievements include pictures, distinct animals, a secret capybara, and the
      migrated Pug Enthusiast (pug progress renamed to animal on startup).

## Module expansion — phase 1 (quick wins)

- [x] **pop removed.** Source, wasm, and capability entry deleted; a startup purge of retired
      modules (`pop`, `banter`) drops their timers, KV, and setting overrides so the scheduler
      never retries them.
- [x] **triggers replaces banter.** Admin-defined per-channel refrains (`!trigger add|del|nick|
      cooldown|list|show|preset`), whole-word phrase matching, nick restriction, per-trigger and
      channel cooldowns, `{user}/{nick}/{honorific}/{channel}` placeholders, optional achievements.
      `!trigger preset crows` / `preset sailing <nick>` carry banter's lines; no nick is hardcoded.
- [x] **wiki** lists the meanings of disambiguation pages in page order, and extracts end on a
      sentence where possible.
- [x] **define** accepts phrases of up to three words, shows synonyms, marks cut definitions with
      `…`, and falls back to Wiktionary when dictionaryapi.dev is down or lacks the term.

## Module review follow-up — shared problems

- [x] **Canonical-only matching.** Every module matches only its canonical command names; the host
      rewrites aliases, so removing or reassigning an alias in F4 really frees it (13 modules
      previously matched aliases literally and would double-reply).
- [x] **Command shortcuts + namespace policy.** `CommandSpec.shortcuts` (ABI) declare top-level names
      that expand to a subcommand; they are removable default aliases shown as `!yes→yes` in F4 and
      explained by `!help <shortcut>`. Generic verbs moved under module nouns with shortcuts kept:
      fishing (`!fish yes|heal|fix|…`), pirate (new `!isles <command>`), wordle (`!previous`,
      `!wstats`; `!guess` is a plain alias), cards (`!hl high|low`), roadtrip (`!roadtrip join`
      via `!me`), users (`!whoami clear`), hunt (`!hunt reject`). `!help <command>` now works for
      commands, aliases, and shortcuts, not just module names.
- [x] **Leaderboards no longer ping** (karma, hunt, fishing, wordle ×2, tower ×2, cards, gacha,
      darts): every word of a listed name is broken with a zero-width space.
- [x] **Channel spelling normalized** in the resolver from the bot's own JOINs.
- [x] **Theme defaults upgrade** when untouched (`theme.seeded.toml` sidecar); nine keys that were
      passed conflicting defaults got distinct keys (a latent bug: free-play Wordle could show
      normal-mode wording, pop's already-on/off shared text).
- [x] **Pronoun-aware `{honorific}`** stamped by the host; "sir" removed from cards, gacha, pop.
- [x] **Achievement fairness.** Channel-configured (banter crows, hunt, roadtrip) and luck-gated
      (gacha legendary/mythic) achievements are optional.
- [x] **No nick-keyed fallbacks.** cards, history, reminders, translate, search refuse without a
      stable profile id instead of keying on `nick:`.
- [x] **Fewer writes per chat line.** Host `recent_lines` buffer (volatile, 1h, purged on erasure)
      replaces translate's and sed's per-line KV copies (legacy copies are emptied lazily); users no
      longer duplicates the host's `profile_ensure`; pop/roadtrip check their timers at most every
      10 minutes; fishing no longer loads its save for other modules' commands.
- [x] **pirate** no longer answers unrelated private messages with a menu hint.
- [ ] Deferred: brass economy sinks (design pass); per-player sharding of one-blob game state
      (fishing, pirate, wordle); a shared guest helper crate; theming the catch-all `{text}` keys
      in gacha and fishing.

## Module review follow-up — correctness pass

- [x] **translate** no longer eats everyday words as target languages (`!tr it is raining`,
      `!tr de nada`). Ambiguous two-letter codes need `>it`, `to it`, a language name, or `src:it`.
- [x] **achievements** `!ach optout` warns first; erasing progress needs `!ach optout confirm`.
- [x] **operator** refuses channel-wide masks (`*`, `*!*@*`, `*!*@*.com`) and won't ban/kick the
      bot or the requester, or strip the bot's own status. Timed-ban timers are network-scoped
      and casefolded (legacy ids are still cancelled by `!unban`).
- [x] **hunt** refuses unreadable boards instead of saving an empty one over them, and starts its
      release cycle from ordinary chat in enabled channels (re-checked at most every 10 minutes).
- [x] **users** stores `he/him`, `they/them`, `she/they` with the preset possessive; accepts ISO
      birthdays; rejects impossible dates and non-month words; echoes birthdays as "March 5".
- [x] **calc** keeps four significant figures for results below 0.0001 instead of printing 0.
- [x] **youtube** passive link failures stay silent; `show_likes` uses its own theme key.
- [x] **karma** awards after the vote is saved, using the new score.
- [x] **history** picks random quotes with `random_bytes` and strips mIRC colour parameters.
- [x] **banter** ignores command lines, so pirate's `!sail` no longer triggers the sailing ritual.
- [x] **clock** trusts stored timezones (backfilling only missing ones) and falls back to a place
      lookup when a matching nick has no saved location.
- [x] **ai** sends the current question once, and answers normally (with a caveat) when a
      keyword-triggered web search finds nothing; web results share the context budget.

## Darts follow-up — correctness pass

- [x] **No more resurrected matches.** The lazy `#transience` carry-over re-ran whenever the game
      room was empty, so every win or reset brought the stale legacy match back. It is retired.
- [x] **Free play works outside the game room** again (the game-room redirect had swallowed it).
- [x] **Turns behave.** Misses score 0 and the volley continues; a bust rolls back to the turn's
      start even across several commands; the day's last dart ends the turn; a new day clears a
      half-spent turn; over-asking throws what remains. Turn logic is a pure, tested `play_volley`.
- [x] **Safer state.** Unreadable records are refused instead of silently reset; commands without a
      stable profile id are refused; deletion matches stored identities only (never a player's
      current nick); match and free-play keys are case-insensitive, adopting old-case keys once.

## Host safety pass

- [x] **Account-backed profiles are protected.** A sender without the profile's services account
      (e.g. an unidentified user wearing a registered nick) gets a separate profile; the real user
      reclaims the nick on their next logged-in message. By-name lookups are unaffected.
- [x] **Single-pass theme rendering**, so user text cannot inject or amplify placeholders.
- [x] **Admin API hardening.** Blank tokens never enable it; short tokens and non-loopback binds
      log errors; requests run on bounded threads with a body cap so `/health` stays responsive.
- [x] **Admin identity warnings.** Unpinned/hostmask-only admins are flagged in the TUI and logs.
- [x] **Remote backups strip every integration secret** (WeatherLink was missing) from one shared
      `SECRET_CONFIG_KEYS` list, with a test.
- [x] **Modules capped at 256 MiB** of guest memory; all 30 shipped modules verified under it.
- [x] **Outbound targets validated** at the IRC actor (no multi-target commas, whitespace, or
      `JOIN 0`).
- [x] **Public gallery threads bounded**; timed-out requests no longer accumulate threads.
- [x] **Flaky hunt smoke test fixed** (asserted a name that 2 of 6 themed lines omit).

## Darts follow-up — gameplay pass

- [x] **Skill without certainty.** Aimed darts can wobble off target (50%→90% accuracy with skill),
      and a novice floor lets anyone on a finish go for it. Simulated 501 double-out: skill 0 went
      from a median 135 darts (p90 1,666) to 44 (p90 142); skill 100 finishes in about 12.
- [x] **Mishaps say what happened** via a themed flavour list.
- [x] **Form recovers with rest time**, continuously and fully over a day away.
- [x] **Full achievement backfill** from per-player bust and near-miss counters.

## Pirate Isles follow-up — correctness pass

- [x] **Combat matches the spec.** Cove-hidden crew fight at full strength plus the +2 surprise
      (they previously *replaced* their 10 power with 2, so the starting Cove weakened new isles);
      an attack of exactly 1.5x defense is a Victory, not a Defeat.
- [x] **Timers are retry-safe.** Payday and season end re-arm their next job before committing and
      treat announcements/awards as best-effort, and guard against replays (`last_rollover_at`,
      season-due check), so the host's 30s retry can never pay out or reset twice. `announce`
      delivers to every room even when one fails.
- [x] **The Navy cannot stall.** The patrol's own hit always re-arms the next sighting first;
      Crimson alert visits no longer touch the patrol schedule, clear its pending target, or stack
      blockades.
- [x] **Data deletion is contained.** Ownership is the profile UUID only (reused IRC nicks never
      match another captain); raids and harassment sorties aimed at an erased isle send their crews
      home; a pending Navy target and others' scout intel on the erased isle are cleared.
- [x] **Consistent rewards.** Raids resolved by the catch-up path award achievements and arm
      Crimson alerts like timer-resolved ones; season-end auto-collection awards voyage and rum
      stats; the Navy's half-gold penalty applies when the voyage returns (it could previously be
      dodged by collecting after the blockade) and is shown to the captain.
- [x] **Small fixes.** Case-insensitive room learning, called-off raids leave no stale voyage,
      idle/orphaned PM sessions are pruned, `!here` excludes retired captains, `!build` help lists
      the Brothel, and the crushing-defense text uses the configured Humiliated duration.

## Pirate Isles follow-up — gameplay pass

- [x] **Fair Navy sightings.** Ties for most notorious (including an all-zero roster) are a random
      draw instead of the alphabetically first nick.
- [x] **Blockades have a price.** Committing one earns Notoriety; having it broken routs the crew —
      some lost for good, the rest straggling home over days (bounded, shown in `!crew`, paused by
      parking, cleared at season end). The blockader is told by PM.
- [x] **Shields are for newcomers, not their raids.** Raiding or blockading ends the shield.
- [x] **Navy sorties are a gamble.** Power rolls replace the strict crew-count check, failures give
      a vague fleet sighting and a regroup cooldown, and losses still scale with crew sent.
- [x] **The purser.** `!pay auto` / `!rum auto` pay wages at rollover for a fee, with a chance of
      skimming heavy coffers; skims and shortfalls are reported by PM. `!pay off` dismisses him.
- [x] **Honours for sailors.** Legends, season awards, and `seasons_played` go only to captains
      active during the season.

## Pirate Isles follow-up — NPC captains

- [x] **NPC captains** (`npc_captains`, default 0, up to 6). A persona roster mixing Easy/Normal/
      Hard tiers and Cautious/Greedy/Ruthless temperaments (see PLAN-PIRATE.md §14a). Every ~3h
      check-in simulates quiet voyages, wages, and builds, handles prisoners and ransoms, and
      sometimes launches a real, announced raid that respects shields, mercy windows, and absent
      captains, and never piles on.
- [x] **Never reach a person.** All PMs to other captains go through `pm_captain`, which drops
      NPCs; `award_to` and the backfill skip `npc:` ids; NPC names step aside from human nicks.
- [x] **No honours for NPCs.** Excluded from the player cap, retirement, Legends, and season
      awards; marked `☠` in `!here` and `!captain`.
- [x] **Trash talk.** Themed banter after raids they fought and occasional idle taunts, gated by
      `npc_chatter_pct`.
- [x] **Hourly check-ins** (`npc_checkin_minutes`, default 60). Odds are written per 3 hours and
      converted per check-in, so activity per day is unchanged, just steadier.
- [x] **Scaled to the server.** Normal and Hard NPCs grow toward 30%/70% of the strongest active
      person's gold and 50%/125% of their crew, so Blackbeard can threaten the leader. NPCs only
      raid when the combat math against what a scout would see clears their nerve.

## Fluxer transport

- [x] **Main branch integration.** Operator testing confirmed stable Fluxer operation without
      interfering with IRC. Consolidated development onto `main`; the separate `fluxer` branch
      is retired.
      Validation: workspace and standalone module formatting, strict Clippy, `./test-all.sh`,
      and `./build-modules.sh` passed. The IRC socket test required running outside the sandbox.

- [x] **Connection kind.** `ServerConfig.kind` (`irc` default / `fluxer`) + `fluxer` table
      (token, api_base, gateway, guild_id); TUI connections menu gets a type picker and Fluxer
      fields. Existing rows migrate as `irc` via a defensive `ALTER TABLE`.
- [x] **Transport-general actions.** `IrcAction` renamed to `TransportAction`; the server
      registry is now `label -> mpsc::Sender<TransportAction>`, shared by both transports.
- [x] **Fluxer actor** (`crates/jeeves/src/fluxer/`). Discord-wire-compatible gateway
      (HELLO/IDENTIFY/heartbeat/DISPATCH), `MESSAGE_CREATE` -> `EventEnvelope` with the stable
      snowflake as the `account` tag (so profile/role resolution works unchanged), REST
      `POST /channels/{id}/messages` for outbound with a 5-per-5s per-channel limit and a DM
      fallback via `POST /users/@me/channels`. Runtime spawns it per enabled fluxer profile with
      the same reconnect/backoff loop as IRC.
- [x] **Formatting translation.** `fluxer::format::irc_to_markdown` state machine at the outbound
      boundary: `\x02`->`**`, `\x1f`->`__`, foreground/`\x04` hex dropped, background colors
      become square emoji (including Wordle clues), `\x0f` closes open markers. Translate before
      sanitizing so color numbers cannot leak; 4000-char sanitize + word-aligned split.
- [ ] **Phase 2.** Gateway RESUME (persist session_id/seq), `channel_members` via REST, guild
      permission -> `Role` mapping, moderation actions where Fluxer has equivalents.

### Fluxer gateway fixes (live debug on vesper)

- [x] Real fluxer.com endpoints from `https://fluxer.com/.well-known/fluxer`: gateway
      `wss://gateway.fluxer.com`, API `https://fluxer.com/api/v1` (old defaults pointed at
      fluxer.app). Defaults updated; TUI fields remain for self-hosters.
- [x] Gateway v1 requires `?v=1&encoding=json` on the WebSocket URL — without it the server
      closes with 4012 before/without HELLO (the observed "gateway closed before HELLO").
- [x] Gateway opcodes confirmed against current docs and a live unauthenticated HELLO:
      HELLO=10, HEARTBEAT_ACK=11, RECONNECT=7, INVALID_SESSION=9 (Discord-compatible).
- [x] Fix HTTP 400 from the OpenResty edge: normalize host-only gateway URLs to include `/`
      before the query. Tungstenite otherwise sends `GET ?v=1... HTTP/1.1`. Public probes
      reproduced the identical 400 for that request and HTTP 101 + HELLO for `GET /?v=1...`.
      Preserve custom paths/query parameters and add missing gateway parameters; regression
      coverage checks the serialized WebSocket HTTP request line. Rebuilt the release binary
      and restarted `rustjeeves.service`: authenticated READY confirmed on vesper at
      2026-11-20 19:58 EST. End-to-end command delivery remains unverified.
      Validation: release build, host Clippy (`--all-targets -D warnings`), formatting, and
      all 15 Fluxer tests pass. Broader host tests were interrupted after multiple WASM
      module failures under concurrent load; an isolated dice rerun passed, as did the IRC
      QUIT socket test outside the sandbox. The full host suite is not verified green.
- [x] Message content cap is 4000 (instance discovery `limits.max_message_length`), not 2000.
- [x] Close frames now logged with code+reason for future debugging.

## v28 — AI image generation

- [x] **Free provider-backed image links.** A provider-neutral `image_gen` capability keeps the
      AI Horde key and bounded HTTP access in the host, split into `image_gen_submit` /
      `image_gen_status` so polling never blocks a host call. Anonymous horde key by default;
      `ai_horde_api_key` config or `RUSTJEEVES_AI_HORDE_API_KEY` for a registered key. The
      channel-only `!gen <prompt>` module validates input, enforces stable-profile cooldowns plus
      host request gates, queues with NSFW censoring, and polls via durable scheduler jobs
      (`poll_interval_seconds`, `max_poll_attempts` settings) until the HTTPS image link is posted.
      Base64 inline images are rejected as unpostable; every reply is themed; cooldown state
      participates in lifecycle export/deletion; successful posts award `images_generated`.
      Verified: workspace + module clippy (`-D warnings`), formatting, native tests (incl. the
      alias-rewrite host test with `gen.wasm` loaded), and the release WASM build installed as
      `modules/gen.wasm`.
