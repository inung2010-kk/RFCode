import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
const vendor = join(process.cwd(), "src/vendor/chatcn");
function sources(root: string): string[] {
  return readdirSync(root, { withFileTypes: true }).flatMap(entry =>
    entry.isDirectory() && entry.name !== "patches" ? sources(join(root, entry.name)) :
      entry.isFile() && /\.(ts|tsx|css)$/.test(entry.name) ? [join(root, entry.name)] : []);
}
describe("audited Free source boundary", () => {
  it("shipped source has no timer rAF observers storage raw HTML or direct network execution", () => {
    const forbidden = [
      /\b(?:setTimeout|setInterval|requestAnimationFrame|requestIdleCallback)\s*\(/,
      /\b(?:ResizeObserver|MutationObserver|IntersectionObserver)\s*\(/,
      /(?:localStorage|sessionStorage)\s*[.(]/,
      /\b(?:window\.open|fetch|WebSocket|EventSource|Notification)\s*\(/,
      /dangerouslySetInnerHTML|\.innerHTML\s*=|srcDoc\s*=|<iframe|<style|<img|<a\s/,
      /(?<![.\w])style\s*=\s*\{|target\s*=\s*["']_blank/,
      /import\s*\(.*(?:shiki|http)|(?:shiki\/langs|bundledLanguages|codeToHtml)/,
      /addEventListener\(\s*["'](?:keydown|storage|drop|dragover|dragenter|dragleave)["']/,
      /navigator\.serviceWorker|new\s+(?:Worker|SharedWorker)|\.animate\s*\(/,
    ];
    for (const path of sources(vendor)) {
      const code = readFileSync(path, "utf8");
      for (const expression of forbidden) expect(expression.test(code), path + " " + expression).toBe(false);
    }
  });
  it("CSS animations are opt-in gated and reduced-motion shuts both down", () => {
    const css = readFileSync(join(vendor, "styles.css"), "utf8");
    expect(css).toContain(".rf-spinner, .rf-caret { animation: none; }");
    expect(css).toContain('[data-slot="thinking-indicator"][data-motion="running"]');
    expect(css).toContain('[data-slot="streaming-caret"][data-motion="running"]');
    expect(css).toMatch(/@media\s*\(prefers-reduced-motion:\s*reduce\)/);
    expect(css).toContain("animation: none !important");
    expect(css).not.toMatch(/@import|url\s*\(/);
  });
  it("Free manifest describes only Free and RF-owned paths with patch evidence", () => {
    const manifest = JSON.parse(readFileSync(join(vendor, "source-manifest.json"), "utf8"));
    expect(manifest.files.length).toBeGreaterThan(50);
    for (const file of manifest.files) {
      expect(["Free", "RF-owned"]).toContain(file.tier);
      expect(file.path).not.toMatch(/(^|\/)pro\//);
      expect(file.finalSha256).toMatch(/^[a-f0-9]{64}$/);
      if (file.tier === "Free") {
        expect(file.upstreamSha256).toMatch(/^[a-f0-9]{64}$/);
        expect(file.patchSha256).toMatch(/^[a-f0-9]{64}$/);
        expect(file.patchPath).toMatch(/^patches\//);
      }
    }
  });
});

