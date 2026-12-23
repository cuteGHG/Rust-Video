// Ein Shader für alles: Clips, Generatoren, Visualizer, Strobe, Übergänge und Ausgabe.

struct Draw {
  rect: vec4f,      // Zielrechteck in 0..1 (x, y, w, h)
  a: vec4f,         // Farbe A / Füllfarbe
  b: vec4f,         // Farbe B
  key: vec4f,       // Chroma-Key: rgb + Toleranz (0..255)
  opacity: f32,
  time: f32,        // Sekunden
  beat: f32,
  aspect: f32,      // Breite / Höhe des Rechtecks
  res: vec2f,       // Zielgröße in Pixeln
  level: f32,       // Audiopegel
  param: f32,       // Übergangsfortschritt
  kind: u32,
  sub: u32,         // Generator, Visualizer-Stil oder Übergangsart
  filter_id: u32,
  flags: u32,
};
struct Audio { bands: array<vec4f, 16>, wave: array<vec4f, 32> };

@group(0) @binding(0) var<uniform> d: Draw;
@group(0) @binding(1) var<uniform> audio: Audio;
@group(0) @binding(2) var samp: sampler;
@group(1) @binding(0) var tex0: texture_2d<f32>;
@group(1) @binding(1) var tex1: texture_2d<f32>;
@group(2) @binding(0) var backdrop: texture_2d<f32>;

const SOLID = 0u; const NV12 = 1u; const RGBA = 2u; const GENERATOR = 3u; const VIZ = 4u; const MIX = 5u; const BLIT = 6u;
/// Stehen beim Übersetzen fest: jede Aufgabe bekommt einen eigenen, schlanken Shader.
override KIND: u32 = 0u;
override SUB: u32 = 0u;
const TAU = 6.2831853;

struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f };

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
  let uv = vec2f(f32(i & 1u), f32(i >> 1u));
  let p = d.rect.xy + uv * d.rect.zw;
  return V(vec4f(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), uv);
}

// ---------- Farbe ----------

fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
fn contrast(c: vec3f, k: f32) -> vec3f { return clamp((c - 0.5) * k + 0.5, vec3f(0.0), vec3f(1.0)); }
fn saturation(c: vec3f, k: f32) -> vec3f { return clamp(mix(vec3f(luma(c)), c, k), vec3f(0.0), vec3f(1.0)); }
fn sepia(c: vec3f, k: f32) -> vec3f {
  let s = vec3f(dot(c, vec3f(0.393, 0.769, 0.189)), dot(c, vec3f(0.349, 0.686, 0.168)), dot(c, vec3f(0.272, 0.534, 0.131)));
  return min(mix(c, s, k), vec3f(1.0));
}
fn hue_rotate(c: vec3f, a: f32) -> vec3f {
  let k = vec3f(0.57735);
  return clamp(c * cos(a) + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - cos(a)), vec3f(0.0), vec3f(1.0));
}
fn look(c: vec3f, id: u32) -> vec3f {
  switch id {
    case 1u { return sepia(saturation(contrast(c, 1.18), 0.82), 0.12); }
    case 2u { return saturation(contrast(c, 1.16), 1.65); }
    case 3u { return vec3f(luma(c)); }
    case 4u { return contrast(vec3f(luma(c)), 1.55); }
    case 5u { return saturation(min(c * 1.12 + 0.03, vec3f(1.0)), 1.35); }
    case 6u { return saturation(sepia(c, 0.28), 1.25); }
    case 7u { return saturation(clamp(hue_rotate(c, 0.314) * vec3f(0.92, 1.0, 1.14), vec3f(0.0), vec3f(1.0)), 1.18); }
    case 8u { return 1.0 - c; }
    default { return c; }
  }
}

