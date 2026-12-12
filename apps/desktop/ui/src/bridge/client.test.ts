import { describe, expect, it } from "vitest";
import { FakeClock, FakeTransport, channelMsg, control, controlOk, tokenFor, flush, snapshot } from "@/test/fakes";
import { ACK_BATCH, BridgeClient, type RejectNote } from "./client";
import { Commands } from "./commands";
import type { RejectCode, Settled, Snapshot } from "./dto";

async function attached(snap: Snapshot = snapshot(), epoch = "1") {
  const transport = new FakeTransport();
  const clock = new FakeClock();
  const client = new BridgeClient(transport, clock);
  const commands = new Commands(client);
  client.attach();
  transport.attaches[0]!.reply.resolve(controlOk(epoch, "0", { type: "snapshot", snapshot: snap }));
  await flush();
  return { transport, clock, client, commands, channel: transport.attaches[0]! };
}

const settled = (opId: string, ackToken = "t" + opId): Settled =>
  ({ opId, kind: "conversationSave", outcome: "completed", failureCode: null, ackToken });

describe("attach", () => {
  it("applies the attach snapshot and becomes ready", async () => {
    const { client } = await attached();
    expect(client.getState().phase).toBe("ready");
    expect(client.getState().snapshot?.revision).toBe("7");
  });
  it("becomes unavailable when attach times out, without retrying on its own", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    clock.advance(5000);
    await flush();
    expect(client.getState().phase).toBe("unavailable");
    expect(client.getState().failure).toBe("noResponse");
    clock.advance(60000);
    await flush();
    expect(transport.attaches).toHaveLength(1);
  });
  it("BUG-G51-1 m3: an attach refused at once is rejected, not a timeout, and is not retried", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    expect(client.getState().failure).toBeNull();
    transport.attaches[0]!.reply.reject(new Error("invalidRequest"));
    await flush();
    expect(client.getState().phase).toBe("unavailable");
    expect(client.getState().failure).toBe("rejected");
    clock.advance(60000);
    await flush();
    expect(transport.attaches).toHaveLength(1);
    // A manual retry clears the reason while it runs; its own result decides the next one.
    expect(client.refreshDisplay()).toBe(true);
    expect(client.getState()).toMatchObject({ phase: "attaching", failure: null });
    clock.advance(5000);
    await flush();
    expect(client.getState()).toMatchObject({ phase: "unavailable", failure: "noResponse" });
  });
  it("BUG-G51-1 m3: a rejection at or after the limit is still a timeout", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    clock.advance(5000);
    transport.attaches[0]!.reply.reject(new Error("late"));
    await flush();
    expect(client.getState()).toMatchObject({ phase: "unavailable", failure: "noResponse" });
  });
  it("BUG-G51-1 m3: a reply without a snapshot keeps the no-response reason", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    transport.attaches[0]!.reply.resolve({ nonsense: true });
    await flush();
    expect(client.getState()).toMatchObject({ phase: "unavailable", failure: "noResponse" });
  });
  it("BUG-G51-1 m3: a snapshot clears the failure reason", async () => {
    const { client } = await attached();
    expect(client.getState()).toMatchObject({ phase: "ready", failure: null });
  });
});

describe("clientActionId allocator", () => {
  it("issues namespace.n from nextActionNumber beyond 2^53", async () => {
    const { transport, commands } = await attached(snapshot({ nextActionNumber: "9007199254740993" }));
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: true, opId: "o1" });
    await flush();
    commands.selectConversation("c1");
    expect(transport.commands("rf_conversation_create")[0]!.request.context.clientActionId).toBe("ns.9007199254740993");
    expect(transport.last("rf_conversation_select").request.context.clientActionId).toBe("ns.9007199254740994");
  });
  it("never goes below the Rust hint and resets on a new namespace", async () => {
    const { transport, commands, channel } = await attached(snapshot({ nextActionNumber: "5" }));
    commands.createConversation();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: snapshot({ nextActionNumber: "3" }) }));
    commands.selectConversation("c1");
    expect(transport.last("rf_conversation_select").request.context.clientActionId).toBe("ns.6");
    channel.send(channelMsg("1", "2", { type: "snapshot",
      snapshot: snapshot({ replayNamespace: "nx", nextActionNumber: "2" }) }));
    commands.deleteConversation("c1");
    expect(transport.last("rf_conversation_delete").request.context.clientActionId).toBe("nx.2");
  });
  it("starts at 1 when Rust reports 0", async () => {
    const { transport, commands } = await attached(snapshot({ nextActionNumber: "0" }));
    commands.createConversation();
    expect(transport.last("rf_conversation_create").request.context.clientActionId).toBe("ns.1");
  });
});

