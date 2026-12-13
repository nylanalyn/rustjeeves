//! Stable local catalog. Procedural combinations are deliberately curated and nonsexual.
use super::*;

mod expansion;

// Original tables: do not reorder or extend. Saved IDs and theme keys depend on them.
const SUBJECTS: &[&str] = &[
    "Nicolas Cage",
    "Keanu Reeves",
    "Danny DeVito",
    "Britney Spears",
    "Gordon Ramsay",
    "Dolly Parton",
    "Jack Black",
    "Cher",
    "Elton John",
    "Daniel Radcliffe",
    "Emma Watson",
    "Tom Cruise",
    "a particularly distinguished alpaca",
    "a cardboard cutout of Tom Cruise",
    "a convincing waxwork of Cher",
    "a man vaguely resembling George Clooney",
    "fictional actor Crispin Velvet",
    "fictional heiress Petunia Cashmere",
    "fictional magician Clive Unnecessary",
    "fictional crooner Benedict Lasagne",
];
// (description, compatible headline). Every pairing with SUBJECTS is innocuous fiction.
const ACTIVITIES: &[(&str, &str)] = &[
    (
        "{subject} purchasing a cabbage",
        "CABBAGE CONNECTION ROCKS SHOW BUSINESS",
    ),
    (
        "{subject} buying batteries one at a time",
        "STAR DEMANDS MORE POWER",
    ),
    (
        "{subject} inspecting an unusually expensive spoon",
        "SPOON FORTUNE UNDER INVESTIGATION",
    ),
    (
        "{subject} losing an argument with a goose",
        "FEATHERED RIVAL SILENCES STAR",
    ),
    (
        "{subject} attempting to return a haunted mirror",
        "REFLECTION REFUSES TO COMMENT",
    ),
    (
        "{subject} dropping an ice cream and apologising to it",
        "COLD RELATIONSHIP ENDS ON PAVEMENT",
    ),
    (
        "{subject} wearing socks with sandals",
        "FASHION INDUSTRY REQUESTS A MOMENT ALONE",
    ),
    (
        "{subject} trying to fold a fitted sheet",
        "HOUSEHOLD MYSTERY DEFEATS HOLLYWOOD",
    ),
    (
        "{subject} negotiating with a self-checkout machine",
        "UNEXPECTED ITEM IN CELEBRITY AREA",
    ),
    (
        "{subject} buying seventeen identical ceramic frogs",
        "AMPHIBIAN EMPIRE EXPANDS",
    ),
    (
        "{subject} reading the instructions on a banana",
        "FRUIT SECRETS FINALLY REVEALED",
    ),
    (
        "{subject} queueing politely behind a traffic cone",
        "MYSTERY VIP RECEIVES SPECIAL TREATMENT",
    ),
];
const SPECIALS: &[(&str, &str)] = &[
    ("Danny DeVito and Jack Black disputing ownership of a rotisserie chicken", "POULTRY POWER STRUGGLE SHAKES INDUSTRY"),
    ("Dolly Parton and Elton John comparing emergency glitter supplies", "GLITTER RESERVES REACH CRITICAL LEVELS"),
    ("Nicolas Cage purchasing a portrait of Nicolas Cage from a man dressed as Nicolas Cage", "CAGE MARKET CORNERS ITSELF"),
    ("Keanu Reeves returning a shopping trolley to a different supermarket out of politeness", "KINDNESS KNOWS NO CAR PARK BOUNDARIES"),
    ("Nicolas Cage buying the final piece of Nicolas Cage memorabilia needed to summon Nicolas Cage", "CAGE SINGULARITY APPROACHES"),
    ("three fictional celebrities in a trench coat successfully purchasing one adult cinema ticket", "ENTERTAINMENT INDUSTRY FINALLY CONSOLIDATES"),
];
const FAILURES: &[(&str, &str)] = &[
    (
        "your own thumb in unprecedented detail",
        "MYSTERIOUS FLESH MOON THREATENS EARTH",
    ),
    (
        "the inside of your lens cap",
        "TOTAL ECLIPSE BAFFLES SCIENTISTS",
    ),
    (
        "an empty bench where a celebrity was yesterday",
        "STAR PERFECTS INVISIBILITY",
    ),
    (
        "your reflection looking disappointed",
        "PRESS STANDARDS REACH NEW LOW",
    ),
];
const PUBLICATIONS: &[&str] = &[
    "The Daily Outrage",
    "The Morning Gasp",
    "Celebrity Compost",
    "The Unreliable Source",
    "The Sunday Nuisance",
    "Probably True Weekly",
    "The Daily Squint",
    "The Shrub Observer",
    "The Evening Allegation",
    "Binocular Monthly",
    "The Velvet Rumour",
    "The Cabbage Chronicle",
    "The Telephoto Telegraph",
    "The Garden Fence",
    "The Mild Scandal",
    "The Pressing Question",
];
pub(super) const HIDES: &[&str] = &[
    "You disguise yourself as a moderately expensive potted fern.",
    "You bury yourself in the sand. A crab accepts you as one of its own.",
    "You settle into a decorative shrub outside a luxury hotel.",
    "You occupy a discarded refrigerator. Visibility is poor; morale is high.",
    "You infiltrate a group of birdwatchers. Nobody questions your equipment.",
    "You wear a high-visibility vest and inspect a lamppost.",
    "You hide inside a bin. Your journalism degree has led you here.",
    "You crouch behind a suspiciously narrow bollard.",
    "You become the quietest member of a garden gnome display.",
    "You pose as a municipal hedge consultant.",
    "You climb into a decorative swan boat.",
    "You shelter beneath a picnic table reserved for accountants.",
    "You join a queue without finding out what it is for.",
    "You install yourself in a stack of promotional tyres.",
    "You camouflage your lens with a tiny knitted hat.",
    "You pose as the fourth wheel of a three-wheeled delivery van.",
    "You crouch in a cardboard castle outside a furniture shop.",
    "You hide behind a menu advertising yesterday's soup.",
    "You become an unusually attentive scarecrow.",
    "You lie beneath a beach towel labelled DEFINITELY NOT PRESS.",
    "You stand motionless among mannequins wearing last year's coats.",
    "You investigate a hedge from the inside.",
    "You crawl inside an oversized ceremonial teapot.",
    "You conceal yourself behind a very confident pigeon.",
    "You rent half a deckchair and make it work.",
    "You sit in a fountain and pretend to be small public art.",
    "You join a bus tour and refuse to look at the landmarks.",
    "You squeeze between two vending machines.",
    "You wear a sandwich board advertising discretion.",
    "You hide beneath an abandoned drum kit.",
    "You become the least convincing palm tree in the hotel lobby.",
    "You nest inside a pile of unsold celebrity calendars.",
    "You crouch behind a parking meter with a professional expression.",
    "You lie in a canoe parked nowhere near water.",
    "You infiltrate a meeting of local curtain enthusiasts.",
    "You occupy the wrong end of a pantomime horse.",
    "You pretend to repair a perfectly functional traffic cone.",
    "You settle inside an inflatable hot tub display.",
    "You peer through a hole in a newspaper about declining press standards.",
    "You wait inside a giant novelty birthday cake.",
];
const LEGACY_REGULAR: usize = SUBJECTS.len() * ACTIVITIES.len();
const SPECIAL_START: usize = 1 + LEGACY_REGULAR;
const FAILURE_START: usize = SPECIAL_START + SPECIALS.len();
const EXPANSION_START: usize = FAILURE_START + FAILURES.len();
const ALL_SUBJECTS: usize = SUBJECTS.len() + expansion::SUBJECTS.len();
const NEW_ACTIVITIES_COUNT: usize = ALL_SUBJECTS * expansion::ACTIVITIES.len();
const NEW_REGULAR: usize = NEW_ACTIVITIES_COUNT + expansion::SUBJECTS.len() * ACTIVITIES.len();
const NEW_SPECIAL_START: usize = EXPANSION_START + NEW_REGULAR;
const NEW_SPECIALS_PER_TIER: usize = expansion::SPECIALS[0].len();
const NEW_FAILURE_START: usize =
    NEW_SPECIAL_START + expansion::SPECIALS.len() * NEW_SPECIALS_PER_TIER;
