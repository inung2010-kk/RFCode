// Raw IPC bodies (ATLAS transport decision): Tauri 2.13 turns a JSON-object payload into a
// serde_json::Value before the Rust handler runs, which loses duplicate keys. Every command
// therefore sends one Uint8Array of UTF-8 JSON, and Rust decodes the raw bytes strictly.

/** Provisional until FORGE UI contract v2. Must equal MAX_RAW_BYTES in src/isolation/isolation-hook.js. */
export const MAX_RAW_BYTES = 262144;

export class RawBodyError extends Error {}

const encoder = new TextEncoder();

/** JSON.stringify emits well-formed UTF-8 (lone surrogates are escaped) and never repeats a key. */
export function encodeRaw(value: unknown): Uint8Array {
  const text = JSON.stringify(value);
  if (text === undefined) throw new RawBodyError("not JSON");
  const bytes = encoder.encode(text);
  if (bytes.byteLength > MAX_RAW_BYTES) throw new RawBodyError("raw body too large");
  return bytes;
}

/** rf_ui_attach body: {request, channel} with the channel already in Tauri's `__CHANNEL__:id` form. */
export function attachBody(request: { protocolVersion: 1 }, channelToken: string): Uint8Array {
  return encodeRaw({ request, channel: channelToken });
}
