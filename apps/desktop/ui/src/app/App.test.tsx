import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { BridgeClient } from "@/bridge/client";
import { Commands } from "@/bridge/commands";
import type { DisplayItem, Snapshot } from "@/bridge/dto";
import { S } from "@/strings";
import { FakeClock, FakeTransport, channelMsg, control, controlOk, tokenFor, flush, snapshot } from "@/test/fakes";
import { App } from "./App";

async function mount(snap: Snapshot) {
  const transport = new FakeTransport();
  const clock = new FakeClock();
  const client = new BridgeClient(transport, clock);
  const commands = new Commands(client);
  client.attach();
  render(<App client={client} commands={commands} />);
  await act(async () => {
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", { type: "snapshot", snapshot: snap }));
    await flush();
  });
  let sequence = 0;
  const push = (next: Snapshot) => act(() => {
    sequence++;
    transport.attaches[0]!.send(channelMsg("1", String(sequence), { type: "snapshot", snapshot: next }));
  });
  return { transport, clock, client, push };
}

describe("S0 · no folder", () => {
  it("offers Open Folder… and calls rf_project_choose", async () => {
    const { transport } = await mount(snapshot({ project: null, activeConversationHandle: null, conversations: [] }));
    expect(screen.getByText(S.openFolderTitle)).toBeTruthy();
    expect(screen.getByText(S.noFolderOpen)).toBeTruthy();
    expect(screen.queryByRole("textbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Open Folder…" }));
    expect(transport.last("rf_project_choose").request.context.targetHandle).toBe("w1");
  });
  it("shows nothing invented before the first snapshot, and the timeout text if attach fails", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    const view = render(<App client={client} commands={new Commands(client)} />);
    expect(view.container.textContent).toBe("");
    expect(view.container.querySelector("[data-rf-screen]")).toBeNull();
    await act(async () => { clock.advance(5000); await flush(); });
    expect(screen.getByText(S.ipcTimeout)).toBeTruthy();
    expect(screen.queryByText(S.attachRejected)).toBeNull();
    expect(screen.getByRole("main").dataset.rfScreen).toBe("unavailable");
  });
  it("BUG-G51-1 m3: an attach refused at once shows its own text and no error details", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    const view = render(<App client={client} commands={new Commands(client)} />);
    await act(async () => {
      transport.attaches[0]!.reply.reject(new Error("invalidRequest /private/path {\"raw\":1}"));
      await flush();
    });
    expect(screen.getByRole("status").textContent).toBe(S.attachRejected);
    expect(screen.queryByText(S.ipcTimeout)).toBeNull();
    expect(view.container.textContent).toBe(S.attachRejected);
    // PIXEL: this empty error page hides the page scrollbar (app.css keys on this attribute).
    expect(screen.getByRole("main").dataset.rfScreen).toBe("unavailable");
  });
  it("PIXEL: only the attach error page hides the page scrollbar", async () => {
    await mount(snapshot({ project: null, activeConversationHandle: null, conversations: [] }));
    expect(document.querySelector("[data-rf-screen]")).toBeNull();
    const css = readFileSync(join(process.cwd(), "src/app.css"), "utf8");
    expect(css.match(/overflow:\s*hidden/g)).toHaveLength(2); // this rule and .rf-sr-only
    expect(css).toContain('html:has(main[data-rf-screen="unavailable"]) { overflow: hidden; }');
  });
});

