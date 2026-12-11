import { describe, expect, it } from "vitest";
import { FakeClock, FakeTransport, envelope, flush, snapshot } from "@/test/fakes";
import { ACK_BATCH, BridgeClient } from "./client";
import { Commands } from "./commands";
import type { Settled, Snapshot } from "./dto";

async function attached(snap: Snapshot = snapshot(), epoch = "1") {
  const transport = new FakeTransport();
  const clock = new FakeClock();
  const client = new BridgeClient(transport, clock);
  const commands = new Commands(client);
  client.attach();
  transport.attaches[0]!.reply.resolve(envelope(epoch, "0", { type: "snapshot", snapshot: snap }));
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
    clock.advance(60000);
    await flush();
    expect(transport.attaches).toHaveLength(1);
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: snapshot({ nextActionNumber: "3" }) }));
    commands.selectConversation("c1");
    expect(transport.last("rf_conversation_select").request.context.clientActionId).toBe("ns.6");
    channel.send(envelope("1", "2", { type: "snapshot",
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
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot({ revision: "8" }) }));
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
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    expect(commands.submitPrompt("other")).toBe(false);
    expect(commands.frozenPrompt("c1")).toBe("hello");
    transport.attaches[1]!.send(envelope("2", "1", { type: "snapshot",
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    // One snapshot without c1 is not enough (GUARD m1-check L-1); the second in a row lets go.
    expect(commands.frozenPrompt("c1")).toBe("hello");
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: onlyC2() }));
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "pending" });
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: onlyC2() }));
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: two() }));
    expect(commands.frozenPrompt("c1")).toBe("hello");
    expect(commands.submitPrompt("different")).toBe(false);
    // Missing again later, but not twice in a row: still frozen.
    channel.send(envelope("1", "3", { type: "snapshot", snapshot: onlyC2() }));
    channel.send(envelope("1", "4", { type: "snapshot", snapshot: two() }));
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: onlyC2() }));
    client.attach();
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: onlyC2() }));
    await flush();
    expect(commands.frozenPrompt("c1")).toBeNull();
    expect(client.getState().controls["prompt.submit.c1"]).toEqual({ status: "timeout" });
  });
  it("m1-check L-1: a new prompt never inherits an earlier record's first miss", async () => {
    const { transport, commands, channel } = await attached(two());
    commands.submitPrompt("hello");
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: snapshot({ conversations: [two().conversations[1]!] }) }));
    transport.last("rf_prompt_submit").reply.resolve({ accepted: false, code: "busy" });
    await flush();
    expect(commands.submitPrompt("again")).toBe(true);
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: snapshot({ conversations: [two().conversations[1]!] }) }));
    expect(commands.frozenPrompt("c1")).toBe("again");
  });
  it("6-1: a prompt whose conversation is still listed stays frozen", async () => {
    const { commands, clock, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: two({ activeConversationHandle: "c2" }) }));
    expect(commands.frozenPrompt("c1")).toBe("hello");
  });
  it("6-2/Q2: while A is frozen (even with Send off), B sends; A retries only its original", async () => {
    const { transport, commands, clock, channel } = await attached(two());
    commands.submitPrompt("hello");
    clock.advance(5000);
    await flush();
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: two({ sendEnabled: false }) }));
    expect(commands.submitPrompt("hello")).toBe(false);
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: two({ activeConversationHandle: "c2" }) }));
    expect(commands.frozenPrompt("c2")).toBeNull();
    expect(commands.submitPrompt("for B")).toBe(true);
    expect(transport.last("rf_prompt_submit").request.context.targetHandle).toBe("c2");
    channel.send(envelope("1", "3", { type: "snapshot", snapshot: two() }));
    expect(commands.submitPrompt("edited")).toBe(false);
    expect(commands.submitPrompt("hello")).toBe(true);
    const sends = transport.commands("rf_prompt_submit");
    expect(sends.map(c => [c.request.context.targetHandle, c.request.text, c.request.context.clientActionId]))
      .toEqual([["c1", "hello", "ns.1"], ["c2", "for B", "ns.2"], ["c1", "hello", "ns.1"]]);
  });
  it("6-3: A and B both time out; each retries only its own original with its own id", async () => {
    const { transport, commands, clock, channel } = await attached(two());
    commands.submitPrompt("for A");
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: two({ activeConversationHandle: "c2" }) }));
    commands.submitPrompt("for B");
    clock.advance(5000);
    await flush();
    expect(commands.submitPrompt("for A")).toBe(false);
    expect(commands.submitPrompt("for B")).toBe(true);
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: two() }));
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: snapshot({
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
    const { transport, commands, client } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "unknown" });
    expect(transport.attaches).toHaveLength(2);
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot",
      snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    await flush();
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
  });
  it("staleTarget with no evidence stays unknown and a retry reuses the same id", async () => {
    const { transport, commands, client } = await attached();
    commands.createConversation();
    transport.last("rf_conversation_create").reply.resolve({ accepted: false, code: "staleTarget" });
    await flush();
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot() }));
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
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot({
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
    channel.send(envelope("1", "1", { type: "snapshot",
      snapshot: snapshot({ rejectedActions: [{ clientActionId: "ns.1", notExecuted: true }] }) }));
    expect(client.getState().controls["conversation.create"]).toEqual({ status: "notExecuted", code: null });
    expect(transport.attaches).toHaveLength(1);
  });
});

