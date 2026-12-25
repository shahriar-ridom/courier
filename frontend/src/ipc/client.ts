// Typed client for the Rust IPC bridge.
//
// Requests go through the WebKit script message handler "courier", which
// replies with a JSON string. Events arrive through window.__courier.emit,
// called by Rust with the payload passed as an argument (never as source).

import {
  PROTOCOL_VERSION,
  type AppInfo,
  type AudioDevices,
  type CallInfo,
  type CallRecord,
  type VideoSource,
  type ChatMessage,
  type ChatPatch,
  type ChatSummary,
  type Contact,
  type Event,
  type EventEnvelope,
  type IpcError,
  type MediaCache,
  type PickedFile,
  type Request,
  type Response,
  type ResponseEnvelope,
  type SearchHit,
  type SessionState,
  type Settings,
  type SettingsPatch,
  type UpdateInfo,
} from "./generated";

interface WebKitHandler {
  postMessage(message: string): Promise<unknown>;
}

declare global {
  interface Window {
    webkit?: { messageHandlers?: { courier?: WebKitHandler } };
    __courier?: { emit(raw: string): void };
  }
}

export class BridgeError extends Error {
  constructor(readonly error: IpcError) {
    super(error.message);
    this.name = "BridgeError";
  }
}

type EventName = Event["event"];
type EventData<N extends EventName> = Extract<Event, { event: N }> extends { data: infer D } ? D : undefined;
type Listener<N extends EventName> = (data: EventData<N>) => void;

type AnyListener = (data: unknown) => void;
const listeners = new Map<EventName, Set<AnyListener>>();
let nextId = 1;

function handler(): WebKitHandler {
  const h = window.webkit?.messageHandlers?.courier;
  if (!h) {
    throw new BridgeError({ code: "internal", message: "Courier bridge is unavailable. Open this page inside the Courier app." });
  }
  return h;
}

async function call(request: Request): Promise<Response> {
  const id = nextId++;
  const raw = await handler().postMessage(JSON.stringify({ v: PROTOCOL_VERSION, id, ...request }));
  if (typeof raw !== "string") {
    throw new BridgeError({ code: "internal", message: "Bridge returned a non-string reply." });
  }
  const reply = JSON.parse(raw) as ResponseEnvelope;
  if (reply.id !== id) {
    throw new BridgeError({ code: "internal", message: "Bridge reply does not match its request." });
  }
  if (reply.error) throw new BridgeError(reply.error);
  if (!reply.ok) throw new BridgeError({ code: "internal", message: "Bridge reply is empty." });
  return reply.ok;
}

function expect<K extends Response["kind"]>(response: Response, kind: K): Extract<Response, { kind: K }> {
  if (response.kind !== kind) {
    throw new BridgeError({ code: "internal", message: `Expected ${kind} reply, got ${response.kind}.` });
  }
  return response as Extract<Response, { kind: K }>;
}

