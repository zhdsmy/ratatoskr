import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { build } from "esbuild";
import { buildTrimmed, iconWeightsOf } from "../scripts/icon-weights.mjs";

const weights = (text) => Object.fromEntries([...iconWeightsOf(text, "m.tsx")].map(([icon, w]) => [icon, [...w].sort()]));

test("icon weights follow aliases, multi-line imports and compiled calls", () => {
  assert.deepEqual(weights('import { ArrowDownIcon as Arrow } from "@phosphor-icons/react/dist/csr/ArrowDown";\nconst a = <Arrow weight="bold" />;'), {
    ArrowDown: ["bold", "regular"],
  });
  const root = 'import {\n  CheckIcon as Tick,\n  MinusIcon,\n  type IconProps,\n} from "@phosphor-icons/react";\n';
  assert.deepEqual(weights(`${root}jsx(Tick, {\n\tsize: 12,\n\tweight: "bold"\n});\njsx(MinusIcon, {});`), { Check: ["bold", "regular"], Minus: ["regular"] });
  // A ternary of literals keeps every branch.
  assert.deepEqual(weights('import { ArrowDownIcon } from "@phosphor-icons/react/dist/csr/ArrowDown";\n<ArrowDownIcon weight={open ? "bold" : "fill"} />'), {
    ArrowDown: ["bold", "fill", "regular"],
  });
  // A weight on another element may reach any icon of the module.
  assert.deepEqual(weights(`${root}<Text weight="bold"><Tick /></Text>`), { Check: ["bold", "regular"], Minus: ["bold", "regular"] });
  assert.deepEqual(weights('import type { IconProps } from "@phosphor-icons/react";\nconst w = { weight: dynamic };'), {});
});

test("an icon weight that cannot be proved fails, naming the module and the icon", () => {
  const head = 'import { ArrowDownIcon as Arrow } from "@phosphor-icons/react/dist/csr/ArrowDown";\n';
  for (const use of ["<Arrow weight={w} />", "jsx(Arrow, { weight })", 'jsx(Arrow, { weight: big ? "bold" : w })']) {
    assert.throws(() => iconWeightsOf(head + use, "src/m.tsx"), /src\/m\.tsx: the weight of ArrowDown/, use);
  }
  assert.throws(() => iconWeightsOf('import * as P from "@phosphor-icons/react";', "src/m.tsx"), /import \*/);
});

/** Builds `source` as an entry with the trimmed weights and renders it. */
async function render(t, source) {
  const dir = await mkdtemp(join(tmpdir(), "ratatoskr-icons-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const entry = join(dir, "entry.jsx");
  await writeFile(entry, `import { renderToStaticMarkup } from "react-dom/server";\n${source}`);
  const result = await buildTrimmed(build, {
    entryPoints: [entry],
    bundle: true,
    format: "cjs",
    platform: "node",
    jsx: "automatic",
    write: false,
    nodePaths: [new URL("../node_modules", import.meta.url).pathname],
    define: { "process.env.NODE_ENV": '"production"' },
    logLevel: "silent",
  });
  const out = join(dir, "out.cjs");
  await writeFile(out, result.outputFiles[0].contents);
  return createRequire(out)(out).html;
}

test("an aliased icon drawn bold renders its bold paths", async (t) => {
  const html = await render(t, [
    'import { ArrowDownIcon as Arrow } from "@phosphor-icons/react/dist/csr/ArrowDown";',
    'export const html = renderToStaticMarkup(<Arrow weight="bold" />);',
  ].join("\n"));
  assert.ok((html.match(/<path/g) ?? []).length > 0, html);
});

test("a build with a dynamic icon weight fails", async (t) => {
  await assert.rejects(
    render(t, [
      'import { ArrowDownIcon as Arrow } from "@phosphor-icons/react/dist/csr/ArrowDown";',
      "export const html = (w) => renderToStaticMarkup(<Arrow weight={w} />);",
    ].join("\n")),
    /entry\.jsx: the weight of ArrowDown/,
  );
});

test("comments and quoted spread properties retain real paths, ambiguous expressions fail closed", async (t) => {
  const head = 'import { /* note */ ArrowDownIcon as Arrow } from "@phosphor-icons/react/dist/csr/ArrowDown";\n';
  for (const props of ['weight="bold"', '{...{"weight": "fill"}}']) {
    const html = await render(t, head + `export const html = renderToStaticMarkup(<Arrow ${props} />);`);
    assert.match(html, /<path/);
  }
  for (const props of ['weight={a ? (b ? "fill" : w) : "bold"}', '{...{[key]: "bold"}}', '{...props}']) {
    await assert.rejects(render(t, head + `export const html = (a,b,w,key,props) => renderToStaticMarkup(<Arrow ${props} />);`), /entry\.jsx: the weight of ArrowDown/);
  }
});