/// Zyklische Farbpalette, t läuft in 0..1 im Kreis.
fn pal(id: u32, t: f32) -> vec3f {
  if (id == 0u) { return 0.5 + 0.5 * cos(TAU * (t + vec3f(0.0, 0.67, 0.33))); }
  var s = array<vec3f, 4>(vec3f(0.12, 0.0, 0.02), vec3f(0.8, 0.07, 0.02), vec3f(1.0, 0.45, 0.05), vec3f(1.0, 0.88, 0.45));
  if (id == 2u) { s = array<vec3f, 4>(vec3f(0.0, 0.05, 0.18), vec3f(0.0, 0.28, 0.6), vec3f(0.05, 0.7, 0.85), vec3f(0.75, 1.0, 0.95)); }
  if (id == 3u) { s = array<vec3f, 4>(vec3f(0.25, 0.0, 0.6), vec3f(1.0, 0.05, 0.65), vec3f(0.1, 0.9, 1.0), vec3f(0.55, 0.15, 1.0)); }
  if (id == 4u) { s = array<vec3f, 4>(vec3f(0.01, 0.1, 0.05), vec3f(0.05, 0.4, 0.15), vec3f(0.45, 0.8, 0.2), vec3f(0.9, 1.0, 0.55)); }
  // Hin und zurück statt Sprung vom hellen zum dunklen Ende
  let x = abs(fract(t) * 2.0 - 1.0) * 2.999;
  let i = u32(x);
  return mix(s[i], s[i + 1u], smoothstep(0.0, 1.0, fract(x)));
}

// ---------- Generatoren ----------

fn hash(p: vec2f) -> f32 { return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453); }
fn vnoise(p: vec2f) -> f32 {
  let i = floor(p); let f = fract(p); let u = f * f * (3.0 - 2.0 * f);
  return mix(mix(hash(i), hash(i + vec2f(1.0, 0.0)), u.x), mix(hash(i + vec2f(0.0, 1.0)), hash(i + vec2f(1.0, 1.0)), u.x), u.y);
}
fn fbm(p0: vec2f) -> f32 {
  var p = p0; var s = 0.0; var a = 0.5;
  for (var i = 0; i < 4; i++) { s += a * vnoise(p); p = mat2x2f(1.6, 1.2, -1.2, 1.6) * p; a *= 0.5; }
  return s;
}
fn rot(p: vec2f, a: f32) -> vec2f { return vec2f(p.x * cos(a) - p.y * sin(a), p.x * sin(a) + p.y * cos(a)); }

