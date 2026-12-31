// Writes the licence notices of the open-source code inside an app to
// apps/<app>/src-tauri/notices/THIRD-PARTY-NOTICES.txt, which Tauri puts in the installers.
// Usage: node scripts/make-notices.mjs dev|generator. Runs as part of each app's `pnpm build`.
//
// It lists what goes into the build for this platform, and fails when it can't find a package's
// licence text, so nothing is left out silently.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { triple } from "./target.mjs";

const app = process.argv[2];
const NAMES = { dev: "meshbridge", generator: "meshbridge Generator" };
if (!NAMES[app]) throw new Error("Usage: node scripts/make-notices.mjs dev|generator");
const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const appDir = join(root, "apps", app);

const MIT = `Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;

// The licence file of the NuGet package Microsoft.Web.WebView2. The Rust package that contains the
// loader leaves it out.
const WEBVIEW2 = `Copyright (C) Microsoft Corporation. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
copyright notice, this list of conditions and the following disclaimer
in the documentation and/or other materials provided with the
distribution.
   * The name of Microsoft Corporation, or the names of its contributors
may not be used to endorse or promote products derived from this
software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.`;

const copyright = (...holders) => holders.map((h) => `Copyright (c) ${h}`).join("\n");

/** The licence files in a package's folder, without SPDX files, which only name a licence. */
function licenceTexts(dir, named) {
  const texts = [];
  const add = (path) => {
    const text = readFileSync(path, "utf8").replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n").replace(/[ \t]+$/gm, "").replace(/^\n+|\n+$/g, "");
    if (text) texts.push(text);
  };
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!/^(licen[cs]es?|copying|copyright|notice|unlicense)([-_.].*)?$/i.test(entry.name)) continue;
    if (/\.(spdx|rs|toml|json|html)$/i.test(entry.name)) continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) for (const f of readdirSync(path, { withFileTypes: true })) f.isFile() && add(join(path, f.name));
    else add(path);
  }
  if (!texts.length && named) add(resolve(dir, named));
  return texts;
}

/** Rust packages compiled into the app: its normal dependencies, not build or test ones. */
function rustPackages() {
  const args = ["metadata", "--format-version", "1", "--locked", "--filter-platform", triple];
  const meta = JSON.parse(execFileSync("cargo", args, { cwd: root, maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] }));
  const packages = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const seen = new Set();
  const queue = [meta.packages.find((p) => p.name === `meshbridge-${app}-app`).id];
  while (queue.length) {
    const id = queue.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((k) => k.kind === null)) queue.push(dep.pkg);
  }
  return [...seen].map((id) => packages.get(id)).filter((p) => p.source).map((p) => ({
    name: p.name,
    version: p.version,
    licence: p.license ?? "see below",
    authors: p.authors.map((a) => a.replace(/\s*<.*>$/, "")),
    url: `https://crates.io/crates/${p.name}/${p.version}`,
    repository: p.repository,
    texts: licenceTexts(dirname(p.manifest_path), p.license_file),
  }));
}

/** npm packages the web part of the app is built from. */
function npmPackages() {
  const found = new Map();
  const visit = (dir) => {
    const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
    const id = `${pkg.name}@${pkg.version}`;
    if (found.has(id)) return;
    const author = typeof pkg.author === "object" ? pkg.author.name : pkg.author;
    found.set(id, pkg.name.startsWith("@meshbridge/") ? null : {
      name: pkg.name,
      version: pkg.version,
      licence: pkg.license,
      authors: (pkg.authors ?? [author]).filter(Boolean).map((a) => a.replace(/\s*<.*>$/, "")),
      url: `https://www.npmjs.com/package/${pkg.name}/v/${pkg.version}`,
      texts: licenceTexts(dir),
    });
    for (const name of Object.keys(pkg.dependencies ?? {})) {
      let base = dir;
      while (!existsSync(join(base, "node_modules", name, "package.json"))) {
        if (dirname(base) === base) throw new Error(`${name}, needed by ${id}, isn't installed. Run pnpm install.`);
        base = dirname(base);
      }
      visit(realpathSync(join(base, "node_modules", name)));
    }
  };
  visit(appDir);
  return [...found.values()].filter(Boolean);
}

