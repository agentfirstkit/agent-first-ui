// The manifest of the renderer conformance cases: the catalog version the cases are written against, the wire format
// they are written in, and every case and the schema by path and the sha256 of its bytes. A renderer that is not
// written in Rust reads this file, and only this file, to find the cases and to know it runs the published ones.
//
//   node tests/renderer_conformance_manifest.mjs --write [SPEC]   regenerates it (scripts/test.sh generate)
//   node tests/renderer_conformance_manifest.mjs --check [SPEC]   fails if it is stale (scripts/test.sh static, package)
//
// SPEC is the spec directory the cases are read from, `spec` by default; the package gate points it at the spec of
// the unpacked crate.
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const spec = process.argv[3] ?? 'spec';
const root = join(spec, 'afui-view-v1/conformance/renderer');
const catalog = JSON.parse(readFileSync(join(spec, 'afui-view-v1/catalog.json'), 'utf8'));
const hash = path => createHash('sha256').update(readFileSync(join(root, path))).digest('hex');
const cases = readdirSync(join(root, 'kept')).sort()
  .filter(name => name.endsWith('.json'))
  .map(name => {
    const path = `kept/${name}`;
    return { path, sha256: hash(path) };
  });
const wires = new Set(cases.map(({ path }) => JSON.parse(readFileSync(join(root, path), 'utf8')).wire));
if (wires.size !== 1) throw new Error(`the cases are written in ${wires.size} wire formats: ${[...wires].join(', ')}`);
const manifest = {
  catalog_version: catalog.version,
  wire: [...wires][0],
  schema: { path: 'schema.json', sha256: hash('schema.json') },
  cases,
};
const text = JSON.stringify(manifest, null, 2) + '\n';
const file = join(root, 'manifest.json');
const mode = process.argv[2];
if (mode === '--write') writeFileSync(file, text);
else if (mode === '--check') {
  let current = '';
  try { current = readFileSync(file, 'utf8'); } catch { /* A missing manifest is a stale one. */ }
  if (current !== text) {
    process.stderr.write(`${file} is stale: run scripts/test.sh generate\n`);
    process.exit(1);
  }
} else {
  process.stderr.write('usage: renderer_conformance_manifest.mjs --write|--check [SPEC]\n');
  process.exit(2);
}