fn generator(uv: vec2f, id: u32, palette: u32) -> vec3f {
  let t = d.time; let phase = d.beat * TAU;
  let kick = exp(-4.0 * fract(d.beat));
  let q = (uv - 0.5) * vec2f(d.aspect, 1.0);
  let r = length(q); let ang = atan2(q.y, q.x);
  let drift = t * 0.04;
  switch id {
    case 0u { // Plasma
      let w = q * 3.0 + vec2f(sin(q.y * 3.0 + t * 0.6), cos(q.x * 3.5 - t * 0.5)) * 0.8;
      let v = sin(w.x + t * 0.4) + sin(w.y * 1.3 - t * 0.3) + sin(length(w) * 1.7 - t * 0.7);
      let glow = pow(0.5 + 0.5 * cos(v * 3.0), 3.0);
      return pal(palette, v * 0.16 + drift) * (0.45 + 0.55 * glow) + vec3f(glow * glow * 0.18);
    }
    case 1u { // Tunnel
      let z = 0.35 / max(r, 0.02);
      let rings = smoothstep(0.25, 0.75, abs(fract(z * 1.6 + d.beat * 0.5) * 2.0 - 1.0));
      let spokes = 0.6 + 0.4 * cos(ang * 8.0 + z * 2.0 + t * 0.6);
      return pal(palette, z * 0.18 + drift + d.beat * 0.05) * rings * spokes * smoothstep(0.02, 0.45, r) * (1.1 + 0.5 * kick);
    }
    case 2u { // Beat Bars
      let n = 26.0; let i = floor(uv.x * n); let fx = abs(fract(uv.x * n) - 0.5);
      let h = 0.09 + 0.36 * (0.5 + 0.5 * sin(phase + i * 0.7));
      let y = abs(uv.y - 0.5);
      let body = step(fx, 0.36) * smoothstep(h, h - 0.006, y);
      let c = pal(palette, i / n * 0.6 + drift);
      return c * body * (0.55 + 0.45 * y / h) + c * 0.22 * exp(-max(y - h, 0.0) * 14.0) * (1.0 - body);
    }
    case 3u { // Rings
      let v = r * 11.0 - phase * 0.5 / TAU * 2.0;
      let line = pow(0.5 + 0.5 * cos(v * TAU * 0.5 + 0.35 * sin(ang * 3.0 + t)), 5.0);
      return pal(palette, r * 0.9 - drift * 2.0) * line * (0.85 + 0.6 * kick) * smoothstep(1.15, 0.2, r);
    }
    case 4u { // Noise
      let w = vec2f(fbm(q * 2.5 + t * 0.12), fbm(q * 2.5 + vec2f(5.2, 1.3) - t * 0.1));
      let v = fbm(q * 2.5 + w * 2.4 + t * 0.05);
      return pal(palette, v * 1.1 + drift) * smoothstep(0.18, 0.8, v + 0.25 * w.x);
    }
    case 5u { // Kaleidoskop
      let sector = TAU / 12.0;
      let a = abs(fract((ang + t * 0.12) / sector) - 0.5) * sector;
      let p = rot(vec2f(cos(a), sin(a)) * r * 4.0, t * 0.1) + vec2f(t * 0.15, 0.0);
      let v = sin(p.x * 3.0 + sin(p.y * 4.0 + t * 0.5)) * cos(p.y * 3.0 - t * 0.3);
      let edge = smoothstep(0.12, 0.0, abs(v - 0.15));
      return pal(palette, v * 0.35 + r * 0.5 + drift) * (0.3 + 0.7 * smoothstep(-0.6, 0.8, v)) + vec3f(edge * 0.45);
    }
    case 6u { // Gradient
      let p = q + vec2f(sin(t * 0.23 + q.y * 2.0), cos(t * 0.19 + q.x * 2.0)) * 0.25;
      let glow = exp(-4.0 * length(q - vec2f(0.5 * sin(t * 0.31), 0.35 * cos(t * 0.27))));
      return pal(palette, p.x * 0.35 + p.y * 0.25 + drift) * 0.9 + vec3f(glow * 0.25);
    }
    case 7u { // Strobe
      let on = f32(u32(max(d.beat, 0.0)) & 1u);
      let box = step(max(abs(uv.x - 0.5), abs(uv.y - 0.5)), 0.3);
      return mix(mix(vec3f(0.05, 0.04, 0.14), vec3f(0.96, 0.96, 1.0), on), pal(palette, drift * 2.0 + 0.4), box);
    }
    default { // Checker
      let p = rot(q, t * 0.12) * (9.0 - 1.2 * kick);
      let c = (i32(floor(p.x)) + i32(floor(p.y))) & 1;
      let f = abs(fract(p) - 0.5);
      return pal(palette, r * 0.7 - drift * 2.0) * f32(c) * (1.0 - 0.6 * smoothstep(0.2, 0.5, max(f.x, f.y)));
    }
  }
}

// ---------- Visualizer ----------

fn band(i: u32) -> f32 { let j = min(i, 63u); return audio.bands[j / 4u][j % 4u]; }
fn wave(x: f32) -> f32 {
  let p = clamp(x, 0.0, 1.0) * 126.99; let i = u32(p);
  return mix(audio.wave[i / 4u][i % 4u], audio.wave[(i + 1u) / 4u][(i + 1u) % 4u], fract(p));
}

