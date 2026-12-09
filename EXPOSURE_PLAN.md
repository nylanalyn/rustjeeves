# Exposure design and original rollout proposal

Fishing and Exposure now run independently. Install both WASM modules to offer both games.
Use `module fishing status|enable|disable` and `module exposure status|enable|disable`
in the existing admin interface for global controls. Each game also honors its own scoped
`enabled` setting. Old network selections are ignored. See [SPEC.md](SPEC.md) for current behavior.

The rest of this document records the original temporary replacement proposal and its validation.

## Intent and tone

Temporarily replace fishing with **Exposure**, a straight-faced paparazzi game. Players lurk
in ridiculous hiding places, wait for a photographic opportunity, then sell absurd fictional
photographs to tabloids. Jeeves treats the change as ordinary business. Restore fishing with
one operator action when the joke has run its course.

Fishing source, KV records, careers, equipment, records, and achievement history stay intact.
Exposure is a separate module with its own persistent state, settings, themes, and achievements.
This is a thematic replacement, not a migration or conversion of fishing assets.

## Operator control

Proposed control in the existing Fluxer admin interface: **Active career game: Fishing / Exposure**, with a status
readout and explicit actions to select either mode. Prefer idempotent `set` operations to a
blind toggle, so retries cannot accidentally reverse the selection. Keep the selector extensible
to additional career modules without building a generalized minigame framework.

The localhost admin API currently accepts commands through `POST /v1/command`; its source
still describes the former Discord router. The actual relay is
`~/code/discord-admin-relay` on branch `fluxer-port`. Its `fluxer_admin.py` forwards arbitrary
`<bot> <command> <args>` messages from the authorized admin channel to this API; no relay
code change is required for the career selector. The initial interface uses explicit text
commands rather than a new graphical button.

The host already provides persisted, scoped `enabled` settings checked before module dispatch.
Use that machinery where suitable, with a single persisted mode as the authority for mutual
exclusion. Do not implement the switch as two unrelated setting writes.

Recommended initial scope: network/profile, matching fishing's server-wide careers. Show the
selected network prominently. Existing channel/global disables remain respected: selecting
a mode makes its module eligible; it need not force it on in channels where operators disabled
it. Document precedence and expose effective status so this is understandable.

Implementation requirements:

- Default to Fishing for existing installations; Exposure is inactive until explicitly selected.
- Check Exposure is loaded and valid before accepting activation. On failure retain the old mode.
- Serialize switches and event dispatch so no new gameplay event reaches the outgoing module
  after the transition completes. Specify how already-running work drains before completion.
- Persist through the DB actor and publish the new effective mode coherently. A crash/restart
  must recover a consistent selection; missing Exposure must produce an actionable operator
  error and a defined recovery policy, never silently permit both games.
- Apply selection to message hooks, timers, admin command bridges, and indirect command execution;
  inspect each route rather than assuming the normal message gate covers everything.
- Keep both modules installed. Do not rename/delete WASM files, erase settings, clear KV, or
  rewrite fishing records to activate or reverse the event.
- Authenticate through the existing admin API and enforce the existing operator boundary.
  Report previous/new mode, scope, and any reason the selected game is still disabled.
- Expose status and reversal through the API even if the Fluxer UI is unavailable.

## State and reversibility

Exposure keys use stable profile UUIDs and network identity in its own module namespace.
No reads or writes to fishing KV are needed. Fishing awards are retained; Exposure awards
use distinct IDs. While disabled, fishing must not process timers, backfill, or other paths
that mutate gameplay state. Lifecycle export/deletion must remain available for both modules.

**Decision: normal wall-clock resumption.** Leave fishing timestamps untouched. Careers,
equipment, collections, and achievements survive. Fishing progression is infinite and has no
seasonal reset; disregard earlier seasonal assumptions. Time-dependent state resumes under
normal fishing logic when it returns; audit current behavior before implementation. Do not introduce
virtual time or transform fishing state for this event. Explain this in operator activation help.

Possible return announcement, delivered only if explicitly requested by the operator:

> Following several weeks of questionable editorial decisions, Jeeves Industries has returned
> to the fishing sector. The fish have declined to comment.

Exposure jobs also need a policy when switching back: suppress delivery while inactive and
validate current session/job identity on reactivation. Avoid replaying a backlog of announcements.
Returning to Exposure should retain its progress unless a separate reset is deliberately designed.

## Proposed first game

Keep the first version small: hide, snap, collection, earnings, camera purchases, and cosmetic credentials. Borrow the
fishing rhythm rather than copying all of fishing's advanced mechanics or its storage schema.

