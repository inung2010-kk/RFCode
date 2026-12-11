import type { Snapshot } from "@/bridge/dto";
import type { Clock } from "@/bridge/invoke";
import type { Transport } from "@/bridge/transport";

export class FakeClock implements Clock {
  time = 0;
  private timers = new Map<number, { at: number; fn: () => void }>();
  private nextId = 1;
  now() { return this.time; }
  setTimeout(fn: () => void, ms: number) {
    const id = this.nextId++;
    this.timers.set(id, { at: this.time + ms, fn });
    return id;
  }
  clearTimeout(handle: unknown) { this.timers.delete(handle as number); }
  /** Move time without firing timers (a reply racing the timer). */
  set(time: number) { this.time = time; }
  advance(ms: number) {
    this.time += ms;
    for (const [id, timer] of [...this.timers]) {
      if (timer.at <= this.time) { this.timers.delete(id); timer.fn(); }
    }
  }
}

interface Deferred { resolve(value: unknown): void; reject(error: unknown): void }
export interface Call { command: string; request: any; reply: Deferred }

export class FakeTransport implements Transport {
  calls: Call[] = [];
  attaches: { reply: Deferred; send(message: unknown): void }[] = [];
  invoke(command: string, request: unknown): Promise<unknown> {
    return new Promise((resolve, reject) => {
      this.calls.push({ command, request: structuredClone(request), reply: { resolve, reject } });
    });
  }
  attach(_request: { protocolVersion: 1 }, onMessage: (message: unknown) => void): Promise<unknown> {
    return new Promise((resolve, reject) => {
      this.attaches.push({ reply: { resolve, reject }, send: onMessage });
    });
  }
  commands(name: string) { return this.calls.filter(c => c.command === name); }
  last(name: string): Call {
    const list = this.commands(name);
    const call = list[list.length - 1];
    if (!call) throw new Error("no call " + name);
    return call;
  }
}

export function snapshot(overrides: Partial<Snapshot> = {}): Snapshot {
  return {
    revision: "7",
    windowHandle: "w1",
    replayNamespace: "ns",
    nextActionNumber: "1",
    project: { handle: "p1", label: { kind: "text", text: "demo" }, branch: null },
    connection: "ready",
    activeConversationHandle: "c1",
    conversations: [{ handle: "c1", title: { kind: "text", text: "First" }, updatedMs: "1" }],
    messages: [],
    turn: null,
    badge: null,
    requests: [],
    consentHandle: "k1",
    consentAccepted: true,
    sendEnabled: true,
    operations: [],
    rejectedActions: [],
    preferences: { theme: "dark", fontScale: 100, wrap: true },
    ...overrides,
  };
}

type Channel = "ok" | "saturated" | "replaceRequired";

/** An invoke Envelope (contract v3.1): attachGeneration = viewEpoch, seq = sequence, no token. */
export function envelope(epoch: string, sequence: string, event: unknown, channelState: Channel = "ok") {
  return {
    uiProtocolVersion: 1, viewEpoch: epoch, attachGeneration: epoch, connectionGeneration: "1",
    sequence, seq: sequence, channelState, event,
  };
}

/** A fixed, recognisable 32-hex test token per (epoch, seq). Never a real secret. */
export function tokenFor(epoch: string, sequence: string): string {
  return (BigInt(epoch) * 1_000_003n + BigInt(sequence) + 0xabcdefn).toString(16).padStart(32, "e");
}

/** A ChannelEnvelope: the Envelope plus its receiptToken. */
export function channelMsg(epoch: string, sequence: string, event: unknown, channelState: Channel = "ok") {
  return { ...envelope(epoch, sequence, event, channelState), receiptToken: tokenFor(epoch, sequence) };
}

/** A ControlReply (rf_ui_attach / rf_ui_resync). */
export function control(env: unknown, options: {
  channelState?: Channel; markerState?: string; code?: string | null; retryAfterMs?: string | null;
} = {}) {
  return {
    channelState: options.channelState ?? "ok", markerState: options.markerState ?? "reserved",
    envelope: env, code: options.code ?? null, retryAfterMs: options.retryAfterMs ?? null,
  };
}

/** A successful ControlReply carrying a snapshot Envelope. */
export function controlOk(epoch: string, sequence: string, event: unknown, channelState: Channel = "ok") {
  return control(envelope(epoch, sequence, event, channelState), { channelState });
}

export const flush = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
};