describe("frozen retry", () => {
  it("locks a pending control and ignores a second click", async () => {
    const { transport, commands, client } = await attached();
    commands.createConversation();
    commands.createConversation();
    expect(transport.commands("rf_conversation_create")).toHaveLength(1);
    expect(client.isPending("conversation.create")).toBe(true);
  });
  it("resends the same id and body after a timeout with only viewEpoch refreshed", async () => {
    const { transport, commands, client, clock } = await attached();
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "timeout" });
    // The view moves to epoch 2 and revision 8 before the user clicks again.
    client.attach();
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", { type: "snapshot", snapshot: snapshot({ revision: "8" }) }));
    await flush();
    expect(commands.submitPrompt("hello")).toBe(true);
    const [first, second] = transport.commands("rf_prompt_submit");
    expect(second!.request).toEqual({ ...first!.request, context: { ...first!.request.context, viewEpoch: "2" } });
    expect(second!.request.text).toBe("hello");
  });
  it("GUARD H-1: refuses another body while unresolved, never swapping it for the frozen one", async () => {
    const { transport, commands, client, clock } = await attached();
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    expect(commands.submitPrompt("edited later")).toBe(false);
    expect(transport.commands("rf_prompt_submit")).toHaveLength(1);
    expect(commands.frozenPrompt("c1")).toBe("hello");
    client.clearControl("prompt.submit.c1");
    expect(commands.submitPrompt("edited later")).toBe(false);
    expect(commands.frozenPrompt("c1")).toBe("hello");
  });
  it("GUARD H-1: unknown stays frozen too, and only notExecuted evidence releases it", async () => {
    const { transport, commands, client, channel } = await attached();
    commands.submitPrompt("hello");
    transport.last("rf_prompt_submit").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "unknown" });
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    expect(commands.submitPrompt("other")).toBe(false);
    expect(commands.frozenPrompt("c1")).toBe("hello");
    channel.send(channelMsg("1", "2", { type: "snapshot",
      snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    expect(commands.frozenPrompt("c1")).toBeNull();
    expect(commands.submitPrompt("other")).toBe(true);
    expect(transport.last("rf_prompt_submit").request.text).toBe("other");
    expect(transport.last("rf_prompt_submit").request.context.clientActionId).toBe("ns.2");
    void channel;
  });
  // GUARD recheck M-1: one prompt record per conversation; a vanished conversation lets go.
  const two = (over: Partial<Snapshot> = {}) => snapshot({
    conversations: [
      { handle: "c1", title: { kind: "text", text: "First" }, updatedMs: "1" },
      { handle: "c2", title: { kind: "text", text: "Second" }, updatedMs: "2" },
    ], ...over });
  const onlyC2 = (over: Partial<Snapshot> = {}) => snapshot({ activeConversationHandle: "c2",
    conversations: [{ handle: "c2", title: { kind: "text", text: "Second" }, updatedMs: "2" }], ...over });
  it("6-1/Q1: a timed-out prompt whose conversation is deleted frees the next conversation", async () => {
    const { transport, commands, client, clock, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    // One snapshot without c1 is not enough (GUARD m1-check L-1); the second in a row lets go.
    expect(commands.frozenPrompt("c1")).toBe("hello");
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: onlyC2() }));
    for (let i = 0; i < 3; i++) { clock.advance(60000); await flush(); }
    expect(commands.frozenPrompt("c1")).toBeNull();
    expect(commands.frozenPrompt("c2")).toBeNull();
    // No answer is kept as no answer: never "not executed" without Rust evidence.
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "timeout" });
    expect(commands.submitPrompt("new question")).toBe(true);
    const sent = transport.last("rf_prompt_submit").request;
    expect(sent.text).toBe("new question");
    expect(sent.context.targetHandle).toBe("c2");
    expect(sent.context.clientActionId).toBe("ns.2");
  });
  it("6-1: a prompt still in flight when its conversation vanishes becomes unknown, not pending", async () => {
    const { transport, commands, client, channel } = await attached(two());
    commands.submitPrompt("hello");
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "pending" });
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: onlyC2() }));
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "unknown" });
    transport.last("rf_prompt_submit").reply.resolve({ accepted: true, opId: "o1" });
    await flush();
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "unknown" });
  });
  it("GUARD R3 (m1-check L-1): missing from one snapshot, then back, keeps the prompt frozen", async () => {
    const { transport, commands, clock, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: two() }));
    expect(commands.frozenPrompt("c1")).toBe("hello");
    expect(commands.submitPrompt("different")).toBe(false);
    // Missing again later, but not twice in a row: still frozen.
    channel.send(channelMsg("1", "3", { type: "snapshot", snapshot: onlyC2() }));
    channel.send(channelMsg("1", "4", { type: "snapshot", snapshot: two() }));
    expect(commands.frozenPrompt("c1")).toBe("hello");
    expect(commands.submitPrompt("hello")).toBe(true);
    expect(new Set(transport.commands("rf_prompt_submit").map(c => c.request.context.clientActionId)))
      .toEqual(new Set(["ns.1"]));
  });
  it("m1-check L-1: two snapshots in a row without the conversation let go, across a resync too", async () => {
    const { transport, commands, clock, client, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    client.attach();
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", { type: "snapshot", snapshot: onlyC2() }));
    await flush();
    expect(commands.frozenPrompt("c1")).toBeNull();
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "timeout" });
  });
  it("m1-check L-1: a new prompt never inherits an earlier record's first miss", async () => {
    const { transport, commands, channel } = await attached(two());
    commands.submitPrompt("hello");
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: snapshot({ conversations: [two().conversations[1]!] }) }));
    transport.last("rf_prompt_submit").reply.resolve({ accepted: false, code: "busy" });
    await flush();
    expect(commands.submitPrompt("again")).toBe(true);
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: snapshot({ conversations: [two().conversations[1]!] }) }));
    expect(commands.frozenPrompt("c1")).toBe("again");
  });
  it("6-1: a prompt whose conversation is still listed stays frozen", async () => {
    const { commands, clock, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: two({ activeConversationHandle: "c2" }) }));
    expect(commands.frozenPrompt("c1")).toBe("hello");
  });
  it("6-2/Q2: while A is frozen (even with Send off), B sends; A retries only its original", async () => {
    const { transport, commands, clock, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: two({ sendEnabled: false }) }));
    expect(commands.submitPrompt("hello")).toBe(false);
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: two({ activeConversationHandle: "c2" }) }));
    expect(commands.frozenPrompt("c2")).toBeNull();
    expect(commands.submitPrompt("for B")).toBe(true);
    expect(transport.last("rf_prompt_submit").request.context.targetHandle).toBe("c2");
    channel.send(channelMsg("1", "3", { type: "snapshot", snapshot: two() }));
    expect(commands.submitPrompt("edited")).toBe(false);
    expect(commands.submitPrompt("hello")).toBe(true);
    const sends = transport.commands("rf_prompt_submit");
    expect(sends.map(c => [c.request.context.targetHandle, c.request.text, c.request.context.clientActionId]))
      .toEqual([["c1", "hello", "ns.1"], ["c2", "for B", "ns.2"], ["c1", "hello", "ns.1"]]);
  });
  it("6-3: A and B both time out; each retries only its own original with its own id", async () => {
    const { transport, commands, clock, channel } = await attached(two());
    commands.submitPrompt("for A");
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: two({ activeConversationHandle: "c2" }) }));
    commands.submitPrompt("for B");
    clock.advance(5000);
    await flush();
    expect(commands.submitPrompt("for A")).toBe(false);
    expect(commands.submitPrompt("for B")).toBe(true);
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: two() }));
    expect(commands.submitPrompt("for B")).toBe(false);
    expect(commands.submitPrompt("for A")).toBe(true);
    const sends = transport.commands("rf_prompt_submit");
    expect(sends.map(c => [c.request.context.targetHandle, c.request.text, c.request.context.clientActionId]))
      .toEqual([["c1", "for A", "ns.1"], ["c2", "for B", "ns.2"], ["c2", "for B", "ns.2"], ["c1", "for A", "ns.1"]]);
  });
  it("GUARD H-1: an unresolved rename keeps its title; another title is refused", async () => {
    const { transport, commands, clock } = await attached();
    expect(commands.renameConversation("c1", "Alpha")).toBe(true);
    clock.advance(5000);
    await flush();
    expect(commands.frozenTitle("c1")).toBe("Alpha");
    expect(commands.renameConversation("c1", "Beta")).toBe(false);
    expect(commands.renameConversation("c1", "Alpha")).toBe(true);
    const renames = transport.commands("rf_conversation_rename");
    expect(renames.map(r => r.request.title)).toEqual(["Alpha", "Alpha"]);
    expect(renames[1]!.request.context.clientActionId).toBe(renames[0]!.request.context.clientActionId);
  });
  it("sends a fresh id once the previous attempt was accepted", async () => {
    const { transport, commands } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: true, opId: "o1" });
    await flush();
    commands.createConversation();
    const ids = transport.commands("rf_conversation_create").map(c => c.request.context.clientActionId);
    expect(ids).toEqual(["ns.1", "ns.2"]);
  });
});