pub(super) const CATALOG_SIZE: usize = NEW_FAILURE_START + expansion::FAILURES.len();

const RARITIES: [&str; 7] = [
    "Failed",
    "Common",
    "Uncommon",
    "Rare",
    "Epic",
    "Legendary",
    "Mythical",
];
const VALUES: [(u32, u32); 7] = [
    (0, 0),
    (50, 150),
    (200, 500),
    (750, 2000),
    (3000, 7500),
    (10000, 25000),
    (50000, 100000),
];

pub(super) fn hiding(id: usize) -> Result<String, Error> {
    themed(&format!("exposure.location_{id}"), &[HIDES[id]], &[])
}
pub(super) fn description(id: u16) -> Result<String, Error> {
    let (description, _) = text(id)?;
    Ok(description)
}
fn text(id: u16) -> Result<(String, String), Error> {
    let id = usize::from(id);
    if id == 0 {
        return Ok((
            themed(
                "exposure.intro_album",
                &["A possible George Clooney buying drain unblocker"],
                &[],
            )?,
            themed("exposure.intro_headline", &["DRAINS OF FAME"], &[])?,
        ));
    }
    match id {
        1..SPECIAL_START => {
            let index = id - 1;
            activity_text(SUBJECTS[index / ACTIVITIES.len()], index % ACTIVITIES.len())
        }
        SPECIAL_START..FAILURE_START => {
            let index = id - SPECIAL_START;
            scene_text("special", index, SPECIALS[index])
        }
        FAILURE_START..EXPANSION_START => {
            let index = id - FAILURE_START;
            scene_text("failure", index, FAILURES[index])
        }
        EXPANSION_START..NEW_SPECIAL_START => {
            let index = id - EXPANSION_START;
            if index < NEW_ACTIVITIES_COUNT {
                let subject_index = index / expansion::ACTIVITIES.len();
                let subject = if subject_index < SUBJECTS.len() {
                    SUBJECTS[subject_index]
                } else {
                    expansion::SUBJECTS[subject_index - SUBJECTS.len()]
                };
                activity_text(
                    subject,
                    ACTIVITIES.len() + index % expansion::ACTIVITIES.len(),
                )
            } else {
                let index = index - NEW_ACTIVITIES_COUNT;
                activity_text(
                    expansion::SUBJECTS[index / ACTIVITIES.len()],
                    index % ACTIVITIES.len(),
                )
            }
        }
        NEW_SPECIAL_START..NEW_FAILURE_START => {
            let index = id - NEW_SPECIAL_START;
            scene_text(
                "special",
                SPECIALS.len() + index,
                expansion::SPECIALS[index / NEW_SPECIALS_PER_TIER][index % NEW_SPECIALS_PER_TIER],
            )
        }
        NEW_FAILURE_START..CATALOG_SIZE => {
            let index = id - NEW_FAILURE_START;
            scene_text(
                "failure",
                FAILURES.len() + index,
                expansion::FAILURES[index],
            )
        }
        _ => Err(Error::msg("unknown encounter")),
    }
}

