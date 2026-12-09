//! `!reel` — resolving a pending cast into a catch.
//!
//! The scoring core of the game, and the one place most systems meet: wait time drives rarity and
//! weight, then events, chum, lures, artifacts, champion bonuses and the secret hour-666 catch
//! layer on top. Line breaks and rod wear are settled here, then XP, levelling, records, species
//! mastery and achievements are committed together.
//!
//! Every `ctx.award` call is placed after the `save_state` that persists what it is awarding for,
//! per the module contract in AGENTS.md — keep that ordering when editing.

use super::*;

pub(super) fn cmd_reel(ctx: &Ctx) -> Result<(), Error> {
    let mut state = load_state()?;
    let key = ctx.key();

    let Some(cast) = state.active_casts.remove(&key) else {
        ctx.say(
            "reel_no_cast",
            &["{user}, you don't have a line out. Use !cast first."],
            &[("user", ctx.addr)],
        )?;
        return Ok(());
    };
    // Snapshot a legacy save before this reel changes any lifetime counters.
    {
        let player = state.players.entry(key.clone()).or_default();
        player.nick = ctx.nick.to_string();
        season_stats_mut(player);
    }
    let now = now_secs();
    let settings = fishing_settings(ctx.server);
    let existing_minor_injury = {
        let player = state.players.get_mut(&key).expect("player created above");
        player.danger.settle_minor_injury(now);
        player.danger.minor_injury_kind()
    };
    let elapsed_seconds = now - cast.timestamp;
    let wait_hours = elapsed_seconds as f64 / 3600.0;
    let secret_fish = vampire_shark(elapsed_seconds);
    let vampire_hour = secret_fish.is_some();
    let location_name = cast.location.clone();
    let location = location_by_name(&location_name);
    let mut rng = ctx.rng(&mut state)?;

    // A wormhole line resolves by quest rules and never reaches the ordinary scoring path.
    if cast.wormhole {
        return resolve_wormhole_reel(ctx, &mut state, &key, &mut rng);
    }

    // Active event (and its effect) for this network/location.
    let event = active_event_for(&mut state, ctx.server, &location_name, now);
    let effect = event.as_ref().and_then(|e| e.effect.clone());
    let ev_mult = event.as_ref().map(|e| e.multiplier).unwrap_or(1.0);

    // A feeding-frenzy (time_boost) makes the line "wait" effectively longer.
    let effective_wait = if effect.as_deref() == Some("time_boost") {
        wait_hours / ev_mult
    } else {
        wait_hours
    };
    // Bait advances only the rarity gates. It cannot make an early reel valid, grow the fish,
    // or reduce the danger of leaving a line out past 24 hours.
    let rarity_wait = effective_wait + cast.bait_hours as f64;
    let danger_enabled = state
        .players
        .get(&key)
        .is_some_and(|player| player.danger.enabled);

    // Too early — the cast is consumed but the hook is empty.
    if effective_wait < MIN_WAIT_HOURS {
        let m = rng
            .choice(&data().too_early_messages)
            .cloned()
            .unwrap_or_else(|| "Nothing but an empty hook.".into());
        save_state(&state)?;
        if danger_enabled {
            return ctx.say(
                "fishing.danger.reel_too_early",
                &["{user}, no hostile contact. The lake may be reloading. ({ordinary_result})"],
                &[("user", ctx.addr), ("ordinary_result", &m)],
            );
        }
        return ctx.say(
            "reel_too_early",
            &["{user}, {result}"],
            &[("user", ctx.addr), ("result", &m)],
        );
    }

    // Danger zone — the longer past 24h, the likelier a bad outcome.
    if !vampire_hour && wait_hours > DANGER_THRESHOLD_HOURS {
        let natural_bad = (0.1 + (wait_hours - DANGER_THRESHOLD_HOURS) * 0.05).min(0.9);
        // A reinforced rod resists the wear of a neglected line (floored at 50% of natural risk).
        let rod = state
            .players
            .get(&key)
            .map(|p| current_rod_strength(p, now, &settings))
            .unwrap_or(0);
        let bad_chance = effective_break_chance(natural_bad, rod);
        if rng.f64() < bad_chance {
            let kind = ["line_break", "fish_escaped", "junk"][rng.below(3)];
            let player = state.players.entry(key.clone()).or_default();
            player.nick = ctx.nick.to_string();
            let junk = if kind == "junk" {
                player.junk_collected += 1;
                Some(junk_item(&mut rng, &location.kind))
            } else {
                None
            };
            let text = if junk.is_some() {
                String::new()
            } else {
                if kind == "line_break" {
                    player.lines_broken += 1;
                }
                data()
                    .danger_zone_messages
                    .get(kind)
                    .and_then(|v| rng.choice(v))
                    .cloned()
                    .unwrap_or_else(|| "It got away.".into())
            };
            save_state(&state)?;
            match junk {
                Some(junk) => ctx.say(
                    "reel_danger_junk",
                    &["{user}, after {hours}h you reel in... {junk}. Maybe don't leave your line so long."],
                    &[
                        ("user", ctx.addr),
                        ("hours", &format!("{wait_hours:.1}")),
                        ("junk", &junk),
                    ],
                )?,
                None => ctx.say(
                    "reel_danger",
                    &["{user}, {result}"],
                    &[("user", ctx.addr), ("result", &text)],
                )?,
            }
            if kind == "line_break" {
                ctx.award(vec![("line_breaks", 1)])?;
            }
            return Ok(());
        }
    }

    // `!fish bless` forces a rare/legendary catch (and skips junk + line-break below).
    let forced_rare = state
        .players
        .get(&key)
        .map(|p| p.force_rare_legendary)
        .unwrap_or(false);

    // Plain junk — base 10%, boosted by murky-waters events, reduced by a junk-shield artifact.
    let mut junk_chance = 0.10;
    if effect.as_deref() == Some("junk_boost") {
        junk_chance *= ev_mult;
    }
    let shield = state
        .players
        .get(&key)
        .map(|p| artifact_bonus(p, "junk_shield"))
        .unwrap_or(0.0);
    junk_chance *= 1.0 - shield;
    if !vampire_hour && !forced_rare && rng.f64() < junk_chance {
        // 15% of the time, an artifact turns up instead of junk.
        if rng.f64() < 0.15 {
            if let Some(art) = rng.choice(&data().artifacts).cloned() {
                let player = state.players.entry(key.clone()).or_default();
                player.nick = ctx.nick.to_string();
                let old = player.artifact.replace(art.clone());
                save_state(&state)?;
                let replaced = match old {
                    Some(o) => themed(
                        "reel_artifact_replaced",
                        &[" (Replaced: {artifact})"],
                        &[("artifact", &o.name)],
                    )?,
                    None => String::new(),
                };
                ctx.say(
                    "reel_artifact",
                    &["{user} reels in... something else is tangled in the line! You found the {artifact}! Your casts will never be the same.{replaced}"],
                    &[
                        ("user", ctx.addr),
                        ("artifact", &art.name),
                        ("replaced", &replaced),
                    ],
                )?;
                ctx.award(vec![("artifacts", 1)])?;
                return Ok(());
            }
        }
        let player = state.players.entry(key.clone()).or_default();
        player.nick = ctx.nick.to_string();
        player.junk_collected += 1;
        grant_xp(player, 5);
        let junk = junk_item(&mut rng, &location.kind);
        save_state(&state)?;
        return ctx.say(
            "reel_junk",
            &["{user} reels in... {junk}. At least you're cleaning up! (+{xp} XP)"],
            &[("user", ctx.addr), ("junk", &junk), ("xp", "5")],
        );
    }

    // A catch. Gather player-derived boosts before mutating.
    let player_level = state.players.get(&key).map(|p| p.level).unwrap_or(0);
    let art_rarity = state
        .players
        .get(&key)
        .map(|p| artifact_bonus(p, "rarity"))
        .unwrap_or(0.0);
    let art_xp = state
        .players
        .get(&key)
        .map(|p| artifact_bonus(p, "xp"))
        .unwrap_or(0.0);
    let lure = state.players.get(&key).and_then(|p| p.active_lure.clone());
    let eligible: Vec<String> = if cast.allow_lower_fish {
        available_location_names(player_level, now)
    } else {
        Vec::new()
    };
    let lure_rarity = if lure.as_deref() == Some("rarity") {
        0.40
    } else {
        0.0
    };
    let event_rare_mult = if effect.as_deref() == Some("rare_boost") {
        ev_mult
    } else {
        1.0
    };
    let champ_titles = champion_titles(&state, ctx.server, &key);
    let mut rarity = if vampire_hour {
        "legendary".to_string()
    } else {
        select_rarity(
            &mut rng,
            rarity_wait,
            event_rare_mult,
            art_rarity + lure_rarity,
        )
    };
    // Forced rare/legendary (from !fish bless): try rare then legendary at this spot, no fallback.
    let mut forced_applied = false;
    let mut fish = secret_fish;
    if forced_rare && !vampire_hour {
        let mut order = ["rare", "legendary"];
        if rng.below(2) == 1 {
            order.swap(0, 1);
        }
        for f in order {
            if let Some(found) = select_fish(&mut rng, &location_name, f, &eligible, false) {
                fish = Some(found);
                rarity = f.to_string();
                forced_applied = true;
                break;
            }
        }
    }
    let mut fish =
        match fish.or_else(|| select_fish(&mut rng, &location_name, &rarity, &eligible, true)) {
            Some(f) => f,
            None => {
                save_state(&state)?;
                return ctx.say(
                    "reel_escaped",
                    &["The fish got away at the last moment!"],
                    &[],
                );
            }
        };
    let natural_weight = calc_weight(&mut rng, &fish, effective_wait);
    let mut weight = natural_weight;
    if !vampire_hour && lure.as_deref() == Some("size") {
        weight = round2(weight * 1.30);
    }
    // Chum: server-wide +40% size while active; clear once past its cooldown.
    let chum_active = match state.chum.get(ctx.server) {
        Some(c) if now < c.expires => true,
        Some(c) if now >= c.cooldown_until => {
            state.chum.remove(ctx.server);
            false
        }
        _ => false,
    };
    if chum_active && !vampire_hour {
        weight = round2(weight * 1.40);
    }

    // Line-break: bigger fish, bigger risk (a blessed catch never snaps). A reinforced rod
    // reduces the snap chance, floored at 50% of the natural risk so megafauna stay survivable
    // but never safe.
    let natural_break = 0.02 + (weight / 1000.0) * 0.15;
    let rod = state
        .players
        .get(&key)
        .map(|p| current_rod_strength(p, now, &settings))
        .unwrap_or(0);
    let break_chance = effective_break_chance(natural_break, rod);
    if !vampire_hour && !forced_applied && rng.f64() < break_chance {
        let player = state.players.entry(key.clone()).or_default();
        player.nick = ctx.nick.to_string();
        player.lines_broken += 1;
        save_state(&state)?;
        ctx.say(
            "reel_line_break",
            &["{user}, a massive tug — a {fish}! But it's too much... SNAP! The line breaks and it's gone."],
            &[("user", ctx.addr), ("fish", &fish.name)],
        )?;
        ctx.award(vec![("line_breaks", 1)])?;
        return Ok(());
    }

    // A freak landing: rarely the line catches the sea itself, and the wormhole catches the
    // angler instead. The ordinary fish is lost; the quest that replaces it pays far better.
    // Never during the hour-666 catch, and never while a quest is already running.
    let quest_active = state
        .players
        .get(&key)
        .is_some_and(|player| player.wormhole.is_some());
    if !vampire_hour && !quest_active && rng.f64() < WORMHOLE_TRIGGER_CHANCE {
        let quest = new_quest(&mut rng);
        let task = quest_task_text(&quest);
        let player = state.players.entry(key.clone()).or_default();
        player.nick = ctx.nick.to_string();
        player.wormhole = Some(quest);
        save_state(&state)?;
        return ctx.say(
            "fishing.wormhole.enter",
            &["{user} reels in — and the line snags the SKY. It tears open. {user} is yanked through, catch and all! The wormhole's terms: {task}. Keep casting and reeling inside until it's done; completing it pays a hefty XP prize and a trip home."],
            &[("user", ctx.addr), ("task", &task)],
        );
    }

    // Land it.
    let mut bonus_msgs: Vec<String> = Vec::new();
    let player = state.players.entry(key.clone()).or_default();
    player.nick = ctx.nick.to_string();
    // Cosmetic epithet: past the old cap, some catches wear an unlocked colour adjective, so
    // this angler's aquarium, records, and catch line slowly start to read differently.
    if let Some(epithet) = descriptor_for(&mut rng, player.level) {
        fish.name = format!("{epithet} {}", fish.name);
    }
    player.total_fish += 1;
    // Settle rod wear regeneration before touching rod state. Big fish (>2000 lb) add wear:
    // every ROD_DECAY_EVERYth such catch costs 1 point, which regrows on its own over time.
    settle_rod(player, now, settings.rod_max_strength);
    if apply_rod_wear(player, weight, now, &settings) {
        bonus_msgs.push(themed(
            "rod_worn",
            &["Your rod's line shows its strain from that beast (-1 strength; it mends itself over time)."],
            &[],
        )?);
    }
    if weight > player.biggest_fish {
        player.biggest_fish = weight;
        player.biggest_fish_name = Some(fish.name.clone());
    }
    let milestones =
        record_species_catch(player, &location_name, &fish, weight, natural_weight, now);
    {
        let seasonal = season_stats_mut(player);
        seasonal.fish_caught += 1;
        seasonal.unique_species.insert(fish.name.clone());
        seasonal.heaviest_catch = seasonal.heaviest_catch.max(weight);
        if rarity == "rare" || rarity == "legendary" {
            seasonal.rare_catches += 1;
        }
    }
    if forced_applied {
        player.force_rare_legendary = false;
    }
    record_location(player, &location_name);
    if rarity == "rare" || rarity == "legendary" {
        player.record_rare(RareCatch {
            name: fish.name.clone(),
            weight,
            rarity: rarity.clone(),
            location: location_name.clone(),
            caught_at: now,
        });
    }

    // XP: base * rarity multiplier * weight bonus, then event/artifact/boost-rod/random.
    let rarity_mult = data()
        .rarity_xp_multiplier
        .get(&rarity)
        .copied()
        .unwrap_or(1);
    let weight_bonus = 1.0 + (weight / 50.0);
    let mut xp = 10.0 * rarity_mult as f64 * weight_bonus;
    // Retain configured bonuses, but bound the final payout to the location curve.
    if let Some((nest, _)) = parse_nest_location(&location_name) {
        xp *= data()
            .void_nests
            .xp_multiplier_per_nest
            .powi((nest - 1).max(0) as i32);
    }
    if effect.as_deref() == Some("xp_boost") {
        xp *= ev_mult;
    }
    if art_xp > 0.0 {
        xp *= 1.0 + art_xp;
    }
    if player.xp_boost_catches > 0 {
        xp *= 2.0;
        player.xp_boost_catches -= 1;
        bonus_msgs.push(themed("bonus_rod_boost", &["Rod boost! x2 XP."], &[])?);
        if player.xp_boost_catches == 0 {
            bonus_msgs.push(themed("bonus_rod_fades", &["The rod's glow fades."], &[])?);
        }
    }
    let roll = rng.f64();
    let mut extra = 0i64;
    if roll < 0.01 {
        extra = 40 + rng.below(51) as i64; // 40-90
        bonus_msgs.push(themed(
            "bonus_treasure",
            &["Treasure haul! +{xp} XP."],
            &[("xp", &extra.to_string())],
        )?);
    } else if roll < 0.05 {
        extra = 8 + rng.below(13) as i64; // 8-20
        bonus_msgs.push(themed(
            "bonus_lucky",
            &["Lucky find! +{xp} XP."],
            &[("xp", &extra.to_string())],
        )?);
    }
    if player.xp_boost_catches == 0 && rng.f64() < 0.007 {
        player.xp_boost_catches = 5;
        bonus_msgs.push(themed(
            "bonus_better_rod",
            &["You found a better rod! Next {catches} catches give double XP."],
            &[("catches", "5")],
        )?);
    }
    let total_xp = bounded_catch_xp(xp + extra as f64, &location);
    grant_xp(player, total_xp);

    // Consume a rigged lure and note its payoff.
    let lure_reveal = match lure.as_deref() {
        Some("rarity") => {
            player.active_lure = None;
            themed("lure_rarity_pays", &[" The rarity lure pays off!"], &[])?
        }
        Some("size") => {
            player.active_lure = None;
            themed("lure_size_pays", &[" The size lure pays off!"], &[])?
        }
        _ => String::new(),
    };

    let level_before = player.level;
    let new_level = check_level_up(player);

    let article = match rarity.as_str() {
        "uncommon" => "an uncommon ".to_string(),
        "rare" => "a RARE ".to_string(),
        "legendary" => "a LEGENDARY ".to_string(),
        _ => "a ".to_string(),
    };
    let who = if champ_titles.is_empty() {
        ctx.addr.to_string()
    } else {
        format!("{} {}", ctx.addr, champ_titles)
    };
    let danger_weapon = player
        .danger
        .enabled
        .then(|| player.danger.weapon().to_string());
    // A special headline (vampire hour, DANGER MODE) or the ordinary one, which is themed below
    // with everything else; `response` gathers what follows the headline.
    let special = if vampire_hour {
        Some(themed(
            "fishing.vampire_shark",
            &[
                "At hour 666, the water turns red. {user} reels in a LEGENDARY VAMPIRE SHARK weighing exactly {weight} lbs! It was never in the game. Until now. (+{xp} XP)",
            ],
            &[
                ("user", &who),
                ("weight", &format!("{weight:.2}")),
                ("xp", &total_xp.to_string()),
            ],
        )?)
    } else if let Some(weapon) = &danger_weapon {
        Some(themed(
            "fishing.danger.reel_catch",
            &[
                "{user} defeats {article}hostile {fish} weighing {weight} lbs after {hours}h using the {weapon}! (+{xp} XP)",
            ],
            &[
                ("user", &who),
                ("article", &article),
                ("fish", &fish.name),
                ("weight", &format!("{weight:.2}")),
                ("hours", &format!("{wait_hours:.1}")),
                ("weapon", weapon),
                ("xp", &total_xp.to_string()),
            ],
        )?)
    } else {
        None
    };
    let mut response = String::new();
    if player.dlc_enabled {
        let skin = themed(
            "dlc_skins",
            &[
                "wearing a very small fedora",
                "dressed as a nautical butler",
                "wearing a monocle of unreasonable confidence",
            ],
            &[],
        )?;
        response.push_str(&themed(
            "dlc_flourish",
            &[" It is {skin}."],
            &[("skin", &skin)],
        )?);
    }
    if !bonus_msgs.is_empty() {
        response.push(' ');
        response.push_str(&bonus_msgs.join(" "));
    }
    if chum_active {
        response.push_str(&themed("catch_chummed", &[" (chummed waters!)"], &[])?);
    }
    if cast.bait_hours > 0 {
        response.push_str(&themed(
            "catch_baited",
            &[" Bait added {hours}h to the rarity roll."],
            &[("hours", &cast.bait_hours.to_string())],
        )?);
    }
    if let Some(kind) = existing_minor_injury {
        response.push_str(&themed(
            "fishing.danger.minor_injury_status",
            &[" {status}"],
            &[("status", kind.status_flavor())],
        )?);
    }
    // Records, trophies, mastery, level-ups, and brass go on a second line so the catch reads
    // cleanly however much happened.
    let mut achieved = String::new();
    if milestones.new_record {
        if milestones.previous_record > 0.0 {
            let previous = format!("{:.2}", milestones.previous_record);
            achieved.push_str(&themed(
                "record_broken",
                &[" NEW PERSONAL RECORD! Previous: {previous} lbs."],
                &[("previous", &previous)],
            )?);
        } else {
            achieved.push_str(&themed(
                "record_first",
                &[" First personal record for this species!"],
                &[],
            )?);
        }
    }
    if milestones.trophy {
        achieved.push_str(&themed(
            "record_trophy",
            &[" Trophy specimen (95%+ natural size)!"],
            &[],
        )?);
    }
    if milestones.mastery != milestones.previous_mastery {
        if let Some(tier) = milestones.mastery {
            achieved.push_str(&themed(
                "mastery_achieved",
                &[" {tier} mastery achieved!"],
                &[("tier", tier)],
            )?);
        }
    }
    response.push_str(&lure_reveal);
    achieved.push_str(&level_up_suffix(level_before, new_level, now)?);
    let mut danger_full_injury = false;
    if danger_weapon.is_some() {
        let event_roll = rng.f64();
        let event_choice = rng.below(1024);
        let outcome = player.danger.resolve_catch(
            now,
            event_roll,
            event_choice,
            settings.danger_recovery_seconds,
            settings.danger_minor_injury_seconds,
        );
        let serious_injury = !weapon_drop_allowed(&outcome);
        match outcome {
            danger::CatchOutcome::Quiet => {}
            danger::CatchOutcome::Injury { limb, banned_until } => {
                let recovery = format_elapsed(settings.danger_recovery_seconds);
                if banned_until.is_some() {
                    danger_full_injury = true;
                    response.push_str(&themed(
                        "fishing.danger.final_limb",
                        &[
                            " The fish explodes. The lake repossesses your {limb}. With no operational limbs remaining, you are banned until the first returns. This {limb} recovers in {recovery}.",
                        ],
                        &[("limb", limb), ("recovery", &recovery)],
                    )?);
                } else {
                    response.push_str(&themed(
                        "fishing.danger.limb_lost",
                        &[
                            " The fish explodes during the exchange and you misplace your {limb}. It recovers in {recovery}; this has no practical effect, somehow.",
                        ],
                        &[("limb", limb), ("recovery", &recovery)],
                    )?);
                }
            }
            danger::CatchOutcome::MinorInjury { kind } => {
                response.push_str(&themed(
                    "fishing.danger.minor_injury_reel",
                    &[" {injury}"],
                    &[("injury", kind.reel_flavor())],
                )?);
            }
        }
        if !serious_injury {
            if let Some(weapon) = player.danger.maybe_weapon_drop(
                rng.f64(),
                rng.below(1024),
                settings.danger_weapon_drop_percent,
            ) {
                response.push_str(&themed(
                    "fishing.danger.weapon_drop",
                    &[" The defeated fish drops a {weapon}. It is now your weapon. Nobody asks why the fish had it."],
                    &[("weapon", &weapon)],
                )?);
            }
        }
    }
    let level_gain = (player.level - level_before).max(0) as u64;
    if cast.bait_hours > 0 {
        tips::mark_used(&mut player.tips, "bait");
    }
    if !cast.allow_lower_fish {
        // The line was cast at a place the player named.
        tips::mark_used(&mut player.tips, "locations");
    }
    let tip = tips::next_tip(&mut player.tips, player.level, now);
    let brass = catch_brass(
        &rarity,
        milestones.new_record,
        level_gain,
        settings.brass_percent,
    );
    save_state(&state)?;
    // Paid after the catch is saved; the cast's start time makes a retried reel pay once.
    if brass > 0 && !ctx.user_id.is_empty() {
        award_brass(
            ctx.server,
            ctx.user_id,
            brass,
            &format!("fishing:catch:{}:{}", ctx.user_id, cast.timestamp),
        )?;
        achieved.push_str(&themed(
            "fishing.brass",
            &[" (+{brass} brass)"],
            &[("brass", &brass.to_string())],
        )?);
    }
    response.push_str(&flourish(ctx.server, ctx.user_id)?);
    match special {
        Some(headline) => ctx.say(
            "reel_catch_special",
            &["{catch}{extras}"],
            &[("catch", &headline), ("extras", &response)],
        )?,
        None => ctx.say(
            "reel_catch",
            &["{user} reels in {article}{fish} weighing {weight} lbs after {hours}h! (+{xp} XP){extras}"],
            &[
                ("user", &who),
                ("article", &article),
                ("fish", &fish.name),
                ("weight", &format!("{weight:.2}")),
                ("hours", &format!("{wait_hours:.1}")),
                ("xp", &total_xp.to_string()),
                ("extras", &response),
            ],
        )?,
    }
    if !achieved.trim().is_empty() {
        ctx.say(
            "fishing.milestones",
            &["★ {milestones}"],
            &[("milestones", achieved.trim())],
        )?;
    }
    if let Some((tip, reminder)) = tip {
        let costs = [
            ("lure_cost", settings.lure_xp_cost.to_string()),
            ("chum_cost", settings.chum_xp_cost.to_string()),
        ];
        let vars = costs
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect::<Vec<_>>();
        let text = themed(tip.key, &[tip.default], &vars)?;
        if reminder {
            ctx.say(
                "fishing.tip_reminder",
                &["(A gentle reminder) {tip}"],
                &[("tip", &text)],
            )?;
        } else {
            ctx.say("fishing.tip", &["{tip}"], &[("tip", &text)])?;
        }
    }
    let mut increments = vec![("catches", 1), ("level", level_gain)];
    if rarity == "rare" || rarity == "legendary" {
        increments.push(("rare_catches", 1));
    }
    if vampire_hour {
        increments.push(("vampire_sharks", 1));
    }
    if danger_full_injury {
        increments.push(("danger_full_injuries", 1));
    }
    ctx.award(increments)?;
    if let Ok(Some(highlight)) = jeeves_guest::crossover(
        ctx.server,
        ctx.dest,
        ctx.user_id,
        ctx.nick,
        jeeves_abi::GameHighlightContent::Fish {
            name: fish.name.clone(),
            weight,
        },
    ) {
        if let jeeves_abi::GameHighlightContent::Photo {
            description,
            headline,
            publication,
        } = highlight.content
        {
            ctx.say("fishing.crossover_newspaper", &["You also fish up a newspaper from {publication}! {headline}: a photograph of {photo}, as photographed by {photographer}. It is surprisingly legible for something found underwater."], &[("publication", &publication), ("headline", &headline), ("photo", &description), ("photographer", &jeeves_guest::no_highlight(&highlight.display_name))])?;
        }
    }
    Ok(())
}

fn weapon_drop_allowed(outcome: &danger::CatchOutcome) -> bool {
    !matches!(outcome, danger::CatchOutcome::Injury { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serious_injury_takes_precedence_over_weapon_flavor() {
        assert!(!weapon_drop_allowed(&danger::CatchOutcome::Injury {
            limb: "left arm",
            banned_until: None,
        }));
        assert!(weapon_drop_allowed(&danger::CatchOutcome::Quiet));
        assert!(weapon_drop_allowed(&danger::CatchOutcome::MinorInjury {
            kind: danger::MinorInjuryKind::Leg,
        }));
    }
}
