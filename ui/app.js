import { stream } from '/stream.js';

const $ = id => document.getElementById(id);
const params = new URLSearchParams(location.search);
let key = params.get('k') || localStorage.vjKey || '';
if (params.get('k') && !params.get('local')) localStorage.vjKey = key;
const isLocal = params.get('local') === '1' && location.hostname === '127.0.0.1';
const url = (path, query = '') => `${path}?k=${encodeURIComponent(key)}${query}`;
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const clamp = (v, a, b) => Math.min(b, Math.max(a, v));

const ICONS = {
  plus: '<path d="M12 5v14M5 12h14"/>', x: '<path d="M6 6l12 12M18 6L6 18"/>', play: '<path d="M8 5l11 7-11 7z" fill="currentColor"/>',
  pause: '<path d="M8 5v14M16 5v14" stroke-width="3"/>', mic: '<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0014 0M12 18v3"/>',
  gear: '<circle cx="12" cy="12" r="3.2"/><path d="M12 2.8v2.6M12 18.6v2.6M2.8 12h2.6M18.6 12h2.6M5.5 5.5l1.8 1.8M16.7 16.7l1.8 1.8M5.5 18.5l1.8-1.8M16.7 7.3l1.8-1.8"/>',
  screen: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M9 20h6M12 16v4"/>', tablet: '<rect x="5" y="3" width="14" height="18" rx="2.5"/><path d="M11 18h2"/>',
  eye: '<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="2.8"/>',
  up: '<path d="M6 15l6-6 6 6"/>', down: '<path d="M6 9l6 6 6-6"/>', lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 018 0v3"/>',
  film: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M8 5v14M16 5v14M3 12h18"/>', wave: '<path d="M3 12h2l2-6 4 13 4-15 3 8h3"/>',
  mix: '<path d="M3 7h6l6 10h6M3 17h6l1.5-2.5M13.5 9.5L15 7h6"/>', sliders: '<path d="M5 4v7M5 15v5M12 4v3M12 11v9M19 4v10M19 18v2M2.5 13h5M9.5 9h5M16.5 16h5"/>',
  full: '<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>', trash: '<path d="M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13"/>', upload: '<path d="M12 16V4M7 9l5-5 5 5M4 20h16"/>', camera: '<rect x="3" y="7" width="13" height="11" rx="2"/><path d="M16 11l5-3v9l-5-3"/>',
};
const icon = n => `<svg viewBox="0 0 24 24" aria-hidden="true">${ICONS[n]}</svg>`;
const setIcon = (el, n, text = '') => paint(el, icon(n) + text);

const LOOKS = { none: 'Original', cinema: 'Cinema', vivid: 'Neon Pop', mono: 'Monochrom', noir: 'Noir', dream: 'Dream', warm: 'Warm Film', cool: 'Arctic', invert: 'Invert' };
const VIZ = { off: 'Aus', bars: 'Neon Bars', mirror: 'Mirror', wave: 'Waveform', scope: 'Oszilloskop', circle: 'Orbit', radial: 'Radial', spectrum: 'Spektrum', pulse: 'Pulse Glow' };
const GENS = { plasma: 'Plasma', tunnel: 'Tunnel', bars: 'Beat Bars', rings: 'Rings', noise: 'Noise', kaleido: 'Kaleido', gradient: 'Gradient', strobe: 'Strobe', checker: 'Checker' };
const PALETTES = { rainbow: 'Rainbow', fire: 'Fire', ocean: 'Ocean', neon: 'Neon', forest: 'Forest' };
const BLENDS = { normal: 'Normal', add: 'Addieren', screen: 'Aufhellen', multiply: 'Multiplizieren', overlay: 'Overlay', difference: 'Differenz', lighten: 'Hellere', darken: 'Dunklere', subtract: 'Abziehen' };
const ACTIONS = { transition: 'Take / Übergang', strobe: 'Strobe an/aus', playPause: 'Clip abspielen / pausieren', nextScene: 'Nächste Szene', previousScene: 'Vorherige Szene' };
for (let i = 1; i <= 8; i++) ACTIONS[`scene${i}`] = `Szene ${i}`;
const FADERS = { crossfade: 'Crossfader', transitionProgress: 'Übergang (T-Bar)', strobeRate: 'Strobe Tempo', strobeIntensity: 'Strobe Stärke' };

let S = null, page = 'clip', palette = 'rainbow', armed = false, keyLearn = null, lanUrl = 0, released = 0, stale = false;
/** Finger/Maustasten, die gerade auf einem Element liegen. */
const pressed = new Map(), held = el => [...pressed.values()].includes(el);

// ---------- Verbindung ----------

let ws;
const queue = new Map();
/** Sendet sofort bzw. bei gleichem `slot` höchstens einmal pro Bild (Regler, Ziehen). */
function send(cmd, slot) {
  if (!slot) { if (ws?.readyState === 1) ws.send(JSON.stringify(cmd)); return; }
  if (!queue.size) requestAnimationFrame(() => { for (const c of queue.values()) send(c); queue.clear(); });
  queue.set(slot, cmd);
}
/** Eigene, noch nicht bestätigte Änderungen kurz festhalten, damit ein älteres Echo nichts zurückspringen lässt. */
const mine = new Map();
let latest;
function apply() {
  S = JSON.parse(latest);
  for (const [bind, { v }] of mine) { const { obj, k } = field(bind); if (obj) obj[k] = v; }
  render();
}
function connect() {
  ws = new WebSocket(`ws://${location.host}/ws?k=${encodeURIComponent(key)}`);
  ws.onmessage = e => {
    const m = JSON.parse(e.data);
    if (m.t === 'state') { latest = e.data; $('gate').hidden = true; apply(); }
    else if (m.t === 'tick') S && tick(m);
    else toast(m.text, m.error);
  };
  ws.onclose = async () => {
    $('gate').hidden = false;
    const status = await fetch(url('/thumb/-')).then(r => r.status, () => 0);
    $('gateForm').hidden = status !== 401;
    $('gateTitle').textContent = status === 401 ? 'Zugangscode' : 'Verbindung getrennt';
    $('gateText').textContent = status === 401 ? 'Steht in VJ Studio unter „Geräte“.' : 'VJ Studio läuft nicht oder die Freigabe ist aus. Neuer Versuch …';
    if (status !== 401) setTimeout(connect, 1000);
  };
}
$('gate').querySelector('form').onsubmit = e => { e.preventDefault(); key = localStorage.vjKey = $('code').value.trim().toLowerCase(); connect(); };

