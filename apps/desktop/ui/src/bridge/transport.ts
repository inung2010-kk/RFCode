// What the bridge needs from Tauri. Tests use a fake; the app uses tauri.ts.
export interface Transport {
  /** Sends {request} as raw bytes for every command except rf_ui_attach. */
  invoke(command: string, request: unknown): Promise<unknown>;
  /** invoke("rf_ui_attach", { request, channel }); onMessage receives every channel Envelope. */
  attach(request: { protocolVersion: 1 }, onMessage: (message: unknown) => void): Promise<unknown>;
}