describe("safety commands", () => {
  it("are never locked, use a new ns.safety.n id per click and consume no ledger number", async () => {
    const { transport, commands, client } = await attached(snapshot({ turn: { handle: "t1", stopping: false } }));
    commands.stopTurn();
    commands.stopTurn();
    const stops = transport.commands("rf_turn_stop");
    expect(stops).toHaveLength(2);
    expect(stops[0]!.request.context.targetHandle).toBe("t1");
    expect(stops.map(s => s.request.context.clientActionId)).toEqual(["ns.safety.1", "ns.safety.2"]);
    expect(client.isPending("turn.stop")).toBe(false);
    commands.createConversation();
    expect(transport.last("rf_conversation_create").request.context.clientActionId).toBe("ns.1");
  });
  it("GUARD M-2: a turnStop operation never proves a timed-out ledger action accepted", async () => {
    const { transport, commands, client, clock, channel } = await attached(snapshot({ turn: { handle: "t1", stopping: false } }));
    commands.stopTurn();
    commands.createConversation();
    clock.advance(5000);
    await flush();
    const stopId = transport.last("rf_turn_stop").request.context.clientActionId;
    expect(transport.last("rf_conversation_create").request.context.clientActionId).toBe("ns.1");
    expect(stopId).toBe("ns.safety.1");
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: snapshot({
      operations: [{ opId: "o5", kind: "turnStop", phase: "queued", clientActionIds: [stopId], terminal: null }],
    }) }));
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "timeout" });
  });
  it("disconnect targets the project and is never locked", async () => {
    const { transport, commands } = await attached();
    commands.disconnect();
    commands.disconnect();
    expect(transport.commands("rf_connection_disconnect").map(c => c.request.context.targetHandle)).toEqual(["p1", "p1"]);
  });
});

describe("ADR r2.3 L-1: not executed needs evidence", () => {
  it("a direct rejection receipt is evidence", async () => {
    const { transport, commands, client } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "busy" });
    await flush();
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: "busy" });
  });
  it("staleTarget alone is not evidence: resync, then rejectedActions decides", async () => {
    // BUG-G51-2 E: create/choose now retry once on staleTarget, so this uses a content action.
    const { transport, commands, client } = await attached();
    commands.deleteConversation("c1");
    transport.last("rf_conversation_delete").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    expect(client.getState().controls["conversation.delete.c1"]).toEqual({ status: "unknown" });
    // v3.1 M1: one bounded rf_ui_resync for the same generation, never a new attach.
    expect(transport.attaches).toHaveLength(1);
    expect(transport.commands("rf_ui_resync").map(c => c.request)).toEqual([{ viewEpoch: "1", attachGeneration: "1" }]);
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot",
      snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    await flush();
    expect(client.getState().controls["conversation.delete.c1"]).toEqual({ status: "notExecuted", code: null });
    expect(transport.commands("rf_conversation_delete")).toHaveLength(1);
  });
  it("staleTarget with no evidence stays unknown and a retry reuses the same id", async () => {
    const { transport, commands, client } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "unknown" });
    commands.createConversation();
    expect(transport.commands("rf_conversation_create").map(c => c.request.context.clientActionId))
      .toEqual(["ns.1", "ns.1"]);
  });
  it("an operation listing the id proves the lost reply was accepted", async () => {
    const { transport, commands, client } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleView" });
    await flush();
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: snapshot({
      operations: [{ opId: "o9", kind: "conversationSave", phase: "queued", clientActionIds: ["ns.1"], terminal: null }],
    }) }));
    await flush();
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "accepted", opId: "o9" });
  });
  it("a timeout is resolved by a later snapshot's rejectedActions", async () => {
    const { transport, commands, client, clock, channel } = await attached();
    commands.createConversation();
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot",
      snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
    expect(transport.attaches).toHaveLength(1);
  });
});

