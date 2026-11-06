import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/shell.css";
import "./styles/chat.css";

import { api, BridgeError, installBridge, on } from "./ipc/client";
import type { AppInfo, AudioDevices, CallRecord, ChatMessage, ChatSummary, MediaCache, SessionState, Settings, SettingsPatch } from "./ipc/generated";
import { CallView, callsView } from "./ui/call";
import { ChatList, Conversation, isMuted } from "./ui/chats";
import { h } from "./ui/dom";
import { openMenu } from "./ui/menu";
import { pickChats, pickContact } from "./ui/pickers";
import { gateLocal, gateView, type GateActions } from "./ui/gate";
import { settingsView } from "./ui/settings";
import { sidebar as buildSidebar } from "./ui/sidebar";

installBridge();

type Route = "home" | "settings" | "calls";

const routeFromHash = (): Route => (location.hash === "#settings" ? "settings" : location.hash === "#calls" ? "calls" : "home");

const state: {
  route: Route;
  settings: Settings | null;
  info: AppInfo | null;
  session: SessionState | null;
  selected: string | null;
  focused: boolean;
  cache: MediaCache | null;
  devices: AudioDevices | null;
  calls: CallRecord[];
} = {
  route: routeFromHash(),
  settings: null,
  info: null,
  session: null,
  selected: null,
  focused: document.hasFocus(),
  cache: null,
  devices: null,
  calls: [],
};

async function refreshCalls(): Promise<void> {
  try {
    state.calls = await api.calls();
  } catch {
    state.calls = [];
  }
  if (state.route === "calls") render();
}

async function refreshDevices(): Promise<void> {
  try {
    state.devices = await api.audioDevices();
  } catch {
    state.devices = null;
  }
  if (state.route === "settings") render();
}

async function refreshCache(): Promise<void> {
  try {
    state.cache = await api.cacheInfo();
  } catch {
    state.cache = null;
  }
  if (state.route === "settings") render();
}

const message = (e: unknown, fallback: string): string =>
  e instanceof BridgeError || e instanceof Error ? e.message : fallback;

// ---- Persistent components ------------------------------------------------------

const canSend = (): boolean =>
  state.session?.state === "online" || (state.session?.state === "offline" && state.session.retrying);

const chatList = new ChatList({
  onSelect: (id) => selectChat(id),
  onMenu: (chat, anchor, at) => chatMenu(chat, anchor, at),
  onHit: (hit) => {
    selectChat(hit.chat, false);
    void conversation.jumpTo(hit.id);
  },
});
const conversation = new Conversation({
  load: (chat, before) => api.messages(chat, 50, before),
  send: (chat, text, replyTo) => api.sendText(chat, text, replyTo),
  react: (chat, id, emoji) => api.react(chat, id, emoji),
  edit: (chat, id, text) => api.edit(chat, id, text),
  remove: (chat, id, forEveryone) => api.deleteMessage(chat, id, forEveryone),
  forward: (chat, m) => forwardMessage(chat, m),
  typing: (chat, composing) => void api.setTyping(chat, composing).catch(() => undefined),
  canSend,
  error: (m) => showError(m),
  notice: (m) => showError(m),
  media: {
    download: (chat, id) => api.mediaDownload(chat, id),
    save: (chat, id) => void api.mediaSave(chat, id).catch((e: unknown) => showError(message(e, "Couldn't save the file."))),
    open: (chat, id) => void api.mediaOpen(chat, id).catch((e: unknown) => showError(message(e, "Couldn't open the file."))),
    error: (m) => showError(m),
  },
  pick: () => api.mediaPick(),
  discard: (tokens) => void api.mediaDiscard(tokens).catch(() => undefined),
  sendMedia: (chat, token, caption, asDocument) => api.mediaSend(chat, token, caption, asDocument),
  voiceStart: (chat) => api.voiceStart(chat),
  voiceStop: (cancel) => api.voiceStop(cancel),
  call: (chat) => startCall(chat),
});

const callFail = (e: unknown): void => showError(message(e, "The call didn't work."));
const callView = new CallView(
  {
    accept: () => void api.callAccept().catch(callFail),
    decline: () => void api.callDecline().catch(callFail),
    hangup: () => void api.callHangup().catch(callFail),
    mute: (muted) => void api.callMute(muted).catch(callFail),
  },
  () => render(),
);

