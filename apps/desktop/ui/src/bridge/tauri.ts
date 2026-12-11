import { Channel, SERIALIZE_TO_IPC_FN, invoke } from "@tauri-apps/api/core";
import { attachBody, commandBody } from "./raw";
import type { Transport } from "./transport";

// The typed request is built as before; only the wire form is raw UTF-8 JSON bytes.
// An unregistered command or an over-limit body throws before invoke, which callWithTimeout reports as an error.
export const tauriTransport: Transport = {
  invoke: (command, request) => invoke(command, commandBody(command, request)),
  attach: (request, onMessage) => {
    const channel = new Channel<unknown>();
    channel.onmessage = onMessage;
    return invoke("rf_ui_attach", attachBody(request, channel[SERIALIZE_TO_IPC_FN]() as string));
  },
};
