// Builds the Tauri updater manifest (latest.json) from the signed build artifacts.
// usage: node latest-json.mjs <dist dir> <tag> <owner/repo>  > latest.json
import fs from "node:fs";
import path from "node:path";

const [dist, tag, repo] = process.argv.slice(2);
const files = [];
(function walk(d) {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const p = path.join(d, e.name);
    if (e.isDirectory()) { if (e.name !== "tools") walk(p); } else files.push(p);
  }
})(dist);

// the file the updater downloads, per platform; its .sig sits beside it
const want = {
  "windows-x86_64": (f) => /[\\/]nsis[\\/].*-setup\.exe$/.test(f),
  // MSI installs update through the MSI, so Windows never sees two installers for one app
  "windows-x86_64-msi": (f) => /[\\/]msi[\\/].*\.msi$/.test(f),
  "darwin-aarch64": (f) => /\.app\.tar\.gz$/.test(f),
  "linux-x86_64": (f) => /[\\/]appimage[\\/][^\\/]+\.AppImage$/.test(f),
};
const platforms = {};
for (const [key, match] of Object.entries(want)) {
  const f = files.find(match);
  if (!f || !fs.existsSync(f + ".sig")) { console.error(`skip ${key}: no signed file`); continue; }
  platforms[key] = {
    signature: fs.readFileSync(f + ".sig", "utf8").trim(),
    url: `https://github.com/${repo}/releases/download/${tag}/${path.basename(f)}`,
  };
}
if (!Object.keys(platforms).length) { console.error("no signed artifacts found"); process.exit(1); }
console.log(JSON.stringify({
  version: tag.replace(/^v/, ""),
  notes: `https://github.com/${repo}/releases/tag/${tag}`,
  pub_date: new Date().toISOString(),
  platforms,
}, null, 2));
