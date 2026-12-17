// Each Phosphor icon ships all six weights; the page draws only a few. A
// first build finds the weights each shipped module draws, per icon; a second
// ships the trimmed definitions; the check after it fails if a shipped module
// asks for a weight that is not kept. A chunk that bundles its own icon
// definitions (Kumo's toast) keeps the weights it names.
import { readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { API } from "typescript/unstable/sync";
import { SyntaxKind as K } from "typescript/unstable/ast";
import { createVirtualFileSystem } from "typescript/unstable/fs";
import { Fragment } from "react";

const ICON_DEFS = /[\\/]@phosphor-icons[\\/]react[\\/]dist[\\/]defs[\\/](\w+)\.es\.js$/;
const NOT_ICONS = new Set(["Icon", "IconBase", "IconContext", "IconProps", "IconWeight", "SSRBase"]);
const WEIGHTS = new Set(["thin", "light", "regular", "bold", "fill", "duotone"]);

// TypeScript 7 exposes syntax trees through a project snapshot. Parse only
// the input, without resolving its imports or reading a user's tsconfig.
function parse(text, path) {
  const file = `/icons/input.${path.endsWith(".ts") ? "ts" : "tsx"}`;
  const config = "/icons/tsconfig.json";
  const api = new API({ fs: createVirtualFileSystem({
    [config]: JSON.stringify({ files: [file], compilerOptions: { noLib: true, noResolve: true, types: [] } }),
    [file]: text,
  }) });
  try {
    const program = api.updateSnapshot({ openProjects: [config] }).getProjects()[0].program;
    const tree = program.getSourceFile(file);
    if (!tree || program.getSyntacticDiagnostics(file).length) throw new Error(`${path}: cannot parse icon uses`);
    return tree;
  } finally {
    api.close();
  }
}

function literalWeights(node) {
  if (!node) return null;
  switch (node.kind) {
    case K.StringLiteral:
    case K.NoSubstitutionTemplateLiteral:
      return WEIGHTS.has(node.text) ? [node.text] : null;
    case K.JsxExpression:
    case K.ParenthesizedExpression:
    case K.AsExpression:
    case K.SatisfiesExpression:
      return literalWeights(node.expression);
    case K.ConditionalExpression: {
      const yes = literalWeights(node.whenTrue);
      const no = literalWeights(node.whenFalse);
      return yes && no && [...yes, ...no];
    }
    default:
      return null;
  }
}

export function iconWeightsOf(text, path) {
  if (!text.includes("@phosphor-icons/react")) return new Map();
  const file = parse(text, path);
  const imports = new Map();
  for (const node of file.statements) {
    if (node.kind !== K.ImportDeclaration) continue;
    const mod = /^@phosphor-icons\/react(?:\/dist\/csr\/(\w+))?$/.exec(node.moduleSpecifier.text);
    const clause = node.importClause;
    if (!mod || !clause || clause.isTypeOnly) continue;
    if (mod[1] && clause.name) imports.set(clause.name.text, mod[1]);
    if (clause.namedBindings?.kind === K.NamespaceImport) throw new Error(`${path}: "import *" hides the icon name`);
    for (const part of clause.namedBindings?.elements ?? []) {
      const name = (part.propertyName ?? part.name).text;
      if (!part.isTypeOnly && !NOT_ICONS.has(name)) imports.set(part.name.text, mod[1] ?? name.replace(/Icon$/, ""));
    }
  }
  const icons = [...new Set(imports.values())];
  const out = new Map(icons.map((icon) => [icon, new Set(["regular"])]));
  if (!icons.length) return out;

  function props(node, icon) {
    const fail = () => { throw new Error(`${path}: the weight of ${icon ?? icons.join(", ")} cannot be proved`); };
    if (!node || node.kind === K.NullKeyword) return;
    if (node.kind === K.ParenthesizedExpression || node.kind === K.AsExpression) return props(node.expression, icon);
    if (!node.properties) {
      if (icon) fail();
      return;
    }
    for (const attr of node.properties) {
      if (attr.kind === K.SpreadAssignment || attr.kind === K.JsxSpreadAttribute) {
        props(attr.expression, icon);
        continue;
      }
      if (attr.name?.kind === K.ComputedPropertyName) {
        if (icon) fail();
        continue;
      }
      if (attr.name?.text !== "weight") continue;
      const weights = literalWeights(attr.initializer);
      if (!weights) fail();
      for (const item of icon ? [icon] : icons) for (const w of weights) out.get(item).add(w);
    }
  }
  function visit(node) {
    if (node.kind === K.JsxSelfClosingElement || node.kind === K.JsxOpeningElement) {
      props(node.attributes, imports.get(node.tagName.text));
    } else if (node.kind === K.CallExpression) {
      const callee = node.expression;
      const icon = imports.get(node.arguments[0]?.text);
      if (icon || ["jsx", "jsxs", "jsxDEV", "createElement"].includes(callee.name?.text ?? callee.text)) {
        props(node.arguments[1], icon);
      }
    }
    node.forEachChild(visit);
  }
  visit(file);
  return out;
}

function iconCode(node) {
  if (node === null || node === undefined || typeof node === "boolean") return "null";
  if (typeof node !== "object") return JSON.stringify(node);
  const { children, ...props } = node.props;
  const kids = children === undefined ? [] : [children].flat();
  const type = node.type === Fragment ? "e.Fragment" : JSON.stringify(node.type);
  const attrs = Object.keys(props).length > 0 ? JSON.stringify(props) : "null";
  return `e.createElement(${[type, attrs, ...kids.map(iconCode)].join(",")})`;
}

/** The esbuild plugin; `state.kept` (icon -> weights) is null in the first pass: keep all. */
function iconPlugin(state) {
  return {
    name: "icon-weights",
    setup(b) {
      b.onLoad({ filter: ICON_DEFS }, async (args) => {
        const name = ICON_DEFS.exec(args.path)[1];
        const { default: weights } = await import(pathToFileURL(args.path).href);
        const keep = state.kept === null ? [...weights.keys()] : [...(state.kept.get(name) ?? ["regular"])];
        const kept = keep.filter((w) => weights.has(w)).map((w) => `[${JSON.stringify(w)},${iconCode(weights.get(w))}]`);
        return {
          loader: "js",
          resolveDir: dirname(args.path),
          contents: `import * as e from "react";export default new Map([${kept.join(",")}]);`,
        };
      });
      b.onLoad({ filter: /[\\/]@cloudflare[\\/]kumo[\\/]dist[\\/]chunks[\\/][\w-]+\.js$/ }, async (args) => {
        const text = await readFile(args.path, "utf8");
        if (!text.includes("/@phosphor-icons/react/dist/defs/")) return undefined;
        // Only when every weight the chunk passes is a literal: then those are all it draws.
        const literal = [...text.matchAll(/\bweight:\s*"([a-z]+)"/g)].map((m) => m[1]);
        const defaults = text.match(/\bweight:\s*\w+\s*=\s*"regular"/g)?.length ?? 0;
        if (literal.length + defaults !== (text.match(/\bweight:/g)?.length ?? 0)) return undefined;
        const used = new Set(["regular", ...literal]);
        const region = /(\/\/#region [^\n]*\/defs\/\w+\.es\.js\nconst [\w$]+ = \/\* @__PURE__ \*\/ new Map\(\[\n)([\s\S]*?)(\n\]\);)/g;
        const contents = text.replace(region, (_, head, body, tail) => {
          const entries = body.split(/\n(?=\t\[")/).map((e) => e.replace(/,\s*$/, ""));
          return head + entries.filter((e) => used.has(/^\t\["(\w+)"/.exec(e)?.[1] ?? "")).join(",\n") + tail;
        });
        return { contents, loader: "js", resolveDir: dirname(args.path) };
      });
    },
  };
}

/** Icon -> weights over every shipped module of a build (metafile, one output). */
async function usedWeights(result, cwd) {
  const out = new Map();
  for (const [path, item] of Object.entries(Object.values(result.metafile.outputs)[0].inputs)) {
    if (item.bytesInOutput === 0 || path.includes("@phosphor-icons/") || !/\.[cm]?[jt]sx?$/.test(path)) continue;
    for (const [icon, weights] of iconWeightsOf(await readFile(resolve(cwd, path), "utf8"), path)) {
      out.set(icon, new Set([...(out.get(icon) ?? []), ...weights]));
    }
  }
  return out;
}

/** Builds `options` (metafile on, one output) twice with trimmed icon weights. */
export async function buildTrimmed(build, options) {
  const state = { kept: null };
  const opts = { ...options, metafile: true, plugins: [...(options.plugins ?? []), iconPlugin(state)] };
  const cwd = options.absWorkingDir ?? process.cwd();
  state.kept = await usedWeights(await build(opts), cwd);
  const result = await build(opts);
  for (const [icon, weights] of await usedWeights(result, cwd)) {
    for (const w of weights) if (!state.kept.get(icon)?.has(w)) throw new Error(`${icon} is drawn ${w} but that weight is not kept`);
  }
  return Object.assign(result, { iconWeights: state.kept });
}
