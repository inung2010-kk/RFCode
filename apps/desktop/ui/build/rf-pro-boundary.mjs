import { readFileSync, realpathSync, statSync } from 'node:fs';
import { isAbsolute, relative, resolve, sep } from 'node:path';

const CACHE_GUIDANCE = 'Licensed builds require an explicit absolute cacheDir outside checkout and vendor; set cacheDir in Vite config.';

function requireCacheDir(cacheDir) {
  if (typeof cacheDir !== 'string' || !isAbsolute(cacheDir)) throw new Error(CACHE_GUIDANCE);
}

function inside(parent, child) {
  const path = relative(parent, child);
  if (path === '' || (!isAbsolute(path) && path !== '..' && !path.startsWith(`..${sep}`))) return true;
  // Native realpath does not collapse every filesystem alias (for example firmlinks).
  // Compare the existing parent's identity with each existing ancestor of the child.
  // Missing output/cache suffixes are allowed; other filesystem failures stay fatal.
  let identity;
  try { identity = statSync(parent, { bigint: true }); }
  catch (error) { if (error.code === 'ENOENT') return false; throw error; }
  let ancestor = child;
  for (;;) {
    try {
      const candidate = statSync(ancestor, { bigint: true });
      if (identity.dev === candidate.dev && identity.ino === candidate.ino) return true;
    } catch (error) { if (error.code !== 'ENOENT') throw error; }
    const next = resolve(ancestor, '..');
    if (next === ancestor) return false;
    ancestor = next;
  }
}

function futurePath(path) {
  let ancestor = path;
  const suffix = [];
  for (;;) {
    try { return resolve(realpathSync.native(ancestor), ...suffix); }
    catch (error) {
      if (error.code !== 'ENOENT') throw error;
      const parent = resolve(ancestor, '..');
      if (parent === ancestor) throw error;
      suffix.unshift(relative(parent, ancestor));
      ancestor = parent;
    }
  }
}

/** RF-authored build boundary. No private code, acquisition, or environment injection. */
export function rfProBoundary({ checkoutRoot, uiRoot, env = process.env, licensed = false }) {
  const checkout = realpathSync.native(checkoutRoot);
  const ui = realpathSync.native(uiRoot);
  if (!inside(checkout, ui)) throw new Error('UI must belong to the checkout');
  if (!licensed) return { entry: resolve(ui, 'src/rf-pro/stub.tsx'), private: false };
  const configured = env.RF_PRIVATE_VENDOR_ROOT;
  if (!configured) throw new Error('Licensed build requires RF_PRIVATE_VENDOR_ROOT');
  if (!isAbsolute(configured)) throw new Error('Private vendor root must be absolute');
  const root = realpathSync.native(configured);
  if (inside(checkout, root) || inside(root, checkout)) throw new Error('Private vendor root overlaps checkout');
  const manifestPath = realpathSync.native(resolve(root, 'package.json'));
  if (!inside(root, manifestPath) || statSync(manifestPath).size > 65536) throw new Error('Invalid private manifest');
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const main = manifest.main;
  if (manifest.private !== true || typeof main !== 'string' || !main ||
      isAbsolute(main) || /[\\/]/.test(main) || main === '..' || main === '.') {
    throw new Error('Invalid private manifest');
  }
  const entry = realpathSync.native(resolve(root, main));
  if (!inside(root, entry) || !statSync(entry).isFile()) throw new Error('Invalid private entry');
  return { entry, private: true, root };
}

/** Use as a Vite plugin. Enforce at resolved-config time, after all config overrides. */
export function rfProGuard(boundary, checkoutRoot) {
  const checkout = realpathSync.native(checkoutRoot);
  return {
    name: 'rf-private-build-boundary',
    enforce: 'post',
    config(config) {
      // Require a deliberate setting before Vite supplies its checkout-local default.
      if (boundary.private) requireCacheDir(config.cacheDir);
    },
    configResolved(config) {
      if (config.build.sourcemap !== false) throw new Error('Source maps are disabled');
      if (!boundary.private) return;
      // Native realpath restores on-disk case; retain only genuinely missing suffixes.
      const destination = futurePath(resolve(config.root, config.build.outDir));
      if (inside(checkout, destination) || inside(destination, checkout) ||
          inside(boundary.root, destination) || inside(destination, boundary.root)) {
        throw new Error('Private build output must be separate from checkout and vendor');
      }
      requireCacheDir(config.cacheDir);
      const cache = futurePath(resolve(config.root, config.cacheDir));
      if (inside(checkout, cache) || inside(cache, checkout) ||
          inside(boundary.root, cache) || inside(cache, boundary.root)) {
        throw new Error(CACHE_GUIDANCE);
      }
    },
  };
}