describe("ordered channel", () => {
  it("applies sequence n+1; a gap in increments sends one rf_ui_resync", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: snapshot({ revision: "8" }) }));
    expect(client.getState().snapshot?.revision).toBe("8");
    channel.send(channelMsg("1", "3", { type: "operationSettled", ...settled("o1") }));
    expect(client.getState().display).toBe("recovering");
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(transport.attaches).toHaveLength(1);
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "3", { type: "snapshot", snapshot: snapshot({ revision: "9" }) }));
    await flush();
    expect(client.getState().snapshot?.revision).toBe("9");
    expect(client.getState().display).toBe("current");
  });
  it("a pushed snapshot is authoritative across a gap and needs no control call", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "4", { type: "snapshot", snapshot: snapshot({ revision: "9" }) }));
    expect(client.getState().snapshot?.revision).toBe("9");
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
  });
  it("ignores an older epoch and a replayed sequence", async () => {
    const { transport, client, channel } = await attached(snapshot(), "5");
    channel.send(channelMsg("4", "1", { type: "snapshot", snapshot: snapshot({ revision: "99" }) }));
    channel.send(channelMsg("5", "0", { type: "snapshot", snapshot: snapshot({ revision: "98" }) }));
    expect(client.getState().snapshot?.revision).toBe("7");
    expect(transport.attaches).toHaveLength(1);
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
  });
  it("re-attaches once on a newer epoch, and resyncs once on undecodable data", async () => {
    const { transport, channel, client } = await attached();
    channel.send(channelMsg("2", "1", { type: "snapshot", snapshot: snapshot() }));
    expect(transport.attaches).toHaveLength(2);
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    // The episode ends with a pushed snapshot; then one automatic resync is available again.
    transport.attaches[1]!.send(channelMsg("2", "1", { type: "snapshot", snapshot: snapshot() }));
    transport.attaches[1]!.send({ bad: true });
    expect(transport.commands("rf_ui_resync").map(c => c.request)).toEqual([{ viewEpoch: "2", attachGeneration: "2" }]);
    expect(transport.attaches).toHaveLength(2);
    void client;
  });
  it("domain events send nothing; resyncRequired sends one resync, never a loop", async () => {
    const { transport, channel, client, clock } = await attached();
    channel.send(channelMsg("1", "1", { type: "messageDelta" }));
    channel.send(channelMsg("1", "2", { type: "itemChanged" }));
    expect(transport.attaches).toHaveLength(1);
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    channel.send(channelMsg("1", "3", { type: "resyncRequired" }));
    channel.send(channelMsg("1", "4", { type: "resyncRequired" }));
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    clock.advance(5000);
    await flush();
    expect(client.getState().display).toBe("stale");
    channel.send(channelMsg("1", "5", { type: "resyncRequired" }));
    clock.advance(60000);
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(transport.attaches).toHaveLength(1);
  });
  it("drops messages from an old channel after re-attach", async () => {
    const { transport, client, channel } = await attached();
    client.attach();
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    channel.send(channelMsg("2", "1", { type: "snapshot", snapshot: snapshot({ revision: "50" }) }));
    expect(client.getState().snapshot?.revision).toBe("7");
  });
});

describe("auto-ack", () => {
  it("acks a settled operation once, right after applying it", async () => {
    const { transport, client, channel } = await attached(snapshot({ operations: [
      { opId: "o1", kind: "conversationSave", phase: "queued", clientActionIds: ["ns.1"], terminal: null }] }));
    channel.send(channelMsg("1", "1", { type: "operationSettled", ...settled("o1") }));
    expect(client.getState().snapshot?.operations[0]?.terminal?.opId).toBe("o1");
    await flush();
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: snapshot({ operations: [
      { opId: "o1", kind: "conversationSave", phase: "settled", clientActionIds: ["ns.1"], terminal: settled("o1") }] }) }));
    await flush();
    const acks = transport.commands("rf_operation_ack");
    expect(acks).toHaveLength(1);
    expect(acks[0]!.request).toEqual({ viewEpoch: "1", acknowledgements: [{ opId: "o1", ackToken: "to1" }] });
  });
  it("batches at most 64 pairs", async () => {
    const operations = Array.from({ length: 70 }, (_, i) => ({ opId: `o${i}`, kind: "conversationSave" as const,
      phase: "settled" as const, clientActionIds: [], terminal: settled(`o${i}`) as never }));
    const { transport } = await attached(snapshot({ operations }));
    await flush();
    const acks = transport.commands("rf_operation_ack");
    expect(acks.map(a => a.request.acknowledgements.length)).toEqual([ACK_BATCH, 6]);
  });
  it("does not retry a failed ack in the same epoch, and re-offers it after re-attach", async () => {
    const snap = snapshot({ operations: [{ opId: "o1", kind: "conversationSave", phase: "settled",
      clientActionIds: [], terminal: settled("o1") }] });
    const { transport, client, channel, clock } = await attached(snap);
    await flush();
    clock.advance(5000);
    await flush();
    channel.send(channelMsg("1", "1", { type: "snapshot", snapshot: snap }));
    await flush();
    expect(transport.commands("rf_operation_ack")).toHaveLength(1);
    client.attach();
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", { type: "snapshot", snapshot: snap }));
    await flush();
    expect(transport.commands("rf_operation_ack")).toHaveLength(2);
    expect(transport.last("rf_operation_ack").request.viewEpoch).toBe("2");
  });
  it("returns an accepted control to idle when its operation settles", async () => {
    const { transport, commands, client, channel } = await attached();
    commands.chooseProject();
    transport.last("rf_project_choose").reply.resolve({ accepted: true, opId: "o3" });
    await flush();
    channel.send(channelMsg("1", "1", { type: "operationSettled", ...settled("o3") }));
    expect(client.getState().controls["project.choose"]).toEqual({ status: "idle" });
  });
});

describe("command shapes", () => {
  it("prompt_submit carries only context and text: no model field", async () => {
    const { transport, commands } = await attached();
    expect(commands.submitPrompt("hi")).toBe(true);
    const request = transport.last("rf_prompt_submit").request;
    expect(Object.keys(request).sort()).toEqual(["context", "text"]);
    expect(request.context).toEqual({ viewEpoch: "1", clientActionId: "ns.1", targetHandle: "c1", revision: "7" });
  });
  it("refuses prompts when send is disabled or out of byte bounds", async () => {
    const { transport, commands } = await attached(snapshot({ sendEnabled: false }));
    expect(commands.submitPrompt("hi")).toBe(false);
    const ready = await attached();
    expect(ready.commands.submitPrompt("")).toBe(false);
    expect(ready.commands.submitPrompt("가".repeat(10923))).toBe(false);
    expect(ready.commands.submitPrompt("가".repeat(10922))).toBe(true);
    expect(transport.commands("rf_prompt_submit")).toHaveLength(0);
  });
  it("uses the contract targets and revisions", async () => {
    const request = { handle: "r1", revision: "42", protected: true as const, questionCount: 1, answerWindowSeconds: 60 as const };
    const { transport, commands } = await attached(snapshot({ requests: [request] }));
    commands.createConversation();
    commands.chooseProject();
    commands.checkConnection();
    commands.reviewConsent();
    commands.reviewApproval("r1");
    commands.dismissRequest("r1");
    commands.renameConversation("c1", "New title");
    commands.updatePreferences({ theme: "dark", fontScale: 100, wrap: false });
    const target = (name: string) => transport.last(name).request.context;
    expect(target("rf_conversation_create")).toMatchObject({ targetHandle: "w1", revision: "7" });
    expect(target("rf_project_choose")).toMatchObject({ targetHandle: "w1" });
    expect(target("rf_connection_check")).toMatchObject({ targetHandle: "p1" });
    expect(target("rf_consent_review")).toMatchObject({ targetHandle: "k1" });
    expect(target("rf_approval_review")).toMatchObject({ targetHandle: "r1", revision: "42" });
    expect(target("rf_request_dismiss")).toMatchObject({ targetHandle: "r1", revision: "42" });
    expect(transport.last("rf_conversation_rename").request.title).toBe("New title");
    expect(transport.last("rf_preferences_update").request.preferences).toEqual({ theme: "dark", fontScale: 100, wrap: false });
    expect(target("rf_preferences_update")).toMatchObject({ targetHandle: "w1" });
  });
  it("rejects titles outside 1..120 characters", async () => {
    const { transport, commands } = await attached();
    commands.renameConversation("c1", "");
    commands.renameConversation("c1", "x".repeat(121));
    expect(transport.commands("rf_conversation_rename")).toHaveLength(0);
    commands.renameConversation("c1", "😀".repeat(120));
    expect(transport.commands("rf_conversation_rename")).toHaveLength(1);
  });
});