function startCall(chat: string): void {
  if (callView.active) {
    showError("Finish the current call first.");
    return;
  }
  api
    .callStart(chat)
    .then((info) => callView.update(info))
    .catch(callFail);
}
const side = buildSidebar({
  list: chatList,
  onOpenSettings: () => navigate("settings"),
  onSearch: (q) => void runSearch(q),
  onNewChat: () => void newChat(),
  onOpenCalls: () => navigate("calls"),
});

const root = document.getElementById("root")!;
const main = h("main", { class: "main", attrs: { tabindex: "-1" } });
const toast = h("div", { class: "toast", attrs: { role: "status", "aria-live": "polite" } });
const shellEl = h("div", { class: "shell" }, side.el, main);
root.append(shellEl, toast);

// The hash is the route, so the shell can open a view (Ctrl+, opens #settings)
// without a dedicated IPC message.
function navigate(route: Route): void {
  const hash = route === "home" ? "" : `#${route}`;
  if (location.hash !== hash) history.replaceState(null, "", hash || location.pathname);
  state.route = route;
  if (route === "settings" && chatsReady()) {
    void refreshCache();
    void refreshDevices();
  }
  if (route === "calls") void refreshCalls();
  render();
  if (route === "home" && state.selected) conversation.focusComposer();
  else main.focus({ preventScroll: true });
}

window.addEventListener("hashchange", () => navigate(routeFromHash()));
window.addEventListener("courier:rerender", () => render());

let toastTimer: number | undefined;

function showError(text: string): void {
  toast.textContent = text;
  toast.classList.add("toast--visible");
  // A second message restarts the timer instead of inheriting the first one's.
  window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => toast.classList.remove("toast--visible"), 4000);
}

async function applyPatch(patch: SettingsPatch): Promise<void> {
  try {
    state.settings = await api.updateSettings(patch);
  } catch (e) {
    showError(message(e, "Couldn't save that setting."));
  }
  render();
}

// ---- Session actions -----------------------------------------------------------------

/** Run an action; errors surface in the calling form, so rethrow with a clean message. */
async function act(run: () => Promise<void>): Promise<void> {
  try {
    await run();
  } catch (e) {
    throw new Error(message(e, "That didn't work. Try again."));
  }
}

const gateActions: GateActions = {
  createPassphrase: (p) => act(() => api.createPassphrase(p)),
  unlock: (p) => act(() => api.unlock(p)),
  useEphemeral: () => act(() => api.useEphemeral()).catch((e: unknown) => showError(message(e, ""))),
  pairWithPhone: (p) => act(() => api.pairWithPhone(p)),
  retry: () => act(() => api.retry()).catch((e: unknown) => showError(message(e, ""))),
  reset: () => act(() => api.reset()).catch((e: unknown) => showError(message(e, ""))),
};

function unlink(): void {
  if (!window.confirm("Unlink this computer?\n\nCourier is removed from your phone's linked devices and its local chats are deleted. Your phone keeps everything.")) {
    return;
  }
  api
    .logout()
    .then(() => navigate("home"))
    .catch((e: unknown) => showError(message(e, "Couldn't unlink.")));
}

// ---- Chats -----------------------------------------------------------------------------

const chatsReady = (): boolean => state.session?.state === "online" || state.session?.state === "offline";

/** A chat started from New chat that has no stored message yet. */
let placeholder: ChatSummary | null = null;

async function loadChats(): Promise<void> {
  try {
    const chats = await api.chats();
    if (placeholder && !chats.some((c) => c.id === placeholder!.id)) chats.push(placeholder);
    else placeholder = null;
    chatList.replaceAll(chats);
    const open = state.selected ? chatList.get(state.selected) : undefined;
    if (state.selected && !open) state.selected = null;
    if (open) conversation.updateChat(open);
    render();
  } catch (e) {
    showError(message(e, "Couldn't load chats."));
  }
}

function selectChat(id: string, focusComposer = true): void {
  const chat = chatList.get(id);
  if (!chat) return;
  if (state.selected && state.selected !== id) conversation.close();
  state.selected = id;
  chatList.select(id);
  if (state.route !== "home") navigate("home");
  else render();
  void conversation.open(chat).then(() => {
    if (focusComposer) conversation.focusComposer();
  });
  markReadIfVisible();
}

