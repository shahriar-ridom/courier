// Chat list (sidebar) and the open conversation. Both keep their DOM between
// updates so scroll position and focus survive incoming messages.

import type { ChatMessage, ChatSummary, MessageKind, MessageStatus, PickedFile, SearchHit } from "../ipc/generated";
import { h, icon, icons } from "./dom";
import { formatDuration, formatSize, mediaBlock, mediaIcons, openViewer, type MediaActions } from "./media";
import { openMenu, type MenuItem } from "./menu";

const timeFmt = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const weekdayFmt = new Intl.DateTimeFormat(undefined, { weekday: "short" });
const dateFmt = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const longDateFmt = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric" });

export const QUICK_REACTIONS: [string, string][] = [
  ["👍", "Thumbs up"],
  ["❤️", "Heart"],
  ["😂", "Laughing"],
  ["😮", "Surprised"],
  ["😢", "Sad"],
  ["🙏", "Thanks"],
];

const EDIT_WINDOW = 15 * 60;
const REVOKE_WINDOW = 2 * 24 * 3600;

function startOfDay(d: Date): number {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/** Today: time. This week: weekday. Older: date. */
export function shortWhen(ts: number): string {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  const days = (startOfDay(new Date()) - startOfDay(d)) / 86_400_000;
  if (days <= 0) return timeFmt.format(d);
  if (days < 7) return weekdayFmt.format(d);
  return dateFmt.format(d);
}

function dayLabel(ts: number): string {
  const d = new Date(ts * 1000);
  const days = (startOfDay(new Date()) - startOfDay(d)) / 86_400_000;
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return longDateFmt.format(d);
}

const KIND_LABEL: Record<MessageKind, string> = {
  text: "",
  image: "Photo",
  video: "Video",
  audio: "Audio",
  document: "Document",
  sticker: "Sticker",
  location: "Location",
  contact: "Contact",
  poll: "Poll",
};

const now = (): number => Math.floor(Date.now() / 1000);

export const isMuted = (c: ChatSummary): boolean => c.muted_until === -1 || c.muted_until > now();

/** Two-letter monogram from a display name; digits fall back to "#". */
function monogram(name: string): string {
  const words = name.replace(/^\+/, "").split(/\s+/).filter(Boolean);
  const letters = words.map((w) => [...w][0] ?? "").filter((c) => /\p{L}/u.test(c));
  if (letters.length === 0) return "#";
  return (letters[0]! + (letters.length > 1 ? letters[letters.length - 1]! : "")).toUpperCase();
}

/** Stable hue per chat so monograms are tellable apart; tinted, never loud. */
function hue(id: string): number {
  let n = 0;
  for (const c of id) n = (n * 31 + c.charCodeAt(0)) >>> 0;
  return n % 360;
}

/** Photo when cached, monogram otherwise (and when the photo fails to load). */
export function avatar(chat: Pick<ChatSummary, "id" | "name" | "avatar">, size: "sm" | "md" = "md"): HTMLElement {
  const el = h("span", { class: `avatar avatar--${size}`, attrs: { "aria-hidden": "true" }, text: monogram(chat.name) });
  el.style.setProperty("--avatar-hue", String(hue(chat.id)));
  if (chat.avatar) {
    const img = h("img", { attrs: { src: chat.avatar, alt: "", loading: "lazy", decoding: "async" } });
    img.addEventListener("load", () => el.classList.add("avatar--photo"));
    img.addEventListener("error", () => img.remove());
    el.append(img);
  }
  return el;
}

const statusIcons: Record<Exclude<MessageStatus, "none">, string[]> = {
  sent: ["M4.5 10.5l3 3l6-7"],
  delivered: ["M2.5 10.5l3 3l6-7", "M8.5 13.5l6-7"],
  read: ["M2.5 10.5l3 3l6-7", "M8.5 13.5l6-7"],
};
const statusLabel: Record<Exclude<MessageStatus, "none">, string> = {
  sent: "Sent",
  delivered: "Delivered",
  read: "Read",
};

const extraIcons = {
  pin: ["M7 3.5h6", "M8 3.5v5l-2.5 3h9L12 8.5v-5", "M10 11.5v5"],
  mute: ["M4 8h2.5L10 5v10l-3.5-3H4z", "M13 8l4 4", "M17 8l-4 4"],
  reply: ["M8 5L3.5 9.5L8 14", "M3.5 9.5H12a4.5 4.5 0 0 1 4.5 4.5v1.5"],
  smile: ["M10 3.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13z", "M7.2 11.8a3.5 3.5 0 0 0 5.6 0", "M7.5 8h0", "M12.5 8h0"],
  more: ["M5 10h0", "M10 10h0", "M15 10h0"],
  close: ["M5 5l10 10", "M15 5L5 15"],
  archive: ["M3.5 5h13v3h-13z", "M4.5 8v7.5h11V8", "M8 11h4"],
};

/** Split a search snippet (terms wrapped in U+0001/U+0002) into safe nodes. */
function snippetNodes(snippet: string): Node[] {
  const out: Node[] = [];
  for (const part of snippet.split("\u0001")) {
    const [hit, rest] = part.includes("\u0002") ? part.split("\u0002", 2) : [null, part];
    if (hit !== null && hit !== undefined) out.push(h("mark", { text: hit }));
    if (rest) out.push(document.createTextNode(rest));
  }
  return out;
}

// ---- Chat list ---------------------------------------------------------------

export interface ChatListProps {
  onSelect(id: string): void;
  onMenu(chat: ChatSummary, anchor: HTMLElement, at?: { x: number; y: number }): void;
  onHit(hit: SearchHit): void;
}

export class ChatList {
  readonly el: HTMLElement;
  private chats = new Map<string, ChatSummary>();
  private selected: string | null = null;
  private query = "";
  private hits: SearchHit[] = [];
  private archivedView = false;
  private typing = new Set<string>();

  constructor(private readonly props: ChatListProps) {
    this.el = h("div", { class: "chatlist" });
    this.el.addEventListener("keydown", (e) => this.onKey(e));
  }

  get(id: string): ChatSummary | undefined {
    return this.chats.get(id);
  }

  all(): ChatSummary[] {
    return [...this.chats.values()];
  }

  replaceAll(list: ChatSummary[]): void {
    this.chats = new Map(list.map((c) => [c.id, c]));
    this.render();
  }

  upsert(list: ChatSummary[]): void {
    for (const c of list) this.chats.set(c.id, c);
    this.render();
  }

  select(id: string | null): void {
    this.selected = id;
    const chat = id ? this.chats.get(id) : undefined;
    if (chat && chat.archived !== this.archivedView && !this.query) this.archivedView = chat.archived;
    this.render();
  }

  filter(query: string): void {
    this.query = query.trim().toLocaleLowerCase();
    if (!this.query) this.hits = [];
    this.render();
  }

  setHits(query: string, hits: SearchHit[]): void {
    if (query.trim().toLocaleLowerCase() !== this.query) return;
    this.hits = hits;
    this.render();
  }

  setTyping(chat: string, on: boolean): void {
    if (on === this.typing.has(chat)) return;
    if (on) this.typing.add(chat);
    else this.typing.delete(chat);
    this.render();
  }

  showArchived(on: boolean): void {
    this.archivedView = on;
    this.render();
    this.el.querySelector<HTMLElement>(".chatrow, .archive-row")?.focus();
  }

  get size(): number {
    return this.chats.size;
  }

  private sorted(list: ChatSummary[]): ChatSummary[] {
    return list.sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.last_ts - a.last_ts);
  }

  private render(): void {
    const hadFocus = this.el.contains(document.activeElement);
    const focusedChat = (document.activeElement as HTMLElement | null)?.dataset?.chat;
    const nodes: HTMLElement[] = [];
    const all = [...this.chats.values()];

    if (this.query) {
      const q = this.query.replace(/^\+/, "");
      const matches = this.sorted(all.filter((c) => c.name.toLocaleLowerCase().includes(this.query) || c.id.startsWith(q)));
      if (matches.length) {
        nodes.push(h("h3", { class: "chatlist__section", text: "Chats" }));
        nodes.push(...matches.map((c) => this.row(c)));
      }
      if (this.hits.length) {
        nodes.push(h("h3", { class: "chatlist__section", text: "Messages" }));
        nodes.push(...this.hits.map((hit) => this.hitRow(hit)));
      }
      if (!nodes.length) {
        nodes.push(
          h(
            "div",
            { class: "sidebar__empty" },
            h("p", { text: "Nothing matches" }),
            h("p", { class: "muted", text: "Search looks at chat names and the text of messages saved on this computer." }),
          ),
        );
      }
    } else {
      const archived = all.filter((c) => c.archived);
      if (this.archivedView) {
        nodes.push(
          h(
            "button",
            {
              class: "archive-row archive-row--back",
              attrs: { type: "button", tabindex: "-1" },
              on: { click: () => this.showArchived(false) },
            },
            icon(icons.back),
            h("span", { text: "Archived chats" }),
          ),
        );
        nodes.push(...this.sorted(archived).map((c) => this.row(c)));
        if (!archived.length) nodes.push(h("p", { class: "sidebar__empty muted", text: "No archived chats." }));
      } else {
        if (archived.length) {
          const unread = archived.filter((c) => c.unread > 0).length;
          nodes.push(
            h(
              "button",
              {
                class: "archive-row",
                attrs: { type: "button", tabindex: "-1" },
                on: { click: () => this.showArchived(true) },
              },
              icon(extraIcons.archive),
              h("span", { text: "Archived" }),
              unread ? h("span", { class: "archive-row__count", text: String(unread) }) : null,
            ),
          );
        }
        const active = this.sorted(all.filter((c) => !c.archived));
        nodes.push(...active.map((c) => this.row(c)));
        if (!active.length && !archived.length) {
          nodes.push(
            h(
              "div",
              { class: "sidebar__empty" },
              h("p", { text: "No chats yet" }),
              h("p", { class: "muted", text: "Chats appear here as your phone sends them." }),
            ),
          );
        }
      }
    }
    this.el.replaceChildren(...nodes);

    // One tab stop for the list: the focused or selected row, else the first.
    const rows = [...this.el.querySelectorAll<HTMLElement>(".chatrow, .archive-row, .hitrow")];
    const current =
      rows.find((r) => focusedChat && r.dataset.chat === focusedChat && !r.classList.contains("hitrow")) ??
      rows.find((r) => r.getAttribute("aria-current") === "true") ??
      rows[0];
    if (current) {
      current.tabIndex = 0;
      if (hadFocus) current.focus({ preventScroll: true });
    }
  }

  private row(c: ChatSummary): HTMLElement {
    const selected = c.id === this.selected;
    const muted = isMuted(c);
    const typing = this.typing.has(c.id);
    const preview = typing ? "typing…" : c.last_preview ? (c.last_from_me ? `You: ${c.last_preview}` : c.last_preview) : "";
    const flags: string[] = [];
    if (c.pinned) flags.push("pinned");
    if (muted) flags.push("muted");
    if (c.unread > 0) flags.push(`${c.unread} unread`);
    const row = h(
      "button",
      {
        class: `chatrow${selected ? " chatrow--selected" : ""}${c.unread > 0 ? " chatrow--unread" : ""}`,
        attrs: {
          type: "button",
          "aria-current": String(selected),
          "aria-label": [c.name, ...flags].join(", "),
          tabindex: "-1",
          "data-chat": c.id,
        },
        on: {
          click: () => this.props.onSelect(c.id),
          contextmenu: (e) => {
            e.preventDefault();
            this.props.onMenu(c, row, { x: e.clientX, y: e.clientY });
          },
        },
      },
      avatar(c),
      h(
        "span",
        { class: "chatrow__main" },
        h(
          "span",
          { class: "chatrow__top" },
          h("span", { class: "chatrow__name", text: c.name }),
          c.pinned ? icon(extraIcons.pin) : null,
          muted ? icon(extraIcons.mute) : null,
          h("span", { class: "chatrow__when", text: shortWhen(c.last_ts) }),
        ),
        h(
          "span",
          { class: "chatrow__bottom" },
          h("span", { class: `chatrow__preview${typing ? " chatrow__preview--typing" : ""}`, text: preview }),
          c.unread > 0
            ? h("span", { class: `postmark${muted ? " postmark--muted" : ""}`, text: c.unread > 99 ? "99+" : String(c.unread) })
            : null,
        ),
      ),
    );
    return row;
  }

  private hitRow(hit: SearchHit): HTMLElement {
    return h(
      "button",
      {
        class: "hitrow",
        attrs: { type: "button", tabindex: "-1" },
        on: { click: () => this.props.onHit(hit) },
      },
      h(
        "span",
        { class: "chatrow__top" },
        h("span", { class: "chatrow__name", text: hit.chat_name }),
        h("span", { class: "chatrow__when", text: shortWhen(hit.ts) }),
      ),
      h("span", { class: "hitrow__snippet" }, ...(hit.from_me ? [document.createTextNode("You: ")] : []), ...snippetNodes(hit.snippet)),
    );
  }

  private onKey(e: KeyboardEvent): void {
    const rows = [...this.el.querySelectorAll<HTMLElement>(".chatrow, .archive-row, .hitrow")];
    const i = rows.indexOf(document.activeElement as HTMLElement);
    if (i < 0) return;
    const row = rows[i]!;
    if ((e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) && row.dataset.chat) {
      e.preventDefault();
      const chat = this.chats.get(row.dataset.chat);
      if (chat) this.props.onMenu(chat, row);
      return;
    }
    let next = i;
    if (e.key === "ArrowDown") next = Math.min(rows.length - 1, i + 1);
    else if (e.key === "ArrowUp") next = Math.max(0, i - 1);
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = rows.length - 1;
    else if (e.key === "Escape" && this.archivedView) {
      e.preventDefault();
      this.showArchived(false);
      return;
    } else return;
    e.preventDefault();
    row.tabIndex = -1;
    rows[next]!.tabIndex = 0;
    rows[next]!.focus();
  }
}

