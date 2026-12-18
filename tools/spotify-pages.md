# Phone sign-in for Y2Reborn

## One-time setup

1. Create a Cloudflare Pages project using [Direct Upload](https://developers.cloudflare.com/pages/get-started/direct-upload/). Upload the contents of the spotify-pages folder or its ZIP. Keep all four files at the root. No Functions, secrets, environment variables or build command are needed.
2. Visit the production address. Copy the address displayed by the page, including its trailing slash. Use the stable production domain, not a preview URL.
3. In [Spotify Developer Dashboard](https://developer.spotify.com/dashboard), create or open your personal Web API app. Under Settings add that exact address to Redirect URIs and save. Keep the original loopback entry if you want manual sign-in available.
4. On the Y2, open Settings → Spotify. Turn on streaming and select Sign In to Spotify or Reconnect Spotify. Scan with a phone on the same private Wi-Fi. Use your regular browser, allow local network access if prompted and keep the player awake.
5. Under Connection settings, enter that production address, your personal Web API client ID and your own Soloist API key. Never enter a client secret. Tap Continue with Spotify. Approve in the same browser tab. The Y2 remembers the address after success. Future sign-ins only need the QR scan and approval.

## Privacy and troubleshooting

Only use a dedicated site you control. Leave analytics and third-party scripts disabled. The HTTPS host receives a short-lived authorization code and random state in the callback query. Disable query logging where possible. The site sends the result back by top-level navigation to the player. A browser that blocks HTTP may ask before returning to the Y2. The player handles the PKCE verifier, token exchange and storage. Never upload your keys or the player's state directory.

The temporary player page uses HTTP. Use a trusted network without client isolation. Cancel or leave the sign-in screen to close it. It expires after ten minutes. If Spotify rejects the redirect, compare the complete URL against the registered entry. If the browser loses the session, scan again and stay in the same tab. The manual option uses the original loopback address.

To recreate the bundle from Y2Reborn, run the following command.

    (cd tools/spotify-pages && zip -X ../../spotify-pages.zip index.html guide.html return.js _headers)
