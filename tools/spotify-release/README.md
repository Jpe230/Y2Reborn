# Y2Reborn Spotify preview 1

This community upgrade targets the Innioasis Y2 on Y2Linux **baseline-322** only. It is an unsigned developer preview. The new package has been tested offline. Physical installation, first boot, owner sign-in and rollback with this exact package still need verification. Use the original system for everyday listening until those checks pass.

## Personal installation

Open `guide.html` in the extracted kit for the complete tutorial. In the source tree the same guide is [here](../spotify-pages/guide.html). First read the [baseline installation instructions](https://github.com/SchulzCode/Y2Linux/blob/baseline-322/docs/INSTALL.md) and [recovery guide](https://github.com/SchulzCode/Y2Linux/blob/baseline-322/docs/RECOVERY-AND-UPDATES.md). Back up music, settings and the original firmware. Do not downgrade another baseline for this preview.

1. Obtain the [baseline 322 first-install ZIP](https://github.com/SchulzCode/Y2Linux/releases/tag/baseline-322) and the [official Linux ARM32 Soloist download](https://developer.spotify.com/personal/documentation/soloist/reference/downloads-and-updates). Keep both archives intact beside the extracted kit directory.
2. Run the commands below from the kit directory on Linux or WSL with Python 3.10+ and e2fsprogs. Use a regular account. The script builds files offline and never flashes a device.
3. Follow the tutorial for a **preserve-data upgrade** with SP Flash Tool v5.2032. Download Only, BOOTIMG and ANDROID only. Stop on any format request or unexpected partition. Never flash USRDATA for this upgrade. The original baseline preserve-data package is your rollback.
4. Use Settings → Spotify on your player. Each owner supplies their own [Soloist API key](https://developer.spotify.com/dashboard/soloist) and [Web API client ID](https://developer.spotify.com/dashboard). A Premium account is required. Use a trusted private network because the temporary setup page uses local HTTP. Never share tokens, keys or QR links. A client secret is unnecessary.
5. For automatic sign-in, upload the included `spotify-pages.zip` to a dedicated Cloudflare Pages project and register the production HTTPS root with a trailing slash. The optional manual redirect is `http://127.0.0.1:8989/login`. See [Spotify’s PKCE guide](https://developer.spotify.com/personal/documentation/web-api/concepts/authorization-code-pkce-flow).

```sh
sha256sum -c SHA256SUMS
python3 prepare.py ../Y2Linux-1.0.0-beta.9.3.69-first-install.zip ../soloist_release_arm32.tar.gz ../private-y2
(cd ../private-y2 && sha256sum -c SHA256SUMS)
```

The kit excludes proprietary downloads, credentials, radio firmware, system images and SSH keys. The builder removes the SSH server, its startup scripts and the root SSH link. Existing data remains on the player. Sign Out retains setup values. Revoke access and erase owner data before transferring a player. Upstream OTA updates can replace this fork. [Soloist builds expire after 90 days](https://developer.spotify.com/personal/documentation/soloist). Get an updated compatible kit if the official archive changes. Never post a generated private image or redistribute Soloist.

## Maintainers

The source patch applies to SchulzCode/Y2Reborn commit `db91c21b9bc976b7e03f406efdc2a9247e70a96f` (baseline-322). Apply with `git apply --check` then `git apply` on that exact checkout. Use the [Y2Linux build guide](https://github.com/SchulzCode/Y2Linux/blob/baseline-322/docs/BUILDING.md) for the platform. The developer cross-build helper assumes Rust 1.99.0 with armv7-unknown-linux-gnueabihf, GNU arm-linux-gnueabihf tools and a prepared target sysroot with lib, usr/lib, usr/lib/reborn and target pkg-config files in pkgconfig. It reuses the baseline image's media library. The kit for end users already contains the player and private PulseAudio compatibility library.

Before public distribution review the diff, component licenses and Spotify terms. Verify fresh setup with an independent owner and a clean baseline. Verify playback, wired and Bluetooth output, suspend, resume, offline use, expired sessions, SSH absence on USB and Wi-Fi, and recovery to the original images. Update artifact hashes on reviewed Soloist releases. Distribute only the public kit. Keep all developer folders, generated system images, keys and device diagnostics out of release assets.

## Updater CE offline ZIP

Follow the [community installation page](https://jpe230.github.io/Y2Reborn/#install).
Add `--ce-zip` to the prepare command above with a new output folder. Verify
SHA256SUMS, then inspect `Y2Reborn-322-private.zip` in Select Software → Browse Files
with the player disconnected. Uncheck Rockbox extras. CE flashing is unverified.
Stop before Install / Restore. Keep this archive private.
