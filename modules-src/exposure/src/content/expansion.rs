//! First catalog expansion. These arrays are frozen once released: their positions
//! are used in saved photo IDs and theme keys. Add future packs after this one.

pub(super) const SUBJECTS: &[&str] = &[
    "Pedro Pascal",
    "Michelle Yeoh",
    "Aubrey Plaza",
    "Tilda Swinton",
    "Jeff Goldblum",
    "Walton Goggins",
    "Natasha Lyonne",
    "Keke Palmer",
    "Viola Davis",
    "Björk",
    "Missy Elliott",
    "Chappell Roan",
    "Trent Reznor",
    "Rob Halford",
    "Ozzy Osbourne",
    "Guillermo del Toro",
    "Werner Herzog",
    "Conan O'Brien",
    "David Tennant",
    "Matt Berry",
    "Simone Biles",
    "Shaquille O'Neal",
    "fictional soap star Lavender Fax",
    "fictional stunt double Mavis Gravel",
];

pub(super) const ACTIVITIES: &[(&str, &str)] = &[
    (
        "{subject} measuring a baguette with a spirit level",
        "BREAD FINALLY ON THE LEVEL",
    ),
    (
        "{subject} arguing with a parking meter that has clearly won",
        "MUNICIPAL HARDWARE DECLARES VICTORY",
    ),
    (
        "{subject} trying to mail a postcard to the moon",
        "POSTAGE INCREASES WITH ALTITUDE",
    ),
    (
        "{subject} reading a toaster its warranty aloud",
        "BREAKFAST APPLIANCE PUT ON NOTICE",
    ),
    (
        "{subject} ironing a map of the ocean",
        "ATLANTIC EXPECTED TO CALM DOWN",
    ),
    (
        "{subject} sorting jelly beans by moral character",
        "CONFECTIONERY ETHICS PANEL CONVENED",
    ),
    (
        "{subject} rehearsing a standing ovation alone",
        "APPLAUSE UNDERGOES SOUND CHECK",
    ),
    (
        "{subject} trying on hats for a butternut squash",
        "GOURD DEBUTS AUTUMN COLLECTION",
    ),
    (
        "{subject} leaving a tip for a vending machine",
        "HOSPITALITY SECTOR GOES COIN-OPERATED",
    ),
    (
        "{subject} posing for a passport photo with a turnip",
        "BORDER OFFICIALS REVIEW ROOT DOCUMENTS",
    ),
    (
        "{subject} building a very small fence around a puddle",
        "WATERFRONT PROPERTY CLAIMED",
    ),
    (
        "{subject} giving a desk fan a handwritten weather forecast",
        "INDOOR WINDS BRIEFED IN ADVANCE",
    ),
    (
        "{subject} testing the acoustics of a salad bowl",
        "VENUE SEATS EXACTLY ONE LETTUCE",
    ),
    (
        "{subject} waiting for a revolving door to finish its thought",
        "ENTRANCE INTERVIEW GOES IN CIRCLES",
    ),
    (
        "{subject} filing a complaint in a library suggestion box for ghosts",
        "HAUNTING REFERRED TO CIRCULATION DESK",
    ),
    (
        "{subject} explaining leap years to a wall calendar",
        "FEBRUARY GRANTED ONE-DAY EXTENSION",
    ),
    (
        "{subject} trying to sneak a bowling ball into a coat check",
        "HEAVY BAGGAGE REQUIRES SEPARATE TICKET",
    ),
    (
        "{subject} interviewing three lemons for a job at a lemonade stand",
        "FRUIT SECTOR HIRING TURNS SOUR",
    ),
    (
        "{subject} holding a slow clap for the supermarket misting system",
        "PRODUCE AISLE ENCORE DRAWS ONE",
    ),
    (
        "{subject} booking a window seat on a stationary exercise bike",
        "DEPARTURE BOARD SHOWS SAME ROOM",
    ),
    (
        "{subject} counting the stripes on a zebra crossing twice",
        "ROAD MARKINGS PASS SECOND AUDIT",
    ),
    (
        "{subject} giving a snail a stopwatch and a head start",
        "RACE OFFICIALS CLEAR AFTERNOON",
    ),
    (
        "{subject} checking a doorstop for hidden talents",
        "OPEN CALL HELD FOR SUPPORTING WEDGE",
    ),
    (
        "{subject} taking a cheese grater to a fencing lesson",
        "KITCHEN EQUIPMENT ADVANCES TO SEMIFINALS",
    ),
];

