// Startet die echte App und bedient sie über dieselbe Schnittstelle wie die Oberfläche.
// node tests/e2e.mjs <Programm> <Ordner für Bilder>
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [exe, out = 'e2e-ergebnis'] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const data = mkdtempSync(join(tmpdir(), 'vj-'));
const windows = process.platform === 'win32';
const sleep = ms => new Promise(r => setTimeout(r, ms));
let app, base, key, ws, state, ticks, toasts;
let slow = false; // ohne Grafikkarte (CI) rechnet Windows Bilder auf der CPU: wenige pro Sekunde

async function until(what, test, ms = 60000) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(40)) { const v = await test(); if (v) return v; }
  throw new Error(`Zeit abgelaufen: ${what}\nMeldungen: ${toasts}\n${JSON.stringify(state)?.slice(0, 3000)}`);
}
const send = m => ws.send(JSON.stringify(m));
const url = (path, q = '') => `${base}${path}?k=${key}${q}`;
async function start() {
  app = spawn(resolve(exe), { env: { ...process.env, VJ_STUDIO_DATA: data, VJ_STUDIO_QUIET: '1' }, stdio: ['ignore', 'pipe', 'inherit'] });
  let text = '';
  app.stdout.on('data', d => text += d);
  app.on('exit', c => { app.code = c ?? -1; });
  const u = new URL(await until('Adresse der App', () => { assert(app.code === undefined, `App beendet: ${app.code}`); return text.match(/http\S+/)?.[0]; }, 60000));
  [base, key, ticks, toasts, state] = [u.origin, u.searchParams.get('k'), [], [], null];
  ws = new WebSocket(`${base.replace('http', 'ws')}/ws?k=${key}`);
  ws.onmessage = e => { const m = JSON.parse(e.data); if (m.t === 'state') state = m; else if (m.t === 'tick') ticks.push(m); else toasts.push(m.text); };
  await until('erster Zustand mit Bildschirm', () => state?.monitors.length, 60000);
  slow = /Basic Render/.test(state.gpu);
  if (slow || /llvmpipe/.test(state.gpu)) send({ t: 'set', on: 'settings', k: 'quality', v: 540 });
}
/** Nimmt nach `skip` Bildern eins aus dem Strom und misst dabei die Bildrate. */
function frame(feed, name, skip = 12) {
  if (slow) skip = Math.min(skip, 6);
  return new Promise((done, fail) => {
    const s = new WebSocket(`${base.replace('http', 'ws')}/stream/${feed}?k=${key}`);
    s.binaryType = 'arraybuffer';
    let n = 0, t0;
    const timer = setTimeout(() => { s.close(); fail(new Error(`${feed}: nur ${n} Bilder, Engine ${JSON.stringify(ticks.at(-1))}, ${ticks.length} Ticks`)); }, 60000);
    s.onmessage = e => {
      n++ || (t0 = performance.now());
      const jpg = Buffer.from(e.data);
      assert.equal(jpg.readUInt16BE(0), 0xffd8, 'kein JPEG');
      if (n > skip) { clearTimeout(timer); s.close(); writeFileSync(join(out, name + '.jpg'), jpg); done({ jpg, fps: skip / (performance.now() - t0) * 1000 }); } else s.send('ok');
    };
  });
}
/** Fotografiert den Bildschirm; liefert eine Funktion (x, y) → [r, g, b]. */
function screenshot(name) {
  const file = resolve(out, name), raw = file + '.rgb';
  if (windows) execFileSync('powershell', ['-NoProfile', '-Command', `Add-Type -A System.Windows.Forms,System.Drawing; $s=[Windows.Forms.Screen]::PrimaryScreen.Bounds; $b=New-Object Drawing.Bitmap $s.Width,$s.Height; [Drawing.Graphics]::FromImage($b).CopyFromScreen($s.Location,[Drawing.Point]::Empty,$s.Size); $b.Save('${file}'); $d=$b.LockBits($s,'ReadOnly','Format24bppRgb'); $a=New-Object byte[] ($d.Stride*$s.Height); [Runtime.InteropServices.Marshal]::Copy($d.Scan0,$a,0,$a.Length); [IO.File]::WriteAllBytes('${raw}',$a)`]);
  else { execFileSync('import', ['-window', 'root', file]); execFileSync('convert', [file, '-depth', '8', `bgr:${raw}`]); }
  const px = readFileSync(raw), stride = px.length / state.monitors[0].h;
  rmSync(raw);
  return (x, y) => { const i = Math.floor(y) * stride + Math.floor(x) * 3; return [px[i + 2], px[i + 1], px[i]]; };
}
const upload = f => fetch(url('/upload', `&name=${f}`), { method: 'POST', body: readFileSync(new URL(`fixtures/${f}`, import.meta.url)) });
const ok = text => console.log('ok  ', text);

