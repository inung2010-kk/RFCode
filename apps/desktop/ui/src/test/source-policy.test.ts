// CSP-facing source rules for SWIFT3-owned UI code (the vendor has its own boundary test).
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { S } from "@/strings";

const root = process.cwd();
function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory()
    ? files(join(dir, entry.name))
    : /\.(ts|tsx|css)$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name) ? [join(dir, entry.name)] : []);
}
const owned = [...files(join(root, "src/app")), ...files(join(root, "src/bridge")),
  join(root, "src/main.tsx"), join(root, "src/strings.ts"), join(root, "src/app.css"),
  join(root, "src/isolation/isolation-hook.js")];

describe("UI source policy", () => {
  it("has no inline styles, raw HTML, eval, timers beyond the IPC deadline, storage or network", () => {
    const forbidden = [
      /(?<![.\w])style\s*=\s*\{/, /dangerouslySetInnerHTML|\.innerHTML\s*=|<iframe|<img|<a\s/,
      /\beval\s*\(|new\s+Function\s*\(/, /\bsetInterval\s*\(|requestAnimationFrame\s*\(/,
      /(?:localStorage|sessionStorage)\s*[.(]/, /\bfetch\s*\(|\b(?:WebSocket|EventSource|XMLHttpRequest)\b/,
      /\bmodel\s*:/, /@rf\/pro-contracts/,
    ];
    for (const path of owned) {
      const code = readFileSync(path, "utf8");
      for (const expression of forbidden) expect(expression.test(code), `${path} ${expression}`).toBe(false);
    }
  });
  it("only invoke.ts schedules a timer", () => {
    for (const path of owned) {
      if (path.endsWith("bridge/invoke.ts")) continue;
      expect(/setTimeout\s*\(/.test(readFileSync(path, "utf8")), path).toBe(false);
    }
  });
  it("index.html has no inline script or style and no CSP meta that could fight the Tauri policy", () => {
    const html = readFileSync(join(root, "index.html"), "utf8");
    expect(html).not.toMatch(/<style|style=|<script(?![^>]*\bsrc=)/);
    expect(html).not.toMatch(/Content-Security-Policy|frame-src|unsafe-inline/i);
  });
  it("keeps the approved English strings exact", () => {
    expect([S.notConnected, S.codexReplied, S.approvalTitle, S.showChanges, S.hideChanges]).toEqual([
      "Not connected", "Codex replied.", "Codex is waiting for your approval.", "Show Changes Panel", "Hide Changes Panel"]);
    expect(S.ipcTimeout).toBe("RF Code did not receive a response. The action may still be in progress.");
    expect(S.protectedContent).toBe("Protected content · Review natively");
    expect(S.notExecuted).toBe("The action did not run.");
    // BUG-G51-1 m3, PIXEL final wording.
    expect(S.attachRejected).toBe("RF Code could not open this window. Quit RF Code and open it again. If this keeps happening, restart your Mac.");
    expect(S.retrySendsOriginal)
      .toBe("Send retries the original message. You can edit it once RF Code knows the result.");
    // Contract v3.1 channel states; [new], PIXEL review pending.
    expect([S.displayCatchingUp, S.displayOutOfDate, S.refreshDisplay, S.recoverTitle, S.recoverHint]).toEqual([
      "Updates are delayed. RF Code is catching up.", "The display may be out of date.", "Refresh display",
      "This window stopped updating.", "Choose Recover Display from the View menu. Your conversations are not affected."]);
  });
  it("vite config keeps source maps off and one public @rf/pro alias", () => {
    const config = readFileSync(join(root, "vite.config.ts"), "utf8");
    expect(config).toMatch(/sourcemap:\s*false/);
    expect(config).toMatch(/"@rf\/pro":\s*boundary\.entry/);
    expect(config).not.toMatch(/pro-contracts|RF_PRIVATE_VENDOR_ROOT|private-vendor/);
  });
});