function toast(text, error) {
  if (!text) return;
  const el = document.createElement('div');
  el.className = 'toast' + (error ? ' error' : '');
  el.textContent = text;
  $('toasts').append(el);
  setTimeout(() => el.remove(), error ? 7000 : 3500);
}

// ---------- Felder an den Zustand binden: data-bind="ziel:id.feld" ----------

function field(bind) {
  const [, on, id = '', k] = bind.match(/^(\w+)(?::(\w+))?\.(\w+)$/);
  const obj = on === 'layer' ? S.scene.layers.find(l => l.id === id) : on === 'clip' ? S.scene.clips.find(c => c.id === id)
    : on === 'scene' ? S.scene : on === 'viz' || on === 'chroma' ? S.scene[on] : S[on];
  return { on, id, k, obj };
}
function change(bind, v) {
  const { on, id, k, obj } = field(bind);
  if (!obj) return;
  obj[k] = v;
  clearTimeout(mine.get(bind)?.timer);
  mine.set(bind, { v, timer: setTimeout(() => { mine.delete(bind); apply(); }, 500) });
  send({ t: 'set', on, id, k, v }, bind);
}
function fill(el) {
  if (el.type !== 'range') return;
  const p = x => (x - el.min) / (el.max - el.min) * 100;
  const c = el.dataset.center ? p(el.dataset.center) : 0;
  el.style.setProperty('--a', Math.min(c, p(el.value)) + '%');
  el.style.setProperty('--b', Math.max(c, p(el.value)) + '%');
}
function syncFields() {
  for (const el of document.querySelectorAll('[data-bind]')) {
    if (held(el) || (el === document.activeElement && el.tagName === 'SELECT')) continue;
    const { obj, k } = field(el.dataset.bind);
    if (!obj) continue;
    if (el.type === 'checkbox') el.checked = obj[k]; else el.value = obj[k] ?? '';
    fill(el);
  }
}
document.addEventListener('input', e => {
  const el = e.target;
  fill(el);
  if (!el.dataset.bind) return;
  const v = el.type === 'checkbox' ? el.checked : el.type === 'range' || 'num' in el.dataset ? Number(el.value) : 'nullable' in el.dataset && !el.value ? null : el.value;
  change(el.dataset.bind, v);
});
document.addEventListener('change', e => { if (e.target.tagName === 'SELECT') e.target.blur(); });
document.addEventListener('pointerdown', e => pressed.set(e.pointerId, e.target), true);
for (const ev of ['pointerup', 'pointercancel', 'pointermove']) document.addEventListener(ev, e => {
  // Offene Auswahllisten verschlucken das Loslassen; danach bewegt sich die Maus ohne Taste.
  if (ev === 'pointermove' && (e.buttons || !pressed.has(e.pointerId))) return;
  if (pressed.get(e.pointerId) === $('tbar')) released = Date.now();
  // Erst nach dem zugehörigen click neu zeichnen.
  setTimeout(() => { pressed.delete(e.pointerId); catchUp(); });
}, true);
const catchUp = () => { if (stale && S) { stale = false; render(); } };
document.addEventListener('focusout', () => setTimeout(catchUp));
document.addEventListener('dblclick', e => {
  const el = e.target;
  if (el.dataset.center) { el.value = el.dataset.center; el.dispatchEvent(new Event('input', { bubbles: true })); }
});

// ---------- Darstellung ----------

const painted = new WeakMap();
function paint(el, html) {
  if (painted.get(el) === html) return;
  // Unter einem Finger nichts austauschen: das bräche Ziehen und Klicks ab.
  const open = matchMedia('(pointer:coarse)').matches && document.activeElement.tagName === 'SELECT' ? [document.activeElement] : [];
  if ([...pressed.values(), ...open].some(t => t !== el && el.contains(t))) { stale = true; return; }
  painted.set(el, html);
  el.innerHTML = html;
}
const options = map => Object.entries(map).map(([v, t]) => `<option value="${esc(v)}">${esc(t)}</option>`).join('');
const clip = id => S.scene.clips.find(c => c.id === id);
const selected = () => clip(S.selected);
const slotClip = (layer, column) => S.scene.clips.find(c => c.layer === layer && c.column === column);
const isActive = c => S.scene.layers.some(l => l.id === c.layer && l.column === c.column);
const thumb = c => S.info[c.id]?.thumb ? ` style="background-image:url('${url(`/thumb/${c.id}`, `&v=${S.info[c.id].thumb}`)}')"` : '';
const kindIcon = c => ({ video: 'film', image: 'full', camera: 'camera', generator: 'wave' })[c.kind];
const layerName = i => `Ebene ${i + 1}`;

