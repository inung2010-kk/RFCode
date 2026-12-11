// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
// RF plain-text fallback for the upstream Shiki helper.
// No grammar map, dynamic import, HTML output, engine, WASM or CDN is bundled.
export const allowedLanguages = [
  "rust", "json", "toml", "typescript", "tsx", "javascript", "jsx", "shell", "diff", "markdown",
] as const;
export function languageLabel(language?: string) {
  return allowedLanguages.includes(language as typeof allowedLanguages[number])
    ? language : undefined;
}
export function highlightCode(code: string) {
  return code.split("\n").map(line => [{ content: line }]);
}

