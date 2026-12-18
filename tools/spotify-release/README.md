# Spotify edition firmware preview

**Source only.** The installation ZIP has not been qualified on hardware.
See the [installation status](https://jpe230.github.io/Y2Reborn/#install)
and [phone setup](https://jpe230.github.io/Y2Reborn/setup/).

## Build and release checks

1. Check out the spotify-preview branches of [Y2Linux](https://github.com/Jpe230/Y2Linux/tree/spotify-preview)
   and Y2Reborn next to each other. Use clean trees and record both revisions.
2. On the supported x86-64 Linux build host, follow the fork's
   [candidate build instructions](https://github.com/Jpe230/Y2Linux/blob/spotify-preview/docs/SPOTIFY.md).
   Buildroot builds Reborn and the audio shim together. The source build needs no Soloist files or credentials.
3. Verify the public distribution, licenses, archive and recovery plan. Inspect first-install and
   preserve-data profiles separately. Test on backed-up hardware before publishing any installer.
4. Check SSH absence, Wi-Fi setup, local audio, pairing, engine replacement and data retention.
   Test CE with the specific ZIP before claiming support. No OTA release is enabled yet.

The local build.sh is only a player cross-compile check for an existing ARM sysroot.
Its outputs are components for testing. Never publish the local output directory.