function render() {
  const { scene, info } = S, sel = selected();
  document.body.classList.toggle('changed', S.changed);
  $('mic').classList.toggle('on', S.mic);
  $('mic').setAttribute('aria-pressed', S.mic);
  setIcon($('openOutputs'), 'screen', `<span>Ausgabe</span>${S.outputs.length ? `<b class="badge live">${S.outputs.length}</b>` : ''}`);
  setIcon($('openLan'), 'tablet', `<span>Geräte</span>${S.lan.on ? '<b class="badge on">an</b>' : ''}`);
  setIcon($('playPause'), sel && S.paused.includes(sel.id) ? 'play' : 'pause');
  $('previewName').textContent = sel ? sel.name : 'Clip antippen zum Starten';
  $('programName').textContent = [...new Set(S.program)].map(id => clip(id)?.name).filter(Boolean).join(' + ') || 'Schwarz';
  $('takeState').textContent = S.changed ? 'Vorschau → Live' : 'Ist live';

  $('count').textContent = scene.clips.length;
  paint($('media'), scene.clips.map(c => `<div class="item${c.id === S.selected ? ' selected' : ''}" data-drag="${c.id}" data-select="${c.id}" role="button" tabindex="0">
    <span class="thumb"${thumb(c)}>${info[c.id]?.error ? '!' : info[c.id]?.thumb ? '' : icon(kindIcon(c))}</span>
    <span class="text"><b>${esc(c.name)}</b><small${info[c.id]?.error ? ' class="bad"' : ''}>${esc(describe(c))}</small></span>
    <button class="icon small" data-cmd='{"t":"removeClip","id":"${c.id}"}' title="${esc(c.name)} entfernen">${icon('x')}</button></div>`).join('')
    || `<p class="empty">Noch nichts da. Importiere Videos und Bilder${isLocal ? ' oder zieh sie ins Fenster' : ''}.</p>`);

  const cams = S.devices.cameras;
  $('cameraTitle').hidden = !cams.length;
  paint($('cameras'), cams.map(([id, name], i) => `<button class="ghost wide" data-camera="${i}">${icon('camera')}${esc(name)}</button>`).join(''));

  renderGrid();
  renderClipPage(sel);
  paint($('scenes'), Array.from({ length: 8 }, (_, i) => i + 1).map(n =>
    `<button data-scene="${n}" class="${S.scenes.includes(n) ? 'filled' : ''}" title="Szene ${n}${S.scenes.includes(n) ? ' abrufen' : ' ist leer'}">${n}</button>`).join(''));
  for (const [id, map, value] of [['looks', LOOKS, scene.filter], ['vizzes', VIZ, scene.viz.style]])
    paint($(id), Object.entries(map).map(([v, t]) => `<button data-chip="${id === 'looks' ? 'scene.filter' : 'viz.style'}" data-value="${v}" role="radio" aria-checked="${v === value}" class="${id} ${v}"><i></i>${t}</button>`).join(''));
  paint($('palettes'), Object.entries(PALETTES).map(([v, t]) => `<button data-palette="${v}" class="pal ${v}" role="radio" aria-checked="${v === palette}" title="${t}"></button>`).join(''));
  paint($('generators'), Object.entries(GENS).map(([v, t]) => `<button data-gen="${v}" class="gen ${palette}"><i class="g-${v}"></i>${t}</button>`).join(''));

  const device = (first, list, current) => options({ '': first, ...Object.fromEntries([...list, ...(current ? [current] : [])].map(n => [n, n])) });
  paint($('micDevice'), device('Standardgerät', S.devices.mics, S.settings.micDevice));
  paint($('midiPort'), device('Alle Eingänge', S.devices.midi, S.settings.midiPort));
  $('micSwitch').checked = S.mic; $('linkSwitch').checked = S.link; $('midiSwitch').checked = S.midi; $('lanSwitch').checked = S.lan.on;
  if (!S.link) $('linkState').textContent = 'Synchronisiert das Tempo mit Geräten im Netzwerk.';

  renderOutputs(); renderLan(); renderMaps(); drawGizmo(); syncFields();
}

function describe(c) {
  const i = S.info[c.id] || {};
  if (i.error) return i.error;
  if (c.kind === 'generator') return `Generator · ${PALETTES[c.palette]}`;
  const size = i.w ? `${i.w}×${i.h}` : 'lädt …';
  return c.kind === 'video' && i.duration ? `${size} · ${Math.floor(i.duration / 60)}:${String(Math.floor(i.duration % 60)).padStart(2, '0')}` : c.kind === 'camera' ? `Kamera · ${size}` : size;
}

