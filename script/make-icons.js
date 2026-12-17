// Renders the app icon and iPhone launch screens with Chromium.
// Run from the repo root:  node script/make-icons.js static   (needs: npm i -g playwright && npx playwright install chromium)
// Then paste splash-links.html into templates/pwa_head.html.
const { chromium } = require('playwright');
const fs = require('fs');
const out = process.argv[2];
// The mark: a glossy gold-and-green fishing bobber with a $, on navy water (64 x 64 units).
const NAVY = '#0e1a2c';
const mark = `<defs>
  <radialGradient id="lm-bt" cx=".35" cy=".25" r=".9"><stop offset="0" stop-color="#fff2c4"/><stop offset=".45" stop-color="#e6b54a"/><stop offset="1" stop-color="#8a6418"/></radialGradient>
  <radialGradient id="lm-bb" cx=".35" cy="0" r="1"><stop offset="0" stop-color="#c7e8ae"/><stop offset=".5" stop-color="#85bb65"/><stop offset="1" stop-color="#2b5521"/></radialGradient>
  </defs>
  <ellipse cx="32" cy="49" rx="23" ry="5" fill="none" stroke="#4d6d96" stroke-width="1.5" opacity=".7"/>
  <ellipse cx="32" cy="49" rx="14" ry="3" fill="none" stroke="#4d6d96" stroke-width="1.5"/>
  <path d="M32 4 V16" stroke="#e8eaee" stroke-width="2.4" stroke-linecap="round"/>
  <path d="M17 31 A15 15 0 0 1 47 31 Z" fill="url(#lm-bt)"/>
  <path d="M17 31 A15 15 0 0 0 47 31 Z" fill="url(#lm-bb)"/>
  <rect x="16.5" y="29.5" width="31" height="3" fill="#f4f4f4"/>
  <path d="M34.00 20.75 C33.50 19.50 29.75 19.50 29.75 21.50 C29.75 23.25 34.00 23.00 34.00 25.25 C34.00 27.50 30.25 27.50 29.50 26.25" fill="none" stroke="#6e4f12" stroke-width="2" stroke-linecap="round"/><path d="M32.00 18.50 V28.50" stroke="#6e4f12" stroke-width="2" stroke-linecap="round"/>
  <ellipse cx="24.5" cy="21.5" rx="4" ry="2.2" fill="#fff" opacity=".6" transform="rotate(-35 24.5 21.5)"/>`;
// Square, opaque: iOS and Android round the corners themselves.
const square = (scale = 1) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" fill="${NAVY}"/><g transform="translate(32 32) scale(${scale}) translate(-32 -32)">${mark}</g></svg>`;
const rounded = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="${NAVY}"/>${mark}</svg>`;
const devices = [ // CSS width, height, pixel ratio
  [440, 956, 3], [430, 932, 3], [428, 926, 3], [420, 912, 3], [414, 896, 3], [414, 896, 2],
  [402, 874, 3], [393, 852, 3], [390, 844, 3], [375, 812, 3], [375, 667, 2],
];
(async () => {
  const b = await chromium.launch();
  const shot = async (svgOrHtml, w, h, file, dpr = 1, transparent = false) => {
    const p = await b.newPage({ viewport: { width: w, height: h }, deviceScaleFactor: dpr });
    await p.setContent(`<html><body style="margin:0">${svgOrHtml}</body></html>`);
    await p.screenshot({ path: `${out}/${file}`, omitBackground: transparent });
    await p.close();
  };
  const img = (svg, size) => svg.replace('<svg ', `<svg width="${size}" height="${size}" style="display:block" `);
  await shot(img(square(), 180), 180, 180, 'apple-touch-icon.png');
  await shot(img(square(), 192), 192, 192, 'icons/icon-192.png');
  await shot(img(square(), 512), 512, 512, 'icons/icon-512.png');
  await shot(img(square(0.8), 512), 512, 512, 'icons/maskable-512.png');
  fs.writeFileSync(`${out}/icon.svg`, rounded + '\n');
  fs.mkdirSync(`${out}/splash`, { recursive: true });
  const links = [];
  for (const [w, h, r] of devices) {
    for (const [scheme, bg] of [['light', '#ffffff'], ['dark', '#0c0d0f']]) {
      const name = `splash/${w * r}x${h * r}-${scheme}.png`;
      const html = `<div style="width:${w}px;height:${h}px;background:${bg};display:flex;align-items:center;justify-content:center">${img(rounded, 96)}</div>`;
      await shot(html, w, h, name, r);
      links.push(`<link rel="apple-touch-startup-image" href="/${name}" media="(device-width: ${w}px) and (device-height: ${h}px) and (-webkit-device-pixel-ratio: ${r}) and (orientation: portrait) and (prefers-color-scheme: ${scheme})">`);
    }
  }
  fs.writeFileSync(`${out}/splash-links.html`, links.join('\n') + '\n');
  await b.close();
})();