- Canonical commands: `!hide`, `!snap`, and `!exposure` with `stats`, `album`, `top`, `camera`, `shop`, `buy`, and `help`
  subcommands. Verify collisions across installed manifests before reserving names.
- `!hide` starts one persisted assignment per user per network. Store a bounded location ID,
  start/ready timestamps, and session ID. Repeating it must not reroll or overwrite an assignment.
- A configurable minimum wait defaults to one hour; rare-or-better odds increase until 24 hours. `!snap`
  before readiness reports remaining time; after readiness resolves exactly one photograph.
  No assignment expiry, seasonal reset, or spontaneous ready announcement in the first release.
- The first `!hide` grants an immediate introductory photograph and payout, once per stable
  user per network. Persist its completion with the reward so retries cannot claim it twice.
  It then starts the ordinary assignment (one-hour minimum, best odds at 24 hours), explaining when to return with `!snap`.
  Example: a man vaguely resembling George Clooney buying drain unblocker earns $75.
- Persist the result and consume the assignment before awarding achievements. Retries must
  not duplicate earnings or awards; define crash recovery and deduplication before shipping.
- Use a local, versioned encounter catalog with stable IDs, rarity, subject, activity, and
  bounded value ranges. No external celebrity lookup or image generation is needed.
- Store earnings as Exposure-only tabloid dollars initially. They are fictional game points;
  no conversion to fishing XP or shared brass. Any brass payouts need a separate economy review.
- Persist bounded totals and catalog discoveries rather than an unlimited photo log.
- Prefer channel-only play initially, shared across channels on the same network like fishing.

Example hiding descriptions:

> You disguise yourself as a moderately expensive potted fern outside a luxury hotel.

> You bury yourself in the sand with only your telephoto lens protruding. A crab has accepted
> you as one of its own.

Example outcomes, explicitly fictional game vignettes:

> You capture Nicolas Cage arguing with a self-checkout machine. A tabloid pays $750.

> You photograph a cardboard cutout of Tom Cruise for twenty-four hours. Sale price: $0.

Use real public figures only in absurd, nonsexual, innocuous fictional scenes. Use invented
adult celebrities for any compromising or suggestive material; exclude sexualized depictions
of real people. Aim the joke at the photographer's incompetence and tabloids' priorities.

Initial rarity/value sketch, subject to tuning:

| Rarity | Example | Tabloid dollars |
| --- | --- | --- |
| Common | Buying milk | 50–150 |
| Uncommon | Socks with sandals | 200–500 |
| Rare | Losing an argument with a goose | 750–2,000 |
| Epic | Fighting over a rotisserie chicken | 3,000–7,500 |
| Legendary | Buying a portrait of oneself | 10,000–25,000 |
| Mythical | Three invented celebrities in one trench coat | 50,000+ |

## Cameras drive progression

Spend tabloid dollars on permanent camera upgrades instead of relying on an XP-level ladder.
Career titles are cosmetic measures of reputation, not a second mechanical progression system.
The launch loop is strictly **hide → take picture → get paid → buy a better camera → repeat**.
No HEAT, injuries, durability, repairs, consumables, recurring fees, or camera confiscation in
the first release. Collections and statistics summarize that loop; they add no extra upkeep.

Draft equipment ladder (prices and benefits require balance review):

| Camera | Price | Description |
| --- | ---: | --- |
| Cracked Phone | Free | A fingerprint is permanently embedded in the lens. |
| Charity Shop Compact | $500 | Stores eight photographs and somebody else's wedding. |
| Secondhand DSLR | $2,500 | Comes with a suspiciously stained press pass. |
| Telephoto Menace | $10,000 | Photograph a cabbage from another postcode. |
| Professional Liability | $35,000 | Requires its own seat on public transport. |
| Orbital Zoom System | $100,000 | Licensed as agricultural surveillance equipment. |
| The Pulitzer Disqualifier | $500,000 | Captures details that legally haven't happened yet. |

### Infinite camera cycles

After buying the top camera, the next purchase advances to **Cracked Phone II** and starts
another trip through the equipment ladder: Charity Shop Compact II, Secondhand DSLR II, and
so on. Finish that ladder to reach Cracked Phone III. No final tier, seasonal reset, or manual
prestige reset. Advancement is an explicit purchase at the next price point, never automatic.

> You have entered the MYTHIC ZONE. Your equipment has been replaced with a Cracked Phone II.
> The crack is now beyond human comprehension.