describe("S1 · connection card", () => {
  const cases: [Snapshot["connection"], boolean, string][] = [
    ["notConnected", false, S.notConnected],
    ["locked", false, S.notConnected],
    ["checking", false, S.checkingConnection],
    ["ready", false, S.needsConsent],
    ["error", false, S.checkFailed],
  ];
  it.each(cases)("%s shows its fixed status text", async (connection, consentAccepted, text) => {
    await mount(snapshot({ connection, consentAccepted, sendEnabled: false }));
    expect(screen.getAllByText(text).length).toBeGreaterThan(0);
    expect(screen.getByText(S.neverRunsLogin)).toBeTruthy();
  });
  it("is hidden once Codex chat is on", async () => {
    await mount(snapshot());
    expect(screen.queryByText(S.neverRunsLogin)).toBeNull();
  });
  it("Check connection targets the project; locked has no check button", async () => {
    const { transport } = await mount(snapshot({ connection: "notConnected", sendEnabled: false }));
    fireEvent.click(screen.getByRole("button", { name: S.checkConnection }));
    expect(transport.last("rf_connection_check").request.context.targetHandle).toBe("p1");
    expect((screen.getByRole("button", { name: S.checkingConnection }) as HTMLButtonElement).disabled).toBe(true);
  });
  it("locked shows no check button", async () => {
    await mount(snapshot({ connection: "locked", sendEnabled: false }));
    expect(screen.queryByRole("button", { name: S.checkConnection })).toBeNull();
  });
  it("consent: the reason line, Open Settings and Review consent open the native review", async () => {
    const { transport } = await mount(snapshot({ consentAccepted: false, sendEnabled: false }));
    expect(screen.getByText(S.consentReason)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: S.openSettings }));
    expect(transport.last("rf_consent_review").request.context.targetHandle).toBe("k1");
    expect(screen.getByRole("button", { name: S.reviewConsent })).toBeTruthy();
  });
});

