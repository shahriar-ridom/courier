// Chat list (sidebar) and the open conversation. Both keep their DOM between
// updates so scroll position and focus survive incoming messages.

import type { ChatMessage, ChatSummary, MessageKind, MessageStatus } from "../ipc/generated";
import { h, icon } from "./dom";

const timeFmt = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const weekdayFmt = new Intl.DateTimeFormat(undefined, { weekday: "short" });
const dateFmt = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const longDateFmt = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long", year: "numeric" });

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

// ---- Chat list ---------------------------------------------------------------

export class ChatList {
  readonly el: HTMLElement;
  private chats = new Map<string, ChatSummary>();
  private selected: string | null = null;
  private query = "";

  constructor(private readonly onSelect: (id: string) => void) {
    this.el = h("div", { class: "chatlist", attrs: { role: "listbox", "aria-label": "Chats" } });
    this.el.addEventListener("keydown", (e) => this.onKey(e));
  }

  get(id: string): ChatSummary | undefined {
    return this.chats.get(id);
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
    this.render();
  }

  filter(query: string): void {
    this.query = query.trim().toLocaleLowerCase();
    this.render();
  }

  get size(): number {
    return this.chats.size;
  }

  private sorted(): ChatSummary[] {
    const all = [...this.chats.values()].sort((a, b) => b.last_ts - a.last_ts);
    if (!this.query) return all;
    return all.filter(
      (c) => c.name.toLocaleLowerCase().includes(this.query) || c.id.startsWith(this.query.replace(/^\+/, "")),
    );
  }

  private render(): void {
    const hadFocus = this.el.contains(document.activeElement);
    const rows = this.sorted().map((c) => this.row(c));
    if (rows.length === 0) {
      this.el.replaceChildren(
        h(
          "div",
          { class: "sidebar__empty" },
          h("p", { text: this.query ? "No chats match" : "No chats yet" }),
          h("p", {
            class: "muted",
            text: this.query ? "Try a different name or number." : "Chats appear here as your phone sends them.",
          }),
        ),
      );
      return;
    }
    this.el.replaceChildren(...rows);
    // One tab stop for the list: the selected row, else the first.
    const current = (this.el.querySelector<HTMLElement>('[aria-selected="true"]') ?? rows[0])!;
    current.tabIndex = 0;
    if (hadFocus) current.focus({ preventScroll: true });
  }

  private row(c: ChatSummary): HTMLElement {
    const selected = c.id === this.selected;
    const preview = c.last_preview ? (c.last_from_me ? `You: ${c.last_preview}` : c.last_preview) : "";
    const avatar = h("span", { class: "avatar", attrs: { "aria-hidden": "true" }, text: monogram(c.name) });
    avatar.style.setProperty("--avatar-hue", String(hue(c.id)));
    const unreadLabel = c.unread > 0 ? `, ${c.unread} unread` : "";
    return h(
      "div",
      {
        class: `chatrow${selected ? " chatrow--selected" : ""}${c.unread > 0 ? " chatrow--unread" : ""}`,
        attrs: {
          role: "option",
          "aria-selected": String(selected),
          "aria-label": `${c.name}${unreadLabel}`,
          tabindex: "-1",
          "data-chat": c.id,
        },
        on: { click: () => this.onSelect(c.id) },
      },
      avatar,
      h(
        "span",
        { class: "chatrow__main" },
        h(
          "span",
          { class: "chatrow__top" },
          h("span", { class: "chatrow__name", text: c.name }),
          h("span", { class: "chatrow__when", text: shortWhen(c.last_ts) }),
        ),
        h(
          "span",
          { class: "chatrow__bottom" },
          h("span", { class: "chatrow__preview", text: preview }),
          c.unread > 0 ? h("span", { class: "postmark", text: c.unread > 99 ? "99+" : String(c.unread) }) : null,
        ),
      ),
    );
  }

  private onKey(e: KeyboardEvent): void {
    const rows = [...this.el.querySelectorAll<HTMLElement>(".chatrow")];
    const i = rows.indexOf(document.activeElement as HTMLElement);
    if (i < 0) return;
    let next = i;
    if (e.key === "ArrowDown") next = Math.min(rows.length - 1, i + 1);
    else if (e.key === "ArrowUp") next = Math.max(0, i - 1);
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = rows.length - 1;
    else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      this.onSelect(rows[i]!.dataset.chat!);
      return;
    } else return;
    e.preventDefault();
    rows[i]!.tabIndex = -1;
    rows[next]!.tabIndex = 0;
    rows[next]!.focus();
  }
}

// ---- Conversation --------------------------------------------------------------

const PAGE = 50;