// Epic, legendary and mythical in that order. Each tier adds to its original two scenes.
pub(super) const SPECIALS: [[(&str, &str); 6]; 3] = [
    [
        (
            "Pedro Pascal making prolonged eye contact with a broccoli floret",
            "BRASSICA DEMANDS A SECOND DATE",
        ),
        (
            "Aubrey Plaza silently challenging a waxwork to a staring contest",
            "WAXWORK FIRST TO LOOK AWAY",
        ),
        (
            "Conan O'Brien apologising to a revolving door for interrupting",
            "FORMAL APOLOGY MAKES THE ROUNDS",
        ),
        (
            "Matt Berry narrating a broken lift in the third person",
            "LIFT FAILS TO RISE TO OCCASION",
        ),
        (
            "Natasha Lyonne explaining a missing puzzle piece to the other 999",
            "CARDBOARD WITNESSES QUESTIONED",
        ),
        (
            "Viola Davis delivering a farewell speech to a chipped mug",
            "CERAMICS ACADEMY ANNOUNCES LIFETIME AWARD",
        ),
    ],
    [
        (
            "Michelle Yeoh and Keanu Reeves returning a library book in perfect synchrony",
            "OVERDUE FINES DODGED IN FORMATION",
        ),
        (
            "Rob Halford refereeing a battle of the bands between two kitchen timers",
            "METAL FINAL ENDS IN A DRAW",
        ),
        (
            "Guillermo del Toro showing a garden gnome its original storyboards",
            "GNOME INSISTS THE BOOK WAS BETTER",
        ),
        (
            "Missy Elliott checking whether a metronome can dance backwards",
            "TIME SIGNATURE UNDERGOES REVERSAL",
        ),
        (
            "Jeff Goldblum and Björk discussing moss with a very patient iguana",
            "REPTILE MODERATES BOTANY PANEL",
        ),
        (
            "Simone Biles scoring a tumbleweed's dismount with numbered cards",
            "CROSSWIND DOCKED HALF A POINT",
        ),
    ],
    [
        (
            "Tilda Swinton returning a shopping trolley to the year 1847",
            "FIRST TROLLEY RETURN PREDATES TROLLEY",
        ),
        (
            "Trent Reznor conducting nine toasters in a power cut",
            "INDUSTRIAL SILENCE GOES PLATINUM",
        ),
        (
            "Werner Herzog interviewing the void inside an empty crisp packet",
            "VOID DECLINES TO DISCUSS THE CRISPS",
        ),
        (
            "Dolly Parton opening a lending library for abandoned disco balls",
            "GLITTER ENTERS CIRCULATION",
        ),
        (
            "Shaquille O'Neal presenting a scale model of himself to a smaller model",
            "CEREMONY NOW VISIBLE UNDER MICROSCOPE",
        ),
        (
            "Chappell Roan crowning a parking cone at an underwater pageant",
            "TRAFFIC ROYALTY RULES THE DEEP",
        ),
    ],
];

pub(super) const FAILURES: &[(&str, &str)] = &[
    (
        "the receipt stuck to the front of your lens",
        "EXCLUSIVE NOW ITEMISED",
    ),
    (
        "a pigeon inspecting the camera from the wrong end",
        "BIRD DEMANDS TO APPROVE CONTACT SHEET",
    ),
    (
        "the floor at the exact moment you sneeze",
        "PAVEMENT CONFIRMED STILL THERE",
    ),
    (
        "the emergency exit sign in perfect focus",
        "STAR BELIEVED TO HAVE GONE THAT WAY",
    ),
    (
        "your camera bag's zip with remarkable clarity",
        "PRESS EXPOSES FASTENER",
    ),
    (
        "a passing bus that fills the entire frame",
        "WHOLE SCOOP NOW ON THE NUMBER 12",
    ),
    (
        "the price sticker on your own second-hand tripod",
        "EQUIPMENT BUDGET LEAKED",
    ),
    (
        "a bollard that briefly looked famous from behind",
        "LOCAL POST DENIES FILM CAREER",
    ),
];
