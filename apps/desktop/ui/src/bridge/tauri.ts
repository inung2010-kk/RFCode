import { Channel, invoke } from "@tauri-apps/api/core";
import type { Transport } from "./transport";

export const tauriTransport: Transport = {
  invoke: (command, request) => invoke(command, { request }),
  attach: (request, onMessage) => {
    const channel = new Channel<unknown>();
    channel.onmessage = onMessage;
    return invoke("rf_ui_attach", { request, channel });
  },
};