function renderGrid() {
  const cols = Math.max(S.columns, ...S.scene.clips.map(c => c.column + 1)), columns = [...Array(cols).keys()];
  $('grid').style.setProperty('--cols', cols);
  const head = `<div class="corner"></div>${columns.map(c => `<button class="col" data-cmd='{"t":"launchColumn","column":${c}}' title="Spalte ${c + 1} starten">${icon('play')}${c + 1}</button>`).join('')}`;
  const rows = S.scene.layers.map((l, i) => {
    const empty = !S.scene.clips.some(c => c.layer === l.id);
    const toggle = (k, text, title) => `<button class="mini${l[k] ? ' on' : ''}" data-toggle="layer:${l.id}.${k}" aria-pressed="${l[k]}" title="${title}">${text}</button>`;
    return `<div class="layer${l.visible ? '' : ' off'}"><div class="line">${toggle('visible', icon('eye'), 'Sichtbar')}<b>${layerName(i)}</b>
      <button class="mini" data-cmd='{"t":"moveLayer","id":"${l.id}","delta":-1}' title="Ebene nach oben">${icon('up')}</button><button class="mini" data-cmd='{"t":"moveLayer","id":"${l.id}","delta":1}' title="Ebene nach unten">${icon('down')}</button>
      ${empty ? `<button class="mini" data-cmd='{"t":"removeLayer","id":"${l.id}"}' title="Leere Ebene entfernen">${icon('x')}</button>` : ''}</div>
      <div class="line"><input type="range" min="0" max="1" step="0.01" data-bind="layer:${l.id}.opacity" aria-label="Deckkraft ${layerName(i)}"></div>
      <div class="line">${toggle('solo', 'S', 'Solo: nur diese Ebene zeigen')}${toggle('audioReactive', icon('wave'), 'Deckkraft folgt dem Ton')}<button class="mini deckbtn ${l.deck}" data-deck="${l.id}" title="Crossfader-Seite">${l.deck.toUpperCase()}</button>
      <select data-bind="layer:${l.id}.blend" aria-label="Mischmodus ${layerName(i)}">${options(BLENDS)}</select></div></div>${columns.map(c => slot(l, c)).join('')}`;
  }).join('');
  paint($('grid'), head + rows + `<div class="newlayer" data-drop="new">${S.scene.layers.length ? 'Clip hierher ziehen für eine neue Ebene' : 'Importiere Medien oder füge links einen Generator hinzu – hier entsteht dein Mix.'}</div>`);
}
function slot(l, column) {
  const c = slotClip(l.id, column), at = `data-drop="${l.id}" data-column="${column}"`;
  if (!c) return `<button class="slot empty" ${at} data-place="${l.id}" title="Ausgewählten Clip hier ablegen">${icon('plus')}</button>`;
  const cls = [l.column === column && 'active', S.program.includes(c.id) && 'live', c.id === S.selected && 'selected', S.info[c.id]?.error && 'broken'].filter(Boolean).join(' ');
  return `<button class="slot ${cls}" ${at} data-drag="${c.id}" data-launch="${l.id}" title="${esc(c.name)} – ${esc(describe(c))}"${thumb(c)}><span class="name">${c.locked ? icon('lock') : ''}${esc(c.name)}</span><i class="pos" data-pos="${c.id}"></i></button>`;
}

function renderClipPage(c) {
  if (!c) return paint($('pageClip'), '<p class="empty">Wähle einen Clip, um ihn einzustellen.</p>');
  const b = `clip:${c.id}`, seq = [0.25, 0.5, 1, 2, 4, 8, 16, 32];
  paint($('pageClip'), `<div class="cliphead"><span class="thumb big"${thumb(c)}>${S.info[c.id]?.thumb ? '' : icon(kindIcon(c))}</span><div><b class="ellipsis">${esc(c.name)}</b><small${S.info[c.id]?.error ? ' class="bad"' : ''}>${esc(describe(c))}</small></div></div>
    <label>Look<select data-bind="${b}.filter" data-nullable>${options({ '': 'Wie alles andere', ...LOOKS })}</select></label>
    ${c.kind === 'generator' ? `<label>Farben<select data-bind="${b}.palette">${options(PALETTES)}</select></label>` : ''}
    ${c.kind === 'video' ? `<label>Beat-Sync<select data-bind="${b}.syncBeats" data-num><option value="0">Originaltempo</option>${seq.map(n => `<option value="${n}">Länge = ${String(n).replace('.', ',')} Beat${n > 1 ? 's' : ''}</option>`).join('')}</select></label>
    <label>Am Ende<select data-bind="${b}.playMode">${options({ loop: 'Wiederholen', onceClear: 'Ausblenden', onceHold: 'Letztes Bild halten' })}</select></label>
    <label>Autopilot<select data-bind="${b}.autopilot">${options({ off: 'Aus', next: 'Nächster Clip der Ebene', previous: 'Vorheriger Clip', random: 'Zufälliger Clip' })}</select></label>` : ''}
    <label>Größe<input type="range" id="clipSize" min="0.1" max="2" step="0.01" data-center="1"></label>
    <div class="pair"><button class="ghost" data-fit="full">${icon('full')}Bildfüllend</button><button class="ghost" data-fit="center">Zentrieren</button></div>
    <div class="pair"><button class="ghost${c.locked ? ' on' : ''}" data-toggle="${b}.locked" aria-pressed="${c.locked}">${icon('lock')}${c.locked ? 'Fixiert' : 'Fixieren'}</button><button class="ghost danger" data-cmd='{"t":"removeClip","id":"${c.id}"}'>${icon('trash')}Entfernen</button></div>`);
  const size = $('clipSize');
  if (!held(size)) { size.value = c.rect.w; fill(size); }
  size.oninput = () => { const s = size.value / c.rect.w, r = clip(c.id).rect; scaleRect(b, r, s); };
}
function scaleRect(bind, r, s) {
  const w = clamp(r.w * s, 0.05, 4), h = clamp(r.h * s, 0.05, 4);
  change(`${bind}.rect`, { x: r.x + (r.w - w) / 2, y: r.y + (r.h - h) / 2, w, h });
  drawGizmo();
}