fn activity_text(subject: &str, activity: usize) -> Result<(String, String), Error> {
    let (description, headline) = if activity < ACTIVITIES.len() {
        ACTIVITIES[activity]
    } else {
        expansion::ACTIVITIES[activity - ACTIVITIES.len()]
    };
    Ok((
        themed(
            &format!("exposure.activity_{activity}"),
            &[description],
            &[("subject", subject)],
        )?,
        themed(&format!("exposure.headline_{activity}"), &[headline], &[])?,
    ))
}

fn scene_text(key: &str, index: usize, row: (&str, &str)) -> Result<(String, String), Error> {
    Ok((
        themed(&format!("exposure.{key}_{index}"), &[row.0], &[])?,
        themed(&format!("exposure.{key}_headline_{index}"), &[row.1], &[])?,
    ))
}

// Rarity is decided before drawing from its pool. The intro is never rolled.
fn pool_size(rarity: usize) -> usize {
    match rarity {
        0 => FAILURES.len() + expansion::FAILURES.len(),
        4..=6 => 2 + NEW_SPECIALS_PER_TIER,
        _ => LEGACY_REGULAR + NEW_REGULAR,
    }
}

fn encounter_id(rarity: usize, index: usize) -> u16 {
    let id = match rarity {
        0 if index < FAILURES.len() => FAILURE_START + index,
        0 => NEW_FAILURE_START + index - FAILURES.len(),
        4..=6 if index < 2 => SPECIAL_START + (rarity - 4) * 2 + index,
        4..=6 => NEW_SPECIAL_START + (rarity - 4) * NEW_SPECIALS_PER_TIER + index - 2,
        _ if index < LEGACY_REGULAR => 1 + index,
        _ => EXPANSION_START + index - LEGACY_REGULAR,
    };
    id as u16
}