// ---- Conversation --------------------------------------------------------------

const PAGE = 50;

export interface ConversationActions {
  load(chat: string, before?: number): Promise<ChatMessage[]>;
  send(chat: string, text: string, replyTo?: string): Promise<ChatMessage>;
  react(chat: string, id: string, emoji: string): Promise<void>;
  edit(chat: string, id: string, text: string): Promise<void>;
  remove(chat: string, id: string, forEveryone: boolean): Promise<void>;
  forward(chat: string, message: ChatMessage): void;
  typing(chat: string, composing: boolean): void;
  canSend(): boolean;
  error(message: string): void;
  notice(message: string): void;
  media: MediaActions;
  pick(): Promise<PickedFile[]>;
  discard(tokens: string[]): void;
  sendMedia(chat: string, token: string, caption: string | undefined, asDocument: boolean): Promise<ChatMessage>;
  voiceStart(chat: string): Promise<void>;
  voiceStop(cancel: boolean): Promise<void>;
  call(chat: string): void;
}

type Mode = { kind: "reply"; message: ChatMessage } | { kind: "edit"; message: ChatMessage } | null;

export class Conversation {
  readonly el: HTMLElement;
  private readonly headerAvatar: HTMLElement;
  private readonly callButton: HTMLButtonElement;
  private readonly title: HTMLElement;
  private readonly subtitle: HTMLElement;
  private readonly list: HTMLElement;
  private readonly modeBar: HTMLElement;
  private readonly input: HTMLTextAreaElement;
  private readonly sendButton: HTMLButtonElement;
  private chat: ChatSummary | null = null;
  private messages: ChatMessage[] = [];
  private exhausted = false;
  private loading = false;
  private mode: Mode = null;
  private current: string | null = null;
  private typers = new Map<string, { name: string; timer: number }>();
  private composing = false;
  private composeTimer: number | undefined;
  /** Files waiting to be sent with the next message. */
  private tray: PickedFile[] = [];
  private readonly trayEl: HTMLElement;
  private readonly asFiles: HTMLInputElement;
  private readonly attachButton: HTMLButtonElement;
  private readonly micButton: HTMLButtonElement;
  private readonly composerRow: HTMLElement;
  private readonly recorder: HTMLElement;
  private readonly recTime: HTMLElement;
  private readonly recLevel: HTMLElement;
  private recording = false;
  private downloading = new Set<string>();
  /** Three-dot bubble at the end of the log while someone types. */
  private readonly typingBubble: HTMLElement;
  private readonly typingName: HTMLElement;