const snapEvent = (over: Partial<Snapshot> = {}) => ({ type: "snapshot", snapshot: snapshot(over) });

describe("contract v3.1 H1 / v3.2 M1: channel receipts", () => {
  it("acks each channel message with its own {seq, receiptToken} after applying it", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", snapEvent({ revision: "8" })));
    channel.send(channelMsg("1", "2", { type: "messageDelta" }));
    expect(client.getState().snapshot?.revision).toBe("8");
    await flush();
    expect(transport.commands("rf_channel_ack").map(c => c.request)).toEqual([{ viewEpoch: "1", attachGeneration: "1",
      receipts: [{ seq: "1", receiptToken: tokenFor("1", "1") }, { seq: "2", receiptToken: tokenFor("1", "2") }] }]);
  });
  it("the attach reply (an invoke Envelope) is never acked", async () => {
    const { transport } = await attached();
    await flush();
    expect(transport.commands("rf_channel_ack")).toHaveLength(0);
  });
  it("a message that arrives before the attach reply is applied, then acked, after it", async () => {
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock());
    client.attach();
    transport.attaches[0]!.send(channelMsg("1", "1", snapEvent({ revision: "8" })));
    await flush();
    expect(transport.commands("rf_channel_ack")).toHaveLength(0);
    expect(client.getState().snapshot).toBeNull();
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", snapEvent()));
    await flush();
    expect(client.getState().snapshot?.revision).toBe("8");
    expect(transport.last("rf_channel_ack").request.receipts).toEqual([{ seq: "1", receiptToken: tokenFor("1", "1") }]);
  });
  it("a message older than the applied snapshot is consumed (acked) but not applied", async () => {
    const { transport, client } = await attached(snapshot(), "1");
    const resync = () => transport.last("rf_ui_resync");
    client.refreshDisplay();
    resync().reply.resolve(controlOk("1", "5", snapEvent({ revision: "20" })));
    await flush();
    transport.attaches[0]!.send(channelMsg("1", "4", snapEvent({ revision: "19" })));
    expect(client.getState().snapshot?.revision).toBe("20");
    await flush();
    expect(transport.last("rf_channel_ack").request.receipts).toEqual([{ seq: "4", receiptToken: tokenFor("1", "4") }]);
  });
  it("an older generation's message is neither applied nor acked", async () => {
    const { transport, client, channel } = await attached(snapshot(), "5");
    channel.send(channelMsg("4", "9", snapEvent({ revision: "99" })));
    await flush();
    expect(client.getState().snapshot?.revision).toBe("7");
    expect(transport.commands("rf_channel_ack")).toHaveLength(0);
  });
  it("never puts a receiptToken into view state", async () => {
    const { client, channel } = await attached();
    channel.send(channelMsg("1", "1", snapEvent({ revision: "8" })));
    channel.send(channelMsg("1", "2", { type: "operationSettled", ...settled("o1") }));
    await flush();
    const json = JSON.stringify(client.getState(), (_k, v) => typeof v === "bigint" ? String(v) : v);
    expect(json).not.toContain(tokenFor("1", "1"));
    expect(json).not.toContain(tokenFor("1", "2"));
  });
  it("one batch in flight; an unknown batch is not resent, new proofs go alone, one resync", async () => {
    const { transport, client, channel, clock } = await attached();
    channel.send(channelMsg("1", "1", { type: "messageDelta" }));
    await flush();
    channel.send(channelMsg("1", "2", { type: "messageDelta" }));
    await flush();
    expect(transport.commands("rf_channel_ack")).toHaveLength(1);
    clock.advance(5000);
    await flush();
    const acks = transport.commands("rf_channel_ack");
    expect(acks.map(a => a.request.receipts.map((r: { seq: string }) => r.seq))).toEqual([["1"], ["2"]]);
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(client.getState().display).toBe("recovering");
  });
  it("after a re-attach the old generation's proofs are dropped and its replies ignored", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "messageDelta" }));
    await flush();
    channel.send(channelMsg("1", "2", { type: "messageDelta" }));
    client.attach();
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", snapEvent()));
    await flush();
    transport.commands("rf_channel_ack")[0]!.reply.resolve({ acknowledged: false, code: "staleView" });
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    channel.send(channelMsg("1", "3", { type: "messageDelta" }));
    transport.attaches[1]!.send(channelMsg("2", "1", { type: "messageDelta" }));
    await flush();
    const acks = transport.commands("rf_channel_ack");
    expect(acks.map(a => [a.request.viewEpoch, a.request.receipts.map((r: { seq: string }) => r.seq)]))
      .toEqual([["1", ["1"]], ["2", ["1"]]]);
  });
});

