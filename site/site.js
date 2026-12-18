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
  let touched = false;

  function swap(target, source, alt) {
    const next = new Image();
    next.onload = function () {
      target.classList.add('out');
      setTimeout(function () {
        target.src = source;
        target.alt = alt;
        target.classList.remove('out');
      }, 150);
    };
    next.src = source;
  }
  function show(step) {
    at = (at + step + screens.length) % screens.length;
    swap(image, 'img/' + screens[at][0] + '.png', screens[at][2]);
    caption.textContent = screens[at][1];
  }
  function turn(step) { touched = true; show(step); }

  player.querySelector('.w-prev').addEventListener('click', function () { turn(-1); });
  player.querySelector('.w-next').addEventListener('click', function () { turn(1); });
  player.querySelector('.w-ok').addEventListener('click', function () { turn(1); });
  player.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowLeft') turn(-1);
    if (event.key === 'ArrowRight') turn(1);
  });
  let last = 0;
  player.querySelector('.wheel').addEventListener('wheel', function (event) {
    event.preventDefault();
    const now = Date.now();
    if (now - last < 220) return;
    last = now;
    turn(event.deltaY > 0 ? 1 : -1);
  }, { passive: false });

  const still = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (!still) setInterval(function () { if (!touched && !document.hidden) show(1); }, 3800);

  // Skins: one picture, a chip for each.
  const skins = [
    ['classic', 'Classic'], ['video', 'Video'], ['colour', 'Colour'], ['mono', 'Mono'], ['nano-glass', 'Nano Glass'], ['walkman', 'Walkman'], ['terminal', 'Terminal'],
    ['winamp', 'Winamp'], ['paper', 'Paper'], ['big-type', 'Big Type'], ['cassette', 'Cassette'],
    ['neon', 'Neon Night'], ['zune', 'Zune'], ['bunny-bow', 'Bunny Bow'], ['luna-xp', 'Luna XP'],
    ['mini-blue', 'Mini Blue'], ['mini-gold', 'Mini Gold'], ['mini-green', 'Mini Green'],
    ['mini-pink', 'Mini Pink'], ['mini-silver', 'Mini Silver'], ['pixel-quest', 'Pixel Quest'],
    ['gilded-grove', 'Gilded Grove'],
  ];
  const skin = document.getElementById('skin');
  const chips = document.getElementById('chips');
  skins.forEach(function (entry, index) {
    const chip = document.createElement('button');
    chip.type = 'button';
    chip.textContent = entry[1];
    chip.setAttribute('aria-pressed', index === 0 ? 'true' : 'false');
    chip.addEventListener('click', function () {
      chips.querySelectorAll('button').forEach(function (other) { other.setAttribute('aria-pressed', 'false'); });
      chip.setAttribute('aria-pressed', 'true');
      swap(skin, 'img/skin-' + entry[0] + '.png', 'Now Playing in the ' + entry[1] + ' skin');
    });
    chips.appendChild(chip);
  });

  // Motion on scroll. Everything below is decoration: with reduced motion asked for, none of it runs.
  if (still) return;
  const ease = function (t) { return t * t * (3 - 2 * t); };
  const clamp = function (t) { return Math.max(0, Math.min(1, t)); };

  // Things come in as they are scrolled to; the members of a grid one after the other.
  const groups = ['.cards .card', '.tiles .tile', '.stats .stat', '.ways .way', '.open .pillar', '.shots figure',
    '.shots .code', '.faq details', '.chips', '.skin-stage'];
  groups.forEach(function (selector) {
    const seen = new Map();
    document.querySelectorAll(selector).forEach(function (node) {
      const count = seen.get(node.parentNode) || 0;
      seen.set(node.parentNode, count + 1);
      node.classList.add('reveal');
      node.style.setProperty('--delay', Math.min(count, 8) * 0.07 + 's');
    });
  });
  document.querySelectorAll('main h2, main .eyebrow, main .lead, .copy > p, .copy > ul, .copy > .actions, .plain, .hero .actions, .hero .note')
    .forEach(function (node) { node.classList.add('reveal'); });
  const watcher = new IntersectionObserver(function (entries) {
    entries.forEach(function (entry) {
      if (!entry.isIntersecting) return;
      entry.target.classList.add('in');
      watcher.unobserve(entry.target);
      if (entry.target.classList.contains('stat')) count(entry.target.querySelector('strong'));
    });
  }, { rootMargin: '0px 0px -8% 0px', threshold: 0.08 });
  document.querySelectorAll('.reveal').forEach(function (node) { watcher.observe(node); });

  // A number counts up to its value once.
  function count(node) {
    const text = node.textContent;
    const match = text.match(/\d+/);
    if (!match) return;
    const goal = Number(match[0]);
    const start = performance.now();
    (function step(now) {
      const t = clamp((now - start) / 1100);
      node.textContent = text.replace(/\d+/, String(Math.round(goal * (1 - Math.pow(1 - t, 3)))));
      if (t < 1) requestAnimationFrame(step);
    })(start);
  }

  // The wave draws itself as it comes up the window.
  const line = document.querySelector('.wave path');
  line.setAttribute('pathLength', '1');
  line.style.strokeDasharray = '1';
  const progress = document.getElementById('progress');
  const tour = document.getElementById('tour');
  const frames = Array.prototype.slice.call(tour.querySelectorAll('.tour-screen img'));
  const words = Array.prototype.slice.call(tour.querySelectorAll('.tour-words span'));
  const stage = tour.querySelector('.tour-screen');
  const hint = tour.querySelector('.tour-hint');
  const hero = document.getElementById('player');

  function frame() {
    waiting = false;
    const high = window.innerHeight;
    const page = document.documentElement;
    progress.style.transform = 'scaleX(' + clamp(window.scrollY / (page.scrollHeight - high)) + ')';

    const wave = line.ownerSVGElement.getBoundingClientRect();
    line.style.strokeDashoffset = String(1 - ease(clamp((high - wave.top) / (high * 0.6))));

    // The player in the hero leans back a little as it leaves.
    const gone = clamp(window.scrollY / high);
    hero.style.transform = 'translateY(' + gone * -40 + 'px) scale(' + (1 - gone * 0.06) + ')';

    // The tour: its screens and words follow the scroll position.
    const box = tour.getBoundingClientRect();
    const through = clamp(-box.top / (box.height - high));
    const place = through * (frames.length - 1);
    const arrive = ease(clamp((high - box.top) / high));
    const leave = ease(clamp((box.bottom - high * 0.35) / (high * 0.65)));
    frames.forEach(function (image, index) {
      image.style.opacity = String(index === 0 ? 1 : ease(clamp((place - (index - 1)) * 1.6 - 0.3)));
    });
    words.forEach(function (word, index) {
      const far = place - index;
      word.style.opacity = String(clamp(1 - Math.abs(far) * 2.4) * arrive);
      word.style.transform = 'translateY(' + (far * -60) + 'px) scale(' + (1 - Math.abs(far) * 0.08) + ')';
    });
    stage.style.transform = 'scale(' + (0.72 + 0.28 * arrive) * (0.9 + 0.1 * leave) + ')';
    stage.style.opacity = String(leave);
    hint.style.opacity = String(clamp(1 - through * 6) * arrive);
  }
  let waiting = false;
  function ask() {
    if (waiting) return;
    waiting = true;
    requestAnimationFrame(frame);
  }
  window.addEventListener('scroll', ask, { passive: true });
  window.addEventListener('resize', ask);
  frame();
})();