A cycle is permanent forward progress: Cracked Phone II must be an upgrade over the previous
cycle's top camera despite its name. Preserve earnings, album, achievements, and all prior
purchases. Identify equipment by `(cycle, camera rung)` so buying a familiar name in a new
cycle is valid while duplicate purchases of the same tier remain harmless. Generate labels
and prices from the cycle instead of maintaining an endless handwritten catalog.

Use rising payout/value scaling to support rising upgrade costs; keep rarity probabilities
bounded rather than increasing legendary odds forever. Each cycle's phone can inherit the
previous cycle's capabilities, with new tiers improving value rather than removing access to
encounters. Finalize a modest cost/payout curve so later cycles remain playable. The $100,000
mythical ceiling below is a first-cycle base value, not a lifetime progression ceiling.
Validate arithmetic and define safe representational limits; infinite game design must not
permit integer overflow or require an unbounded per-user purchase history. A highest-owned
ordinal plus bounded catalog discoveries is sufficient for sequential upgrades.

Better cameras improve consistency and unlock additional encounters. The free camera retains
a nonzero mythical chance through a shared encounter pool; equipment-exclusive encounters must
not exclude every mythical result. Every camera retains a photographer-failure chance.

> Your $100,000 orbital imaging system captures your own thumb in unprecedented detail.
> The Daily Outrage pays $40 for “MYSTERIOUS FLESH MOON THREATENS EARTH.”

Track lifetime earnings, spendable balance, and owned/equipped cameras separately. Purchases
must not reduce the lifetime-earnings leaderboard. Use integer money, validate affordable and
eligible purchases, and commit balance deduction and unlock together. Repeated requests must
not charge twice for an owned camera. Freeze camera benefits at assignment creation so upgrades
cannot reroll an existing assignment; show that policy in help.

Possible cosmetic titles: Person With a Phone, Suspicious Bystander, Bush Enthusiast,
Freelance Nuisance, Professional Lurker, Tabloid Correspondent, Certified Menace,
Scandal Merchant, Enemy of Privacy, Pulitzer Prize Disqualification. Choose reputation
thresholds separately; there is no required mechanical level cap or XP curve.

## Content and initial balance

Content is the first release's priority. Combine curated procedural combinations with unique,
handcrafted rare encounters. Only allow compatible subject/activity/headline combinations;
random concatenation must not create unintended accusations or sexual scenes involving real people.

Catalog categories: mundane, embarrassing, bizarre, mistaken identity, multiple celebrities,
photographer failure, tabloid fabrication, and handcrafted legendary encounters. Target 200+
possible encounters, 40–60 hiding descriptions, and 15–20 fictional publications. These are
initial content targets, not implemented counts.

Keep the headline layer: a mundane photograph receives an absurd tabloid interpretation.
Store or select compatible headline/publication content with the encounter, and theme the
bounded IRC presentation rather than depending on a rich newspaper UI.

> JEEVES MEDIA GROUP · EXCLUSIVE — CAGE IN CABBAGE SHOCKER
> You photograph Nicolas Cage purchasing a cabbage. “Hollywood superstar seen purchasing
> suspiciously large vegetable.” Uncommon · +$425 · Sold to The Daily Outrage.

Draft baseline distribution before camera modifiers:

| Outcome | Probability |
| --- | ---: |
| Failed | 5% |
| Common | 45% |
| Uncommon | 30% |
| Rare | 14% |
| Epic | 5% |
| Legendary | 0.9% |
| Mythical | 0.1% |

Draft mythical payout ceiling: $100,000. Define failed-result payouts explicitly (normally $0;
handcrafted consolation sales may be small). Finalize camera-specific probability tables,
encounter eligibility, and expected upgrade times before implementation. Keep all payouts bounded.

Later possibilities, only if players enjoy the basic game: HEAT, security chases, injuries,
repairs, or consumables. None are first-release requirements. No seasonal resets are planned;
content themes can be added without resetting careers.

## What happens to !cast?

Desired themed retirement response:

> The fishing industry has collapsed. Jeeves Media Group has acquired all outstanding fishing
> assets. Please use !hide to begin your new career.

This is narrative only: no assets are actually exchanged. Do not register fishing's canonical
commands or aliases in Exposure: the command registry rejects collisions even with a disabled
module. Include this in the first release using a small host-level inactive-command response that respects
the owning module's effective aliases, scope, and current mode. It must disappear on restoration.
Keep the mechanism reusable for future events, without introducing a general scripting system.

## Integration and acceptance