describe("contract v3.1 M1/M2: channelState and bounded recovery", () => {
  it("saturated: a gap waits for Rust's pushed snapshot and sends no control call", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "2", { type: "messageDelta" }, "saturated"));
    channel.send(channelMsg("1", "5", { type: "messageDelta" }, "saturated"));
    expect(client.getState()).toMatchObject({ channelState: "saturated", display: "recovering" });
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    channel.send(channelMsg("1", "9", snapEvent({ revision: "12" })));
    expect(client.getState()).toMatchObject({ channelState: "ok", display: "current" });
    expect(client.getState().snapshot?.revision).toBe("12");
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    expect(transport.last("rf_channel_ack").request.receipts.map((r: { seq: string }) => r.seq)).toEqual(["2", "5", "9"]);
  });
  it("v3.3 addendum: replaceRequired on the channel, with quota and marker to spare, is never resynced", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "resyncRequired" }, "replaceRequired"));
    expect(client.getState().channelState).toBe("replaceRequired");
    channel.send(channelMsg("1", "3", { type: "resyncRequired" }, "ok"));
    channel.send({ bad: true });
    expect(client.refreshDisplay()).toBe(false);
    client.attach();
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    expect(transport.attaches).toHaveLength(1);
    expect(client.getState().channelState).toBe("replaceRequired");
  });
  it("lifetime quota spent: attach answers replaceRequired with no envelope; nothing is retried", async () => {
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock);
    client.attach();
    transport.attaches[0]!.reply.resolve(control(null, { channelState: "replaceRequired", markerState: "recoveryNeeded" }));
    await flush();
    clock.advance(60000);
    await flush();
    expect(client.getState().channelState).toBe("replaceRequired");
    expect(client.refreshDisplay()).toBe(false);
    expect(transport.attaches).toHaveLength(1);
    expect(transport.calls).toHaveLength(0);
  });
  it("a resync answering replaceRequired ends web recovery", async () => {
    const { transport, client } = await attached();
    client.refreshDisplay();
    transport.last("rf_ui_resync").reply.resolve(control(null, { channelState: "replaceRequired" }));
    await flush();
    expect(client.getState().channelState).toBe("replaceRequired");
    expect(client.refreshDisplay()).toBe(false);
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(transport.attaches).toHaveLength(1);
  });
  it("staleView from resync leads to exactly one attach", async () => {
    const { transport, client } = await attached();
    client.refreshDisplay();
    transport.last("rf_ui_resync").reply.resolve(control(null, { code: "staleView" }));
    await flush();
    expect(transport.attaches).toHaveLength(2);
    transport.attaches[1]!.reply.resolve(controlOk("2", "0", snapEvent({ revision: "30" })));
    await flush();
    expect(client.getState()).toMatchObject({ display: "current", snapshot: { revision: "30" } });
  });
  it("a failed resync leaves the display stale until the user refreshes once", async () => {
    const { transport, client, clock } = await attached();
    expect(client.refreshDisplay()).toBe(true);
    expect(client.refreshDisplay()).toBe(false);
    clock.advance(5000);
    await flush();
    expect(client.getState().display).toBe("stale");
    clock.advance(60000);
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(client.refreshDisplay()).toBe(true);
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "2", snapEvent({ revision: "11" })));
    await flush();
    expect(client.getState()).toMatchObject({ display: "current", snapshot: { revision: "11" } });
  });
  it("busy, rateLimited and a malformed reply are not retried", async () => {
    for (const reply of [control(null, { code: "busy" }), control(null, { code: "rateLimited", retryAfterMs: "250" }),
      { channelState: "ok" }]) {
      const { transport, client, clock } = await attached();
      client.refreshDisplay();
      transport.last("rf_ui_resync").reply.resolve(reply);
      await flush();
      clock.advance(60000);
      await flush();
      expect(client.getState().display).toBe("stale");
      expect(transport.commands("rf_ui_resync")).toHaveLength(1);
      expect(transport.attaches).toHaveLength(1);
    }
  });
  it("a resync reply older than a pushed snapshot does not roll the display back", async () => {
    const { transport, client, channel } = await attached();
    client.refreshDisplay();
    channel.send(channelMsg("1", "3", snapEvent({ revision: "13" })));
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "2", snapEvent({ revision: "12" })));
    await flush();
    expect(client.getState()).toMatchObject({ display: "current", snapshot: { revision: "13" } });
  });
  it("a staleTarget receipt asks for one resync, not an attach", async () => {
    const { transport, commands } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(transport.attaches).toHaveLength(1);
  });
});

describe("contract v3.1/v3.2 M2: a replacement window", () => {
  it("a new WebView keeps the original opId and ackToken and acks them under the new epoch", async () => {
    const terminal = settled("o1", "keep1");
    const { transport } = await attached(snapshot({ operations: [
      { opId: "o1", kind: "conversationSave", phase: "settled", clientActionIds: ["ns.1"], terminal }] }), "9");
    await flush();
    expect(transport.last("rf_operation_ack").request)
      .toEqual({ viewEpoch: "9", acknowledgements: [{ opId: "o1", ackToken: "keep1" }] });
  });
});

describe("contract v3.1 line 34: safety ids", () => {
  it("are namespace.safety.<canonical positive decimal>", async () => {
    const { transport, commands } = await attached(snapshot({ turn: { handle: "t1", stopping: false } }));
    for (let i = 0; i < 11; i++) commands.stopTurn();
    commands.disconnect();
    const ids = [...transport.commands("rf_turn_stop"), ...transport.commands("rf_connection_disconnect")]
      .map(c => c.request.context.clientActionId);
    for (const id of ids) expect(id).toMatch(/^ns\.safety\.[1-9][0-9]*$/);
    expect(ids.slice(9, 12)).toEqual(["ns.safety.10", "ns.safety.11", "ns.safety.12"]);
  });
});

describe("GUARD v3 M-1: channelState only from messages that pass the order check", () => {
  it("an early saturated message replayed after the attach reply does not undo its ok", async () => {
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock());
    client.attach();
    const channel = transport.attaches[0]!;
    channel.send(channelMsg("1", "9", { type: "messageDelta" }, "saturated"));
    channel.reply.resolve(controlOk("1", "10", snapEvent({ revision: "20" })));
    await flush();
    expect(client.getState()).toMatchObject({ channelState: "ok", display: "current", snapshot: { revision: "20" } });
    // A replayed duplicate is still consumed and acked once, and still changes nothing.
    await flush();
    transport.commands("rf_channel_ack")[0]!.reply.resolve({ acknowledged: true, code: null });
    await flush();
    channel.send(channelMsg("1", "9", { type: "messageDelta" }, "saturated"));
    channel.send(channelMsg("1", "10", { type: "messageDelta" }, "saturated"));
    await flush();
    expect(client.getState()).toMatchObject({ channelState: "ok", display: "current" });
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    expect(transport.commands("rf_channel_ack").flatMap(c => c.request.receipts.map((r: { seq: string }) => r.seq)))
      .toEqual(["9", "10"]);
  });
  it("a newer message still sets saturated, and back to ok", async () => {
    const { client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "operationSettled", ...settled("o1") }, "saturated"));
    expect(client.getState().channelState).toBe("saturated");
    channel.send(channelMsg("1", "1", { type: "operationSettled", ...settled("o1") }, "ok"));
    expect(client.getState().channelState).toBe("saturated");
    channel.send(channelMsg("1", "2", { type: "operationSettled", ...settled("o2") }, "ok"));
    expect(client.getState().channelState).toBe("ok");
  });
  it("replaceRequired is final even on an old message of this generation", async () => {
    const { transport, client, channel } = await attached(snapshot(), "1");
    channel.send(channelMsg("1", "1", snapEvent()));
    channel.send(channelMsg("1", "1", snapEvent(), "replaceRequired"));
    expect(client.getState().channelState).toBe("replaceRequired");
    expect(client.refreshDisplay()).toBe(false);
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
  });
  it("an older generation's replaceRequired is ignored", async () => {
    const { client, channel } = await attached(snapshot(), "5");
    channel.send(channelMsg("4", "9", snapEvent(), "replaceRequired"));
    expect(client.getState().channelState).toBe("ok");
  });
});

