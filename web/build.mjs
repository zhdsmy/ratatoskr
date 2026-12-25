// Adapted from bifrost (MIT).
import { createHash } from "node:crypto";
import { mkdir, readFile, readdir, unlink, writeFile } from "node:fs/promises";
import { dirname, relative, resolve } from "node:path";
import { gzipSync } from "node:zlib";
import { build, transform } from "esbuild";
import postcss from "postcss";
import tailwind from "@tailwindcss/postcss";
import { buildTrimmed } from "./scripts/icon-weights.mjs";

const JS_LIMIT = 870_000;
const CSS_LIMIT = 160_000;
const PLACEHOLDER = "__RATATOSKR_ASSETS__";

process.chdir(import.meta.dirname);

// The dictionaries ship as "|"-joined strings: the keys once, then the
// Chinese and the English values in key order. src/i18n/*.ts stay keyed
// objects for type checks and tests; the shipped dictionaries are the same.
const { zhCN } = await import("./src/i18n/zh-CN.ts");
const { en } = await import("./src/i18n/en.ts");
const i18nKeys = Object.keys(zhCN);
const enValues = i18nKeys.map((key) => {
  if (typeof en[key] !== "string") throw new Error(`en.ts lacks ${key}`);
  return en[key];
});
function joined(list) {
  const bad = list.find((text) => text.includes("|"));
  if (bad !== undefined) throw new Error(`i18n text must not contain "|": ${bad}`);
  return `${JSON.stringify(list.join("|"))}.split("|")`;
}
const sharedKeys = {
  name: "shared-keys",
  setup(b) {
    b.onLoad({ filter: /[\\/]src[\\/]i18n[\\/]zh-CN\.ts$/ }, () => ({
      loader: "js",
      contents: [
        `const keys = ${joined(i18nKeys)};`,
        `const values = ${joined(i18nKeys.map((key) => zhCN[key]))};`,
        "export const zhCN = Object.fromEntries(keys.map((key, i) => [key, values[i]]));",
      ].join("\n"),
    }));
    b.onLoad({ filter: /[\\/]src[\\/]i18n[\\/]en\.ts$/ }, (args) => ({
      loader: "js",
      resolveDir: dirname(args.path),
      contents: [
        'import { zhCN } from "./zh-CN.ts";',
        `const values = ${joined(enValues)};`,
        "export const en = Object.fromEntries(Object.keys(zhCN).map((key, i) => [key, values[i]]));",
      ].join("\n"),
    }));
  },
};

const options = {
  entryPoints: ["src/main.tsx"],
  plugins: [sharedKeys],
  bundle: true,
  preserveSymlinks: true,
  minify: true,
  charset: "utf8",
  format: "iife",
  target: "es2022",
  define: { "process.env.NODE_ENV": '"production"' },
  legalComments: "inline",
  // The header icon is web/icon-ratatoskr.svg inlined as a data URL.
  loader: { ".svg": "dataurl" },
  metafile: true,
  write: false,
};

// Trimmed Phosphor weights: scripts/icon-weights.mjs.
const script = await buildTrimmed(build, options);

// Restrict Tailwind's scanner to the Kumo modules that actually ship.
const shippedModules = Object.values(script.metafile.outputs)[0].inputs;

const sources = Object.entries(shippedModules)
  .filter(([path, item]) => path.startsWith("node_modules/@cloudflare/kumo/") && item.bytesInOutput > 0)
  .map(([path]) => `@source "${relative("src", path)}";`);

const from = resolve("src/styles.css");
const source = [await readFile(from, "utf8"), ...sources].join("\n");
const css = await postcss([tailwind({ optimize: false })]).process(source, { from });

// Browsers ignore @property inside a shadow tree. Supply each non-inherited
// Tailwind variable's own initial value at the lowest cascade layer instead.
const defaults = postcss.rule({ selector: "*,::before,::after,::backdrop" });
css.root.walkAtRules("property", (rule) => {
  const initial = rule.nodes.find((node) => node.prop === "initial-value");
  if (rule.params.startsWith("--tw-")) {
    defaults.append({ prop: rule.params, value: initial?.value ?? "initial" });
    rule.remove();
  }
});
const layer = postcss.atRule({ name: "layer", params: "properties" });
layer.append(defaults);
css.root.prepend(layer);

const styles = await transform(css.root.toString(), {
  loader: "css",
  minify: true,
  legalComments: "inline",
});

const assets = [
  { extension: "js", data: script.outputFiles[0].contents, limit: JS_LIMIT },
  { extension: "css", data: Buffer.from(styles.code), limit: CSS_LIMIT },
];

for (const { extension, data, limit } of assets) {
  console.log(`ratatoskr-app.${extension}: ${data.length} bytes (gzip ${gzipSync(data).length})`);
  if (data.length > limit) {
    const message = `ratatoskr-app.${extension} (${data.length} bytes) exceeds ${limit} bytes`;
    // Work in progress may build over the budget to run its other tests: the
    // size test still fails on it, and no release sets this.
    if (process.env.RATATOSKR_BUDGET !== "warn") throw new Error(message);
    console.warn(`WARNING: ${message}`);
  }
}

// A CSS-only rebuild must also invalidate the URL of the script that links it.
const hash = createHash("sha256");
for (const asset of assets) hash.update(asset.data);
const revision = hash.digest("hex").slice(0, 20);

const template = await readFile("../plugin/ratatoskr/webs/Module_ratatoskr.asp", "utf8");
if (!template.includes(PLACEHOLDER)) {
  throw new Error(`Missing ${PLACEHOLDER} placeholder in Module_ratatoskr.asp`);
}

const outRes = "dist/res";
await mkdir(outRes, { recursive: true });
const bundle = `ratatoskr-app.${revision}`;
for (const { extension, data } of assets) {
  await writeFile(`${outRes}/${bundle}.${extension}`, data);
}
await writeFile("dist/Module_ratatoskr.asp", template.replace(PLACEHOLDER, revision));

// Keep only the current fingerprinted pair in dist/res.
for (const name of await readdir(outRes)) {
  if (/^ratatoskr-app(?:\.[0-9a-f]{20})?\.(js|css)$/.test(name) && !name.startsWith(bundle + ".")) {
    await unlink(`${outRes}/${name}`);
  }
}

console.log(`revision: ${revision}`);
console.log("Largest JS inputs (bytes in output):");
for (const [path, input] of Object.entries(shippedModules)
  .sort((a, b) => b[1].bytesInOutput - a[1].bytesInOutput)
  .slice(0, 8)) {
  console.log(`${input.bytesInOutput}  ${path}`);
}
