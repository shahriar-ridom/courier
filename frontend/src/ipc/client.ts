// Typed client for the Rust IPC bridge.
//
// Requests go through the WebKit script message handler "courier", which
// replies with a JSON string. Events arrive through window.__courier.emit,
// called by Rust with the payload passed as an argument (never as source).

import {
  PROTOCOL_VERSION,
  type AppInfo,
  type ChatMessage,
  type ChatSummary,
  type Event,
  type EventEnvelope,
  type IpcError,
  type Request,
  type Response,
  type ResponseEnvelope,
  type SessionState,
  type Settings,
  type SettingsPatch,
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
  async sendText(chat: string, text: string): Promise<ChatMessage> {
    return expect(await call({ method: "messages.send_text", params: { chat, text } }), "message").data;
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
