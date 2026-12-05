// A Vite plugin (no dependencies) that writes dist/THIRD-PARTY-NOTICES-UI.txt: the
// license text of every npm package whose code ends up in the bundle (plan §18.1). The
// binary embeds dist/, and `aircurtain licenses` prints this file after the Rust notices.
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

export const NOTICES_FILE = 'THIRD-PARTY-NOTICES-UI.txt';

// Bundled without being imported as a module: Tailwind's base styles.
const ALWAYS = ['tailwindcss'];
const LICENSE_FILE = /^(licen[cs]e|copying|notice)([.-].*)?$/i;

/** The nearest package (with a name and a version) containing `file`, inside node_modules. */
function packageOf(file) {
  const clean = file.split('?')[0].replace(/^\0+/, '');
  const at = clean.replaceAll('\\', '/').lastIndexOf('/node_modules/');
  if (at < 0) return null;
  let dir = dirname(clean);
  while (dir.length > at) {
    const manifest = join(dir, 'package.json');
    if (existsSync(manifest)) {
      const pkg = JSON.parse(readFileSync(manifest, 'utf8'));
      if (pkg.name && pkg.version) return { dir, pkg };
    }
    const parent = dirname(dir);
    if (parent === dir) break;
    dir = parent;
  }
  return null;
}

function licenseText(dir) {
  const files = readdirSync(dir)
    .filter((name) => LICENSE_FILE.test(name))
    .sort();
  return files.map((name) => readFileSync(join(dir, name), 'utf8').trim()).join('\n\n');
}

function licenseName(pkg) {
  if (typeof pkg.license === 'string') return pkg.license;
  if (pkg.license?.type) return pkg.license.type;
  if (Array.isArray(pkg.licenses)) return pkg.licenses.map((l) => l.type).join(' OR ');
  return 'UNKNOWN';
}

/** The notices for these packages, sorted by name. */
export function notices(packages) {
  const sorted = [...packages.values()].sort((a, b) =>
    `${a.pkg.name}@${a.pkg.version}`.localeCompare(`${b.pkg.name}@${b.pkg.version}`),
  );
  let text =
    'aircurtain UI third-party notices\n\n' +
    `The browser UI bundles code from these ${sorted.length} npm packages.\n`;
  for (const { dir, pkg } of sorted) {
    const declared = licenseName(pkg);
    const license = declared === 'UNKNOWN' ? 'see the license text' : declared;
    text += `\n== ${pkg.name} ${pkg.version} (${license})\n\n`;
    text += licenseText(dir) || `No license file is included; the package declares ${license}.`;
    text += '\n';
  }
  return text;
}

/** @returns {import('vite').Plugin} */
export function uiLicenses() {
  return {
    name: 'aircurtain-ui-licenses',
    apply: 'build',
    generateBundle() {
      const packages = new Map();
      const add = (found) => {
        if (found) packages.set(`${found.pkg.name}@${found.pkg.version}`, found);
      };
      for (const id of this.getModuleIds()) add(packageOf(id));
      for (const name of ALWAYS) {
        add(packageOf(join(import.meta.dirname, '..', 'node_modules', name, 'package.json')));
      }
      // A package needs a license field or a license file (svelte-toolbelt has only the file).
      const unknown = [...packages.values()].filter(
        ({ dir, pkg }) => licenseName(pkg) === 'UNKNOWN' && !licenseText(dir),
      );
      if (unknown.length > 0) {
        this.error(`no license found for ${unknown.map(({ pkg }) => pkg.name).join(', ')}`);
      }
      this.emitFile({ type: 'asset', fileName: NOTICES_FILE, source: notices(packages) });
    },
  };
}
