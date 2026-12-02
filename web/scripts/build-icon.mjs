// Adapted from bifrost (MIT).
// Renders web/icon-ratatoskr.svg into plugin/ratatoskr/res/icon-ratatoskr.png
// (240x240 RGBA PNG), the software center list icon.
//
// The SVG is the page icon: its tile fills the canvas with a 44 px corner.
// In the software center list the other plugins' icons (DNS查询 and most
// others) leave a margin and use rounder corners, so the list icon draws the
// same picture as a 214 px tile with a 57 px corner, centred.
import { mkdir, readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { chromium } from "playwright-core";

const TILE = 214;
const RADIUS = 57;

process.chdir(import.meta.dirname);
const svg = await readFile(resolve("../icon-ratatoskr.svg"), "utf8");
const outDir = resolve("../../plugin/ratatoskr/res");
await mkdir(outDir, { recursive: true });
const outPath = resolve(outDir, "icon-ratatoskr.png");

// Scale everything into the smaller tile. The tile (rx 44) and its inner rim
// (rx 42) get the corner that becomes RADIUS after scaling.
function listIcon(source) {
  const scale = TILE / 240;
  const outer = RADIUS / scale;
  if (source.split('rx="44"').length < 2 || source.split('rx="42"').length !== 2) {
    throw new Error('icon SVG: expected the tile at rx="44" and one rim at rx="42"');
  }
  const open = source.indexOf(">", source.indexOf("<svg")) + 1;
  const close = source.lastIndexOf("</svg>");
  const offset = (240 - TILE) / 2;
  const body = source
    .slice(open, close)
    .replaceAll('rx="44"', `rx="${outer.toFixed(2)}"`)
    .replaceAll('rx="42"', `rx="${(outer - 2).toFixed(2)}"`);
  return `${source.slice(0, open)}<g transform="translate(${offset} ${offset}) scale(${scale.toFixed(6)})">${body}</g></svg>\n`;
}

const browser = await chromium.launch();
try {
  const page = await browser.newPage({ viewport: { width: 240, height: 240 }, deviceScaleFactor: 1 });
  await page.setContent(
    `<!doctype html><html><body style="margin:0;padding:0;background:transparent;width:240px;height:240px;overflow:hidden">${listIcon(svg)}</body></html>`,
  );
  await page.screenshot({ path: outPath, omitBackground: true });
  console.log(`Generated ${outPath}`);
} finally {
  await browser.close();
}