  constructor(private readonly actions: ConversationActions) {
    this.headerAvatar = h("span");
    this.callButton = h(
      "button",
      {
        class: "ghost-button ghost-button--icon conv__call",
        attrs: { type: "button", "aria-label": "Voice call", title: "Voice call" },
        on: { click: () => this.chat && this.actions.call(this.chat.id) },
      },
      icon(["M5.5 3.5h2.5l1.2 3.4l-1.7 1.2a9 9 0 0 0 4.4 4.4l1.2-1.7l3.4 1.2v2.5a1.5 1.5 0 0 1-1.6 1.5A13 13 0 0 1 4 5.1a1.5 1.5 0 0 1 1.5-1.6z"]),
    );
    this.title = h("h1", { class: "conv__title", attrs: { id: "conv-title" } });
    this.subtitle = h("p", { class: "conv__subtitle muted", attrs: { "aria-live": "polite" } });
    this.list = h("div", {
      class: "conv__list",
      attrs: { role: "log", "aria-labelledby": "conv-title" },
    });
    this.list.addEventListener("scroll", () => {
      if (this.list.scrollTop < 120) void this.loadOlder();
    });
    this.list.addEventListener("keydown", (e) => this.onListKey(e));
    this.typingName = h("p", { class: "bubble__sender" });
    // The header line already announces typing to screen readers.
    this.typingBubble = h(
      "div",
      { class: "typing-bubble", attrs: { "aria-hidden": "true" } },
      this.typingName,
      h("span", { class: "typing-bubble__dots" }, h("span"), h("span"), h("span")),
    );
    this.typingBubble.addEventListener("transitionend", () => {
      if (!this.typingBubble.classList.contains("typing-bubble--shown")) this.typingBubble.remove();
    });
    this.modeBar = h("div", { class: "composer__mode" });
    this.modeBar.hidden = true;
    this.input = h("textarea", {
      class: "composer__input",
      attrs: { rows: "1", placeholder: "Write a message", "aria-label": "Message", "data-focus-key": "composer" },
    });
    this.input.addEventListener("input", () => {
      this.autosize();
      this.noteTyping();
      this.updateSendMode();
    });
    this.input.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        void this.submit();
      } else if (e.key === "Escape" && this.mode) {
        e.preventDefault();
        e.stopPropagation();
        this.setMode(null);
      } else if (e.key === "ArrowUp" && !this.input.value && !this.mode) {
        // Up in an empty composer edits the newest message you can still edit.
        const mine = [...this.messages].reverse().find((m) => this.canEdit(m));
        if (mine) {
          e.preventDefault();
          this.setMode({ kind: "edit", message: mine });
        }
      }
    });
    this.sendButton = h(
      "button",
      { class: "composer__send", attrs: { type: "button", "aria-label": "Send" }, on: { click: () => void this.submit() } },
      icon(["M3.5 10h12", "M10.5 4.5L16 10l-5.5 5.5"]),
    );
    this.micButton = h(
      "button",
      {
        class: "composer__send",
        attrs: { type: "button", "aria-label": "Record a voice note", title: "Record a voice note" },
        on: { click: () => void this.startRecording() },
      },
      icon(mediaIcons.mic),
    );
    this.attachButton = h(
      "button",
      {
        class: "ghost-button ghost-button--icon composer__attach",
        attrs: { type: "button", "aria-label": "Attach files", title: "Attach files" },
        on: { click: () => void this.attach() },
      },
      icon(mediaIcons.clip),
    );
    this.asFiles = h("input", { attrs: { type: "checkbox", id: "send-as-files" } });
    this.trayEl = h("div", { class: "tray", attrs: { "aria-label": "Files to send" } });
    this.trayEl.hidden = true;
    this.recTime = h("span", { class: "recorder__time", text: "0:00" });
    this.recLevel = h("span", { class: "recorder__level" }, h("span"));
    this.recorder = h(
      "div",
      { class: "recorder", attrs: { role: "group", "aria-label": "Recording a voice note" } },
      h(
        "button",
        {
          class: "ghost-button ghost-button--icon",
          attrs: { type: "button", "aria-label": "Discard recording" },
          on: { click: () => void this.stopRecording(true) },
        },
        icon(mediaIcons.trash),
      ),
      h("span", { class: "recorder__dot", attrs: { "aria-hidden": "true" } }),
      this.recTime,
      this.recLevel,
      h(
        "button",
        {
          class: "composer__send",
          attrs: { type: "button", "aria-label": "Send voice note" },
          on: { click: () => void this.stopRecording(false) },
        },
        icon(["M3.5 10h12", "M10.5 4.5L16 10l-5.5 5.5"]),
      ),
    );
    this.recorder.hidden = true;
    this.recorder.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        void this.stopRecording(true);
      }
    });
    this.composerRow = h("div", { class: "composer__row" }, this.attachButton, this.input, this.sendButton, this.micButton);
    this.el = h(
      "section",
      { class: "conv", attrs: { "aria-labelledby": "conv-title" } },
      h(
        "header",
        { class: "conv__header" },
        this.headerAvatar,
        h("div", { class: "conv__heading" }, this.title, this.subtitle),
        this.callButton,
      ),
      this.list,
      h("div", { class: "composer" }, this.modeBar, this.trayEl, this.composerRow, this.recorder),
    );
    this.updateSendMode();
  }

  get chatId(): string | null {
    return this.chat?.id ?? null;
  }

  async open(chat: ChatSummary): Promise<void> {
    const same = this.chat?.id === chat.id;
    if (!same) this.stopTyping();
    this.chat = chat;
    this.updateHeader();
    if (same) return;
    this.messages = [];
    this.exhausted = false;
    this.current = null;
    for (const t of this.typers.values()) window.clearTimeout(t.timer);
    this.typers.clear();
    this.typingBubble.classList.remove("typing-bubble--shown");
    this.typingBubble.remove();
    this.clearTray();
    this.downloading.clear();
    this.setMode(null);
    this.input.value = "";
    this.autosize();
    this.list.replaceChildren();
    await this.loadOlder();
    this.list.scrollTop = this.list.scrollHeight;
  }

  close(): void {
    this.stopTyping();
    this.clearTray();
    if (this.recording) void this.stopRecording(true);
  }

  // ---- Attachments and voice notes ----------------------------------------------

  private updateSendMode(): void {
    const empty = !this.input.value.trim() && this.tray.length === 0 && this.mode?.kind !== "edit";
    this.sendButton.hidden = empty;
    this.micButton.hidden = !empty;
  }

  private async attach(): Promise<void> {
    try {
      this.addFiles(await this.actions.pick());
    } catch (e) {
      this.actions.error(e instanceof Error ? e.message : "Couldn't attach files.");
    }
  }

  /** Files picked or dropped; they wait in the tray until sent. */
  addFiles(files: PickedFile[]): void {
    if (!files.length || !this.chat) return;
    if (this.mode?.kind === "edit") this.setMode(null);
    this.tray.push(...files);
    this.renderTray();
    this.input.focus();
  }

  private clearTray(): void {
    this.actions.discard(this.tray.map((f) => f.token));
    this.tray = [];
    this.renderTray();
  }

  private renderTray(): void {
    this.trayEl.hidden = this.tray.length === 0;
    const visual = this.tray.some((f) => f.kind === "image" || f.kind === "video");
    const chips = this.tray.map((f, i) =>
      h(
        "div",
        { class: "tray__item" },
        f.preview
          ? h("img", { class: "tray__thumb", attrs: { src: f.preview, alt: "" } })
          : h("span", { class: "tray__thumb tray__thumb--icon" }, icon(mediaIcons.doc)),
        h("span", { class: "tray__name", text: f.name }),
        h("span", {
          class: "tray__size muted",
          // Mirrors the core: phones drop inline media over 16 MB.
          text: f.kind !== "document" && f.size > 16 * 1024 * 1024 ? `${formatSize(f.size)}, sends as a file` : formatSize(f.size),
        }),
        h(
          "button",
          {
            class: "ghost-button ghost-button--icon",
            attrs: { type: "button", "aria-label": `Remove ${f.name}` },
            on: {
              click: () => {
                const [gone] = this.tray.splice(i, 1);
                if (gone) this.actions.discard([gone.token]);
                this.renderTray();
                this.input.focus();
              },
            },
          },
          icon(extraIcons.close),
        ),
      ),
    );
    const option = visual
      ? h("label", { class: "tray__option", attrs: { for: "send-as-files" } }, this.asFiles, h("span", { text: "Send pictures and videos as files" }))
      : null;
    this.trayEl.replaceChildren(h("div", { class: "tray__items" }, ...chips), ...(option ? [option] : []));
    this.input.placeholder = this.tray.length ? "Add a caption" : "Write a message";
    this.updateSendMode();
  }

  private async sendTray(caption: string): Promise<void> {
    const chat = this.chat!.id;
    const files = [...this.tray];
    const asDoc = this.asFiles.checked;
    for (const [i, f] of files.entries()) {
      // One caption for the batch, on the first file, as the phone does.
      const sent = await this.actions.sendMedia(chat, f.token, i === 0 && caption ? caption : undefined, asDoc);
      this.tray = this.tray.filter((x) => x.token !== f.token);
      this.renderTray();
      this.add([sent]);
    }
    this.asFiles.checked = false;
  }

  private async startRecording(): Promise<void> {
    if (!this.chat || this.recording) return;
    if (!this.actions.canSend()) {
      this.actions.error("Courier is offline. Voice notes can't be sent now.");
      return;
    }
    try {
      await this.actions.voiceStart(this.chat.id);
    } catch (e) {
      this.actions.error(e instanceof Error ? e.message : "Recording couldn't start.");
    }
  }

  private async stopRecording(cancel: boolean): Promise<void> {
    try {
      await this.actions.voiceStop(cancel);
    } catch (e) {
      this.actions.error(e instanceof Error ? e.message : "The voice note wasn't sent.");
    }
  }

  /** Recording state from the shell's audio pipeline. */
  voiceState(recording: boolean, seconds: number, level: number): void {
    const was = this.recording;
    this.recording = recording;
    this.recorder.hidden = !recording;
    this.composerRow.hidden = recording;
    this.recTime.textContent = formatDuration(seconds);
    (this.recLevel.firstElementChild as HTMLElement).style.transform = `scaleX(${Math.max(0.04, level)})`;
    if (recording && !was) this.recorder.querySelector<HTMLElement>("button:last-child")?.focus();
    if (!recording && was) this.micButton.focus();
  }

  updateChat(chat: ChatSummary): void {
    if (this.chat?.id !== chat.id) return;
    this.chat = chat;
    this.updateHeader();
  }

  focusComposer(): void {
    this.input.focus();
  }

  /** New messages for any chat; only the open one is shown. */
  add(messages: ChatMessage[]): void {
    const mine = messages.filter((m) => m.chat === this.chat?.id && !this.messages.some((x) => x.id === m.id));
    if (mine.length === 0) return;
    for (const m of mine) if (!m.from_me) this.clearTyper(m.sender);
    const atBottom = this.nearBottom();
    this.messages.push(...mine);
    this.messages.sort((a, b) => a.ts - b.ts);
    this.render();
    if (atBottom || mine.some((m) => m.from_me)) this.list.scrollTop = this.list.scrollHeight;
  }

  update(messages: ChatMessage[]): void {
    let changed = false;
    for (const m of messages) {
      const i = this.messages.findIndex((x) => x.chat === m.chat && x.id === m.id);
      if (i >= 0) {
        this.messages[i] = m;
        changed = true;
      }
    }
    if (changed) this.render();
  }

  remove(chat: string, ids: string[]): void {
    if (chat !== this.chat?.id) return;
    const before = this.messages.length;
    this.messages = this.messages.filter((m) => !ids.includes(m.id));
    if (this.messages.length !== before) this.render();
  }

  setStatus(chat: string, ids: string[], status: MessageStatus): void {
    if (chat !== this.chat?.id) return;
    let changed = false;
    for (const m of this.messages) {
      if (ids.includes(m.id)) {
        m.status = status;
        changed = true;
      }
    }
    if (changed) this.render();
  }

  typing(chat: string, sender: string, name: string | undefined, composing: boolean): void {
    if (chat !== this.chat?.id) return;
    if (!composing) {
      this.clearTyper(sender);
      return;
    }
    const prev = this.typers.get(sender);
    if (prev) window.clearTimeout(prev.timer);
    // Paused often never arrives; forget a typer after a quiet spell.
    const timer = window.setTimeout(() => this.clearTyper(sender), 8000);
    this.typers.set(sender, { name: name ?? `+${sender.split("@")[0]}`, timer });
    this.updateHeader();
    this.updateTypingBubble();
  }

  private clearTyper(sender: string): void {
    const t = this.typers.get(sender);
    if (!t) return;
    window.clearTimeout(t.timer);
    this.typers.delete(sender);
    this.updateHeader();
    this.updateTypingBubble();
  }

  private nearBottom(): boolean {
    return this.list.scrollHeight - this.list.scrollTop - this.list.clientHeight < 80;
  }

  /** Ease the bubble in at the end of the log, or out when nobody types. */
  private updateTypingBubble(): void {
    const names = [...this.typers.values()].map((t) => t.name);
    const bubble = this.typingBubble;
    if (names.length === 0) {
      if (!bubble.isConnected) return;
      bubble.classList.remove("typing-bubble--shown");
      // No transition runs under reduced motion; remove at once then.
      if (getComputedStyle(bubble).transitionDuration === "0s") bubble.remove();
      return;
    }
    this.typingName.textContent = this.chat?.is_group ? names.join(", ") : "";
    this.typingName.hidden = !this.chat?.is_group;
    if (bubble.isConnected && bubble.classList.contains("typing-bubble--shown")) return;
    const stick = this.nearBottom();
    this.list.append(bubble);
    if (stick) this.list.scrollTop = this.list.scrollHeight;
    // Next frame, so the entrance transition starts from the hidden pose.
    requestAnimationFrame(() => {
      bubble.classList.add("typing-bubble--shown");
      if (stick) this.list.scrollTop = this.list.scrollHeight;
    });
  }

  /** Scroll to a message, loading older pages until it appears. */
  async jumpTo(id: string): Promise<void> {
    for (let i = 0; i < 20 && !this.messages.some((m) => m.id === id) && !this.exhausted; i++) {
      await this.loadOlder();
    }
    const el = this.list.querySelector<HTMLElement>(`[data-id="${CSS.escape(id)}"]`);
    if (!el) {
      this.actions.notice("That message isn't saved on this computer.");
      return;
    }
    this.setCurrent(id);
    el.scrollIntoView({ block: "center" });
    el.classList.remove("bubble--flash");
    void el.offsetWidth;
    el.classList.add("bubble--flash");
    el.focus({ preventScroll: true });
  }

  /** Calls need a connection, a one-to-one chat and no call already running. */
  setCallAvailable(available: boolean): void {
    this.callButton.disabled = !available;
  }

  private updateHeader(): void {
    if (!this.chat) return;
    this.callButton.hidden = this.chat.is_group;
    this.headerAvatar.replaceChildren(avatar(this.chat, "sm"));
    this.title.textContent = this.chat.name;
    const typers = [...this.typers.values()].map((t) => t.name);
    if (typers.length) {
      this.subtitle.textContent = this.chat.is_group ? `${typers.join(", ")} ${typers.length > 1 ? "are" : "is"} typing…` : "typing…";
      this.subtitle.classList.add("conv__subtitle--typing");
      return;
    }
    this.subtitle.classList.remove("conv__subtitle--typing");
    const id = this.chat.id;
    this.subtitle.textContent = this.chat.is_group
      ? "Group"
      : id.endsWith("@s.whatsapp.net") && !this.chat.name.startsWith("+")
        ? `+${id.split("@")[0]}`
        : "";
  }

  private async loadOlder(): Promise<void> {
    if (!this.chat || this.loading || this.exhausted) return;
    this.loading = true;
    const chat = this.chat.id;
    const before = this.messages[0]?.ts;
    try {
      const page = await this.actions.load(chat, before);
      if (this.chat?.id !== chat) return;
      if (page.length < PAGE) this.exhausted = true;
      const known = new Set(this.messages.map((m) => m.id));
      const older = page.filter((m) => !known.has(m.id)).reverse();
      const fromBottom = this.list.scrollHeight - this.list.scrollTop;
      this.messages = [...older, ...this.messages];
      this.render();
      this.list.scrollTop = this.list.scrollHeight - fromBottom;
    } catch (e) {
      this.actions.error(e instanceof Error ? e.message : "Couldn't load messages.");
    } finally {
      this.loading = false;
    }
  }

  // ---- Composer ----------------------------------------------------------------

  private setMode(mode: Mode): void {
    const leavingEdit = this.mode?.kind === "edit";
    this.mode = mode;
    queueMicrotask(() => this.updateSendMode());
    if (!mode) {
      this.modeBar.hidden = true;
      this.modeBar.replaceChildren();
      if (leavingEdit) {
        this.input.value = "";
        this.autosize();
      }
      return;
    }
    const m = mode.message;
    const who = m.from_me ? "yourself" : m.sender_name || this.chat?.name || "them";
    const text = m.text || KIND_LABEL[m.kind] || "";
    this.modeBar.replaceChildren(
      h(
        "div",
        { class: "composer__mode-text" },
        h("span", { class: "composer__mode-title", text: mode.kind === "reply" ? `Replying to ${who}` : "Editing message" }),
        h("span", { class: "composer__mode-preview", text }),
      ),
      h(
        "button",
        {
          class: "ghost-button",
          attrs: { type: "button", "aria-label": mode.kind === "reply" ? "Cancel reply" : "Cancel editing" },
          on: { click: () => this.setMode(null) },
        },
        icon(extraIcons.close),
      ),
    );
    this.modeBar.hidden = false;
    if (mode.kind === "edit") {
      this.input.value = m.text ?? "";
      this.autosize();
    }
    this.input.focus();
    this.input.setSelectionRange(this.input.value.length, this.input.value.length);
  }

  private noteTyping(): void {
    if (!this.chat || !this.actions.canSend()) return;
    if (!this.input.value.trim()) {
      this.stopTyping();
      return;
    }
    if (!this.composing) {
      this.composing = true;
      this.actions.typing(this.chat.id, true);
    }
    window.clearTimeout(this.composeTimer);
    this.composeTimer = window.setTimeout(() => this.stopTyping(), 5000);
  }

  private stopTyping(): void {
    window.clearTimeout(this.composeTimer);
    if (this.composing && this.chat) this.actions.typing(this.chat.id, false);
    this.composing = false;
  }

  private async submit(): Promise<void> {
    const text = this.input.value.trim();
    if (!this.chat) return;
    if (this.tray.length) {
      if (!this.actions.canSend()) {
        this.actions.error("Courier is offline. The files weren't sent.");
        return;
      }
      this.sendButton.disabled = true;
      this.stopTyping();
      try {
        await this.sendTray(text);
        this.input.value = "";
        this.autosize();
        this.setMode(null);
      } catch (e) {
        this.actions.error(e instanceof Error ? e.message : "The files weren't sent.");
      } finally {
        this.sendButton.disabled = false;
        this.renderTray();
        this.input.focus();
      }
      return;
    }
    if (!text) return;
    if (!this.actions.canSend()) {
      this.actions.error("Courier is offline. The message wasn't sent.");
      return;
    }
    const chat = this.chat.id;
    const mode = this.mode;
    this.sendButton.disabled = true;
    this.stopTyping();
    try {
      if (mode?.kind === "edit") {
        if (text !== mode.message.text) await this.actions.edit(chat, mode.message.id, text);
      } else {
        const sent = await this.actions.send(chat, text, mode?.kind === "reply" ? mode.message.id : undefined);
        this.add([sent]);
      }
      this.input.value = "";
      this.autosize();
      this.setMode(null);
      this.updateSendMode();
    } catch (e) {
      // Keep the text so nothing typed is lost.
      this.actions.error(e instanceof Error ? e.message : "The message wasn't sent.");
    } finally {
      this.sendButton.disabled = false;
      this.input.focus();
    }
  }

  private autosize(): void {
    this.input.style.height = "auto";
    this.input.style.height = `${Math.min(this.input.scrollHeight, 160)}px`;
  }

  // ---- Message actions --------------------------------------------------------------

  private canEdit(m: ChatMessage): boolean {
    return m.from_me && m.kind === "text" && !m.revoked && now() - m.ts < EDIT_WINDOW;
  }

  private menuItems(m: ChatMessage): (MenuItem | null)[] {
    const chat = this.chat!.id;
    const fail = (e: unknown): void => this.actions.error(e instanceof Error ? e.message : "That didn't work.");
    if (m.revoked) {
      return [{ label: "Delete for me", danger: true, run: () => void this.actions.remove(chat, m.id, false).catch(fail) }];
    }
    const mine = m.reactions.find((r) => r.mine)?.emoji;
    return [
      {
        label: "React",
        run: () => undefined,
        emojis: QUICK_REACTIONS.map(([emoji, label]) => ({
          emoji,
          label: mine === emoji ? `Remove ${label}` : label,
          pressed: mine === emoji,
          run: () => void this.actions.react(chat, m.id, mine === emoji ? "" : emoji).catch(fail),
        })),
      },
      { label: "Reply", run: () => this.setMode({ kind: "reply", message: m }) },
      m.text
        ? {
            label: "Copy text",
            run: () =>
              void navigator.clipboard
                .writeText(m.text ?? "")
                .then(() => this.actions.notice("Copied."))
                .catch(() => this.actions.error("Couldn't copy.")),
          }
        : null,
      this.canEdit(m) ? { label: "Edit", run: () => this.setMode({ kind: "edit", message: m }) } : null,
      m.kind === "text" ? { label: "Forward…", run: () => this.actions.forward(chat, m) } : null,
      m.kind === "image" && m.media ? { label: "View", run: () => openViewer(m, this.actions.media) } : null,
      m.media && m.kind !== "sticker" ? { label: "Open", run: () => this.actions.media.open(chat, m.id) } : null,
      m.media ? { label: "Save as…", run: () => this.actions.media.save(chat, m.id) } : null,
      { label: "Delete for me", danger: true, run: () => void this.actions.remove(chat, m.id, false).catch(fail) },
      m.from_me && now() - m.ts < REVOKE_WINDOW
        ? {
            label: "Delete for everyone",
            danger: true,
            run: () => {
              if (window.confirm("Delete this message for everyone?")) void this.actions.remove(chat, m.id, true).catch(fail);
            },
          }
        : null,
    ];
  }

  private openMessageMenu(id: string, anchor: HTMLElement, at?: { x: number; y: number }): void {
    const m = this.messages.find((x) => x.id === id);
    if (m && this.chat) openMenu(anchor, this.menuItems(m), at);
  }

  private setCurrent(id: string): void {
    this.current = id;
    for (const b of this.list.querySelectorAll<HTMLElement>(".bubble")) b.tabIndex = b.dataset.id === id ? 0 : -1;
  }

  /** The log is one tab stop; arrows move between messages, Enter opens actions. */
  private onListKey(e: KeyboardEvent): void {
    const target = e.target as HTMLElement;
    if (!target.classList.contains("bubble")) return;
    const bubbles = [...this.list.querySelectorAll<HTMLElement>(".bubble")];
    const i = bubbles.indexOf(target);
    let next = -1;
    if (e.key === "ArrowUp") next = Math.max(0, i - 1);
    else if (e.key === "ArrowDown") next = Math.min(bubbles.length - 1, i + 1);
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = bubbles.length - 1;
    else if (e.key === "Enter" || e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
      e.preventDefault();
      this.openMessageMenu(target.dataset.id!, target);
      return;
    } else if (e.key === "r" && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const m = this.messages.find((x) => x.id === target.dataset.id);
      if (m && !m.revoked) {
        e.preventDefault();
        this.setMode({ kind: "reply", message: m });
      }
      return;
    }
    if (next < 0) return;
    e.preventDefault();
    this.setCurrent(bubbles[next]!.dataset.id!);
    bubbles[next]!.focus();
  }

  // ---- Rendering --------------------------------------------------------------------

  private render(): void {
    const focusedId = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>(".bubble")?.dataset.id;
    const nodes: HTMLElement[] = [];
    let day = -1;
    let prev: ChatMessage | null = null;
    if (this.exhausted && this.messages.length > 0) {
      nodes.push(h("p", { class: "conv__start muted", text: "Older messages stay on your phone." }));
    }
    for (const m of this.messages) {
      const d = startOfDay(new Date(m.ts * 1000));
      if (d !== day) {
        nodes.push(h("p", { class: "conv__day", text: dayLabel(m.ts) }));
        day = d;
        prev = null;
      }
      const grouped = prev !== null && prev.sender === m.sender && m.ts - prev.ts < 300;
      nodes.push(this.bubble(m, grouped));
      prev = m;
    }
    if (this.messages.length === 0) {
      nodes.push(h("p", { class: "conv__start muted", text: "No messages here yet. Say hello." }));
    }
    // The typing bubble always sits after the newest message.
    if (this.typers.size > 0 && this.typingBubble.classList.contains("typing-bubble--shown")) nodes.push(this.typingBubble);
    this.list.replaceChildren(...nodes);
    const last = this.messages[this.messages.length - 1];
    const keep = this.current && this.messages.some((m) => m.id === this.current) ? this.current : last?.id;
    if (keep) this.setCurrent(keep);
    if (focusedId) this.list.querySelector<HTMLElement>(`[data-id="${CSS.escape(focusedId)}"]`)?.focus({ preventScroll: true });
  }

  private quoteBlock(m: ChatMessage): HTMLElement | null {
    const q = m.quote;
    if (!q) return null;
    const who = q.from_me ? "You" : q.sender_name || (q.sender ? `+${q.sender.split("@")[0]}` : this.chat?.name ?? "");
    return h(
      "button",
      {
        class: "quote",
        attrs: { type: "button", tabindex: "-1", "aria-label": `Reply to ${who}: ${q.preview ?? ""}. Show original` },
        on: {
          click: (e) => {
            e.stopPropagation();
            void this.jumpTo(q.id);
          },
        },
      },
      h("span", { class: "quote__who", text: who }),
      h("span", { class: "quote__text", text: q.preview ?? "" }),
    );
  }

  private bubble(m: ChatMessage, grouped: boolean): HTMLElement {
    const chat = this.chat!.id;
    const body = h("div", { class: "bubble__body" });
    const media = mediaBlock(m, this.downloading.has(m.id), {
      ...this.actions.media,
      download: async (c, id) => {
        this.downloading.add(id);
        this.render();
        try {
          await this.actions.media.download(c, id);
        } finally {
          this.downloading.delete(id);
          this.render();
        }
      },
    });
    if (m.revoked) {
      body.append(h("span", { class: "bubble__deleted", text: m.from_me ? "You deleted this message" : "This message was deleted" }));
    } else {
      const label = KIND_LABEL[m.kind];
      if (label && !media) body.append(h("span", { class: "bubble__kind", text: label }));
      if (media) body.append(media);
      // A document's text is its file name, already on the card.
      const caption = m.kind === "document" && m.text === m.media?.file_name ? null : m.text;
      if (caption) body.append(h("span", { class: "bubble__text", text: caption }));
    }
    const meta = h("span", { class: "bubble__meta" });
    if (m.edited && !m.revoked) meta.append(h("span", { text: "Edited" }));
    meta.append(h("time", { text: timeFmt.format(new Date(m.ts * 1000)) }));
    if (m.from_me && m.status !== "none" && !m.revoked) {
      const mark = icon(statusIcons[m.status], statusLabel[m.status]);
      mark.classList.add("tick", `tick--${m.status}`);
      meta.append(mark);
    }
    const showName = !m.from_me && !grouped && this.chat?.is_group;
    const reactions = m.reactions.length
      ? h(
          "div",
          { class: "reactions" },
          ...m.reactions.map((r) =>
            h("button", {
              class: `reaction${r.mine ? " reaction--mine" : ""}`,
              text: r.count > 1 ? `${r.emoji} ${r.count}` : r.emoji,
              attrs: {
                type: "button",
                tabindex: "-1",
                "aria-pressed": String(r.mine),
                "aria-label": `${r.emoji} ${r.count}${r.mine ? ", including you" : ""}`,
              },
              on: {
                click: (e) => {
                  e.stopPropagation();
                  void this.actions.react(chat, m.id, r.mine ? "" : r.emoji).catch((err: unknown) =>
                    this.actions.error(err instanceof Error ? err.message : "That didn't work."),
                  );
                },
              },
            }),
          ),
        )
      : null;

    const quick = m.revoked
      ? null
      : h(
          "div",
          { class: "bubble__actions", attrs: { "aria-hidden": "true" } },
          h(
            "button",
            {
              class: "bubble__action",
              attrs: { type: "button", tabindex: "-1", title: "React" },
              on: {
                click: (e) => {
                  e.stopPropagation();
                  openMenu(e.currentTarget as HTMLElement, [this.menuItems(m)[0]!]);
                },
              },
            },
            icon(extraIcons.smile),
          ),
          h(
            "button",
            {
              class: "bubble__action",
              attrs: { type: "button", tabindex: "-1", title: "Reply" },
              on: {
                click: (e) => {
                  e.stopPropagation();
                  this.setMode({ kind: "reply", message: m });
                },
              },
            },
            icon(extraIcons.reply),
          ),
          h(
            "button",
            {
              class: "bubble__action",
              attrs: { type: "button", tabindex: "-1", title: "More" },
              on: {
                click: (e) => {
                  e.stopPropagation();
                  this.openMessageMenu(m.id, e.currentTarget as HTMLElement);
                },
              },
            },
            icon(extraIcons.more),
          ),
        );

    const who = m.from_me ? "You" : m.sender_name || this.chat?.name || "";
    const el = h(
      "div",
      {
        class: `bubble ${m.from_me ? "bubble--out" : "bubble--in"}${grouped ? " bubble--grouped" : ""}${m.revoked ? " bubble--revoked" : ""}${reactions ? " bubble--reacted" : ""}${media ? ` bubble--media bubble--${m.kind}` : ""}`,
        attrs: {
          tabindex: "-1",
          "data-id": m.id,
          "aria-label": `${who}, ${timeFmt.format(new Date(m.ts * 1000))}`,
          "aria-roledescription": "message",
        },
        on: {
          focus: () => this.setCurrent(m.id),
          contextmenu: (e) => {
            if ((e.target as HTMLElement).closest(".bubble__text") && window.getSelection()?.toString()) return;
            e.preventDefault();
            this.openMessageMenu(m.id, el, { x: e.clientX, y: e.clientY });
          },
        },
      },
      quick,
      showName ? h("p", { class: "bubble__sender", text: m.sender_name || `+${m.sender.split("@")[0]}` }) : null,
      this.quoteBlock(m),
      body,
      meta,
      reactions,
    );
    return el;
  }
}
