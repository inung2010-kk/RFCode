// RF Code isolation hook for the Tauri isolation pattern. It runs in the sandboxed isolation
// iframe and sees every IPC message as {cmd, callback, error, payload, options} before Tauri
// encrypts it (tauri-utils 2.11.0 src/pattern/isolation.js payloadHandler).
// A throw drops the message: nothing reaches Rust and the caller's 5 s deadline reports it.

/**
 * Whole raw body limit in UTF-8 bytes per fixed command (FORGE UI contract v2 lines 65-69; v3.1 lines 82-83).
 * Must equal RAW_LIMITS in src/bridge/raw.ts; a test enforces it. Any other command is refused.
 */
export const RAW_LIMITS = Object.freeze({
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

const MAX_U32 = 4294967295;

// Tauri fetches Channel messages of 8192 JSON bytes or more with this command, payload null and
// one Tauri-Channel-Id header (tauri 2.13.0 src/ipc/channel.rs). Without it, large snapshots stall.
// Tauri exempts this command from the ACL itself (webview/mod.rs:2235-2237); RF adds no permission.
export const CHANNEL_FETCH = "plugin:__TAURI_CHANNEL__|fetch";

const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function rejected() {
  return new Error("RF Code rejected an IPC message");
}

/** Realm-safe: the payload arrives through postMessage, so `instanceof` may cross realms. */
function isUint8Array(value) {
  return Object.prototype.toString.call(value) === "[object Uint8Array]";
}

/** One non-empty Uint8Array of well-formed UTF-8, no BOM, within the byte limit. */
export function isRawBody(payload, max) {
  if (!isUint8Array(payload) || payload.byteLength === 0 || payload.byteLength > max) return false;
  if (payload.byteLength >= 3 && payload[0] === 0xef && payload[1] === 0xbb && payload[2] === 0xbf) return false;
  try {
    decoder.decode(payload);
    return true;
  } catch {
    return false;
  }
}

function onlyKeys(value, keys) {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const own = Object.keys(value);
  return own.length === keys.length && own.every(key => keys.includes(key));
}

function isChannelFetch(message) {
  if (message.cmd !== CHANNEL_FETCH || message.payload !== null) return false;
  if (!onlyKeys(message.options, ["headers"]) || !onlyKeys(message.options.headers, ["Tauri-Channel-Id"])) return false;
  const id = message.options.headers["Tauri-Channel-Id"];
  // Canonical u32 only: no sign, no leading zero, 0..4294967295.
  return typeof id === "string" && /^(?:0|[1-9][0-9]{0,9})$/.test(id) && Number(id) <= MAX_U32;
}

export function rfIsolationHook(message) {
  if (typeof message !== "object" || message === null) throw rejected();
  if (isChannelFetch(message)) return message;
  if (typeof message.cmd !== "string" || !Object.prototype.hasOwnProperty.call(RAW_LIMITS, message.cmd)) throw rejected();
  if (message.options !== undefined && message.options !== null) throw rejected();
  if (!isRawBody(message.payload, RAW_LIMITS[message.cmd])) throw rejected();
  return message;
}

if (typeof window !== "undefined") window.__TAURI_ISOLATION_HOOK__ = rfIsolationHook;
