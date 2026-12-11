// RF Code isolation hook for the Tauri isolation pattern. It runs in the sandboxed isolation
// iframe and sees every IPC message as {cmd, callback, error, payload, options} before Tauri
// encrypts it (tauri-utils 2.11.0 src/pattern/isolation.js payloadHandler).
// A throw drops the message: nothing reaches Rust and the caller's 5 s deadline reports it.

/** Provisional until FORGE UI contract v2. Must equal MAX_RAW_BYTES in src/bridge/raw.ts. */
export const MAX_RAW_BYTES = 262144;

// Tauri fetches Channel messages of 8192 JSON bytes or more with this command, payload null and
// one Tauri-Channel-Id header (tauri 2.13.0 src/ipc/channel.rs). Without it, large snapshots stall.
export const CHANNEL_FETCH = "plugin:__TAURI_CHANNEL__|fetch";

const RF_COMMAND = /^rf_[a-z]+(?:_[a-z]+){1,4}$/;
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function rejected() {
  return new Error("RF Code rejected an IPC message");
}

/** Realm-safe: the payload arrives through postMessage, so `instanceof` may cross realms. */
function isUint8Array(value) {
  return Object.prototype.toString.call(value) === "[object Uint8Array]";
}

/** One non-empty Uint8Array of well-formed UTF-8, no BOM, within the byte limit. */
export function isRawBody(payload, max = MAX_RAW_BYTES) {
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
  return typeof id === "string" && /^(?:0|[1-9][0-9]{0,9})$/.test(id);
}

export function rfIsolationHook(message) {
  if (typeof message !== "object" || message === null) throw rejected();
  if (isChannelFetch(message)) return message;
  if (typeof message.cmd !== "string" || !RF_COMMAND.test(message.cmd)) throw rejected();
  if (message.options !== undefined && message.options !== null) throw rejected();
  if (!isRawBody(message.payload)) throw rejected();
  return message;
}

if (typeof window !== "undefined") window.__TAURI_ISOLATION_HOOK__ = rfIsolationHook;