1. Audit all dispatch paths, enablement precedence, fishing timestamp behavior, pending jobs,
   achievement backfill, and the external Fluxer admin implementation. Verify the documented normal wall-clock resume policy.
2. Implement the persisted mode and operator status/set API; test it using stub modules before
   adding the game. Wire the actual Fluxer control and verify authorization and retry behavior.
3. Implement Exposure following AGENTS.md: manifests, canonical command routing, themed output,
   scoped settings, input bounds, host randomness/time, lifecycle hooks, minimal capabilities,
   stable identities, achievements, and reliable historical backfill where applicable.
4. Test isolated Exposure assignments, early/duplicate snaps, restart recovery, malformed state,
   lifecycle isolation, onboarding exactly once, camera purchase atomicity, frozen assignment
   equipment, lifetime leaderboard stability, cycle transitions, monotonically improving equipment,
   safe price/payout arithmetic, and economic/award deduplication. Verify aliases
   remain operator-controlled and retirement guidance respects them. Check probability totals,
   mythical reachability on the free camera, and failure reachability on every camera.
5. Exercise Fishing → Exposure → Fishing across restarts, multiple networks, channel overrides,
   missing/invalid WASM, concurrent events, timers, and indirect execution. Assert fishing KV and
   achievement records are unchanged during Exposure; separately verify agreed resume behavior.
6. Run the repository's formatting, clippy, native tests, and WASM checks before committing an
   implementation. Update SPEC.md and this checklist with actual behavior and validation.
7. Before eventual rollout, take an operator backup and rehearse reversal on a disposable profile.
   Activation date and any announcement are operator decisions, not scheduled by this proposal.

## Decisions to settle before implementation

- Confirm network scope and channel-only play; the default minimum wait is one hour, with improving rarity through 24 hours and no expiry.
- Finalize camera prices, cycle cost/payout scaling, bonuses, eligibility, and cosmetic reputation thresholds.
- Review the initial content catalog and draft odds against expected upgrade times.
- Fluxer routing verified: use the existing text-command interface (examples below).

Settled direction: independent persistent careers; normal fishing clock resumption; separate
spendable tabloid dollars; camera-driven progression; immediate onboarding; fictional headlines;
first-release inactive `!cast` guidance; infinite camera cycles; no initial HEAT, injuries,
repairs, consumables, or seasonal resets.

## Implementation status — 2026-12-04

Core code is in `modules-src/exposure` and `crates/jeeves/src/modules/career.rs`.
The bot admin API now accepts `career <server> status|fishing|exposure`; selection defaults to
Fishing and requires the chosen module to be loaded. A shared operation gate covers messages,
captured commands, timers, module-admin calls, and startup backfill. Existing career `enabled`
overrides are respected even for direct commands. Lifecycle requests remain available independently.
Missing selected modules require explicit operator recovery rather than silently switching games.

The first implementation has the basic loop, immediate $75 onboarding, camera shop, lifetime
leaderboard, bounded album, versioned lifecycle hooks, and retry-safe achievement outbox.
The local catalog contains 251 discoveries (240 combinations, six handcrafted encounters, four
failures, one orientation), 40 hides, and 16 fictional publications. Cosmetic career titles
and equipment-exclusive encounter pools are deferred; equipment cycles, value multipliers,
and capped rarity bonuses supply the initial progression. Achievements are optional because
this career depends on an operator-selected event, and upgrade prestige repeats every cycle.

Prices on the first ladder follow the draft table. The next cycle's phone costs $750,000;
subsequent prices add cycle-scaled rung costs to a triangular cycle baseline. Payout multipliers
on the first ladder are 1, 2, 5, 15, 35, 75, 150; later cycles add 150 to each rung. Thus each new
phone is stronger than the preceding top camera without exponential value growth. Rarity boosts
cap after the first ladder. There is a safe representation guard at 10,000 cycles, not a reset.

The pre-commit build populates the local ignored `modules/` directory; no local bot process is running.
No production profile, configuration, or gameplay data has been changed. The Fluxer relay
was inspected at `~/code/discord-admin-relay` on `fluxer-port`: `_on_message` parses the bot
trigger, command, and args; `_run_admin_api_command` forwards them unchanged to `/v1/command`.
No command allowlist or per-command registration needs updating. Use these in the authorized
Fluxer admin channel after deploying the updated host and installing Exposure:

```text
<bot> career <network> status
<bot> career <network> exposure
<bot> career <network> fishing
```

