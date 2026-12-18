# Spotify phone setup

Follow the [phone wizard guide](https://jpe230.github.io/Y2Reborn/setup/).
The QR code opens a temporary HTTP page on your Y2. Use private Wi-Fi.
Install the original [Soloist Linux ARM32 archive](https://developer.spotify.com/personal/documentation/soloist/reference/downloads-and-updates)
and supply your personal Soloist key. Connect-only playback needs no Web API app.

## Optional library access

Register one exact redirect in your personal Spotify Web API app. The Y2 uses PKCE and only needs your Client ID.

- Default GitHub Pages address — `https://jpe230.github.io/Y2Reborn/callback/`
- Self-hosted — publish [the callback directory](../site/callback/) on a trusted HTTPS host. Use
  its directory URL ending in a slash in both the wizard and Spotify. Paths are case sensitive.
- Manual — register `http://127.0.0.1:8989/login`, expand Manual sign-in, approve in the new tab
  and paste the entire final address back into the player page, even if it cannot load.

Stay in the same tab for automatic return. The callback receives a temporary authorization code
and state. Hosting providers may log request URLs. No API keys or Spotify tokens are stored by
the project website. The browser keeps the return address and pairing state in session storage.
The player saves credentials locally. Never post QR codes, keys or authorization links.

To self-host with Cloudflare Pages Direct Upload, create the archive from the repository root.

    (cd site/callback && zip -X ../../spotify-pages.zip index.html return.js _headers)
