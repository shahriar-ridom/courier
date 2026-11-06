import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/shell.css";
import "./styles/chat.css";

import { api, BridgeError, installBridge, on } from "./ipc/client";
import type { AppInfo, SessionState, Settings, SettingsPatch } from "./ipc/generated";
import { ChatList, Conversation } from "./ui/chats";
import { h } from "./ui/dom";
import { gateLocal, gateView, type GateActions } from "./ui/gate";
import { settingsView } from "./ui/settings";
import { sidebar as buildSidebar } from "./ui/sidebar";

installBridge();

type Route = "home" | "settings";

const routeFromHash = (): Route => (location.hash === "#settings" ? "settings" : "home");

const state: {
  route: Route;
  settings: Settings | null;
  info: AppInfo | null;
  session: SessionState | null;
  selected: string | null;
  focused: boolean;
} = {
  route: routeFromHash(),
  settings: null,
  info: null,
  session: null,
  selected: null,
  focused: document.hasFocus(),
};

const message = (e: unknown, fallback: string): string =>
  e instanceof BridgeError || e instanceof Error ? e.message : fallback;

// ---- Persistent components ------------------------------------------------------

const chatList = new ChatList((id) => selectChat(id));
const conversation = new Conversation({
  load: (chat, before) => api.messages(chat, 50, before),
  send: (chat, text) => api.sendText(chat, text),
  canSend: () => state.session?.state === "online" || (state.session?.state === "offline" && state.session.retrying),
  error: (m) => showError(m),
});
const side = buildSidebar({ list: chatList, onOpenSettings: () => navigate("settings") });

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

async function loadChats(): Promise<void> {
  try {
    chatList.replaceAll(await api.chats());
    const open = state.selected ? chatList.get(state.selected) : undefined;
    if (state.selected && !open) state.selected = null;
    if (open) conversation.updateChat(open);
    render();
  } catch (e) {
    showError(message(e, "Couldn't load chats."));
  }
}

function selectChat(id: string): void {
  const chat = chatList.get(id);
  if (!chat) return;
  state.selected = id;
  chatList.select(id);
  if (state.route !== "home") navigate("home");
  else render();
  void conversation.open(chat).then(() => conversation.focusComposer());
  markReadIfVisible();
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
  side.setSearchEnabled(chatsReady());
  const home = state.route === "home" && chatsReady();
  shellEl.classList.toggle("shell--chats", home);
  shellEl.classList.toggle("shell--chat-open", home && state.selected !== null);

  if (state.route === "settings" && state.settings) {
    main.replaceChildren(
      settingsView({
        settings: state.settings,
        info: state.info,
        session: state.session,
        onChange: (patch) => void applyPatch(patch),
        onBack: () => navigate("home"),
        onUnlink: unlink,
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
  setMain(...([bannerEl, content].filter(Boolean) as HTMLElement[]));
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
  // Escape closes the open chat (and on narrow windows returns to the list).
  if (e.key === "Escape" && state.route === "home" && state.selected && !e.defaultPrevented) {
    const target = e.target as HTMLElement;
    if (target.closest("input[type=search]")) return;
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
  render();
}

void boot();