function renderOutputs() {
  const m = S.monitors, x0 = Math.min(...m.map(a => a.x)), y0 = Math.min(...m.map(a => a.y));
  const w = Math.max(...m.map(a => a.x + a.w)) - x0, h = Math.max(...m.map(a => a.y + a.h)) - y0;
  $('monitorMap').style.aspectRatio = m.length ? `${w}/${h}` : '';
  $('monitorMap').style.maxWidth = `min(100%, ${m.length ? 300 * w / h : 300}px)`;
  paint($('monitorMap'), m.map((a, i) => {
    const on = S.outputs.includes(a.id), pct = (v, of) => (v / of * 100).toFixed(3) + '%';
    return `<button data-monitor="${i}" class="${on ? 'on' : ''}" aria-pressed="${on}" style="left:${pct(a.x - x0, w)};top:${pct(a.y - y0, h)};width:${pct(a.w, w)};height:${pct(a.h, h)}"><span><b>${i + 1}</b><small>${a.w}×${a.h}${a.hz ? ` · ${a.hz} Hz` : ''}</small><small>${on ? 'Live-Ausgabe läuft' : a.primary ? 'Hauptbildschirm' : 'Hier ausgeben'}</small></span></button>`;
  }).join('') || '<p class="empty">Keine Bildschirme gefunden.</p>');
  const out = S.lan.on && S.lan.urls.length ? S.lan.urls[lanUrl % S.lan.urls.length].replace('/?', '/output?') : '';
  paint($('remoteOut'), out ? `<p class="muted">Diese Adresse im Browser des anderen Geräts öffnen und ins Bild tippen – dann läuft das Live-Bild dort im Vollbild.</p>${share(out)}`
    : `<p class="muted">Dafür zuerst die Netzwerkfreigabe einschalten.</p><button class="ghost" data-open="lan">${icon('tablet')}Freigabe öffnen</button>`);
}
const share = link => `<div class="share"><img src="${url('/qr', `&text=${encodeURIComponent(link)}`)}" alt="QR-Code zur Adresse" width="170" height="170"><div><code>${esc(link)}</code><button class="ghost" data-copy="${esc(link)}">Adresse kopieren</button></div></div>`;
function renderLan() {
  const { on, urls } = S.lan;
  paint($('lanInfo'), !on ? '' : !urls.length ? '<p class="bad">Dieser PC ist mit keinem Netzwerk verbunden.</p>'
    : `<p class="muted">Mit der iPad-Kamera scannen oder die Adresse im Browser eintippen:</p>${share(urls[lanUrl % urls.length])}
      ${urls.length > 1 ? `<button class="ghost" data-nexturl>Klappt nicht? Andere Netzwerkadresse (${lanUrl % urls.length + 1}/${urls.length})</button>` : ''}
      <p class="muted">Fragt Windows nach der Firewall, „Private Netzwerke“ zulassen. Wer den Code hat, kann alles steuern.</p>`);
}

function renderMaps() {
  $('about').textContent = `VJ Studio ${S.version} · ${S.gpu}`;
  const keyName = c => c ? c.replace(/Key|Digit/g, '').replace('Numpad', 'Num ').replaceAll('+', ' + ') : '–';
  paint($('keys'), Object.entries(ACTIONS).map(([id, t]) => row(t, `data-key="${id}"`, keyLearn === id ? 'Taste drücken …' : keyName(S.settings.keybinds[id]), keyLearn === id, S.settings.keybinds[id] && `data-keyclear="${id}"`)).join(''));
  const midi = (id, t) => { const m = S.settings.midi[id]; return row(t, `data-learn="${id}"`, S.learn === id ? 'Regler bewegen …' : m ? `${m.cc ? 'CC' : 'Note'} ${m.number} · K${m.channel}` : '–', S.learn === id, m && `data-cmd='{"t":"midiClear","id":"${id}"}'`); };
  paint($('midiMaps'), `<h3>Fader</h3>${Object.entries(FADERS).map(a => midi(...a)).join('')}<h3>Tasten</h3>${Object.entries(ACTIONS).map(a => midi(...a)).join('')}`);
}
const row = (text, attr, value, on, clear) => `<div class="map"><span>${text}</span><button class="ghost${on ? ' on' : ''}" ${attr}>${esc(value)}</button>${clear ? `<button class="icon small" ${clear} title="Zuordnung löschen">${icon('x')}</button>` : '<i></i>'}</div>`;

let lastBeat = -1;
function tick(m) {
  $('level').style.transform = `scaleX(${m.level})`;
  $('bpm').textContent = m.bpm ? m.bpm.toFixed(m.bpm % 1 && S.link ? 1 : 0) : '–';
  $('bpmState').textContent = S.link ? `LINK · ${m.peers}` : S.mic ? (m.bpm ? (m.locked ? 'BEAT LOCK' : 'SYNC …') : 'SUCHE …') : m.bpm ? 'TAP BPM' : 'TAP';
  const beat = m.bpm ? ((Math.floor(m.beat) % 4) + 4) % 4 : -1;
  if (beat !== lastBeat) { lastBeat = beat; [...$('beats').children].forEach((el, i) => el.classList.toggle('on', i === beat)); }
  if (S.link) $('linkState').textContent = `Verbunden · ${m.peers} weitere(s) Gerät(e) · ${m.bpm.toFixed(1)} BPM`;
  document.body.classList.toggle('fading', m.animating);
  const bar = $('tbar');
  if (!held(bar) && Date.now() - released > 200) bar.value = m.tbar;
  fill(bar);
  for (const el of document.querySelectorAll('[data-pos]')) el.style.transform = `scaleX(${m.pos[el.dataset.pos] ?? 0})`;
  $('about').title = `${m.fps.toFixed(0)} Bilder/s`;
}

// ---------- Klicks ----------