fn visualizer(uv: vec2f, style: u32) -> vec3f {
  let n = 64.0; let px = 1.0 / max(d.res.y * d.rect.w, 1.0);
  let q = (uv - 0.5) * vec2f(d.aspect, 1.0);
  switch style {
    case 1u, 2u, 7u { // Bars, Mirror, Spectrum
      let i = floor(uv.x * n); let fx = abs(fract(uv.x * n) - 0.5);
      var h = max(0.03, (band(u32(i)) * 0.78 + d.level * 0.3) * select(1.0, pow(1.0 - i / n, 0.45), style == 7u));
      let y = select(1.0 - uv.y, abs(uv.y - 0.5) * 2.0, style == 2u);
      let c = mix(d.a.rgb, d.b.rgb, clamp(y * 1.1, 0.0, 1.0));
      let body = smoothstep(0.42, 0.34, fx) * smoothstep(h + px, h - px, y);
      let tip = smoothstep(0.42, 0.34, fx) * smoothstep(0.022, 0.0, abs(y - h));
      return c * (body * (0.35 + 0.65 * y / h) + exp(-max(y - h, 0.0) * 18.0) * 0.18) + vec3f(tip * 0.5);
    }
    case 3u, 4u { // Waveform, Oscilloscope
      let amp = select(0.72, 1.0, style == 4u);
      let y = (uv.y - 0.5) + clamp(wave(uv.x) * amp * (1.0 + d.level * 2.0), -1.0, 1.0) * 0.45;
      let slope = abs(wave(uv.x + 0.004) - wave(uv.x - 0.004)) * 40.0;
      let dist = abs(y) / sqrt(1.0 + slope * slope * 0.2);
      let line = smoothstep(0.022, 0.008, dist) + exp(-dist * 16.0) * 0.5;
      var c = mix(d.a.rgb, d.b.rgb, uv.x) * line * smoothstep(0.0, 0.04, uv.x) * smoothstep(1.0, 0.96, uv.x);
      if (style == 4u) {
        let grid = smoothstep(0.04, 0.0, abs(fract(uv.x * 10.0) - 0.5) - 0.0) + smoothstep(0.03, 0.0, abs(fract(uv.y * 4.0) - 0.5));
        c += d.b.rgb * (smoothstep(0.006, 0.0, abs(uv.y - 0.5)) * 0.5 + grid * 0.07);
      }
      return c;
    }
    case 5u, 6u { // Orbit, Radial Burst
      let r = length(q); let turn = fract(atan2(q.x, -q.y) / TAU + 1.0);
      let i = floor(turn * n); let fx = abs(fract(turn * n) - 0.5);
      let mirrored = u32(select(i, n - 1.0 - i, i >= n * 0.5) * 2.0);
      let r0 = select(0.17, 0.12, style == 6u) + d.level * 0.03;
      let len = 0.01 + (band(mirrored) * 0.85 + d.level * 0.2) * select(0.2, 0.36, style == 6u);
      let c = mix(d.a.rgb, d.b.rgb, clamp((r - r0) / 0.26, 0.0, 1.0));
      let ray = smoothstep(0.4, 0.28, fx) * smoothstep(r0 - 0.004, r0, r) * smoothstep(r0 + len + 0.004, r0 + len, r);
      let ring = exp(-abs(r - r0 + 0.012) * 90.0);
      return c * (ray + ring * 0.8) + d.a.rgb * exp(-abs(r - r0) * 14.0) * 0.25 * (0.4 + d.level);
    }
    default { // Pulse Glow
      let r = length(q); let r0 = 0.17 + d.level * 0.2;
      let ring = exp(-abs(r - r0) * 60.0);
      let glow = exp(-max(r - r0 * 0.4, 0.0) * 6.0) * (0.35 + d.level);
      let fade = smoothstep(0.5, 0.38, r);
      return (d.a.rgb * ring + mix(d.a.rgb, d.b.rgb, clamp(r / 0.4, 0.0, 1.0)) * glow) * fade;
    }
  }
}

// ---------- Texturen ----------

