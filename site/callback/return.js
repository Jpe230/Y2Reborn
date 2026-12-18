// Only the same browser tab can return to the player that started sign-in.
(() => {
  const heading = document.querySelector('h1')
  const hint = document.querySelector('#hint')
  const root = new URL('./', location.href).href
  const start = new URLSearchParams(location.hash.slice(1))
  const reply = new URLSearchParams(location.search)
  history.replaceState(null, '', root)
  if (!start.has('authorize') && !reply.has('state')) {
    document.querySelector('#address').textContent = root
    document.querySelector('#guide').hidden = false
    return
  }
  function go(url, title, message) {
    heading.textContent = title
    hint.textContent = message
    document.querySelector('i').className = 'busy'
    const link = document.querySelector('a:not(#guide)')
    link.href = url
    link.hidden = false
    link.textContent = 'Continue'
    location.replace(url)
  }
  const key = 'y2.signin'
  try {
    if (start.has('authorize')) {
      const auth = new URL(start.get('authorize'))
      const params = auth.searchParams
      const state = params.get('state')
      const player = new URL(start.get('player'))
      const ip = player.hostname
      if (auth.origin !== 'https://accounts.spotify.com' || auth.pathname !== '/authorize' ||
          params.get('redirect_uri') !== root || params.get('code_challenge_method') !== 'S256' ||
          !/^[\w-]{24}$/.test(state || '') ||
          player.protocol !== 'http:' || player.port !== '8989' || player.username || player.password ||
          !/^\/(?:[\w-]{24})\/$/.test(player.pathname) ||
          !/^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(ip) ||
          !/^\d+\.\d+\.\d+\.\d+$/.test(ip)) throw Error()
      sessionStorage.setItem(key, JSON.stringify({state, url: player.origin + player.pathname, time: Date.now()}))
      go(auth.href, 'Opening Spotify', 'Approve access in this tab to connect your library.')
      return
    }
    const session = JSON.parse(sessionStorage.getItem(key))
    if (!session || session.state !== reply.get('state') || Date.now() - session.time > 600000 ||
        !(reply.has('code') || reply.has('error'))) throw Error()
    sessionStorage.removeItem(key)
    go(session.url + '#' + reply.toString(), 'Returning to your Y2', 'Stay on the same Wi-Fi. Allow local network access if prompted.')
  } catch {
    heading.textContent = 'Scan again'
    hint.textContent = 'Open the QR code on your Y2 in a regular browser. Keep the same tab open through approval.'
  }
})()
