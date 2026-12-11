import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./app.css";
import "@/vendor/chatcn/styles.css";
import { App } from "./app/App";
import { BridgeClient } from "./bridge/client";
import { Commands } from "./bridge/commands";
import { systemClock } from "./bridge/invoke";
import { tauriTransport } from "./bridge/tauri";

const client = new BridgeClient(tauriTransport, systemClock);
const commands = new Commands(client);
client.attach();
const root = document.getElementById("root");
if (root) createRoot(root).render(<StrictMode><App client={client} commands={commands} /></StrictMode>);