fn turned(uv: vec2f) -> vec2f {
  switch d.flags & 3u {
    case 1u { return vec2f(uv.y, 1.0 - uv.x); }
    case 2u { return 1.0 - uv; }
    case 3u { return vec2f(1.0 - uv.y, uv.x); }
    default { return uv; }
  }
}
fn nv12(uv: vec2f) -> vec3f {
  let full = (d.flags & 8u) != 0u;
  let y = textureSampleLevel(tex0, samp, uv, 0.0).r;
  let c = textureSampleLevel(tex1, samp, uv, 0.0).rg - 128.0 / 255.0;
  let l = select((y - 16.0 / 255.0) * 1.164384, y, full);
  let k = select(vec4f(1.792741, 0.213249, 0.532909, 2.112402), vec4f(1.596027, 0.391762, 0.812968, 2.017232), (d.flags & 4u) != 0u)
        * select(1.0, 224.0 / 255.0, full);
  return clamp(vec3f(l + k.x * c.y, l - k.y * c.x - k.z * c.y, l + k.w * c.x), vec3f(0.0), vec3f(1.0));
}
/// Vier bilineare Proben: sauberes Verkleinern bis Faktor 4.
fn smooth_sample(uv: vec2f) -> vec3f {
  let o = 0.25 / (d.res * d.rect.zw);
  return 0.25 * (textureSampleLevel(tex0, samp, uv + o, 0.0) + textureSampleLevel(tex0, samp, uv - o, 0.0)
    + textureSampleLevel(tex0, samp, uv + vec2f(o.x, -o.y), 0.0) + textureSampleLevel(tex0, samp, uv + vec2f(-o.x, o.y), 0.0)).rgb;
}
fn transition(uv: vec2f) -> vec3f {
  let p = d.param;
  let from_c = textureSampleLevel(tex0, samp, uv, 0.0).rgb;
  let to_c = textureSampleLevel(tex1, samp, uv, 0.0).rgb;
  switch d.sub {
    case 1u { return select(to_c * (2.0 * p - 1.0), from_c * (1.0 - 2.0 * p), p < 0.5); }
    case 2u { return mix(from_c, to_c, smoothstep(0.0, 0.03, p * 1.03 - uv.x)); }
    case 3u {
      let x = uv.x + p;
      let a = textureSampleLevel(tex0, samp, vec2f(x, uv.y), 0.0).rgb;
      let b = textureSampleLevel(tex1, samp, vec2f(x - 1.0, uv.y), 0.0).rgb;
      return select(b, a, x < 1.0);
    }
    case 4u {
      let s = (uv - 0.5) / (0.72 + 0.28 * p) + 0.5;
      let inside = all(s >= vec2f(0.0)) && all(s <= vec2f(1.0));
      return mix(from_c, textureSampleLevel(tex1, samp, s, 0.0).rgb, select(0.0, p, inside));
    }
    default { return mix(from_c, to_c, p); }
  }
}

fn blend(s: vec3f, b: vec3f, mode: u32) -> vec3f {
  switch mode {
    case 4u { return select(1.0 - 2.0 * (1.0 - s) * (1.0 - b), 2.0 * s * b, b < vec3f(0.5)); }
    case 5u { return abs(s - b); }
    case 6u { return max(s, b); }
    case 7u { return min(s, b); }
    case 8u { return max(b - s, vec3f(0.0)); }
    default { return s; }
  }
}

@fragment fn fs(v: V) -> @location(0) vec4f {
  var c = d.a.rgb; var alpha = d.opacity;
  switch KIND {
    case NV12 { c = nv12(turned(v.uv)); }
    case RGBA { let t = textureSampleLevel(tex0, samp, turned(v.uv), 0.0); c = t.rgb; alpha *= t.a; }
    case GENERATOR { c = clamp(generator(v.uv, SUB, u32(d.param)), vec3f(0.0), vec3f(1.0)); }
    case VIZ { return vec4f(clamp(visualizer(v.uv, SUB), vec3f(0.0), vec3f(1.0)) * alpha, 0.0); }
    case MIX { return vec4f(transition(v.uv), 1.0); }
    case BLIT { return vec4f(smooth_sample(v.uv), 1.0); }
    default { return vec4f(c * alpha, alpha); }
  }
  c = look(c, d.filter_id);
  if ((d.flags & 16u) != 0u) {
    let dist = distance(c, d.key.rgb) * 255.0;
    alpha *= clamp((dist - d.key.w * 2.2) / 28.0, 0.0, 1.0);
  }
  let mode = d.flags >> 8u;
  if (mode > 0u) { c = blend(c, textureLoad(backdrop, vec2i(v.pos.xy), 0).rgb, mode); }
  return vec4f(c * alpha, alpha);
}