/** Code in the app that is in neither list. */
function otherSoftware() {
  const other = [{
    name: "Rust standard library",
    licence: "MIT OR Apache-2.0",
    url: "https://github.com/rust-lang/rust",
    texts: [`${copyright("The Rust Project Developers (see https://thanks.rust-lang.org)")}\n\n${MIT}`],
  }];
  if (triple.includes("windows")) other.push({
    name: "Microsoft Edge WebView2 loader",
    licence: "BSD-3-Clause",
    url: "https://www.nuget.org/packages/Microsoft.Web.WebView2",
    texts: [WEBVIEW2],
  });
  if (app === "generator") {
    const stamp = join(appDir, "src-tauri", "binaries", `meshbridge-uv-${triple}${triple.includes("windows") ? ".exe" : ""}.version`);
    const version = readFileSync(stamp, "utf8"); // written by fetch-uv.mjs
    other.push({
      name: "uv",
      version,
      licence: "MIT OR Apache-2.0",
      url: `https://github.com/astral-sh/uv/tree/${version} (its own dependencies are listed in Cargo.lock there)`,
      texts: [`${copyright("2025-2026 Astral Software Inc.", "2026 OpenAI")}\n\n${MIT}`],
    });
  }
  return other;
}

// Shorter files are notes such as "MIT OR Apache-2.0". They are kept, but aren't enough on their own.
const hasFullText = (p) => p.texts.some((t) => t.length > 400);
const label = (p) => (p.version ? `${p.name} ${p.version}` : p.name);
const byName = (a, b) => (label(a) < label(b) ? -1 : 1); // the same order on every computer
const sections = { "Rust packages": rustPackages(), "npm packages": npmPackages(), "Other software": otherSoftware() };
const all = Object.values(sections).flat();

// Some packages only name their licence. Use the text of a package from the same repository with the
// same licence, or else the standard text with the package's authors.
const mpl = all.flatMap((p) => p.texts).find((t) => t.startsWith("Mozilla Public License Version 2.0"));
const complete = all.filter(hasFullText);
for (const p of all.filter((p) => !hasFullText(p))) {
  const sibling = p.repository && complete.find((q) => q.repository === p.repository && q.licence === p.licence);
  if (sibling) p.texts.push(...sibling.texts);
  else if (/\bMIT\b/.test(p.licence)) p.texts.push(`${copyright(p.authors.join(", ") || `The ${p.name} authors`)}\n\n${MIT}`);
  else if (p.licence === "MPL-2.0" && mpl) p.texts.push(mpl);
  else throw new Error(`No licence text found for ${label(p)} (${p.licence}). Add it to scripts/make-notices.mjs.`);
}

const users = new Map(); // licence text -> the packages that use it
for (const p of [...all].sort(byName)) for (const t of new Set(p.texts)) users.set(t, [...(users.get(t) ?? []), label(p)]);

const line = "=".repeat(80);
const out = [
  `${NAMES[app]} contains the open-source software listed here. The licence texts follow the list.`,
  "Models you install are not part of the app and have their own licences.",
];
for (const [title, packages] of Object.entries(sections)) {
  out.push("", line, title, line, "");
  for (const p of packages.sort(byName)) out.push(`${label(p)} (${p.licence})`, `    ${p.url}`);
}
for (const [text, names] of users) out.push("", line, `Licence of: ${names.join(", ")}`, line, "", text);

const file = join(appDir, "src-tauri", "notices", "THIRD-PARTY-NOTICES.txt");
const content = `${out.join("\n")}\n`;
// Leave an unchanged file alone: a new date would make cargo rebuild the app.
if (!existsSync(file) || readFileSync(file, "utf8") !== content) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, content);
}
console.log(`Licence notices for ${NAMES[app]}: ${all.length} packages, ${users.size} texts, ${Math.round(content.length / 1024)} KB`);