document.addEventListener('click', e => {
  if (dragged) { dragged = false; return; }
  const el = e.target.closest('[data-cmd],[data-toggle],[data-deck],[data-chip],[data-launch],[data-place],[data-select],[data-scene],[data-gen],[data-palette],[data-camera],[data-monitor],[data-fit],[data-page],[data-tab],[data-open],[data-close],[data-copy],[data-nexturl],[data-key],[data-keyclear],[data-learn]');
  if (!el || el === document.body || !S) return;
  const d = el.dataset;
  if (d.cmd) send(JSON.parse(d.cmd));
  else if (d.toggle) { const { obj, k } = field(d.toggle); change(d.toggle, !obj[k]); render(); }
  else if (d.deck) { const l = S.scene.layers.find(x => x.id === d.deck); change(`layer:${l.id}.deck`, l.deck === 'a' ? 'b' : 'a'); render(); }
  else if (d.chip) { change(d.chip, d.value); render(); }
  else if (d.launch) send({ t: 'launch', layer: d.launch, column: +d.column });
  else if (d.place) S.selected ? send({ t: 'place', clip: S.selected, layer: d.place, column: +d.column }) : toast('Erst links einen Clip auswählen.', true);
  else if (d.select) send({ t: 'select', id: d.select });
  else if (d.scene) { const slot = +d.scene; if (armed) { send({ t: 'saveScene', slot }); arm(false); } else S.scenes.includes(slot) ? send({ t: 'recallScene', slot }) : toast('Leerer Platz. Erst „Speichern“, dann die Nummer antippen.'); }
  else if (d.gen) send({ t: 'addGenerator', generator: d.gen, palette });
  else if (d.palette) { palette = d.palette; render(); }
  else if (d.camera) { const [id, name] = S.devices.cameras[d.camera]; send({ t: 'addCamera', id, name }); }
  else if (d.monitor) { const id = S.monitors[d.monitor].id; send({ t: S.outputs.includes(id) ? 'closeOutput' : 'openOutput', monitor: id }); }
  else if (d.fit) { const c = selected(), r = c.rect; change(`clip:${c.id}.rect`, d.fit === 'full' ? { x: 0, y: 0, w: 1, h: 1 } : { ...r, x: (1 - r.w) / 2, y: (1 - r.h) / 2 }); render(); }
  else if (d.page) showPage(d.page);
  else if (d.tab) { document.body.dataset.tab = d.tab; drawGizmo(); }
  else if (d.open) { el.closest('dialog')?.close(); $(d.open).showModal(); }
  else if ('close' in d) el.closest('dialog').close();
  else if (d.copy) copy(d.copy);
  else if ('nexturl' in d) { lanUrl++; render(); }
  else if (d.key) { keyLearn = d.key; renderMaps(); }
  else if (d.keyclear) { const k = { ...S.settings.keybinds }; delete k[d.keyclear]; change('settings.keybinds', k); renderMaps(); }
  else if (d.learn) send({ t: 'midiLearn', id: S.learn === d.learn ? null : d.learn });
});
function showPage(p) {
  page = p;
  for (const b of $('tabs').children) b.setAttribute('aria-selected', b.dataset.page === p);
  for (const [id, n] of [['pageClip', 'clip'], ['pageLook', 'look'], ['pageAudio', 'audio']]) $(id).hidden = n !== p;
}
function arm(on) { armed = on; $('arm').setAttribute('aria-pressed', on); $('arm').classList.toggle('on', on); $('scenes').classList.toggle('armed', on); }
async function copy(text) {
  // Über HTTP im Netzwerk gibt es keine Clipboard-API.
  if (navigator.clipboard) await navigator.clipboard.writeText(text).catch(() => {});
  else { const t = document.createElement('textarea'); t.value = text; (document.querySelector('dialog[open]') || document.body).append(t); t.select(); document.execCommand('copy'); t.remove(); }
  toast('Adresse kopiert.');
}
$('take').onclick = () => send({ t: 'take' });
$('tbar').oninput = e => send({ t: 'scrub', v: +e.target.value }, 'tbar');
$('tap').onpointerdown = () => send({ t: 'tap' });
$('tap').onkeydown = e => { if (e.key === 'Enter') send({ t: 'tap' }); };
$('mic').onclick = () => send({ t: 'mic', on: !S.mic });
$('playPause').onclick = () => send({ t: 'playPause', id: S.selected });
$('arm').onclick = () => arm(!armed);
for (const [id, t] of [['micSwitch', 'mic'], ['linkSwitch', 'link'], ['midiSwitch', 'midi'], ['lanSwitch', 'lan']]) $(id).onchange = e => send({ t, on: e.target.checked });
const openOutputs = () => $('outputs').showModal();
$('openOutputs').onclick = $('programFull').onclick = openOutputs;
$('programScreen').oncontextmenu = e => { e.preventDefault(); openOutputs(); };
$('openLan').onclick = () => $('lan').showModal();
$('openSettings').onclick = () => { send({ t: 'refreshDevices' }); $('settings').showModal(); };
for (const d of document.querySelectorAll('dialog')) d.addEventListener('click', e => { if (e.target === d) d.close(); });
$('settings').addEventListener('close', () => { keyLearn = null; if (S?.learn) send({ t: 'midiLearn', id: null }); });
document.addEventListener('contextmenu', e => { const s = e.target.closest('[data-launch]'); if (s) { e.preventDefault(); send({ t: 'select', id: s.dataset.drag }); } });

