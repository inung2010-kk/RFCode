import { readFileSync, realpathSync, statSync } from 'node:fs';
import { isAbsolute, relative, resolve, sep } from 'node:path';

function inside(parent, child) {
  const path = relative(parent, child);
  return path === '' || (!isAbsolute(path) && path !== '..' && !path.startsWith(`..${sep}`));
}

function futurePath(path) {
  let ancestor = path;
  const suffix = [];
  for (;;) {
    try { return resolve(realpathSync(ancestor), ...suffix); }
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
  const checkout = realpathSync(checkoutRoot);
  const ui = realpathSync(uiRoot);
  if (!inside(checkout, ui)) throw new Error('UI must belong to the checkout');
  if (!licensed) return { entry: resolve(ui, 'src/rf-pro/stub.tsx'), private: false };
  const configured = env.RF_PRIVATE_VENDOR_ROOT;
  if (!configured) throw new Error('Licensed build requires RF_PRIVATE_VENDOR_ROOT');
  if (!isAbsolute(configured)) throw new Error('Private vendor root must be absolute');
  const root = realpathSync(configured);
  if (inside(checkout, root) || inside(root, checkout)) throw new Error('Private vendor root overlaps checkout');
  const manifestPath = realpathSync(resolve(root, 'package.json'));
  if (!inside(root, manifestPath) || statSync(manifestPath).size > 65536) throw new Error('Invalid private manifest');
  const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
  const main = manifest.main;
  if (manifest.private !== true || typeof main !== 'string' || !main ||
      isAbsolute(main) || /[\\/]/.test(main) || main === '..' || main === '.') {
    throw new Error('Invalid private manifest');
  }
  const entry = realpathSync(resolve(root, main));
  if (!inside(root, entry) || !statSync(entry).isFile()) throw new Error('Invalid private entry');
  return { entry, private: true, root };
}

/** Use as a Vite plugin. Enforce at resolved-config time, after all config overrides. */
export function rfProGuard(boundary, checkoutRoot) {
  const checkout = realpathSync(checkoutRoot);
  return {
    name: 'rf-private-build-boundary',
    enforce: 'post',
    configResolved(config) {
      if (config.build.sourcemap !== false) throw new Error('Source maps are disabled');
      if (!boundary.private) return;
      // The nearest existing ancestor catches symlinks even before outDir exists.
      const destination = futurePath(resolve(config.root, config.build.outDir));
      if (inside(checkout, destination) || inside(destination, checkout) ||
          inside(boundary.root, destination) || inside(destination, boundary.root)) {
        throw new Error('Private build output must be separate from checkout and vendor');
      }
      const cache = futurePath(resolve(config.root, config.cacheDir));
      if (inside(checkout, cache) || inside(cache, checkout) ||
          inside(boundary.root, cache) || inside(cache, boundary.root)) {
        throw new Error('Private build cache must be separate from checkout and vendor');
      }
    },
  };
}
