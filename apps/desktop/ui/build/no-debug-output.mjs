// GUARD g51-3 L-4: a release bundle must carry no local debug logging. The reject log in
// src/bridge/client.ts is gated on import.meta.env.DEV, which Vite folds to false, so the call and
// its "[rf] not run:" text are dropped. This plugin fails `vite build` if either survives.

/** Text that must never reach dist. */
export const FORBIDDEN_IN_DIST = Object.freeze(['console.debug', '[rf] not run:']);

/**
 * Names of the emitted files that contain forbidden text, with the text found.
 * @param {ReadonlyArray<{ name: string, text: string }>} files
 * @returns {string[]}
 */
export function debugLeaks(files) {
  const leaks = [];
  for (const { name, text } of files) {
    for (const needle of FORBIDDEN_IN_DIST) {
      if (text.includes(needle)) leaks.push(`${name}: ${needle}`);
    }
  }
  return leaks;
}

/** @returns {import('vite').Plugin} */
export function noDebugOutput() {
  return {
    name: 'rf-no-debug-output',
    apply: 'build',
    enforce: 'post',
    generateBundle(_options, bundle) {
      const files = [];
      for (const item of Object.values(bundle)) {
        if (item.type === 'chunk') files.push({ name: item.fileName, text: item.code });
        else if (typeof item.source === 'string') files.push({ name: item.fileName, text: item.source });
      }
      const leaks = debugLeaks(files);
      if (leaks.length > 0) this.error(`debug output in the release bundle: ${leaks.join('; ')}`);
    },
  };
}