export const api = {
  async appInfo(): Promise<AppInfo> {
    return expect(await call({ method: "app.info" }), "app.info").data;
  },
  async settings(): Promise<Settings> {
    return expect(await call({ method: "settings.get" }), "settings").data;
  },
  async updateSettings(patch: SettingsPatch): Promise<Settings> {
    return expect(await call({ method: "settings.update", params: patch }), "settings").data;
  },
  async openLink(url: string): Promise<void> {
    expect(await call({ method: "link.open", params: { url } }), "done");
  },
  async session(): Promise<SessionState> {
    return expect(await call({ method: "session.get" }), "session").data;
  },
  async createPassphrase(passphrase: string): Promise<void> {
    expect(await call({ method: "session.create_passphrase", params: { passphrase } }), "done");
  },
  async unlock(passphrase: string): Promise<void> {
    expect(await call({ method: "session.unlock", params: { passphrase } }), "done");
  },
  async useEphemeral(): Promise<void> {
    expect(await call({ method: "session.use_ephemeral" }), "done");
  },
  async pairWithPhone(phone: string): Promise<void> {
    expect(await call({ method: "session.pair_with_phone", params: { phone } }), "done");
  },
  async retry(): Promise<void> {
    expect(await call({ method: "session.retry" }), "done");
  },
  async logout(): Promise<void> {
    expect(await call({ method: "session.logout" }), "done");
  },
  async reset(): Promise<void> {
    expect(await call({ method: "session.reset" }), "done");
  },
  async chats(): Promise<ChatSummary[]> {
    return expect(await call({ method: "chats.list" }), "chats").data;
  },
  async markRead(chat: string): Promise<void> {
    expect(await call({ method: "chats.mark_read", params: { chat } }), "done");
  },
  async messages(chat: string, limit: number, before?: number): Promise<ChatMessage[]> {
    const params = before === undefined ? { chat, limit } : { chat, limit, before };
    return expect(await call({ method: "messages.list", params }), "messages").data;
  },
  async sendText(chat: string, text: string, replyTo?: string): Promise<ChatMessage> {
    const params = replyTo === undefined ? { chat, text } : { chat, text, reply_to: replyTo };
    return expect(await call({ method: "messages.send_text", params }), "message").data;
  },
  async react(chat: string, id: string, emoji: string): Promise<void> {
    expect(await call({ method: "messages.react", params: { chat, id, emoji } }), "done");
  },
  async edit(chat: string, id: string, text: string): Promise<void> {
    expect(await call({ method: "messages.edit", params: { chat, id, text } }), "done");
  },
  async deleteMessage(chat: string, id: string, forEveryone: boolean): Promise<void> {
    expect(await call({ method: "messages.delete", params: { chat, id, for_everyone: forEveryone } }), "done");
  },
  async forward(chat: string, id: string, to: string[]): Promise<void> {
    expect(await call({ method: "messages.forward", params: { chat, id, to } }), "done");
  },
  async setTyping(chat: string, composing: boolean): Promise<void> {
    expect(await call({ method: "chats.set_typing", params: { chat, composing } }), "done");
  },
  async updateChat(patch: ChatPatch): Promise<void> {
    expect(await call({ method: "chats.update", params: patch }), "done");
  },
  async search(query: string, limit = 30): Promise<SearchHit[]> {
    return expect(await call({ method: "search.messages", params: { query, limit } }), "search").data;
  },
  async contacts(): Promise<Contact[]> {
    return expect(await call({ method: "contacts.list" }), "contacts").data;
  },
  async mediaDownload(chat: string, id: string): Promise<void> {
    expect(await call({ method: "media.download", params: { chat, id } }), "done");
  },
  async mediaSave(chat: string, id: string): Promise<void> {
    expect(await call({ method: "media.save", params: { chat, id } }), "done");
  },
  async mediaOpen(chat: string, id: string): Promise<void> {
    expect(await call({ method: "media.open", params: { chat, id } }), "done");
  },
  async mediaPick(): Promise<PickedFile[]> {
    return expect(await call({ method: "media.pick" }), "picked").data;
  },
  async mediaPaste(): Promise<PickedFile[]> {
    return expect(await call({ method: "media.paste" }), "picked").data;
  },
  async mediaDiscard(tokens: string[]): Promise<void> {
    if (tokens.length) expect(await call({ method: "media.discard", params: { tokens } }), "done");
  },
  async mediaSend(chat: string, token: string, caption: string | undefined, asDocument: boolean): Promise<ChatMessage> {
    const params = caption ? { chat, token, caption, as_document: asDocument } : { chat, token, as_document: asDocument };
    return expect(await call({ method: "media.send", params }), "message").data;
  },
  async cacheInfo(): Promise<MediaCache> {
    return expect(await call({ method: "media.cache_info" }), "cache").data;
  },
  async clearCache(): Promise<void> {
    expect(await call({ method: "media.clear_cache" }), "done");
  },
  async voiceStart(chat: string): Promise<void> {
    expect(await call({ method: "voice.start", params: { chat } }), "done");
  },
  async voiceStop(cancel: boolean): Promise<void> {
    expect(await call({ method: "voice.stop", params: { cancel } }), "done");
  },
  async call(): Promise<CallInfo | null> {
    return expect(await call({ method: "call.get" }), "call").data ?? null;
  },
  async callStart(chat: string, video: boolean): Promise<CallInfo | null> {
    return expect(await call({ method: "call.start", params: { chat, video } }), "call").data ?? null;
  },
  async callVideo(source: VideoSource): Promise<void> {
    expect(await call({ method: "call.video", params: { source } }), "done");
  },
  async callVideoAnswer(accept: boolean): Promise<void> {
    expect(await call({ method: "call.video_answer", params: { accept } }), "done");
  },
  async callAccept(): Promise<void> {
    expect(await call({ method: "call.accept" }), "done");
  },
  async callDecline(): Promise<void> {
    expect(await call({ method: "call.decline" }), "done");
  },
  async callHangup(): Promise<void> {
    expect(await call({ method: "call.hangup" }), "done");
  },
  async callMute(muted: boolean): Promise<void> {
    expect(await call({ method: "call.mute", params: { muted } }), "done");
  },
  async calls(limit = 100): Promise<CallRecord[]> {
    return expect(await call({ method: "calls.list", params: { limit } }), "calls").data;
  },
  async audioDevices(): Promise<AudioDevices> {
    return expect(await call({ method: "audio.devices" }), "devices").data;
  },
  async audioSelect(input?: string, output?: string): Promise<AudioDevices> {
    const params = { ...(input !== undefined ? { input } : {}), ...(output !== undefined ? { output } : {}) };
    return expect(await call({ method: "audio.select", params }), "devices").data;
  },
  async update(): Promise<UpdateInfo> {
    return expect(await call({ method: "update.get" }), "update").data;
  },
  async updateCheck(): Promise<UpdateInfo> {
    return expect(await call({ method: "update.check" }), "update").data;
  },
  async updateInstall(): Promise<void> {
    expect(await call({ method: "update.install" }), "done");
  },
  async updateRestart(): Promise<void> {
    expect(await call({ method: "update.restart" }), "done");
  },
};

export function on<N extends EventName>(name: N, listener: Listener<N>): () => void {
  let set = listeners.get(name);
  if (!set) {
    set = new Set();
    listeners.set(name, set);
  }
  const erased = listener as unknown as AnyListener;
  set.add(erased);
  return () => set.delete(erased);
}

function emit(raw: string): void {
  let envelope: EventEnvelope;
  try {
    envelope = JSON.parse(raw) as EventEnvelope;
  } catch {
    console.error("courier: dropped unparseable event");
    return;
  }
  if (envelope.v !== PROTOCOL_VERSION) {
    console.error(`courier: dropped event for protocol v${envelope.v}`);
    return;
  }
  for (const listener of listeners.get(envelope.event) ?? []) {
    listener("data" in envelope ? envelope.data : undefined);
  }
}

/** Install the receive hook once; it cannot be replaced afterwards. */
export function installBridge(): void {
  Object.defineProperty(window, "__courier", {
    value: Object.freeze({ emit }),
    writable: false,
    configurable: false,
  });
}