async function runSearch(query: string): Promise<void> {
  try {
    chatList.setHits(query, await api.search(query));
  } catch (e) {
    showError(message(e, "Search failed."));
  }
}

/** Start a chat with a contact or number; a chat not stored yet is shown empty. */
async function newChat(): Promise<void> {
  try {
    const contacts = await api.contacts();
    pickContact(contacts, (jid, name) => {
      if (!chatList.get(jid)) {
        placeholder = {
          id: jid,
          name,
          is_group: false,
          last_ts: 0,
          last_from_me: false,
          unread: 0,
          archived: false,
          pinned: false,
          muted_until: 0,
        };
        chatList.upsert([placeholder]);
      }
      selectChat(jid);
    });
  } catch (e) {
    showError(message(e, "Couldn't load contacts."));
  }
}

function forwardMessage(chat: string, m: ChatMessage): void {
  const targets = chatList.all().filter((c) => !c.archived || c.id === chat);
  targets.sort((a, b) => b.last_ts - a.last_ts);
  pickChats(targets, 5, (ids) => {
    api
      .forward(chat, m.id, ids)
      .then(() => showError(ids.length > 1 ? `Forwarded to ${ids.length} chats.` : "Forwarded."))
      .catch((e: unknown) => showError(message(e, "Couldn't forward.")));
  });
}

const MUTE_CHOICES: [string, number][] = [
  ["Mute for 8 hours", 8 * 3600],
  ["Mute for 1 week", 7 * 24 * 3600],
  ["Mute until unmuted", -1],
];

function chatMenu(chat: ChatSummary, anchor: HTMLElement, at?: { x: number; y: number }): void {
  const update = (patch: Omit<Parameters<typeof api.updateChat>[0], "chat">, done: string): void => {
    api
      .updateChat({ chat: chat.id, ...patch })
      .then(() => showError(done))
      .catch((e: unknown) => showError(message(e, "Couldn't change the chat.")));
  };
  openMenu(
    anchor,
    [
      chat.unread > 0
        ? {
            label: "Mark as read",
            run: () => void api.markRead(chat.id).catch((e: unknown) => showError(message(e, "Couldn't mark as read."))),
          }
        : null,
      { label: chat.pinned ? "Unpin" : "Pin to top", run: () => update({ pinned: !chat.pinned }, chat.pinned ? "Unpinned." : "Pinned.") },
      ...(isMuted(chat)
        ? [{ label: "Unmute", run: () => update({ mute_for: 0 }, "Unmuted.") }]
        : MUTE_CHOICES.map(([label, secs]) => ({ label, run: () => update({ mute_for: secs }, "Muted.") }))),
      {
        label: chat.archived ? "Unarchive" : "Archive",
        run: () => update({ archived: !chat.archived }, chat.archived ? "Unarchived." : "Archived."),
      },
    ],
    at,
  );
}

let markTimer: number | undefined;

/** Read receipts only for what the user can actually see. */
function markReadIfVisible(): void {
  const id = state.selected;
  if (!id || !state.focused || state.route !== "home") return;
  if ((chatList.get(id)?.unread ?? 0) === 0) return;
  window.clearTimeout(markTimer);
  markTimer = window.setTimeout(() => {
    api.markRead(id).catch((e: unknown) => showError(message(e, "Couldn't mark the chat as read.")));
  }, 400);
}

// ---- Rendering ------------------------------------------------------------------------

// Views are rebuilt on every state change, which destroys the focused control.
// Controls carry a stable data-focus-key so focus (and typed text) land back on
// the same one; without this, keyboard users drop to <body> after each change.
function snapshot(): { key: string | null; values: Map<string, string> } {
  const values = new Map<string, string>();
  for (const input of main.querySelectorAll<HTMLInputElement>("input[data-focus-key]")) {
    if (input.type !== "checkbox") values.set(input.dataset.focusKey!, input.value);
  }
  const active = document.activeElement;
  const key =
    active instanceof HTMLElement && main.contains(active)
      ? (active.closest<HTMLElement>("[data-focus-key]")?.dataset.focusKey ?? null)
      : null;
  return { key, values };
}