describe("ATLAS L-1/L-2: dropped and unapplied messages", () => {
  it("a gap message is acked once and asks for one resync", async () => {
    const { transport, channel } = await attached();
    channel.send(channelMsg("1", "3", { type: "operationSettled", ...settled("o1") }));
    channel.send(channelMsg("1", "3", { type: "operationSettled", ...settled("o1") }));
    await flush();
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    expect(transport.commands("rf_channel_ack").flatMap(c => c.request.receipts.map((r: { seq: string }) => r.seq)))
      .toEqual(["3"]);
  });
  it("an acked domain event that is not applied marks the display out of date until a snapshot", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "messageDelta" }));
    expect(client.getState().display).toBe("stale");
    expect(transport.commands("rf_ui_resync")).toHaveLength(0);
    channel.send(channelMsg("1", "2", snapEvent({ revision: "8" })));
    expect(client.getState()).toMatchObject({ display: "current", snapshot: { revision: "8" } });
    channel.send(channelMsg("1", "3", { type: "itemChanged" }));
    expect(client.getState().display).toBe("stale");
    expect(client.refreshDisplay()).toBe(true);
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "3", snapEvent({ revision: "9" })));
    await flush();
    expect(client.getState()).toMatchObject({ display: "current", snapshot: { revision: "9" } });
  });
  it("a resync reply older than an unapplied domain event leaves the display out of date", async () => {
    const { transport, client, channel } = await attached();
    client.refreshDisplay();
    channel.send(channelMsg("1", "1", { type: "messageDelta" }));
    expect(client.getState().display).toBe("recovering");
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "0", snapEvent({ revision: "12" })));
    await flush();
    expect(client.getState().display).toBe("stale");
  });
  it("a pushed snapshot clears the unapplied mark, so an older resync reply leaves the display current", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "messageDelta" }));
    channel.send(channelMsg("1", "2", snapEvent({ revision: "8" })));
    expect(client.refreshDisplay()).toBe(true);
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", snapEvent({ revision: "7" })));
    await flush();
    expect(client.getState()).toMatchObject({ display: "current", snapshot: { revision: "8" } });
  });
  it("a settled operation in order keeps the display current", async () => {
    const { client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "operationSettled", ...settled("o1") }));
    expect(client.getState().display).toBe("current");
  });
});

describe("GUARD v3-m L-1: a resync reply follows the same order and generation rule", () => {
  it("an older resync reply does not turn a newer saturated back into ok", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "10", snapEvent({ revision: "10" })));
    channel.send(channelMsg("1", "12", { type: "operationSettled", ...settled("o1") }));
    expect(transport.commands("rf_ui_resync")).toHaveLength(1);
    channel.send(channelMsg("1", "13", snapEvent({ revision: "13" }), "saturated"));
    expect(client.getState().channelState).toBe("saturated");
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "12", snapEvent({ revision: "12" })));
    await flush();
    expect(client.getState()).toMatchObject({ channelState: "saturated", snapshot: { revision: "13" } });
  });
  it("a reply at or after lastSequence still sets its channelState", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "1", { type: "operationSettled", ...settled("o1") }, "saturated"));
    expect(client.refreshDisplay()).toBe(true);
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", snapEvent({ revision: "11" })));
    await flush();
    expect(client.getState()).toMatchObject({ channelState: "ok", display: "current", snapshot: { revision: "11" } });
  });
  it("an older reply still takes the final replaceRequired", async () => {
    const { transport, client, channel } = await attached();
    channel.send(channelMsg("1", "3", snapEvent({ revision: "13" })));
    client.refreshDisplay();
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "2", snapEvent(), "replaceRequired"));
    await flush();
    expect(client.getState().channelState).toBe("replaceRequired");
  });
  it("a reply snapshot of another generation does not set the state, except replaceRequired", async () => {
    for (const [state, expected] of [["saturated", "ok"], ["replaceRequired", "replaceRequired"]] as const) {
      const { transport, client } = await attached(snapshot(), "5");
      client.refreshDisplay();
      transport.last("rf_ui_resync").reply.resolve(controlOk("4", "9", snapEvent(), state));
      await flush();
      expect(client.getState().channelState).toBe(expected);
      expect(client.getState().snapshot?.revision).toBe("7");
    }
  });
});

