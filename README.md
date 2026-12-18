# Y2Reborn Spotify preview website

The [community site](https://jpe230.github.io/Y2Reborn/) uses the MIT-licensed
[upstream site](https://schulzcode.github.io/Y2Reborn/) from baseline 322.
Publish the contents of this directory from spotify-preview to the root of
gh-pages. Keep the callback directory at its registered path. It has no analytics or third-party scripts.

- Colours and type are the base skin's (`crates/reborn-ui/src/theme.rs`); the font is Open Sans, a Latin subset
  made with `pyftsubset` (`fonts/OpenSans-OFL.txt`).
- `img/` holds 480×360 pictures from `reborn-preview` (`tools/preview/render_previews.py`), `img/skin-*.png` is
  Now Playing (`14-now-playing`) rendered with `--skin skins/<name>`. `img/videos.png` and `img/film.png` are
  captures from a player. Render them again when the UI changes visibly.
- To look at it locally, open `index.html` in a browser.
- Motion (`site.js`, last part): things ease in when scrolled to, the tour pins a screen and changes it with
  the scroll position, numbers count up, the wave draws itself. No library. With "reduce motion" set in the
  system, or without scripts, the page is still and complete.
