// The player in the hero: the wheel's buttons, a scroll over it and the arrow keys turn its screen.
(function () {
  const screens = [
    ['home-playing', 'Home', "Reborn's Home screen"],
    ['now-playing', 'Now Playing', 'Now Playing with the cover and the progress wave'],
    ['albums', 'Cover Flow', 'Albums as Cover Flow'],
    ['album', 'An album', 'An album page with its songs'],
    ['search-results', 'Search', 'Search results'],
    ['radio-playing', 'Internet radio', 'A radio station playing'],
    ['now-playing-book', 'An audiobook', 'An audiobook playing'],
    ['quick-menu', 'Quick menu', 'The quick menu'],
    ['settings', 'Settings', 'Settings'],
  ];
  const image = document.getElementById('screen');
  const caption = document.getElementById('caption');
  const player = document.getElementById('player');
  let at = 0;
  function turn(step) {
    at = (at + step + screens.length) % screens.length;
    const [file, title, alt] = screens[at];
    image.src = 'img/' + file + '.png';
    image.alt = alt;
    caption.textContent = title;
  }

  player.querySelector('.w-prev').addEventListener('click', function () { turn(-1); });
  player.querySelector('.w-next').addEventListener('click', function () { turn(1); });
  player.querySelector('.w-ok').addEventListener('click', function () { turn(1); });
  player.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowLeft') turn(-1);
    if (event.key === 'ArrowRight') turn(1);
  });
})();
