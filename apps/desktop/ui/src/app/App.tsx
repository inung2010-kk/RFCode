import * as React from "react";
import type { BridgeClient, ViewState } from "@/bridge/client";
import type { Commands } from "@/bridge/commands";
import type { Snapshot } from "@/bridge/dto";
import { S } from "@/strings";
import { Conversation, ConversationContent } from "@/vendor/chatcn/ui/conversation";
import { SendButton } from "@/vendor/chatcn/ui/send-button";
import { textOf } from "./display";
import {
  ApprovalCard, ChangesPanel, Composer, ConnectionCard, ControlNote, ItemView, MessageView, NoFolder, TurnStatus,
  type Controls,
} from "./screens";

function useBridge(client: BridgeClient) {
  return React.useSyncExternalStore(client.subscribe, client.getState);
}

/** "Codex replied." is announced once, when a running turn ends without a stop or error badge. */
function useReplyAnnouncement(snapshot: Snapshot | null): string {
  const [text, setText] = React.useState("");
  const previous = React.useRef<Snapshot["badge"] | undefined>(undefined);
  const badge = snapshot?.badge;
  React.useEffect(() => {
    if (previous.current === "running" && badge === null) setText(S.codexReplied);
    else if (badge === "running") setText("");
    previous.current = badge;
  }, [badge]);
  return text;
}

function Sidebar({ snapshot, controls, commands }: { snapshot: Snapshot; controls: Controls; commands: Commands }) {
  return <nav aria-label={S.conversations} className="flex w-[260px] shrink-0 flex-col gap-3 border-r border-line bg-surface p-3">
    <p className="truncate font-semibold">{snapshot.project ? textOf(snapshot.project.label) : S.noFolderOpen}</p>
    {snapshot.project?.branch && <p className="truncate text-fg-muted">{textOf(snapshot.project.branch)}</p>}
    <button type="button" className="rf-button" disabled={!snapshot.project ||
      controls["conversation.create"]?.status === "pending"}
      onClick={() => commands.createConversation()}>{S.newSession}</button>
    <ControlNote status={controls["conversation.create"]} />
    {snapshot.conversations.length > 0 && <>
      <h2 className="text-fg-muted">{S.conversations}</h2>
      <ul className="grid gap-1">
        {snapshot.conversations.map(conversation => {
          const active = conversation.handle === snapshot.activeConversationHandle;
          return <li key={conversation.handle}>
            <button type="button" aria-current={active ? "page" : undefined}
              className={"w-full truncate rounded-md px-2 py-1 text-start " + (active ? "bg-card" : "hover:bg-card")}
              disabled={controls[`conversation.select.${conversation.handle}`]?.status === "pending"}
              onClick={() => commands.selectConversation(conversation.handle)}>{textOf(conversation.title)}</button>
            <ControlNote status={controls[`conversation.select.${conversation.handle}`]} />
          </li>;
        })}
      </ul>
    </>}
  </nav>;
}

/**
 * Contract v3.1 replaceRequired: no web command can bring this window back. The only way is the
 * native View > "Recover Display" menu item (or Rust's one automatic replacement); nothing is retried here.
 * ATLAS L-3: a running turn can still be stopped. rf_turn_stop is a safety command outside the channel
 * credit, so the same Stop button and the same Commands.stopTurn path stay; hidden with no running turn.
 */
function RecoverScreen({ snapshot, commands }: { snapshot: Snapshot | null; commands: Commands }) {
  const turn = snapshot?.turn ?? null;
  return <main className="grid h-full place-content-center gap-2 text-center">
    <div role="alert">
      <p className="font-semibold">{S.recoverTitle}</p>
      <p className="text-fg-muted">{S.recoverHint}</p>
    </div>
    {turn && <div className="flex justify-center">
      <SendButton canSend={false} running onStop={() => commands.stopTurn()} />
    </div>}
    {turn?.stopping && <p className="text-fg-muted" role="status">{S.stopping}</p>}
  </main>;
}

/** saturated: Rust pushes a fresh snapshot by itself. stale: one manual rf_ui_resync. */
function DisplayStatus({ client, view }: { client: BridgeClient; view: ViewState }) {
  if (view.display === "stale") {
    return <div className="flex items-center gap-3 border-b border-line px-4 py-2" role="status">
      <p className="text-fg-muted">{S.displayOutOfDate}</p>
      <button type="button" className="rf-button" onClick={() => client.refreshDisplay()}>{S.refreshDisplay}</button>
    </div>;
  }
  if (view.channelState === "saturated") {
    return <p className="border-b border-line px-4 py-2 text-fg-muted" role="status">{S.displayCatchingUp}</p>;
  }
  return null;
}

export function App({ client, commands }: { client: BridgeClient; commands: Commands }) {
  const view = useBridge(client);
  const { phase, snapshot, controls } = view;
  const announcement = useReplyAnnouncement(snapshot);
  const [panelOpen, setPanelOpen] = React.useState(false);
  const [selectedFile, setSelectedFile] = React.useState<string | null>(null);
  if (view.channelState === "replaceRequired") return <RecoverScreen snapshot={snapshot} commands={commands} />;
  if (!snapshot) {
    // PIXEL: the empty error page shows no scrollbar (app.css scopes overflow to this screen only).
    return <main className="grid h-full place-content-center"
      data-rf-screen={phase === "unavailable" ? "unavailable" : undefined}>
      {phase === "unavailable" && <p role="status">{view.failure === "rejected" ? S.attachRejected : S.ipcTimeout}</p>}
    </main>;
  }
  const items = snapshot.items ?? [];
  const hasFiles = items.some(item => item.type === "fileChange" && item.changes.length > 0);
  const selectFile = (handle: string) => { setSelectedFile(handle); setPanelOpen(true); };
  return <div className="flex h-full">
    <Sidebar snapshot={snapshot} controls={controls} commands={commands} />
    <main className="flex min-w-0 flex-1 flex-col">
      <header className="flex items-center justify-between gap-3 border-b border-line px-4 py-2">
        <h1 className="truncate font-semibold">{S.appTitle}</h1>
        {hasFiles && <button type="button" className="rf-button" aria-pressed={panelOpen}
          onClick={() => setPanelOpen(open => !open)}>{panelOpen ? S.hideChanges : S.showChanges}</button>}
      </header>
      <DisplayStatus client={client} view={view} />
      {!snapshot.project ? <NoFolder controls={controls} commands={commands} /> : <>
        <div className="px-6 pt-4"><ConnectionCard snapshot={snapshot} controls={controls} commands={commands} /></div>
        <Conversation revision={snapshot.revision}>
          <ConversationContent>
            {snapshot.messages.map(message => <MessageView key={message.handle} message={message} />)}
            {items.map(item => <ItemView key={item.handle} item={item} onSelectFile={selectFile} />)}
            {snapshot.requests.map(request =>
              <ApprovalCard key={request.handle} request={request} controls={controls} commands={commands} />)}
            <TurnStatus snapshot={snapshot} visible={true} />
          </ConversationContent>
        </Conversation>
        <Composer snapshot={snapshot} controls={controls} commands={commands} />
      </>}
      <p className="rf-sr-only" role="status" aria-live="polite">{announcement}</p>
    </main>
    {panelOpen && hasFiles && <ChangesPanel items={items} selected={selectedFile} onSelectFile={setSelectedFile} />}
  </div>;
}