describe("BUG-G51-2 E: one retry of a window-level action after a stale revision", () => {
  // Rust refused the click only because the window's revision moved on (staleTarget), and its next
  // snapshot proves the action did not run. Same window and project: one new try on that snapshot.
  async function staleCreate(over: Partial<Snapshot> = {}) {
    const notes: RejectNote[] = [];
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock(), note => notes.push(note));
    const commands = new Commands(client);
    client.attach();
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: snapshot({
      revision: "9", nextActionNumber: "2", rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }], ...over,
    }) }));
    await flush();
    return { transport, client, notes, channel: transport.attaches[0]! };
  }
  const sent = (t: FakeTransport) => t.commands("rf_conversation_create").map(c => c.request.context);

  it("stale with the same project: one retry on the fresh revision, then success", async () => {
    const { transport, client, notes } = await staleCreate();
    expect(sent(transport)).toEqual([
      { viewEpoch: "1", clientActionId: "ns.1", targetHandle: "w1", revision: "7" },
      { viewEpoch: "1", clientActionId: "ns.2", targetHandle: "w1", revision: "9" },
    ]);
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "pending" });
    transport.last("rf_conversation_create").reply.resolve({ accepted: true, opId: "o1" });
    await flush();
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "accepted", opId: "o1" });
    expect(notes).toEqual([{ command: "rf_conversation_create", code: "staleTarget", attempt: 1 }]);
  });

  it("stale with a different project: no retry, the not-run message stays", async () => {
    const { transport, client, notes } = await staleCreate({
      project: { handle: "p2", label: { kind: "text", text: "other" }, branch: null },
    });
    expect(sent(transport)).toHaveLength(1);
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
    expect(notes).toEqual([{ command: "rf_conversation_create", code: "staleTarget", attempt: 1 }]);
  });

  it("stale in another window: no retry", async () => {
    const { transport, client } = await staleCreate({ windowHandle: "w2" });
    expect(sent(transport)).toHaveLength(1);
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
  });

  it("stale twice: notExecuted after exactly 2 attempts", async () => {
    const { transport, client, notes, channel } = await staleCreate();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    channel.send(channelMsg("1", "2", { type: "snapshot", snapshot: snapshot({
      revision: "11", nextActionNumber: "3", rejectedActions: [{ clientActionId: "ns.2", notExecuted: true }],
    }) }));
    await flush();
    expect(sent(transport).map(c => c.clientActionId)).toEqual(["ns.1", "ns.2"]);
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
    expect(notes).toEqual([
      { command: "rf_conversation_create", code: "staleTarget", attempt: 1 },
      { command: "rf_conversation_create", code: "staleTarget", attempt: 2 },
    ]);
  });

  it("Choose folder retries the same way", async () => {
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock(), () => {});
    const commands = new Commands(client);
    client.attach();
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    commands.chooseProject();
    transport.last("rf_project_choose").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: snapshot({
      revision: "9", rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    await flush();
    expect(transport.commands("rf_project_choose").map(c => c.request.context.revision)).toEqual(["7", "9"]);
  });

  it("a rejection without a staleTarget receipt (lost reply) is not retried", async () => {
    const notes: RejectNote[] = [];
    const transport = new FakeTransport();
    const clock = new FakeClock();
    const client = new BridgeClient(transport, clock, note => notes.push(note));
    const commands = new Commands(client);
    client.attach();
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    commands.createConversation();
    clock.advance(5000);
    await flush();
    transport.attaches[0]!.send(channelMsg("1", "1", { type: "snapshot",
      snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    expect(transport.commands("rf_conversation_create")).toHaveLength(1);
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
    expect(notes).toEqual([{ command: "rf_conversation_create", code: null, attempt: 1 }]);
  });

  it("other refusals are logged with their code and never retried; the log holds no body", async () => {
    const notes: RejectNote[] = [];
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock(), note => notes.push(note));
    const commands = new Commands(client);
    client.attach();
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    commands.renameConversation("c1", "Secret title");
    transport.last("rf_conversation_rename").reply.resolve({ accepted: false, code: "busy" });
    await flush();
    expect(notes).toEqual([{ command: "rf_conversation_rename", code: "busy", attempt: 1 }]);
    expect(JSON.stringify(notes)).not.toContain("Secret");
    expect(transport.commands("rf_conversation_rename")).toHaveLength(1);
  });
});

describe("BUG-G51-3 M-1: the retry scope is exactly create/choose after staleTarget", () => {
  // Every condition but the one under test favours a retry: the action targets the window itself,
  // the window and project are unchanged, and Rust's snapshot proves the first try did not run.
  async function refused(command: string, code: RejectCode) {
    const notes: RejectNote[] = [];
    const transport = new FakeTransport();
    const client = new BridgeClient(transport, new FakeClock(), note => notes.push(note));
    client.attach();
    transport.attaches[0]!.reply.resolve(controlOk("1", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    expect(client.run("scope.probe", command, "w1", "7")).toBe(true);
    transport.last(command).reply.resolve({ accepted: false, code });
    await flush();
    const proof = snapshot({
      revision: "9", nextActionNumber: "2", rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }],
    });
    if (code === "staleTarget" || code === "staleView") {
      transport.last("rf_ui_resync").reply.resolve(controlOk("1", "1", { type: "snapshot", snapshot: proof }));
    } else {
      transport.attaches[0]!.send(channelMsg("1", "1", { type: "snapshot", snapshot: proof }));
    }
    await flush();
    return { sends: transport.commands(command).length, control: client.getState().controls["scope.probe"], notes };
  }

  const OTHER_LEDGER_COMMANDS = [
    "rf_conversation_select", "rf_conversation_rename", "rf_conversation_delete", "rf_prompt_submit",
    "rf_connection_check", "rf_consent_review", "rf_approval_review", "rf_request_dismiss", "rf_preferences_update",
  ];
  it.each(OTHER_LEDGER_COMMANDS)("%s after staleTarget is sent once and stays not run", async command => {
    const { sends, control, notes } = await refused(command, "staleTarget");
    expect(sends).toBe(1);
    expect(control).toEqual({ status: "notExecuted", code: null });
    expect(notes).toEqual([{ command, code: "staleTarget", attempt: 1 }]);
  });

  it("the probe itself retries create and choose (so the cases above test the command set)", async () => {
    for (const command of ["rf_conversation_create", "rf_project_choose"]) {
      const { sends, control } = await refused(command, "staleTarget");
      expect(sends).toBe(2);
      expect(control).toEqual({ status: "pending" });
    }
  });

  const OTHER_CODES: RejectCode[] = ["staleView", "invalidRequest", "busy", "rateLimited", "capacity", "unavailable"];
  it.each(OTHER_CODES.flatMap(code => [["rf_conversation_create", code], ["rf_project_choose", code]] as const))(
    "%s refused with %s is never retried", async (command, code) => {
      const { sends, control } = await refused(command, code);
      expect(sends).toBe(1);
      expect(control?.status).toBe("notExecuted");
    });

  it("staleView then a not-run snapshot logs no staleTarget and sends nothing more", async () => {
    const { sends, notes } = await refused("rf_conversation_create", "staleView");
    expect(sends).toBe(1);
    expect(notes).toEqual([{ command: "rf_conversation_create", code: null, attempt: 1 }]);
  });
});
