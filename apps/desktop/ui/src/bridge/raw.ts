// Raw IPC bodies (FORGE UI contract v2, line 7): Tauri 2.13 turns a JSON-object payload into a
// serde_json::Value before the Rust handler runs, which loses duplicate keys. Every command
// therefore sends one Uint8Array of UTF-8 JSON, and Rust decodes the raw bytes strictly.
// Decoded envelope: {request} for every command; rf_ui_attach alone is {request, channel}.

/**
 * Whole raw body limit in UTF-8 bytes per fixed command (contract v2 lines 65-69; v3.1 lines 82-83 add
 * rf_ui_resync and rf_channel_ack).
 * Must equal RAW_LIMITS in src/isolation/isolation-hook.js; a test enforces it.
 * The prompt text keeps its own 32768-byte limit (MAX_PROMPT_BYTES); 262144 is the transport bound.
 */
export const RAW_LIMITS: Readonly<Record<string, number>> = Object.freeze({
  rf_ui_attach: 4096,
  rf_ui_resync: 4096,
  rf_channel_ack: 4096,
  rf_conversation_page: 4096,
  rf_prompt_submit: 262144,
  rf_operation_ack: 24576,
  rf_conversation_create: 8192,
  rf_conversation_select: 8192,
  rf_conversation_rename: 8192,
  rf_conversation_delete: 8192,
  rf_project_choose: 8192,
  rf_connection_check: 8192,
  rf_connection_disconnect: 8192,
  rf_turn_stop: 8192,
  rf_consent_review: 8192,
  rf_approval_review: 8192,
  rf_request_dismiss: 8192,
  rf_link_open: 8192,
  rf_preferences_update: 8192,
});

export class RawBodyError extends Error {}

const encoder = new TextEncoder();

/** The byte limit of a registered command; unregistered commands are refused. */
export function rawLimit(command: string): number {
  if (!Object.prototype.hasOwnProperty.call(RAW_LIMITS, command)) throw new RawBodyError("unregistered command");
  return RAW_LIMITS[command]!;
}

/** JSON.stringify emits well-formed UTF-8 (lone surrogates are escaped) and never repeats a key. */
export function encodeRaw(value: unknown, max: number): Uint8Array {
  const text = JSON.stringify(value);
  if (text === undefined) throw new RawBodyError("not JSON");
  const bytes = encoder.encode(text);
  if (bytes.byteLength > max) throw new RawBodyError("raw body too large");
  return bytes;
}

/** Body of every command except rf_ui_attach: {request}. */
export function commandBody(command: string, request: unknown): Uint8Array {
  if (command === "rf_ui_attach") throw new RawBodyError("attach uses attachBody");
  return encodeRaw({ request }, rawLimit(command));
}

/** rf_ui_attach body: {request, channel} with the channel already in Tauri's `__CHANNEL__:id` form. */
export function attachBody(request: { protocolVersion: 1 }, channelToken: string): Uint8Array {
  return encodeRaw({ request, channel: channelToken }, rawLimit("rf_ui_attach"));
}