fn rarity(roll: u32, tier: u32, elapsed: i64) -> usize {
    // Retain the full catalog odds at 24h. Earlier rare outcomes are thinned
    // into common photographs, from 1/4 strength at 1h to full strength at 24h.
    let progress = elapsed.saturating_sub(3600).clamp(0, 82_800) as u32;
    let rare_slots = 500 + 1500 * progress / 82_800;
    if roll >= 8000 && roll < 10000 - rare_slots {
        return 1;
    }
    let roll = if roll >= 10000 - rare_slots {
        8000 + (roll - (10000 - rare_slots)) * 2000 / rare_slots
    } else {
        roll
    };
    // The first ladder moves at most six percentage points from common to uncommon.
    // Later cycles retain these odds; value scaling provides indefinite progression.
    match roll {
        0..500 => 0,
        500..5000 => {
            if roll < 500 + tier.min(6) * 100 {
                2
            } else {
                1
            }
        }
        5000..8000 => 2,
        8000..9400 => 3,
        9400..9900 => 4,
        9900..9990 => 5,
        _ => 6,
    }
}
pub(super) struct Photo {
    pub id: u16,
    pub value: u64,
    pub rarity: usize,
    publication: usize,
}
pub(super) fn roll(entropy: &mut Entropy, tier: u32, elapsed: i64) -> Result<Photo, Error> {
    let rarity = rarity(entropy.below(10000)?, tier, elapsed);
    let id = encounter_id(rarity, entropy.below(pool_size(rarity) as u32)? as usize);
    let (low, high) = VALUES[rarity];
    let base = low + entropy.below(high - low + 1)?;
    Ok(Photo {
        id,
        value: u64::from(base) * scale(tier),
        rarity,
        publication: entropy.below(PUBLICATIONS.len() as u32)? as usize,
    })
}
impl Photo {
    pub fn highlight(&self) -> Result<GameHighlightContent, Error> {
        let (description, headline) = text(self.id)?;
        Ok(GameHighlightContent::Photo {
            description,
            headline,
            publication: PUBLICATIONS[self.publication].into(),
        })
    }

    pub fn announce(&self, server: &str, msg: &MessagePayload) -> FnResult<()> {
        let (photo, headline) = text(self.id)?;
        say(server, msg, "photo", "JEEVES MEDIA GROUP · FICTIONAL EXCLUSIVE — {headline}. You photograph {photo}. {rarity} · +${value} · Sold to {publication}. Use !hide for your next assignment, {honorific}.", &[("headline", &headline), ("photo", &photo), ("rarity", RARITIES[self.rarity]), ("value", &self.value.to_string()), ("publication", PUBLICATIONS[self.publication])])
    }
}
const _: () = assert!(CATALOG_SIZE - 1 <= u16::MAX as usize);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_pools_cover_every_photo_once_without_renumbering_existing_ids() {
        assert_eq!(SPECIAL_START, 241);
        assert_eq!(FAILURE_START, 247);
        assert_eq!(EXPANSION_START, 251);
        assert_eq!(pool_size(1), 1584);
        assert_eq!(pool_size(4), 8);
        assert_eq!(pool_size(0), 12);
        assert_eq!(encounter_id(1, 0), 1);
        assert_eq!(encounter_id(3, 239), 240);
        assert_eq!(encounter_id(3, 240), 251);
        assert_eq!(encounter_id(4, 0), 241);
        assert_eq!(encounter_id(6, 1), 246);
        assert_eq!(encounter_id(0, 0), 247);
        assert_eq!(encounter_id(0, 3), 250);

        let mut seen = std::collections::BTreeSet::new();
        for rarity in [0, 1, 4, 5, 6] {
            for i in 0..pool_size(rarity) {
                assert!(seen.insert(encounter_id(rarity, i)));
            }
        }
        assert!(seen.into_iter().map(usize::from).eq(1..CATALOG_SIZE));
    }
    #[test]
    fn waiting_improves_rare_odds_and_caps_at_one_day() {
        let rare_count = |elapsed| (0..10000).filter(|&r| rarity(r, 0, elapsed) >= 3).count();
        assert_eq!(rare_count(3600), 500);
        assert_eq!(rare_count(45_000), 1250);
        assert_eq!(rare_count(86_400), 2000);
        assert_eq!(rare_count(i64::MAX), 2000);
    }
    #[test]
    fn exact_baseline_odds_and_reachable_failures_and_mythicals() {
        let mut counts = [0; 7];
        for roll in 0..10000 {
            counts[rarity(roll, 0, 86_400)] += 1;
        }
        assert_eq!(counts, [500, 4500, 3000, 1400, 500, 90, 10]);
        for tier in [0, 6, 7, MAX_TIER] {
            assert_eq!(rarity(0, tier, 86_400), 0);
            assert_eq!(rarity(9999, tier, 86_400), 6);
        }
        assert_eq!(HIDES.len(), 40);
        assert_eq!(PUBLICATIONS.len(), 16);
    }
}
