# Subwave implementation checklist

Subwave is an opt-in music-sharing archive, recommendation engine, and link radio for Jeeves.
It records where people shared music and uses that history for archive views and programming.

## 1. Archive

- [x] Inspect module dispatch, scoped settings, profile identity and erasure, scheduler, and YouTube.
- [x] Add a WASM module with a narrow host capability and transactional SQLite storage.
- [x] Normalize supported URLs and preserve channel, profile, timestamp, and human or AI attribution.
- [x] Add bounded Apple catalog enrichment and YouTube music classification.
- [x] Verify migration, provider and URL fixtures, duplicate replay, erasure, and WASM dispatch.

## 2. Librarian

- [x] Add scoped rankings, recent shares, archive search, taste, favorites, and reactions.
- [x] Add moderation, per-channel settings, and administration bridge commands.
- [x] Test global-scope exclusions, AI filters, time windows, profile erasure, and query execution.

## 3. Jukebox

- [x] Persist queues, session configuration, skip votes, and separate playback history.
- [x] Reuse Jeeves' durable scheduler with duration limits and a recovery wake.
- [x] Test expired deadline recovery, duplicate delivery, and isolation from popularity counts.

## 4. DJ

- [x] Add weighted archive playback, discovery and After Hours modes, and recording repeat limits.
- [x] Add optional external iTunes search with explicit external attribution.
- [ ] Evaluate MusicBrainz and ListenBrainz discovery and verified recording-ID enrichment.
- [ ] Add optional daypart programming and LLM-assisted thematic curation.

## 5. Culture

- [x] Add archaeology, Wrapped, compatibility, obscurity, listening-clock equivalents for sharing,
      evangelism, taste drift, related artists, deep cuts, channel anthems, and personal islands.
- [x] Add operator-started duels with one changeable vote per profile.

## Operator setup

Load the Subwave WASM with the matching host version and the updated capability policy. Configure
its settings in the usual module-settings editor. The channel override is the narrowest scope.

| Setting | Default | Effect |
| --- | --- | --- |
| `enabled` | false | Collect new shares in this channel |
| `commands` | true | Allow IRC archive and radio commands here |
| `acknowledge` | false | Acknowledge immediately archived links |
| `hub` | `#music` | Channel that defaults to global views |
| `scope` | auto | Override the default with `here` or `global` |
| `global_stats`, `global_radio` | true | Include this channel's past shares in each type of global view |
| `ai_accounts` | empty | Comma-separated authenticated IRC account names identified as AI |
| `ai_stats`, `ai_recommendations`, `ai_radio` | false, true, true | Include AI-attributed shares in each feature |
| `radio` | false | Allow virtual playback and queue changes here |
| `timezone` | UTC | IANA zone for archive windows and the local time of future shares |
| `youtube`, `apple_lookup`, `apple_search` | false | Turn on each provider-backed feature independently |

Enable collection in each desired channel and enable radio in the music hub when ready. A global
view aggregates across configured networks. To keep a channel's existing data local, turn off both
global inclusion settings. Turning off collection alone preserves the ability to query past shares.
For each supported link provider, there is also a provider-specific archive toggle.

Radio supports configurable fallback and maximum durations, queue and member limits, queue cooldown,
skip vote threshold, inactivity suspension, repetition window, and the four DJ weights. The default
weights are 40 community favorites, 25 discovery, 20 forgotten, and 15 wildcard. After Hours favors
tracks whose shares were posted between midnight and 06:00 local time. Pause holds the next
transition while listeners can finish the existing link. Playback can resume from one fresh
selection after an expired deadline. The active scheduler may retry when Jeeves is off-channel.
A crash between committing a playback entry and sending it can miss one announcement.

## IRC and bridge commands

- `!music [here|global|#channel] [today|week|month|year|all]` shows share and recording counts.
  Calendar windows start in the configured timezone. A named channel is on the current network.
- `!music tracks|artists|albums|genres|history [scope] [window]` queries the archive.
  Popularity ranks by share count and then distinct contributors. History includes submission IDs.
- `!music search <words>`, `!music taste [nick] [scope] [window]`, and
  `!music discovery|forgotten|random|recommend [scope] [window]` explore sharing history.
- `!music favorite [add|remove <recording-id>]` and `!music like add|remove <recording-id>`
  manage reactions. Adding a reaction uses an ID from the current channel's archive.