export interface ConversationActions {
  load(chat: string, before?: number): Promise<ChatMessage[]>;
  send(chat: string, text: string): Promise<ChatMessage>;
  canSend(): boolean;
  error(message: string): void;
}

export class Conversation {
  readonly el: HTMLElement;
  private readonly title: HTMLElement;
  private readonly subtitle: HTMLElement;
  private readonly list: HTMLElement;
  private readonly input: HTMLTextAreaElement;
  private readonly sendButton: HTMLButtonElement;
  private chat: ChatSummary | null = null;
  private messages: ChatMessage[] = [];
  private exhausted = false;
  private loading = false;

  constructor(private readonly actions: ConversationActions) {
    this.title = h("h1", { class: "conv__title", attrs: { id: "conv-title" } });
    this.subtitle = h("p", { class: "conv__subtitle muted" });
    this.list = h("div", {
      class: "conv__list",
      attrs: { role: "log", "aria-labelledby": "conv-title", "aria-live": "polite", tabindex: "0" },
    });
    this.list.addEventListener("scroll", () => {
      if (this.list.scrollTop < 120) void this.loadOlder();
    });
    this.input = h("textarea", {
      class: "composer__input",
      attrs: { rows: "1", placeholder: "Write a message", "aria-label": "Message", "data-focus-key": "composer" },
    });
    this.input.addEventListener("input", () => this.autosize());
    this.input.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        void this.submit();
      }
    });
    this.sendButton = h(
      "button",
      { class: "composer__send", attrs: { type: "button", "aria-label": "Send" }, on: { click: () => void this.submit() } },
      icon(["M3.5 10h12", "M10.5 4.5L16 10l-5.5 5.5"]),
    );
    this.el = h(
      "section",
      { class: "conv", attrs: { "aria-labelledby": "conv-title" } },
      h("header", { class: "conv__header" }, this.title, this.subtitle),
      this.list,
      h("div", { class: "composer" }, this.input, this.sendButton),
    );
  }

  get chatId(): string | null {
    return this.chat?.id ?? null;
  }

  async open(chat: ChatSummary): Promise<void> {
    const same = this.chat?.id === chat.id;
    this.chat = chat;
    this.updateHeader();
    if (same) return;
    this.messages = [];
    this.exhausted = false;
    this.input.value = "";
    this.autosize();
    this.list.replaceChildren();
    await this.loadOlder();
    this.list.scrollTop = this.list.scrollHeight;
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
    const atBottom = this.list.scrollHeight - this.list.scrollTop - this.list.clientHeight < 80;
    this.messages.push(...mine);
    this.messages.sort((a, b) => a.ts - b.ts);
    this.render();
    if (atBottom || mine.some((m) => m.from_me)) this.list.scrollTop = this.list.scrollHeight;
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

  private updateHeader(): void {
    if (!this.chat) return;
    this.title.textContent = this.chat.name;
    this.subtitle.textContent = this.chat.is_group ? "Group" : this.chat.name.startsWith("+") ? "" : this.chatNumber();
  }

  private chatNumber(): string {
    const id = this.chat?.id ?? "";
    return id.endsWith("@s.whatsapp.net") ? `+${id.split("@")[0]}` : "";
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

  private async submit(): Promise<void> {
    const text = this.input.value.trim();
    if (!text || !this.chat) return;
    if (!this.actions.canSend()) {
      this.actions.error("Courier is offline. The message wasn't sent.");
      return;
    }
    this.sendButton.disabled = true;
    try {
      const sent = await this.actions.send(this.chat.id, text);
      this.input.value = "";
      this.autosize();
      this.add([sent]);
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

  private render(): void {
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
    this.list.replaceChildren(...nodes);
  }

  private bubble(m: ChatMessage, grouped: boolean): HTMLElement {
    const label = KIND_LABEL[m.kind];
    const body = h("div", { class: "bubble__body" });
    if (label) body.append(h("span", { class: "bubble__kind", text: label }));
    if (m.text) body.append(h("span", { class: "bubble__text", text: m.text }));
    const meta = h("span", { class: "bubble__meta" }, h("time", { text: timeFmt.format(new Date(m.ts * 1000)) }));
    if (m.from_me && m.status !== "none") {
      const mark = icon(statusIcons[m.status], statusLabel[m.status]);
      mark.classList.add("tick", `tick--${m.status}`);
      meta.append(mark);
    }
    const showName = !m.from_me && !grouped && this.chat?.is_group;
    return h(
      "div",
      { class: `bubble ${m.from_me ? "bubble--out" : "bubble--in"}${grouped ? " bubble--grouped" : ""}` },
      showName ? h("p", { class: "bubble__sender", text: m.sender_name || `+${m.sender.split("@")[0]}` }) : null,
      body,
      meta,
    );
  }
}
