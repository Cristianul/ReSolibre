# Library search, filters and sort

## Read When

Changing search, filters or sorting. Use root/core/desktop rules,
both area maps, [metadata](track-metadata.md), security and the test plan.

## Do Not Read For

SQLite catalogs, saved playlists, tag editing or network search.

## Current Behavior

Search opens the footer editor. Ctrl+F reveals Library and focuses the existing
query. Text keys edit it. Match all lowercase literal terms across filename,
artist, title, album, album artist, date/year and disc/discnumber. Three or more
isolated letters form one term within a tag. Both `aliens` and `a l i e n s` find
`A L I E N S`. Ignore standalone dashes. Accents matter. Limit 256 Unicode characters.
Clear, Escape and closing Search clear the query. Hiding Library retains it.

Filter combines search with optional criteria. Over/Under exclude the minute
limits. BPM includes both endpoints. Accept a decimal comma or point.
Source selects all, local or network (including Jellyfin). Analyzed requires
a complete badge. BPM requires measured tempo. Lossless checks the codec.
Missing facts fail only requested checks. Apply commits valid ranges. Reset clears
filters. Escape or outside click discards edits. Restart clears search and filters.
The footer shows matching/total counts and full duration. Empty results show
“No matching tracks”. Narrow windows collapse actions to icons.

The [profile](session-persistence.md) retains artist or title sort (lowercase A–Z
or Z–A). Artist ties use ascending title. Unknown artists come last. Equal keys
keep queue order. Sorting guides navigation, EOF, MIX and analysis across the full
Library. Search and filters only affect visibility. Named playlists and paired
devices bypass sort and filters. Sorted results number from 1. Queue order keeps
source numbers and permits dragging beside the visible target in the full queue.
Stable IDs preserve visible selections. Markers use filtered positions.
Title reveal clears search and any filter hiding current. Model changes cancel gestures.

## Key Files

- Desktop `library_search.rs`, `library_search/{filters,rows}.rs` match facts and IDs.
- `playlist-window.slint`, `components/{playlist-panel,library-filter,text-field}.slint`
  own controls, IME and focus.
- Audio `metadata.rs`, `session/{metadata,analysis,library_order}.rs` supply facts and order.

## Tests

`library_search::tests` covers Unicode, spelling, filters, invalid ranges, sort,
IDs, limits, controls, late data and reveal. Restart tests check order and search.
Native X11/Wayland checks cover compact menus and reveal scroll after delayed
notifications. [Preview](../../design/library-search.png).

## Edge Cases

Up to 50,000 rows. Filters start no probes, analysis, network requests or writes.
Only bounded, sanitized tags are searchable. Exclude private paths and logs.
Canonical normalization, catalog indexing and physical IME checks remain open.

## Related Docs

[Gestures](playlist-interactions.md), [hosts](detachable-playlist.md),
[catalog target](../target/library-and-playlists.md).