- `!music archaeology|clock|evangelism|drift|obscurity|deepcuts|anthem|island`,
  `!music rabbit <artist>`, `!music compat <nick> <nick>`, and
  `!music wrapped [me] [month|year] [scope]` summarize or explore the archive.
- `!music duel` shows the current poll. Operators use `!music duel start <id> <id>` and
  `!music duel close`. Use `!music duel vote 1|2` to vote.
- `!radio now`, `!radio queue [track URL or unique archive query]`, and `!radio skip`
  show playback, queue tracks, or vote to skip. Operators can also use
  `!radio start|stop|pause|resume`, `!radio scope here|global|default`,
  `!radio mode archivist|radio|discovery|jukebox|after_hours`, and `!radio queue remove <id>`.
- `!music remove <submission-id>` removes a share in the current channel for an operator.
  Super-admins can use `!music correct <recording-id> <title>` or
  `!music merge <from-id> <into-id>` for recordings confined to the current network.
- `!music privacy off` stops new collection for the caller. `!music privacy on` resumes it.
  `!music forget confirm` erases the caller's Subwave data on this network and stops collection.
- The token-gated bridge accepts command `subwave` with args such as
  `<network> #music providers`, `<network> #music radio stop`, or `<network> #music music global`.
  Its existing `module subwave disable|enable|status` commands control the full module lifecycle.

## Provider and privacy behavior

Spotify, Bandcamp artist subdomains, SoundCloud permalinks, Apple Music, and Deezer direct links
can be recorded without credentials. Exact provider identities merge URL variants. An explicit
moderator merge can connect multiple provider links to a recording. Title similarity alone never
merges recordings. Albums stay out of track rankings and radio. Unfamiliar shortened links,
playlists, and arbitrary websites are ignored.

With `youtube` enabled, ordinary YouTube and YouTube Music links need confirmation from the existing
YouTube Data API integration and its configured key. Subwave uses the music category and skips
active and upcoming broadcasts. YouTube metadata stays in the existing short-lived provider cache.
A deferred YouTube link can be omitted when classification fails or the bounded queue is full.
Apple catalog lookup is optional and can populate artist, title, release, genre, and duration.
Other providers currently contribute normalized links. `!music provider <query>` uses the opt-in
iTunes search setting and labels results as external. Catalog lookup and search share a process-wide
limit of one request per four seconds. Provider adapters contact fixed HTTPS endpoints and ignore
preview media. The verification here uses local fixtures.

Private messages, command text, and general chat text do not enter the archive. The submitted URL
and normalized URL are kept separately. Public views display the normalized URL. IRC profile UUIDs
are resolved by Jeeves, including account aliases when advertised. `ai_accounts` matches the
authenticated account tag. Automatic radio never creates a share. The host's profile export and
erasure include Subwave-owned personal data even while the module is unavailable. Anonymous channel
playback history can retain a link after the underlying share is erased.

Provider references

- [YouTube video lookup](https://developers.google.com/youtube/data/reference/rest/v3/videos/list)
- [YouTube API data policies](https://developers.google.com/youtube/terms/developer-policies)
- [iTunes catalog lookup](https://developer.apple.com/library/archive/documentation/AudioVideo/Conceptual/iTuneSearchAPI/LookupExamples.html)
- [MusicBrainz API and rate limits](https://musicbrainz.org/doc/MusicBrainz_API)
- [ListenBrainz API and rate limits](https://listenbrainz.readthedocs.io/en/latest/users/api/)

## Deploy after review

Back up the bot database. Build the matching host with `cargo build --release -p jeeves` and use
`./build-modules.sh subwave` in a staging checkout. Install the new host and capability policy
with the WASM, then start Jeeves so its DB actor creates the archive tables. Confirm the module
appears in the command and settings editors before enabling collection in a test room. Monitor a
known link and try a local overview first. This branch has not been deployed to Vesper.

## Verification

- Workspace formatting and Clippy passed. Formatting, Clippy, and native tests passed for all 38
  standalone module crates, with 533 native module tests passing.
- All 38 WASM modules built. The Subwave integration test exercised real WASM dispatch, a global
  shortcut in the music hub, and the module's administration hook.
- The full workspace run passed 285 tests with three loopback tests filtered. Those three tests
  returned permission errors on loopback sockets in the unfiltered sandbox run.