function restore({ key, values }: ReturnType<typeof snapshot>): void {
  for (const [k, v] of values) {
    const input = main.querySelector<HTMLInputElement>(`input[data-focus-key="${CSS.escape(k)}"]`);
    if (input && !input.value) input.value = v;
  }
  const target = key
    ? main.querySelector<HTMLElement>(`[data-focus-key="${CSS.escape(key)}"]`)
    : // `autofocus` is ignored on inserted nodes; honour it for fresh views.
      main.querySelector<HTMLElement>("[autofocus]");
  target?.focus();
}

/** Replace main's content only when it differs, so persistent views keep their scroll. */
function setMain(...nodes: HTMLElement[]): void {
  const same = nodes.length === main.children.length && nodes.every((n, i) => main.children[i] === n);
  if (!same) main.replaceChildren(...nodes);
}

function banner(): HTMLElement | null {
  const s = state.session;
  if (s?.state === "offline") {
    return h(
      "div",
      { class: "banner banner--warn", attrs: { role: "status" } },
      h("span", { text: s.reason }),
      s.retrying
        ? null
        : h("button", {
            class: "link-button",
            text: "Reconnect",
            attrs: { type: "button" },
            on: { click: () => void gateActions.retry() },
          }),
    );
  }
  if (s?.state === "online" && s.syncing) {
    return h("div", { class: "banner", attrs: { role: "status" } }, h("span", { text: "Bringing in chats from your phone…" }));
  }
  return null;
}

let bannerEl: HTMLElement | null = null;

function render(): void {
  const saved = snapshot();
  conversation.setCallAvailable(canSend() && !callView.active);
  // A call takes the main pane until collapsed; then a bar sits on top.
  if (callView.expanded) {
    shellEl.classList.add("shell--chat-open");
    setMain(callView.screen);
    return;
  }
  side.setReady(chatsReady());
  const home = state.route === "home" && chatsReady();
  shellEl.classList.toggle("shell--chats", home);
  shellEl.classList.toggle("shell--chat-open", home && state.selected !== null);

  const bar = callView.showBar ? [callView.bar] : [];
  if (state.route === "calls") {
    main.replaceChildren(
      ...bar,
      callsView(state.calls, canSend() && !callView.active, (peer) => startCall(peer), () => navigate("home")),
    );
    restore(saved);
    return;
  }

  if (state.route === "settings" && state.settings) {
    main.replaceChildren(
      ...bar,
      settingsView({
        settings: state.settings,
        info: state.info,
        session: state.session,
        onChange: (patch) => void applyPatch(patch),
        onBack: () => navigate("home"),
        onUnlink: unlink,
        devices: state.devices,
        onSelectAudio: (input, output) => {
          api
            .audioSelect(input, output)
            .then((d) => {
              state.devices = d;
              render();
            })
            .catch((e: unknown) => showError(message(e, "Couldn't change the device.")));
        },
        cache: state.cache,
        onClearCache: () => {
          api
            .clearCache()
            .then(() => refreshCache())
            .then(() => showError("Media cache cleared."))
            .catch((e: unknown) => showError(message(e, "Couldn't clear the cache.")));
        },
      }),
    );
    restore(saved);
    return;
  }

  const gate = state.session ? gateView(state.session, gateActions) : null;
  if (gate || !state.session) {
    main.replaceChildren(gate ?? h("div", { class: "gate" }));
    restore(saved);
    return;
  }

  const nextBanner = banner();
  if (bannerEl?.textContent !== nextBanner?.textContent || !bannerEl !== !nextBanner) bannerEl = nextBanner;
  const content = state.selected
    ? conversation.el
    : chatPlaceholder;
  setMain(...([...bar, bannerEl, content].filter(Boolean) as HTMLElement[]));
}

const chatPlaceholder = h(
  "section",
  { class: "placeholder" },
  h("p", { class: "placeholder__title", text: "Pick a chat" }),
  h("p", { class: "muted", text: "Choose a conversation on the left to read and reply." }),
);

// ---- Events --------------------------------------------------------------------------------

on("theme.changed", ({ dark, high_contrast }) => {
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  document.documentElement.toggleAttribute("data-high-contrast", high_contrast);
});

on("settings.changed", (settings) => {
  state.settings = settings;
  if (state.route === "settings") render();
});

