// The one path to stdout (ARCH §5.1 M2). Each write waits for "drain" when the pipe is full,
// so a client that stops reading stalls the engine instead of growing its memory (GUARD #3 MEDIUM-1).

export interface Sink {
  write(chunk: string): boolean;
  once(event: "drain", listener: () => void): unknown;
}

/** Writes are serialized: a second write starts only after the first one has been accepted. */
export function createOutput(sink: Sink): (text: string) => Promise<void> {
  let tail: Promise<void> = Promise.resolve();
  return (text) => {
    tail = tail.then(() => new Promise<void>((resolve) => (sink.write(text) ? resolve() : sink.once("drain", resolve))));
    return tail;
  };
}

/** C0, DEL, C1 and the Unicode line separators: anything that could split or disguise a stderr line (GUARD #3 LOW-1). */
const CONTROL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/g;

/** One stderr line: prefixed, capped at 200 characters of message, control characters replaced by spaces. */
export function diagLine(msg: string): string {
  return `rf-engine: ${msg.slice(0, 200).replace(CONTROL, " ")}\n`;
}