try {
  await start();
  ok(`gestartet · ${state.gpu} · ${state.monitors.map(m => `${m.id} ${m.w}×${m.h}@${m.hz}`)}`);

  for (const p of ['/', '/output', '/app.js', '/stream.js', '/style.css', '/icon.svg']) assert.equal((await fetch(base + p)).status, 200, p);
  for (const p of ['/project', '/qr', '/thumb/x']) assert.equal((await fetch(`${base}${p}?k=falsch&text=x`)).status, 401, p);
  ok('Oberfläche erreichbar, private Adressen nur mit Code');

  const black = await frame('program', 'program-leer', 2);
  for (const f of ['quad.mp4', 'quad.png', 'two.gif', 'rotated.mp4']) assert.equal((await upload(f)).status, 204, f);
  await until('4 Clips mit Vorschaubild', () => state.scene.clips.length === 4 && state.scene.clips.every(c => state.info[c.id]?.thumb));
  const by = n => state.scene.clips.find(c => c.name.startsWith(n));
  assert(state.info[by('rotated').id].h > state.info[by('rotated').id].w, 'Hochkantvideo muss gedreht sein');
  for (const c of state.scene.clips) writeFileSync(join(out, `thumb-${c.name}.jpg`), Buffer.from(await (await fetch(url(`/thumb/${c.id}`))).arrayBuffer()));
  assert.notEqual((await upload('broken.mp4').then(() => until('Fehler bei defekter Datei', () => state.info[by('broken')?.id]?.error))), '');
  send({ t: 'removeClip', id: by('broken').id });
  ok('Video, Bild, GIF und Hochkantvideo importiert, defekte Datei gemeldet');

  const video = by('quad');
  send({ t: 'launch', layer: video.layer, column: video.column });
  await until('Clip in der Vorschau', () => state.selected === video.id && state.changed);
  assert.equal(state.program.length, 0, 'Live bleibt bis zum Take unverändert');
  await until('Video läuft', () => new Set(ticks.slice(-20).map(t => t.pos[video.id])).size > 5);
  const pre = await frame('preview', 'preview-video');
  send({ t: 'set', on: 'transition', k: 'duration', v: 0.25 });
  send({ t: 'take' });
  await until('Take fertig', () => state.program.includes(video.id) && !state.changed);
  const live = await frame('program', 'program-video', 60);
  assert(live.jpg.length > black.jpg.length * 1.5, 'Live-Bild ist noch schwarz');
  ok(`Vorschau und Live zeigen das Video (${pre.fps.toFixed(0)} / ${live.fps.toFixed(0)} Bilder/s im Browser, Engine ${ticks.at(-1).fps.toFixed(0)})`);

  send({ t: 'addGenerator', generator: 'kaleido', palette: 'neon' });
  const gen = await until('Generator', () => state.scene.clips.find(c => c.kind === 'generator'));
  send({ t: 'launch', layer: gen.layer, column: gen.column });
  send({ t: 'set', on: 'clip', id: gen.id, k: 'rect', v: { x: 0.5, y: 0.1, w: 0.4, h: 0.4 } });
  send({ t: 'set', on: 'viz', k: 'style', v: 'bars' });
  send({ t: 'set', on: 'scene', k: 'filter', v: 'cinema' });
  await until('Generator in Vorschau', () => state.scene.filter === 'cinema' && state.scene.clips.find(c => c.id === gen.id).rect.x === 0.5);
  await frame('preview', 'preview-mix');
  send({ t: 'saveScene', slot: 3 });
  await until('Szene 3', () => state.scenes.includes(3));
  send({ t: 'action', id: 'transition' });
  await until('zweiter Take', () => state.program.includes(gen.id));
  await frame('output', 'output-mix');
  for (let i = 0; i < 5; i++) { send({ t: 'tap' }); await sleep(500); }
  await until('Tap-Tempo', () => slow ? ticks.at(-1).bpm > 0 : Math.abs(ticks.at(-1).bpm - 120) < 12);
  ok('Generator, Visualizer, Look, Szene, Tastaturaktion und Tap-Tempo');

  send({ t: 'lan', on: true });
  await until('Netzwerkfreigabe', () => state.lan.on);
  assert(!state.lan.error, state.lan.error);
  for (const u of state.lan.urls) assert.equal((await fetch(u)).status, 200, u);
  assert.match(await (await fetch(url('/qr', '&text=x'))).text(), /<svg/);
  const lan = state.lan.urls[0] && new URL(state.lan.urls[0]);
  if (lan) assert.equal((await fetch(`${lan.origin}/project?k=falsch`)).status, 401);
  if (lan) await new Promise((done, fail) => {
    const s = new WebSocket(`ws://${lan.host}/ws?k=${key}`);
    s.onmessage = e => { const m = JSON.parse(e.data); if (m.t === 'state') { s.close(); done(); } };
    s.onerror = () => fail(new Error('keine Fernsteuerung über das Netzwerk'));
  });
  send({ t: 'lan', on: false });
  await until('Freigabe aus', () => !state.lan.on);
  if (lan) await assert.rejects(fetch(lan, { headers: { connection: 'close' } }), 'Port muss nach dem Ausschalten zu sein');
  ok(`Netzwerkfreigabe an und aus (${lan?.host ?? 'kein Netzwerk'})`);

  for (const m of state.monitors) {
    send({ t: 'openOutput', monitor: m.id });
    await until(`Ausgabe auf ${m.id}`, () => state.outputs.includes(m.id));
    await sleep(1500);
    const at = screenshot('bildschirm.png');
    // Bild füllt den Schirm im Format 16:9, darüber und darunter ist nur Schwarz (keine Taskleiste).
    const h = Math.min(m.h, m.w * 9 / 16), top = (m.h - h) / 2;
    const spot = (u, v) => at(m.w * u, top + h * v);
    const [red, blue] = [spot(0.4, 0.2), spot(0.4, 0.65)]; // Hochkantvideo in der Mitte
    assert(red[0] > 150 && red[2] < 90 && blue[2] > 100 && blue[0] < 90, `Ausgabe zeigt nicht das Live-Bild: ${red} / ${blue}`);
    if (top > 8) for (const y of [3, m.h - 4]) assert(Math.max(...at(m.w / 3, y)) < 12, `Rand nicht schwarz: ${at(m.w / 3, y)}`);
    if (windows) execFileSync('powershell', ['-NoProfile', '-Command', "Add-Type -A System.Windows.Forms; [Windows.Forms.SendKeys]::SendWait('{ESC}')"]);
    else send({ t: 'closeOutput', monitor: m.id });
    await until('Ausgabe geschlossen', () => !state.outputs.length);
  }
  ok(`Vollbildausgabe auf ${state.monitors.length} Bildschirm(en)`);
  if (windows) {
    await sleep(2500);
    const at = screenshot('app-fenster.png'), { w, h } = state.monitors[0];
    const lime = Array.from({ length: 6400 }, (_, i) => at((i % 80 + 0.5) / 80 * w, (Math.floor(i / 80) + 0.5) / 80 * h)).filter(([r, g, b]) => r > 150 && g > 220 && b < 170).length;
    assert(lime > 5, 'App-Fenster zeigt die Oberfläche nicht');
    ok(`App-Fenster zeigt die Oberfläche (${lime} Treffer der Akzentfarbe)`);
  }

  await sleep(2500); // automatisches Speichern abwarten
  app.kill();
  await until('Ende', () => app.code !== undefined);
  await start();
  assert.equal(state.scene.clips.length, 5, 'Clips nach Neustart');
  assert(state.scenes.includes(3) && !state.lan.on && !state.outputs.length);
  await until('Medien nach Neustart geladen', () => state.scene.clips.filter(c => c.kind !== 'generator').every(c => state.info[c.id]?.thumb));
  ok('Projekt nach Neustart wieder da');
  console.log('Alles bestanden.');
} catch (e) {
  console.error(e);
  process.exitCode = 1;
} finally {
  ws?.close();
  app?.kill();
}