Replace `<bot>` with the configured relay trigger and `<network>` with the rustjeeves network
label. With exactly one connected network, the network argument can be omitted. This is a
source-level integration verification, not a live activation or end-to-end production test.
Operator rollout, backup, and reversal rehearsal remain pending.

Validation completed:

- Workspace tests: 275 passed (271 bot + four guest helper tests), four live-network tests ignored.
- Exposure native tests: five passed; release WASM build passed.
- Workspace and Exposure clippy with warnings denied, formatting checks, and diff checks passed.
- Real WASM integration exercised inactive captured commands, onboarding once, early/duplicate
  snaps, pending-award replay without duplicate credit, camera purchase accounting, frozen
  assignment equipment, and preserved Exposure state after returning selection to Fishing.
- Host tests cover network isolation, idempotent selection, missing-module rejection,
  unchanged fishing KV, effective alias retirement responses, and fail-closed corrupt selection.

All standalone modules are included in the pre-commit build/lint/native-test checks. Full rollout
rehearsal with the deployed fishing artifact and actual Fluxer relay remains required before activation.

## Follow-up: general module pause

The admin router also accepts `<bot> module <name> status|enable|disable` globally across
networks. This is a separate, persistent operator pause which takes precedence over career
selection; enabling Fishing does not select it when Exposure is active. `career status` reports
the operator flag as well as network enablement. Privacy hooks remain usable while paused.
Both controls are stored in host configuration (`career.active.<server>` and
`module.operator.<name>`), keeping host settings out of the personal module lifecycle registry.
The paused-Exposure integration test verifies that export still works and gameplay writes stop.

## Pre-commit verification

Workspace and all 37 standalone modules passed formatting and clippy with warnings denied.
`./test-all.sh` and `./build-modules.sh` passed. With the complete local WASM artifact set
installed, the workspace integration suite passed again: 277 tests passed, four live-network
tests ignored. Artifacts remain Git-ignored; no bot was started or server deployment changed.

## Automatic progression — 2026-12-08

Completed snaps now buy exactly one affordable next camera after crediting the photo.
A separate themed line reports the camera, cost, and remaining cash; cycle rollovers also
announce the MYTHIC ZONE. Manual buying remains available. Early or duplicate snaps cannot
buy upgrades. The camera used to value the finished photo remains its assignment snapshot.
This supersedes the earlier requirement for exclusively explicit camera purchases.

## Channel-only real crossover — 2026-12-08

Implemented as an optional host-owned public highlight exchange, not shared game state.
Both Fishing and Exposure must enable `crossover_enabled` in the same channel; each has
`crossover_percent` (default 2). Regular fish catches publish actual species/weight/angler,
and snaps publish actual photo/headline/publication/photographer, only after saving results.
Cameos are bonus themed output lines with no rewards or progression changes. No counterpart,
no opt-in, a disabled module, or an empty pool means the normal game continues unchanged.

The pool is memory-only, expires after three hours, and is bounded to 32 highlights per
channel/source and 512 globally. It is isolated by network/channel, purged on erasure and
module pause, and excludes ignored profiles. Existing catch or photograph history is not
retroactively imported. Rebuild the host and both modules together; the source capability
is optional and module settings default off. This implementation has not been deployed.

Validation: Fishing 79 native tests and Exposure 10 pass; workspace and both module clippy
pass, both WASM builds pass, and a real WASM test renders a 25.57 lb small-frog highlight,
publishes the resulting photo, and suppresses cameos with Fishing paused. Cache tests verify
channel/network isolation, expiry, bounded storage, and profile/module purging. The unrelated
pre-existing gacha integration test `eggs_grant_cosmetics_that_show_on_profiles_and_leaderboards`
failed during the automatic-upgrade commit's full runs; the other tests and builds passed.

Final crossover regression pass: 276 workspace tests passed, four live-network tests ignored,
and the previously failing gacha test excluded. The updated real-WASM opt-out test also passed.
Crossover changes remain disabled by default.

## Gacha test failure resolved — 2026-12-08

The full-run failure was not a sandbox restriction or unlimited brass. The batch-pull path
returned “1 eggs cost 50 brass” for an unaffordable single egg, while the integration test
recognized the established “An egg costs 50 brass” response. Single pulls now use the existing
singular affordability reply; multi-egg requests retain the batch reply. The previously failing
real-WASM integration test passes against the rebuilt gacha module. No economy rules changed.

Final pre-commit verification after the gacha fix: workspace and all 37 standalone modules
pass formatting, warning-free clippy, native tests, and WASM builds. The workspace suite now
passes without excluding the gacha test; only the established live-network tests are ignored.