describe("S3 · conversation", () => {
  it("renders user, assistant, notice and protected messages", async () => {
    await mount(snapshot({ messages: [
      { handle: "m1", role: "user", content: { kind: "text", text: "Run tests" } },
      { handle: "m2", role: "assistant", content: { kind: "protected" } },
      { handle: "m3", role: "notice", content: { kind: "text", text: "Notice line" } },
    ] }));
    expect(screen.getByText("Run tests")).toBeTruthy();
    expect(screen.getByText(S.protectedContent)).toBeTruthy();
    expect(screen.getByText("Notice line")).toBeTruthy();
  });
  it("typing stays enabled while Send is disabled", async () => {
    await mount(snapshot({ sendEnabled: false, consentAccepted: false }));
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    expect(box.disabled).toBe(false);
    fireEvent.change(box, { target: { value: "draft" } });
    expect((screen.getByRole("button", { name: "Send" }) as HTMLButtonElement).disabled).toBe(true);
  });
  it("sends with no model field and clears the draft only after acceptance", async () => {
    const { transport } = await mount(snapshot());
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "hello" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    const call = transport.last("rf_prompt_submit");
    expect(call.request).not.toHaveProperty("model");
    expect(box.value).toBe("hello");
    await act(async () => { call.reply.resolve({ accepted: true, opId: "o1" }); await flush(); });
    expect(box.value).toBe("");
  });
  it("shows the timeout text, and The action did not run. only with Rust evidence", async () => {
    const { transport, clock } = await mount(snapshot());
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "hello" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await act(async () => { clock.advance(5000); await flush(); });
    expect(screen.getByText(S.ipcTimeout)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await act(async () => {
      transport.last("rf_prompt_submit").reply.resolve({ accepted: false, code: "staleTarget" });
      await flush();
    });
    expect(screen.queryByText(S.notExecuted)).toBeNull();
    await act(async () => {
      transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot",
        snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
      await flush();
    });
    expect(screen.getByText(S.notExecuted).getAttribute("role")).toBe("status");
    expect(screen.queryByText("Failed")).toBeNull();
  });
  it("GUARD H-1: after a timeout the composer shows the original read-only and Send retries exactly it", async () => {
    const { transport, clock } = await mount(snapshot());
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "hello" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await act(async () => { clock.advance(5000); await flush(); });
    const note = screen.getByText(S.retrySendsOriginal);
    expect(note.getAttribute("role")).toBe("status");
    expect(screen.getAllByText(S.retrySendsOriginal)).toHaveLength(1);
    fireEvent.change(box, { target: { value: "edited later" } });
    expect(box.value).toBe("hello");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    const sends = transport.commands("rf_prompt_submit");
    expect(sends).toHaveLength(2);
    expect(sends[1]!.request.text).toBe(box.value);
    expect(sends[1]!.request.context.clientActionId).toBe(sends[0]!.request.context.clientActionId);
  });
  it("GUARD H-1: unknown shows the timeout text, and notExecuted evidence hides the note at once", async () => {
    const { transport } = await mount(snapshot());
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "hello" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await act(async () => {
      transport.last("rf_prompt_submit").reply.resolve({ accepted: false, code: "staleTarget" });
      await flush();
    });
    expect(screen.getByText(S.ipcTimeout)).toBeTruthy();
    expect(screen.getByText(S.retrySendsOriginal)).toBeTruthy();
    await act(async () => {
      transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot",
        snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
      await flush();
    });
    expect(screen.queryByText(S.retrySendsOriginal)).toBeNull();
    fireEvent.change(box, { target: { value: "edited" } });
    expect(box.value).toBe("edited");
  });
  const c1 = { handle: "c1", title: { kind: "text" as const, text: "First" }, updatedMs: "1" };
  const c2 = { handle: "c2", title: { kind: "text" as const, text: "Second" }, updatedMs: "2" };
  async function frozenInC1(conversations = [c1, c2]) {
    const mounted = await mount(snapshot({ conversations }));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "hello" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await act(async () => { mounted.clock.advance(5000); await flush(); });
    expect(screen.getByText(S.retrySendsOriginal)).toBeTruthy();
    return mounted;
  }
  function sendsFreelyInC2(transport: FakeTransport) {
    const box = screen.getByRole("textbox") as HTMLTextAreaElement;
    expect(screen.queryByText(S.retrySendsOriginal)).toBeNull();
    expect(screen.queryByText(S.notExecuted)).toBeNull();
    fireEvent.change(box, { target: { value: "new question" } });
    expect(box.value).toBe("new question");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    const sent = transport.last("rf_prompt_submit").request;
    expect([sent.context.targetHandle, sent.text]).toEqual(["c2", "new question"]);
  }
  it("recheck M-1 Q1: after c1 is deleted, c2's composer is free and not told \"not executed\"", async () => {
    const { transport, clock, push } = await frozenInC1();
    push(snapshot({ activeConversationHandle: "c2", conversations: [c2] }));
    push(snapshot({ activeConversationHandle: "c2", conversations: [c2] }));
    // m1-check L-2: c1's unanswered text never becomes an editable draft in c2.
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("");
    for (let i = 0; i < 3; i++) await act(async () => { clock.advance(60000); await flush(); });
    sendsFreelyInC2(transport);
  });
  it("recheck M-1 Q2: c1 frozen with Send off never locks c2; back in c1 the original is shown", async () => {
    const { transport, push } = await frozenInC1();
    push(snapshot({ conversations: [c1, c2], sendEnabled: false }));
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("hello");
    push(snapshot({ activeConversationHandle: "c2", conversations: [c1, c2] }));
    sendsFreelyInC2(transport);
    push(snapshot({ conversations: [c1, c2] }));
    expect((screen.getByRole("textbox") as HTMLTextAreaElement).value).toBe("hello");
    expect(screen.getByText(S.retrySendsOriginal)).toBeTruthy();
  });
  it("m1-check L-2: each conversation keeps its own draft", async () => {
    const { push } = await mount(snapshot({ conversations: [c1, c2] }));
    const box = () => screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box(), { target: { value: "draft one" } });
    push(snapshot({ activeConversationHandle: "c2", conversations: [c1, c2] }));
    expect(box().value).toBe("");
    fireEvent.change(box(), { target: { value: "draft two" } });
    push(snapshot({ conversations: [c1, c2] }));
    expect(box().value).toBe("draft one");
    push(snapshot({ activeConversationHandle: "c2", conversations: [c1, c2] }));
    expect(box().value).toBe("draft two");
  });
  it("m1-check L-2: an accepted prompt clears its own draft even after the user moved on", async () => {
    const { transport, push } = await mount(snapshot({ conversations: [c1, c2] }));
    const box = () => screen.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.change(box(), { target: { value: "hello" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    push(snapshot({ activeConversationHandle: "c2", conversations: [c1, c2] }));
    fireEvent.change(box(), { target: { value: "keep me" } });
    await act(async () => {
      transport.last("rf_prompt_submit").reply.resolve({ accepted: true, opId: "o1" });
      await flush();
    });
    expect(box().value).toBe("keep me");
    push(snapshot({ conversations: [c1, c2] }));
    expect(box().value).toBe("");
  });
  it("running: Responding…, Stop sends rf_turn_stop, then Stopping…", async () => {
    const { transport, push } = await mount(snapshot({ badge: "running", turn: { handle: "t1", stopping: false } }));
    expect(screen.getByText(/Responding…/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(transport.last("rf_turn_stop").request.context.targetHandle).toBe("t1");
    push(snapshot({ badge: "running", turn: { handle: "t1", stopping: true } }));
    expect(screen.getByText(S.stopping)).toBeTruthy();
    push(snapshot({ badge: "stopped" }));
    expect(screen.getByText(S.responseStopped)).toBeTruthy();
    expect(screen.queryByText(/Responding…/)).toBeNull();
  });
  it("announces Codex replied. once when a running turn ends normally", async () => {
    const { push } = await mount(snapshot({ badge: "running", turn: { handle: "t1", stopping: false } }));
    expect(screen.queryByText(S.codexReplied)).toBeNull();
    push(snapshot({ badge: null, turn: null }));
    expect(screen.getByText(S.codexReplied)).toBeTruthy();
  });
  it("does not announce a reply after a stop", async () => {
    const { push } = await mount(snapshot({ badge: "running", turn: { handle: "t1", stopping: false } }));
    push(snapshot({ badge: "stopped", turn: null }));
    push(snapshot({ badge: null, turn: null }));
    expect(screen.queryByText(S.codexReplied)).toBeNull();
  });
  it("selecting a conversation targets its handle", async () => {
    const { transport } = await mount(snapshot({ conversations: [
      { handle: "c1", title: { kind: "text", text: "First" }, updatedMs: "1" },
      { handle: "c2", title: { kind: "protected" }, updatedMs: "2" }] }));
    fireEvent.click(screen.getByRole("button", { name: S.protectedContent }));
    expect(transport.last("rf_conversation_select").request.context.targetHandle).toBe("c2");
    fireEvent.click(screen.getByRole("button", { name: S.newSession }));
    expect(transport.last("rf_conversation_create").request.context.targetHandle).toBe("w1");
  });
  it("hides the model picker, Context meter and Queued messages", async () => {
    const view = await mount(snapshot({ badge: "running", turn: { handle: "t1", stopping: false } }));
    void view;
    expect(document.body.textContent).not.toMatch(/Codex default|Model|Context|Queued|tokens/i);
  });
});

describe("S6 · approval preview", () => {
  it("shows the fixed title and Review… opens the native sheet with request.revision", async () => {
    const { transport } = await mount(snapshot({ badge: "waitingForYourApproval", requests: [
      { handle: "r1", revision: "42", protected: true, questionCount: 0, answerWindowSeconds: 60 }] }));
    expect(screen.getByText(S.approvalTitle)).toBeTruthy();
    expect(screen.getByText(S.waitingReason)).toBeTruthy();
    expect(screen.queryByText("Codex offers:")).toBeNull();
    expect(document.body.textContent).not.toMatch(/\b\d+ seconds\b/);
    fireEvent.click(screen.getByRole("button", { name: "Review…" }));
    expect(transport.last("rf_approval_review").request.context).toMatchObject({ targetHandle: "r1", revision: "42" });
    expect((screen.getByRole("button", { name: "Review…" }) as HTMLButtonElement).disabled).toBe(true);
  });
});

const items: DisplayItem[] = [
  { type: "commandExecution", handle: "i1", command: { kind: "text", text: "cargo test" }, status: "completed",
    exitCode: "0", output: { kind: "text", text: "ok" } },
  { type: "mcpToolCall", handle: "i2", server: { kind: "text", text: "docs" },
    tool: { kind: "text", text: "search" }, status: "failed",
    error: { kind: "text", text: "boom" } },
  { type: "unknown", handle: "i3" },
  { type: "fileChange", handle: "i4", status: "completed", changes: [
    { handle: "f1", pathLabel: { kind: "text", text: "src/a.rs" }, outsideProject: false, added: "3", removed: "1",
      diff: { kind: "text", text: "+new\n-old" } },
    { handle: "f2", pathLabel: { kind: "text", text: "b.txt" }, outsideProject: true, added: "2", removed: "0",
      diff: null }] },
];

describe("S4/S5 · items and changes", () => {
  it("renders shell, MCP and the fixed unknown line", async () => {
    await mount(snapshot({ items }));
    expect(screen.getByText("cargo test")).toBeTruthy();
    expect(screen.getByText("exit 0")).toBeTruthy();
    expect(screen.getByText(/docs/)).toBeTruthy();
    expect(screen.getByText(S.unknownItem)).toBeTruthy();
  });
  it("summarises file changes and marks files outside the project", async () => {
    await mount(snapshot({ items }));
    expect(screen.getByText("Edit · 2 files changed +5 −1")).toBeTruthy();
    expect(screen.getAllByText(`${S.outsideProject} b.txt`).length).toBeGreaterThan(0);
  });
  it("hides a count side when any file has no count", async () => {
    const partial: DisplayItem = { type: "fileChange", handle: "i5", status: "running", changes: [
      { handle: "f1", pathLabel: { kind: "text", text: "a" }, outsideProject: false, added: "1", removed: null, diff: null }] };
    await mount(snapshot({ items: [partial] }));
    expect(screen.getByText("Edit · 1 file changed +1")).toBeTruthy();
  });
  it("Show/Hide Changes Panel toggles the read-only diff panel", async () => {
    await mount(snapshot({ items }));
    expect(screen.queryByRole("complementary", { name: "Changes" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: S.showChanges }));
    expect(screen.getByRole("complementary", { name: "Changes" })).toBeTruthy();
    expect(screen.getByText("+new")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: S.hideChanges }));
    expect(screen.queryByRole("complementary", { name: "Changes" })).toBeNull();
  });
  it("selecting a file in the conversation opens the panel on that file", async () => {
    await mount(snapshot({ items }));
    fireEvent.click(screen.getAllByRole("button", { name: "src/a.rs" })[0]!);
    expect(screen.getByRole("complementary", { name: "Changes" })).toBeTruthy();
  });
  it("has no panel toggle when there are no file changes", async () => {
    await mount(snapshot());
    expect(screen.queryByRole("button", { name: S.showChanges })).toBeNull();
  });
  it("does not label a declined item as failed", async () => {
    await mount(snapshot({ items: [{ type: "commandExecution", handle: "i9", command: { kind: "text", text: "rm x" },
      status: "declined", exitCode: null, output: null }] }));
    expect(screen.queryByText("Failed")).toBeNull();
    expect(screen.getByText("rm x")).toBeTruthy();
  });
});

describe("contract v3.1 channel states", () => {
  it("replaceRequired shows only the native recovery instruction, as an alert", async () => {
    const { transport } = await mount(snapshot());
    await act(async () => {
      transport.attaches[0]!.send(channelMsg("1", "1", { type: "snapshot", snapshot: snapshot() }, "replaceRequired"));
      await flush();
    });
    const alert = screen.getByRole("alert");
    expect(alert.textContent).toBe(S.recoverTitle + S.recoverHint);
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
  });
  it("ATLAS L-3: replaceRequired with a running turn keeps the same Stop button and rf_turn_stop path", async () => {
    const running = snapshot({ badge: "running", turn: { handle: "t1", stopping: false } });
    const { transport } = await mount(running);
    await act(async () => {
      transport.attaches[0]!.send(channelMsg("1", "1", { type: "snapshot", snapshot: running }, "replaceRequired"));
      await flush();
    });
    expect(screen.getByRole("alert").textContent).toBe(S.recoverTitle + S.recoverHint);
    expect(screen.getAllByRole("button").map(b => b.textContent)).toEqual(["Stop"]);
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    const stops = transport.commands("rf_turn_stop");
    expect(stops).toHaveLength(1);
    expect(stops[0]!.request.context.targetHandle).toBe("t1");
    expect(stops[0]!.request.context.clientActionId).toMatch(/^[^.]+\.safety\.1$/);
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
  });
  it("ATLAS L-3: replaceRequired shows Stopping… while the turn stops, and no Stop once it ended", async () => {
    const { transport } = await mount(snapshot());
    await act(async () => {
      transport.attaches[0]!.send(channelMsg("1", "1", { type: "snapshot",
        snapshot: snapshot({ badge: "running", turn: { handle: "t1", stopping: true } }) }, "replaceRequired"));
      await flush();
    });
    expect(screen.getByText(S.stopping).getAttribute("role")).toBe("status");
    await act(async () => {
      transport.attaches[0]!.send(channelMsg("1", "2", { type: "snapshot", snapshot: snapshot({ badge: null, turn: null }) }));
      await flush();
    });
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByText(S.stopping)).toBeNull();
  });
  it("an attach answering replaceRequired shows the recovery screen, not the timeout text", async () => {
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock());
    client.attach();
    render(<App client={client} commands={new Commands(client)} />);
    await act(async () => {
      transport.attaches[0]!.reply.resolve(control(null, { channelState: "replaceRequired" }));
      await flush();
    });
    expect(screen.getByRole("alert").textContent).toContain(S.recoverHint);
    expect(screen.queryByText(S.ipcTimeout)).toBeNull();
  });
  it("saturated shows the catching-up status and no button", async () => {
    const { transport } = await mount(snapshot());
    await act(async () => {
      transport.attaches[0]!.send(channelMsg("1", "2", { type: "messageDelta" }, "saturated"));
      await flush();
    });
    expect(screen.getByText(S.displayCatchingUp).getAttribute("role")).toBe("status");
    expect(screen.queryByRole("button", { name: S.refreshDisplay })).toBeNull();
  });
  it("ATLAS L-2: an unapplied domain event shows out of date with Refresh display", async () => {
    const { transport } = await mount(snapshot());
    await act(async () => {
      transport.attaches[0]!.send(channelMsg("1", "1", { type: "messageDelta" }));
      await flush();
    });
    expect(screen.getByText(S.displayOutOfDate)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: S.refreshDisplay }));
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
  });
  it("stale offers Refresh display, which sends one rf_ui_resync", async () => {
    const { transport, client, clock } = await mount(snapshot());
    await act(async () => { client.refreshDisplay(); clock.advance(5000); await flush(); });
    expect(screen.getByText(S.displayOutOfDate)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: S.refreshDisplay }));
    expect(transport.commands("rf_ui_resync")).toHaveLength(2);
    await act(async () => {
      transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: snapshot() }));
      await flush();
    });
    expect(screen.queryByText(S.displayOutOfDate)).toBeNull();
  });
  it("never renders a receiptToken", async () => {
    const { push } = await mount(snapshot());
    await push(snapshot({ revision: "8" }));
    await push(snapshot({ revision: "9" }));
    expect(document.documentElement.outerHTML).not.toContain(tokenFor("1", "1"));
    expect(document.documentElement.outerHTML).not.toContain(tokenFor("1", "2"));
  });
  it("shows MCP server and tool as DisplayText, protected ones with the fixed line", async () => {
    await mount(snapshot({ items: [{ type: "mcpToolCall", handle: "m1", server: { kind: "protected" },
      tool: { kind: "text", text: "lookup" }, status: "completed", error: null }] }));
    expect(document.body.textContent).toContain(S.protectedContent);
    expect(document.body.textContent).toContain("lookup");
  });
});
