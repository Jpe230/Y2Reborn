# Spotify on the Y2 development image

The optional integration needs the ARMv7 reborn executable at `/usr/bin/reborn`,
the verified user-installed ARM32 engine at `/data/reborn/state/spotify-engine/soloist`, curl with CA certificates,
and the private `libpulse.so.0` built by `crates/reborn-audio/shim/Makefile` at
`/usr/lib/reborn/libpulse.so.0`. Keep the existing media bridge in that directory.
Stage the shim privately so other programs keep their system audio libraries.
The supervisor passes the library path and Y2_PULSE_SOCKET to Soloist.
Reborn owns ALSA. Keep credentials and OAuth state out of images and source control.
First sign-in writes the owner’s credentials under /data/reborn/state with mode 0600.
Use the temporary setup portal on a trusted LAN and close it after sign-in.
See [phone sign-in](../tools/spotify-pages.md) for the QR screen and HTTPS return page.

The phone wizard streams the original archive into private storage, checks SHA-256
before extraction, and verifies the executable before an atomic replacement. Only
reviewed archive and binary pairs in `installer.rs` are accepted. The previous
executable is retained locally. New Spotify builds require review before installation.
See [the release checklist](../tools/spotify-release/README.md).

Check `rebornctl status` before and after a screen blank. Compare audio_xruns,
playback state and position. Test paused and playing separately. Browse beyond
row 50 in Liked Songs and a playlist. Shuffle All waits for the remaining
pages, up to the 5,000-song queue limit. Verify quick skips, seeking in both directions, Connect transfers, and
a mixed queue with a local track. Test Wi-Fi loss with physical access.

With Spotify enabled, open Spotify directly below Music on Home. Hold Select on
a Spotify track or Now Playing to open Go to Album. In Saved Albums, scroll
past album 50, leave the screen, then reopen it. The same album should be
selected even if a new album was saved above it. Scroll quickly to the end
in Cover Flow and list view. After any download already in progress, visible
artwork should take priority. Cover Flow requests the center cover first.

Liked Songs starts fetching additional pages when opened.
Shuffle All finishes paging in the background
before replacing the queue. Leaving the song list cancels the pending shuffle.

The integrated Pulse shim forwards PCM without software volume scaling.
The shared player applies gain once and mirrors the volume to Soloist. Incoming
Connect changes use the normal volume controls and wired output limits.
Settings → Sound → Output → Headphone Level selects the DAC's maximum trim
(Low −9 dB, Medium −6 dB, High 0 dB). Changing levels compensates the player
volume. Spotify EQ operates on stereo PCM before the sink, independently of
the local file decoder.

## Headphone checks

Check the jack with `rebornctl jack`. Inserting headphones during Spotify speaker
playback should change only the sink. Unplug during a song and compare two
`rebornctl status` samples. The position should stay fixed. Reconnect and verify
the same entry resumes. Repeat with a manual pause before unplugging and check
that it stays paused. The existing wired volume cap applies on insertion.
