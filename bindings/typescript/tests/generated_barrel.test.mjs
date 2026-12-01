import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import * as barrel from '../dist/index.js';

const packageDir = fileURLToPath(new URL('../', import.meta.url));
const repoDir = path.resolve(packageDir, '../..');
const facades = ['cmis', 'sff8636', 'sff8472', 'sff_signals', 'canonical'];

test('generated package barrel preserves facade exports and unambiguous generated names', async () => {
  const index = fs.readFileSync(path.join(packageDir, 'index.ts'), 'utf8');
  assert.match(index, /^export type \* from "\.\/src\/types\.js";$/m);
  const modules = [...index.matchAll(/^export \* from "(\.\/.+\.js)";$/gm)].map(([, module]) => module);
  assert.equal(modules.length, new Set(modules).size);
  for (const facade of facades) {
    assert.ok(modules.includes(`./src/${facade}.js`), `missing facade: ${facade}`);
  }
  for (const module of [
    'enums/cmis_media_interface', 'enums/sff8024_identifier', 'cmis_lower_memory',
    'sff8636_lower_memory', 'page_a0h_base_memory',
  ]) {
    assert.ok(modules.includes(`./generated/${module}.js`), `missing legacy export: ${module}`);
  }
  for (const module of modules) {
    const exports = await import(new URL(`../dist/${module.slice(2)}`, import.meta.url));
    for (const [name, value] of Object.entries(exports)) {
      assert.equal(barrel[name], value, `${name} from ${module} is missing or shadowed`);
    }
  }
});

test('a new schema enum becomes importable from the generated package barrel', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'openxcvr-generated-barrel-'));
  const packagePath = path.join(root, 'bindings/typescript');
  const schemas = path.join(root, 'schemas');
  const generated = path.join(packagePath, 'generated');
  const index = path.join(packagePath, 'index.ts');
  function write(dir, file, text) {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, file), text);
  }
  function enumSchema(id) {
    return `schema: openxcvr.enum.v2\nkind: enum\nid: ${id}\ntitle: Synthetic enum\nentries:\n  - { value: 7, name: ready }\n`;
  }
  function regenerate(spec) {
    execFileSync('cargo', [
      'run', '-q', '-p', 'openxcvr-codegen', '--', 'generate',
      '--schemas', schemas, '--spec', spec, '--lang', 'typescript', '--out', generated,
    ], { cwd: repoDir, stdio: 'pipe' });
  }
  try {
    for (const [spec, id] of [['cmis', 'CmisSample'], ['sff-8636', 'Sff8636Sample'], ['sff-8472', 'Sff8472Sample']]) {
      const namespace = path.join(schemas, spec);
      write(namespace, '_index.yaml', 'kind: memory_map\nincludes: [enum.yaml]\n');
      write(namespace, 'enum.yaml', enumSchema(id));
    }
    for (const spec of ['cmis', 'sff-8636', 'sff-8472']) regenerate(spec);
    const before = fs.readFileSync(index, 'utf8');
    const sfp = path.join(schemas, 'sff-8472');
    write(sfp, '_index.yaml', 'kind: memory_map\nincludes: [enum.yaml, added.yaml]\n');
    write(sfp, 'added.yaml', enumSchema('SyntheticBarrelEnum'));
    write(generated, 'stale.ts', 'export const Stale = true;\n');
    regenerate('sff-8472');
    const added = 'export * from "./generated/enums/synthetic_barrel_enum.js";\n';
    const after = fs.readFileSync(index, 'utf8');
    assert.ok(after.includes(added));
    assert.equal(after.replace(added, ''), before);

    // Provide only the unrelated facade modules needed to compile the synthetic package.
    for (const facade of facades) write(path.join(packagePath, 'src'), `${facade}.ts`, 'export {};\n');
    write(path.join(packagePath, 'src'), 'types.ts', 'export type Example = number;\n');
    write(packagePath, 'package.json', '{"type":"module"}\n');
    execFileSync(process.execPath, [
      path.join(packageDir, 'node_modules/typescript/bin/tsc'), '--module', 'NodeNext',
      '--target', 'ES2020', '--strict', '--outDir', 'dist', 'index.ts',
    ], { cwd: packagePath, stdio: 'pipe' });
    const { SyntheticBarrelEnum, SyntheticBarrelEnumLabel, Stale } =
      await import(pathToFileURL(path.join(packagePath, 'dist/index.js')));
    assert.equal(SyntheticBarrelEnum.Ready, 7);
    assert.equal(SyntheticBarrelEnumLabel(7), 'ready');
    assert.equal(Stale, undefined);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