on("window.focus", ({ focused }) => {
  state.focused = focused;
  document.documentElement.toggleAttribute("data-backdrop", !focused);
  if (focused) markReadIfVisible();
});

on("session.changed", (session) => {
  const wasReady = chatsReady();
  state.session = session;
  if (session.state !== "pairing") gateLocal.phoneMode = false;
  if (!wasReady && chatsReady()) void loadChats();
  render();
});

on("chats.updated", ({ chats }) => {
  chatList.upsert(chats);
  for (const c of chats) conversation.updateChat(c);
  markReadIfVisible();
});

on("chats.reset", () => {
  if (chatsReady()) void loadChats();
  else {
    chatList.replaceAll([]);
    state.selected = null;
  }
});

on("messages.added", ({ messages }) => {
  conversation.add(messages);
});

on("messages.status", ({ chat, ids, status }) => {
  conversation.setStatus(chat, ids, status);
});

on("messages.updated", ({ messages }) => {
  conversation.update(messages);
});

on("messages.removed", ({ chat, ids }) => {
  conversation.remove(chat, ids);
});

const typingTimers = new Map<string, number>();

on("chat.typing", ({ chat, sender, sender_name, composing }) => {
  conversation.typing(chat, sender, sender_name, composing);
  chatList.setTyping(chat, composing);
  window.clearTimeout(typingTimers.get(chat));
  if (composing) typingTimers.set(chat, window.setTimeout(() => chatList.setTyping(chat, false), 8000));
});

on("chat.open", ({ chat }) => {
  if (chatList.get(chat)) selectChat(chat);
});

on("media.dropped", ({ files }) => {
  if (state.route === "home" && state.selected && chatsReady()) {
    conversation.addFiles(files);
  } else {
    void api.mediaDiscard(files.map((f) => f.token)).catch(() => undefined);
    showError("Open a chat first, then drop files on it.");
  }
});

on("call.changed", ({ call }) => {
  callView.update(call ?? null);
});

on("calls.updated", () => {
  if (state.route === "calls") void refreshCalls();
});

on("voice.state", ({ recording, seconds, level }) => {
  conversation.voiceState(recording, seconds, level);
});

// Keep text selection and the context menu for inputs only; elsewhere the UI
// behaves like a native app rather than a document.
document.addEventListener("contextmenu", (e) => {
  const target = e.target as HTMLElement;
  if (!target.closest("input, textarea, [contenteditable], .bubble__text")) e.preventDefault();
});

// Never let a link navigate the app; hand it to the system browser.
document.addEventListener("click", (e) => {
  const anchor = (e.target as HTMLElement).closest("a[href]");
  if (!anchor) return;
  e.preventDefault();
  void api.openLink((anchor as HTMLAnchorElement).href).catch((err: unknown) => {
    showError(message(err, "Couldn't open that link."));
  });
});

document.addEventListener("keydown", (e) => {
  if (document.querySelector("dialog[open], .menu")) return;
  const ctrl = e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey;
  if (ctrl && e.key === "n" && chatsReady()) {
    e.preventDefault();
    void newChat();
    return;
  }
  if (ctrl && (e.key === "k" || e.key === "f") && chatsReady()) {
    e.preventDefault();
    if (state.route !== "home") navigate("home");
    side.focusSearch();
    return;
  }
  // Escape closes the open chat (and on narrow windows returns to the list).
  if (e.key === "Escape" && state.route === "home" && state.selected && !e.defaultPrevented) {
    const target = e.target as HTMLElement;
    if (target.closest("input[type=search]")) return;
    conversation.close();
    state.selected = null;
    chatList.select(null);
    render();
    chatList.el.querySelector<HTMLElement>(".chatrow[tabindex='0']")?.focus();
  }
});

async function boot(): Promise<void> {
  render();
  try {
    [state.settings, state.info, state.session] = await Promise.all([api.settings(), api.appInfo(), api.session()]);
  } catch (e) {
    showError(message(e, "Couldn't reach Courier's core."));
  }
  if (chatsReady()) await loadChats();
  // A reload mid-call picks the call back up.
  api
    .call()
    .then((c) => callView.update(c))
    .catch(() => undefined);
  if (state.route === "calls") void refreshCalls();
  render();
}

void boot();
