#!/usr/bin/env node
/**
 * Generates `app-icon.png` (1024×1024) — the hexagonal "system window" mark.
 *
 * No image library: a tiny PNG encoder over Node's zlib keeps the build
 * dependency-free and the icon reproducible. `npm run icons` then runs
 * `tauri icon` to derive every platform size from this one file.
 */

import { deflateSync } from 'node:zlib';
import { writeFileSync } from 'node:fs';

const SIZE = 1024;
const SS = 2; // supersample factor, box-downsampled afterwards

// ------------------------------------------------------------------ PNG -----

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length, 0);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([length, body, crc]);
}

function encodePng(width, height, rgba) {
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) {
    raw[y * (stride + 1)] = 0; // filter: none
    Buffer.from(rgba.buffer, y * stride, stride).copy(raw, y * (stride + 1) + 1);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

// -------------------------------------------------------------- geometry ----

const clamp01 = (v) => Math.min(1, Math.max(0, v));
const smoothstep = (edge0, edge1, x) => {
  const t = clamp01((x - edge0) / (edge1 - edge0));
  return t * t * (3 - 2 * t);
};
const mix = (a, b, t) => a.map((v, i) => v + (b[i] - v) * t);

function roundedRectSdf(x, y, halfW, halfH, radius) {
  const qx = Math.abs(x) - halfW + radius;
  const qy = Math.abs(y) - halfH + radius;
  return Math.min(Math.max(qx, qy), 0) + Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) - radius;
}

function hexagonSdf(x, y, radius) {
  const px = Math.abs(x);
  const py = Math.abs(y);
  const root3 = Math.sqrt(3);
  const d = Math.min(px * (root3 / 2) + py * 0.5, py);
  return d - radius * (root3 / 2);
}

function segmentDistance(px, py, ax, ay, bx, by) {
  const vx = bx - ax;
  const vy = by - ay;
  const wx = px - ax;
  const wy = py - ay;
  const lenSq = vx * vx + vy * vy || 1;
  const t = clamp01((wx * vx + wy * vy) / lenSq);
  return Math.hypot(wx - t * vx, wy - t * vy);
}

const PULSE = [
  [0.235, 0.5],
  [0.37, 0.5],
  [0.435, 0.355],
  [0.515, 0.645],
  [0.575, 0.5],
  [0.765, 0.5],
];

const CYAN = [53, 230, 255];
const CYAN_HOT = [214, 252, 255];

function shade(u, v) {
  // Rounded-square window, 1px feather in normalized space.
  const radius = 0.2;
  const rect = roundedRectSdf(u - 0.5, v - 0.5, 0.5, 0.5, radius);
  const alpha = smoothstep(0.0015, -0.0015, rect);
  if (alpha <= 0) return [0, 0, 0, 0];

  // Vertical gradient body.
  let color = mix([12, 23, 33], [3, 5, 9], clamp01((v - 0.12) / 0.82));

  // Inner cyan rim.
  const rim = Math.abs(roundedRectSdf(u - 0.5, v - 0.5, 0.5 - 0.035, 0.5 - 0.035, radius * 0.9)) - 0.0018;
  const rimMask = smoothstep(0.004, 0.0, Math.abs(rim));
  color = mix(color, CYAN, rimMask * 0.32);

  // Hexagon ring.
  const hd = hexagonSdf(u - 0.5, v - 0.5, 0.335);
  const ringWidth = 0.028;
  const ring = Math.abs(hd) - ringWidth / 2;
  const ringMask = smoothstep(0.006, 0.0, Math.abs(ring));
  const glow = Math.exp(-Math.max(0, Math.abs(ring)) * 26) * 0.55;
  color = mix(color, CYAN, clamp01(glow));
  color = mix(color, CYAN, ringMask * 0.92);

  // Heartbeat line inside the hexagon.
  let pulseDistance = Infinity;
  for (let i = 0; i < PULSE.length - 1; i++) {
    const a = PULSE[i];
    const b = PULSE[i + 1];
    pulseDistance = Math.min(pulseDistance, segmentDistance(u, v, a[0], a[1], b[0], b[1]));
  }
  const pulseMask = smoothstep(0.02, 0.012, pulseDistance);
  color = mix(color, CYAN_HOT, pulseMask);
  const pulseGlow = Math.exp(-Math.max(0, pulseDistance - 0.012) * 40) * 0.45;
  color = mix(color, CYAN, clamp01(pulseGlow));

  return [color[0], color[1], color[2], alpha * 255];
}

// ------------------------------------------------------------------ main ----

const hi = SIZE * SS;
const hiBuffer = new Uint8Array(hi * hi * 4);
for (let y = 0; y < hi; y++) {
  for (let x = 0; x < hi; x++) {
    const [r, g, b, a] = shade((x + 0.5) / hi, (y + 0.5) / hi);
    const i = (y * hi + x) * 4;
    // Premultiply for correct box-filtering of transparent edges.
    hiBuffer[i] = Math.round(r * (a / 255));
    hiBuffer[i + 1] = Math.round(g * (a / 255));
    hiBuffer[i + 2] = Math.round(b * (a / 255));
    hiBuffer[i + 3] = Math.round(a);
  }
}

const out = new Uint8Array(SIZE * SIZE * 4);
for (let y = 0; y < SIZE; y++) {
  for (let x = 0; x < SIZE; x++) {
    let r = 0;
    let g = 0;
    let b = 0;
    let a = 0;
    for (let dy = 0; dy < SS; dy++) {
      for (let dx = 0; dx < SS; dx++) {
        const i = ((y * SS + dy) * hi + (x * SS + dx)) * 4;
        r += hiBuffer[i];
        g += hiBuffer[i + 1];
        b += hiBuffer[i + 2];
        a += hiBuffer[i + 3];
      }
    }
    const samples = SS * SS;
    const o = (y * SIZE + x) * 4;
    if (a === 0) continue;
    const alpha = a / samples;
    // Un-premultiply.
    const scale = 255 / alpha;
    out[o] = Math.min(255, Math.round((r / samples) * scale));
    out[o + 1] = Math.min(255, Math.round((g / samples) * scale));
    out[o + 2] = Math.min(255, Math.round((b / samples) * scale));
    out[o + 3] = Math.round(alpha);
  }
}

writeFileSync(new URL('../app-icon.png', import.meta.url), encodePng(SIZE, SIZE, out));
console.log(`app-icon.png written (${SIZE}×${SIZE})`);
