// ACP messages the engine speaks in E1: initialize only (agentclientprotocol.com, protocol v1).

/** The ACP major version this engine implements. */
export const PROTOCOL_VERSION = 1;

export interface InitializeParams {
  protocolVersion: number;
  clientCapabilities?: unknown;
  clientInfo?: { name?: string; title?: string; version?: string };
}

export interface InitializeResult {
  protocolVersion: number;
  agentCapabilities: {
    loadSession: boolean;
    promptCapabilities: { image: boolean; audio: boolean; embeddedContext: boolean };
    mcpCapabilities: { http: boolean; sse: boolean };
  };
  agentInfo: { name: string; title: string; version: string };
  authMethods: never[];
}

export function readInitializeParams(params: unknown): InitializeParams | null {
  if (typeof params !== "object" || params === null || Array.isArray(params)) return null;
  const v = (params as Record<string, unknown>).protocolVersion;
  if (typeof v !== "number" || !Number.isInteger(v) || v < 0) return null;
  return params as InitializeParams;
}

/**
 * Capabilities report only what is built. Each milestone turns its flag on when it lands
 * (session/load in E12, images with the provider work), so a client never relies on a stub.
 */
export function initializeResult(version: string): InitializeResult {
  return {
    // Version negotiation: answer with the one version we support; the client closes if it cannot use it.
    protocolVersion: PROTOCOL_VERSION,
    agentCapabilities: {
      loadSession: false,
      promptCapabilities: { image: false, audio: false, embeddedContext: false },
      mcpCapabilities: { http: false, sse: false },
    },
    agentInfo: { name: "rf-engine", title: "RF Code Engine", version },
    authMethods: [],
  };
}
