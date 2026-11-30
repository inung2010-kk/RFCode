// S1 pins: exact dependency versions, no install scripts, and a license list that matches bun.lock.
import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dir, "..");
const pkg = JSON.parse(readFileSync(join(root, "package.json"), "utf8")) as {
  dependencies: Record<string, string>;
  devDependencies: Record<string, string>;
  trustedDependencies: string[];
};

describe("sidecar package pins", () => {
  test("every dependency is an exact version", () => {
    for (const [name, range] of Object.entries({ ...pkg.dependencies, ...pkg.devDependencies })) {
      expect(`${name}@${range}`).toMatch(/@\d+\.\d+\.\d+$/);
    }
  });

  test("no package may run install scripts", () => {
    expect(pkg.trustedDependencies).toEqual([]);
  });

  test("installed SDK is the pinned one", () => {
    const sdk = JSON.parse(
      readFileSync(join(root, "node_modules/@anthropic-ai/claude-agent-sdk/package.json"), "utf8"),
    ) as { version: string };
    expect(sdk.version).toBe(pkg.dependencies["@anthropic-ai/claude-agent-sdk"] as string);
  });

  test("THIRD_PARTY_LICENSES.md is regenerated from bun.lock", async () => {
    const run = Bun.spawnSync(["bun", join(root, "scripts/licenses.ts")]);
    expect(run.exitCode).toBe(0);
    expect(run.stdout.toString()).toBe(readFileSync(join(root, "THIRD_PARTY_LICENSES.md"), "utf8"));
  });
});

test("notices name the pinned SDK version as proprietary", () => {
  const notices = readFileSync(join(root, "THIRD_PARTY_NOTICES.md"), "utf8");
  expect(notices).toContain("Anthropic proprietary, not MIT");
  expect(notices).toContain(`| \`@anthropic-ai/claude-agent-sdk\` | ${pkg.dependencies["@anthropic-ai/claude-agent-sdk"]} |`);
});