describe("ordered channel", () => {
  it("applies sequence n+1 and resyncs on a gap", async () => {
    const { transport, client, channel } = await attached();
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: snapshot({ revision: "8" }) }));
    expect(client.getState().snapshot?.revision).toBe("8");
    channel.send(envelope("1", "3", { type: "snapshot", snapshot: snapshot({ revision: "9" }) }));
    expect(client.getState().snapshot?.revision).toBe("8");
    expect(transport.attaches).toHaveLength(2);
  });
  it("ignores an older epoch and a replayed sequence", async () => {
    const { transport, client, channel } = await attached(snapshot(), "5");
    channel.send(envelope("4", "1", { type: "snapshot", snapshot: snapshot({ revision: "99" }) }));
    channel.send(envelope("5", "0", { type: "snapshot", snapshot: snapshot({ revision: "98" }) }));
    expect(client.getState().snapshot?.revision).toBe("7");
    expect(transport.attaches).toHaveLength(1);
  });
  it("resyncs on a newer epoch and on undecodable data", async () => {
    const { transport, channel } = await attached();
    channel.send(envelope("2", "1", { type: "snapshot", snapshot: snapshot() }));
    expect(transport.attaches).toHaveLength(2);
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    transport.attaches[1]!.send({ bad: true });
    expect(transport.attaches).toHaveLength(3);
  });
  it("coalesces domain events into one in-flight resync plus one follow-up", async () => {
    const { transport, channel } = await attached();
    channel.send(envelope("1", "1", { type: "messageDelta" }));
    channel.send(envelope("1", "2", { type: "itemChanged" }));
    expect(transport.attaches).toHaveLength(2);
    transport.attaches[1]!.send(envelope("2", "1", { type: "turnEnded" }));
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    expect(transport.attaches).toHaveLength(2);
  });
  it("drops messages from an old channel after re-attach", async () => {
    const { transport, client, channel } = await attached();
    client.attach();
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snapshot() }));
    await flush();
    channel.send(envelope("2", "1", { type: "snapshot", snapshot: snapshot({ revision: "50" }) }));
    expect(client.getState().snapshot?.revision).toBe("7");
  });
});

describe("auto-ack", () => {
  it("acks a settled operation once, right after applying it", async () => {
    const { transport, client, channel } = await attached(snapshot({ operations: [
      { opId: "o1", kind: "conversationSave", phase: "queued", clientActionIds: ["ns.1"], terminal: null }] }));
    channel.send(envelope("1", "1", { type: "operationSettled", ...settled("o1") }));
    expect(client.getState().snapshot?.operations[0]?.terminal?.opId).toBe("o1");
    await flush();
    channel.send(envelope("1", "2", { type: "snapshot", snapshot: snapshot({ operations: [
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
    channel.send(envelope("1", "1", { type: "snapshot", snapshot: snap }));
    await flush();
    expect(transport.commands("rf_operation_ack")).toHaveLength(1);
    client.attach();
    transport.attaches[1]!.reply.resolve(envelope("2", "0", { type: "snapshot", snapshot: snap }));
    await flush();
    expect(transport.commands("rf_operation_ack")).toHaveLength(2);
    expect(transport.last("rf_operation_ack").request.viewEpoch).toBe("2");
  });
  it("returns an accepted control to idle when its operation settles", async () => {
    const { transport, commands, client, channel } = await attached();
    commands.chooseProject();
    transport.last("rf_project_choose").reply.resolve({ accepted: true, opId: "o3" });
    await flush();
    channel.send(envelope("1", "1", { type: "operationSettled", ...settled("o3") }));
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