document.addEventListener('keydown', e => {
  if (!S) return;
  const combo = [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Meta', e.code].filter(Boolean).join('+');
  if (keyLearn) {
    if (/^(Control|Alt|Shift|Meta)/.test(e.code)) return;
    e.preventDefault();
    if (e.code !== 'Escape') change('settings.keybinds', { ...S.settings.keybinds, [keyLearn]: combo });
    keyLearn = null;
    return renderMaps();
  }
  if (document.querySelector('dialog[open]') || /^(SELECT|TEXTAREA)$/.test(e.target.tagName) || (e.target.tagName === 'INPUT' && e.target.type !== 'range' && e.target.type !== 'checkbox')) return;
  const action = Object.keys(S.settings.keybinds).find(id => S.settings.keybinds[id] === combo);
  if (action) { e.preventDefault(); if (!e.repeat) send({ t: 'action', id: action }); return; }
  if (e.ctrlKey || e.altKey || e.metaKey || e.repeat) return;
  if (/^[1-9]$/.test(e.key)) send({ t: 'launchColumn', column: e.key - 1 });
  else if (e.code === 'Space' && !e.target.closest('button,[role=button]')) { e.preventDefault(); send({ t: 'playPause', id: null }); }
  else if (e.key === 'Enter' && e.target.dataset.select) e.target.click();
});

// ---------- Clips ziehen (Maus sofort, Touch nach kurzem Halten) ----------

let drag = null, dragged = false;
document.addEventListener('pointerdown', e => {
  dragged = false;
  const src = e.target.closest('[data-drag]');
  if (!src || e.button || e.target.closest('.item .icon')) return;
  drag = { id: src.dataset.drag, x: e.clientX, y: e.clientY, pointer: e.pointerId, item: src.classList.contains('item') };
  if (e.pointerType !== 'mouse') drag.timer = setTimeout(startDrag, 260);
});
function startDrag() {
  const c = clip(drag.id);
  if (!c) return void (drag = null);
  if (c.locked) { toast(`${c.name} ist fixiert.`, true); return void (drag = null); }
  drag.ghost = Object.assign(document.createElement('div'), { className: 'ghostclip', textContent: c.name });
  if (S.info[c.id]?.thumb) drag.ghost.style.backgroundImage = `url('${url(`/thumb/${c.id}`)}')`;
  document.body.append(drag.ghost);
  document.body.classList.add('dragging');
  if (matchMedia('(max-width:1000px)').matches) document.body.dataset.tab = 'mix';
  moveGhost(drag.x, drag.y);
}
const dropAt = (x, y) => document.elementFromPoint(x, y)?.closest('[data-drop]');
function moveGhost(x, y) {
  drag.ghost.style.transform = `translate(${x}px,${y}px)`;
  document.querySelector('.over')?.classList.remove('over');
  dropAt(x, y)?.classList.add('over');
}
document.addEventListener('pointermove', e => {
  if (!drag || e.pointerId !== drag.pointer) return;
  const far = Math.hypot(e.clientX - drag.x, e.clientY - drag.y) > 8;
  if (!drag.ghost) { if (!far) return; if (e.pointerType !== 'mouse') return clearTimeout(drag.timer); startDrag(); }
  if (drag?.ghost) moveGhost(e.clientX, e.clientY);
});
document.addEventListener('touchmove', e => { if (drag?.ghost) e.preventDefault(); }, { passive: false });
function endDrag(e) {
  if (!drag || e.pointerId !== drag.pointer) return;
  clearTimeout(drag.timer);
  const { id, ghost, item, x, y } = drag;
  drag = null;
  if (ghost) {
    ghost.remove();
    document.body.classList.remove('dragging');
    document.querySelector('.over')?.classList.remove('over');
    const to = e.type === 'pointerup' && dropAt(e.clientX, e.clientY)?.dataset;
    if (to) send({ t: 'place', clip: id, layer: to.drop === 'new' ? null : to.drop, column: +(to.column || 0) });
    dragged = true;
    setTimeout(() => { dragged = false; });
  } else if (item && e.type === 'pointerup' && x - e.clientX > 65 && Math.abs(y - e.clientY) < 45) send({ t: 'removeClip', id }); // nach links wischen
}
for (const ev of ['pointerup', 'pointercancel']) document.addEventListener(ev, endDrag);

// ---------- Clips und Visualizer in der Vorschau bewegen ----------

const giz = $('gizmo'), touches = new Map();
let move = null;
const HANDLES = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'];
function drawGizmo() {
  if (!S) return;
  const box = (r, cls, handles) => `<div class="${cls}" style="left:${r.x * 100}%;top:${r.y * 100}%;width:${r.w * 100}%;height:${r.h * 100}%">${handles.map(h => `<i class="h ${h}" data-h="${h}"></i>`).join('')}</div>`;
  const c = selected(), viz = S.scene.viz;
  giz.innerHTML = (c && isActive(c) ? box(c.rect, 'box' + (c.locked ? ' locked' : ''), c.locked ? [] : HANDLES) : '') + (viz.style !== 'off' ? box(viz.rect, 'box viz', ['se']) : '');
}
const at = e => { const r = giz.getBoundingClientRect(); return { x: (e.clientX - r.left) / r.width, y: (e.clientY - r.top) / r.height }; };
const inside = (p, r) => p.x >= r.x && p.x <= r.x + r.w && p.y >= r.y && p.y <= r.y + r.h;
const rectOf = bind => field(`${bind}.rect`).obj?.rect;
giz.addEventListener('pointerdown', e => {
  if (!S || e.button) return;
  const p = at(e);
  touches.set(e.pointerId, p);
  giz.setPointerCapture(e.pointerId);
  if (touches.size === 2) {
    const c = selected(), [a, b] = [...touches.values()];
    move = c && !c.locked ? { bind: `clip:${c.id}`, pinch: Math.hypot(a.x - b.x, a.y - b.y) || 0.01, r: { ...c.rect } } : null;
    return;
  }
  const handle = e.target.dataset.h, onViz = e.target.closest('.viz') || (!handle && S.scene.viz.style !== 'off' && inside(p, S.scene.viz.rect));
  let bind = 'viz';
  if (!onViz) {
    const c = handle ? selected() : S.scene.layers.filter(l => l.visible).map(l => slotClip(l.id, l.column)).find(c => c && inside(p, c.rect));
    if (!c) return;
    if (c.id !== S.selected) { S.selected = c.id; send({ t: 'select', id: c.id }); }
    if (c.locked) return drawGizmo();
    bind = `clip:${c.id}`;
  }
  move = { bind, handle, p, r: { ...rectOf(bind) } };
  drawGizmo();
});
giz.addEventListener('pointermove', e => {
  if (!touches.has(e.pointerId)) return;
  const p = at(e);
  touches.set(e.pointerId, p);
  if (!move || !rectOf(move.bind)) return;
  let { x, y, w, h } = move.r;
  if (move.pinch) {
    if (touches.size < 2) return;
    const [a, b] = [...touches.values()], s = clamp(Math.hypot(a.x - b.x, a.y - b.y) / move.pinch, 0.05 / Math.min(w, h), 4 / Math.max(w, h));
    [x, y, w, h] = [x + w * (1 - s) / 2, y + h * (1 - s) / 2, w * s, h * s];
  } else if (move.handle) {
    const dx = p.x - move.p.x, dy = p.y - move.p.y, k = move.handle, min = 0.05;
    if (k.includes('e')) w = Math.max(min, w + dx);
    if (k.includes('s')) h = Math.max(min, h + dy);
    if (k.includes('w')) { const d = Math.min(dx, w - min); x += d; w -= d; }
    if (k.includes('n')) { const d = Math.min(dy, h - min); y += d; h -= d; }
    if (k.length === 2 && move.bind !== 'viz' && !e.shiftKey) { // Ecken behalten das Seitenverhältnis
      const s = Math.max(w / move.r.w, h / move.r.h), nw = move.r.w * s, nh = move.r.h * s;
      if (k.includes('w')) x = move.r.x + move.r.w - nw;
      if (k.includes('n')) y = move.r.y + move.r.h - nh;
      [w, h] = [nw, nh];
    }
  } else {
    const snap = (v, size) => { for (const t of [0, (1 - size) / 2, 1 - size]) if (Math.abs(v - t) < 0.012) return t; return v; };
    x = snap(x + p.x - move.p.x, w); y = snap(y + p.y - move.p.y, h);
  }
  change(`${move.bind}.rect`, { x, y, w, h });
  drawGizmo();
});
for (const ev of ['pointerup', 'pointercancel']) giz.addEventListener(ev, e => { touches.delete(e.pointerId); if (touches.size < 2) move = null; });
giz.addEventListener('wheel', e => {
  const c = S && selected();
  if (!c || c.locked || !isActive(c)) return;
  e.preventDefault();
  scaleRect(`clip:${c.id}`, c.rect, e.deltaY < 0 ? 1.05 : 1 / 1.05);
}, { passive: false });

// ---------- Import ----------

setIcon($('import'), isLocal ? 'plus' : 'upload', isLocal ? 'Medien importieren' : 'Hochladen');
$('import').onclick = () => isLocal ? send({ t: 'dialog' }) : $('file').click();
$('file').onchange = e => { uploadAll([...e.target.files]); e.target.value = ''; };
async function uploadAll(files) { let more = ''; for (const f of files) if (await upload(f, more)) more = '&more=1'; }
function upload(file, more) {
  return new Promise(done => {
    const el = document.createElement('div'), xhr = new XMLHttpRequest();
    el.className = 'upload';
    el.innerHTML = `<span class="ellipsis">${esc(file.name)}</span><i></i>`;
    $('uploads').append(el);
    xhr.upload.onprogress = e => { el.lastChild.style.transform = `scaleX(${e.loaded / e.total})`; };
    xhr.onloadend = () => { el.remove(); if (xhr.status !== 204) toast(`${file.name}: ${xhr.responseText || 'Upload abgebrochen'}`, true); done(xhr.status === 204); };
    xhr.open('POST', url('/upload', `&name=${encodeURIComponent(file.name)}${more}`));
    xhr.send(file);
  });
}
// Im App-Fenster liefert die EXE echte Pfade; im Browser wird hochgeladen.
addEventListener('dragover', e => e.preventDefault());
addEventListener('drop', e => { e.preventDefault(); if (e.dataTransfer.files.length) uploadAll([...e.dataTransfer.files]); });
$('export').href = url('/project');
$('importProject').onclick = () => $('projectFile').click();
$('projectFile').onchange = async e => {
  const f = e.target.files[0];
  e.target.value = '';
  if (!f || !confirm('Das aktuelle Projekt wird ersetzt. Fortfahren?')) return;
  const r = await fetch(url('/project'), { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: await f.text() }).catch(() => null);
  if (!r?.ok) toast('Die Datei ist kein gültiges VJ-Studio-Projekt.', true); else $('settings').close();
};

// ---------- Start ----------

for (const el of document.querySelectorAll('[data-icon]')) el.innerHTML = icon(el.dataset.icon) + el.innerHTML;
for (const el of document.querySelectorAll('[data-close]')) setIcon(el, 'x');
setIcon($('mic'), 'mic'); setIcon($('openSettings'), 'gear'); setIcon($('programFull'), 'full');
showPage(page);
$('gate').hidden = false;
connect();
stream($('previewScreen').querySelector('canvas'), 'preview', () => key);
stream($('programScreen').querySelector('canvas'), 'program', () => key);
