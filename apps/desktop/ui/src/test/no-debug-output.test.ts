import { afterEach, describe, expect, it, vi } from "vitest";
import { debugLeaks, noDebugOutput } from "../../build/no-debug-output.mjs";
import { fileURLToPath } from "node:url";
import { loadConfigFromFile } from "vite";
import { localRejectLog } from "@/bridge/client";

// GUARD g51-3 L-4: the reject-code log is for development builds only, and a release build that
// still carries it fails.
describe("GUARD g51-3 L-4: no debug output in a release build", () => {
  afterEach(() => { vi.unstubAllEnvs(); });

  it("the reject log writes nothing when DEV is false", () => {
    const debug = vi.spyOn(console, "debug").mockImplementation(() => {});
    vi.stubEnv("DEV", false);
    localRejectLog({ command: "rf_conversation_create", code: "staleTarget", attempt: 1 });
    expect(debug).not.toHaveBeenCalled();
  });

  it("in development it writes one line with the command, code and attempt only", () => {
    const debug = vi.spyOn(console, "debug").mockImplementation(() => {});
    vi.stubEnv("DEV", true);
    localRejectLog({ command: "rf_conversation_create", code: "staleTarget", attempt: 2 });
    expect(debug.mock.calls).toEqual([["[rf] not run: rf_conversation_create code=staleTarget attempt=2"]]);
  });

  it("the build check finds the call and the log text, and passes clean output", () => {
    expect(debugLeaks([{ name: "a.js", text: "x&&console.debug(`y`)" }])).toEqual(["a.js: console.debug"]);
    expect(debugLeaks([{ name: "b.js", text: "\"[rf] not run: \"+c" }])).toEqual(["b.js: [rf] not run:"]);
    expect(debugLeaks([{ name: "c.js", text: "console.error(1)" }, { name: "d.css", text: "a{}" }])).toEqual([]);
  });

  it("the build check fails the bundle step when a chunk leaks", () => {
    const plugin = noDebugOutput();
    const error = vi.fn();
    const hook = plugin.generateBundle as unknown as (this: unknown, o: unknown, b: unknown) => void;
    hook.call({ error }, {}, { "i.js": { type: "chunk", fileName: "i.js", code: "console.debug(1)" } });
    expect(error).toHaveBeenCalledTimes(1);
    hook.call({ error: vi.fn() }, {}, { "j.js": { type: "chunk", fileName: "j.js", code: "ok()" } });
    expect(error).toHaveBeenCalledTimes(1);
  });

  it("vite.config runs the check on every build mode", async () => {
    const configFile = fileURLToPath(new URL("../../vite.config.ts", `file://${__filename}`));
    for (const mode of ["production", "development"]) {
      const loaded = await loadConfigFromFile({ command: "build", mode }, configFile, undefined, "silent");
      const names = (loaded?.config.plugins ?? []).flat(3).map(p => (p as { name?: string } | null)?.name);
      expect(names).toContain("rf-no-debug-output");
    }
  }, 20000);
});
