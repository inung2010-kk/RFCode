import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { rfProBoundary, rfProGuard } from './rf-pro-boundary.mjs';

function fixture(run) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'rf-pro-boundary-')));
  try {
    const checkout = join(root, 'checkout');
    const ui = join(checkout, 'ui');
    const vendor = join(root, 'private');
    mkdirSync(ui, { recursive: true }); mkdirSync(vendor);
    writeFileSync(join(vendor, 'package.json'), JSON.stringify({private:true,main:'synthetic-entry.tsx'}));
    writeFileSync(join(vendor, 'synthetic-entry.tsx'), '// synthetic RF test entry\n');
    run({ root, checkout, ui, vendor });
  } finally { rmSync(root, { recursive: true, force: true }); }
}
const options = f => ({ checkoutRoot: f.checkout, uiRoot: f.ui, env: {}, licensed: true });
const config = f => ({ root: f.ui, cacheDir: join(f.root, 'cache'), build: { sourcemap: false, outDir: join(f.root, 'output') } });

test('public build needs neither vendor nor credentials', () => fixture(f => {
  const result = rfProBoundary({ ...options(f), licensed: false });
  assert.equal(result.private, false);
  assert.equal(result.entry, join(f.ui, 'src/rf-pro/stub.tsx'));
  assert.equal(rfProBoundary({ ...options(f), licensed:false, env:{RF_PRIVATE_VENDOR_ROOT:f.vendor} }).private, false);
}));
test('licensed builds fail closed without private sources', () => fixture(f => {
  assert.throws(() => rfProBoundary({ ...options(f), licensed: true }), /requires/);
  assert.throws(() => rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: join(f.root, 'absent') } }));
}));
test('only explicit absolute external root is accepted', () => fixture(f => {
  for (const root of ['../private', f.checkout, f.ui, f.root]) {
    assert.throws(() => rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: root } }));
  }
  const result = rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: f.vendor } });
  assert.equal(result.private, true);
  assert.equal(result.entry, join(f.vendor, 'synthetic-entry.tsx'));
}));
test('entry symlink cannot escape private root', () => fixture(f => {
  rmSync(join(f.vendor, 'synthetic-entry.tsx'));
  const outside = join(f.root, 'outside.tsx'); writeFileSync(outside, '// synthetic');
  symlinkSync(outside, join(f.vendor, 'synthetic-entry.tsx'));
  assert.throws(() => rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: f.vendor } }), /Invalid/);
}));
test('default mode does not inspect the private environment at all', () => fixture(f => {
  const env = new Proxy({}, { get() { throw new Error('Environment was read'); } });
  assert.equal(rfProBoundary({ checkoutRoot:f.checkout, uiRoot:f.ui, env }).private, false);
}));
test('private manifest requires explicit private status and a local entry', () => fixture(f => {
  const opts = { ...options(f), env:{RF_PRIVATE_VENDOR_ROOT:f.vendor} };
  for (const manifest of [{main:'synthetic-entry.tsx'}, {private:false,main:'synthetic-entry.tsx'},
    {private:true}, {private:true,main:'../outside.tsx'}, {private:true,main:'/absolute.tsx'},
    {private:true,main:'.'}, {private:true,main:'..'}, {private:true,main:'nested/entry.tsx'},
    {private:true,main:'nested\\entry.tsx'}]) {
    writeFileSync(join(f.vendor,'package.json'),JSON.stringify(manifest));
    assert.throws(() => rfProBoundary(opts), /Invalid private manifest/);
  }
}));
test('private manifest cannot be supplied by an escaping symlink', () => fixture(f => {
  rmSync(join(f.vendor,'package.json'));
  const outside=join(f.root,'outside.json'); writeFileSync(outside,'{"private":true,"main":"synthetic-entry.tsx"}');
  symlinkSync(outside,join(f.vendor,'package.json'));
  assert.throws(() => rfProBoundary({ ...options(f), env:{RF_PRIVATE_VENDOR_ROOT:f.vendor} }), /Invalid private manifest/);
}));
test('oversize private manifest fails before parsing', () => fixture(f => {
  writeFileSync(join(f.vendor,'package.json'),' '.repeat(65537));
  assert.throws(() => rfProBoundary({ ...options(f), env:{RF_PRIVATE_VENDOR_ROOT:f.vendor} }), /Invalid private manifest/);
}));
test('an otherwise valid entry inside or above checkout cannot become private', () => fixture(f => {
  for (const root of [f.checkout, f.ui, f.root]) {
    writeFileSync(join(root, 'synthetic-entry.tsx'), '// synthetic RF entry');
    assert.throws(() => rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: root } }), /overlaps/);
  }
  const link = join(f.root, 'vendor-link'); symlinkSync(f.ui, link);
  assert.throws(() => rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: link } }), /overlaps/);
}));
test('source maps are refused even for public builds', () => fixture(f => {
  const plugin = rfProGuard(rfProBoundary({ ...options(f), licensed: false }), f.checkout);
  for (const sourcemap of [true, 'inline', 'hidden', undefined]) {
    const c = config(f); c.build.sourcemap = sourcemap;
    assert.throws(() => plugin.configResolved(c), /Source maps/);
  }
}));
test('private output/cache never enter checkout or overwrite vendor', () => fixture(f => {
  const plugin = rfProGuard(rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: f.vendor } }), f.checkout);
  assert.doesNotThrow(() => plugin.configResolved(config(f)));
  for (const outDir of [join(f.ui, 'dist'), f.root, join(f.vendor, 'dist')]) {
    const c = config(f); c.build.outDir = outDir;
    assert.throws(() => plugin.configResolved(c), /separate/);
  }
  const c = config(f); c.cacheDir = join(f.checkout, '.cache');
  assert.throws(() => plugin.configResolved(c), /cache/);
}));
test('prospective output symlink into checkout is refused', () => fixture(f => {
  const link = join(f.root, 'output-link'); symlinkSync(f.ui, link);
  const plugin = rfProGuard(rfProBoundary({ ...options(f), env: { RF_PRIVATE_VENDOR_ROOT: f.vendor } }), f.checkout);
  const c = config(f); c.build.outDir = join(link, 'not-created-yet');
  assert.throws(() => plugin.configResolved(c), /separate/);
  c.build.outDir = join(f.root, 'output'); c.cacheDir = join(link, 'cache');
  assert.throws(() => plugin.configResolved(c), /cache/);
}));
