import type { ChatList } from "./chats";
import { h, icon, icons } from "./dom";

export interface SidebarProps {
  list: ChatList;
  onOpenSettings(): void;
  onSearch(query: string): void;
  onNewChat(): void;
  onOpenCalls(): void;
}

export interface Sidebar {
  el: HTMLElement;
  /** Search and new chats only make sense once chats exist. */
  setReady(ready: boolean): void;
  focusSearch(): void;
}

const newChatIcon = ["M3.5 5.5a2 2 0 0 1 2-2h5", "M16.5 9.5v2a2 2 0 0 1-2 2H9l-3.5 3v-3a2 2 0 0 1-2-2v-6", "M15 2.5v5", "M12.5 5h5"];

/** Conversation list column: search, new chat, chats, settings. */
export function sidebar({ list, onOpenSettings, onSearch, onNewChat, onOpenCalls }: SidebarProps): Sidebar {
  let timer: number | undefined;
  const search = h("input", {
    class: "search__field",
    attrs: {
      type: "search",
      placeholder: "Search chats and messages",
      "aria-label": "Search chats and messages",
      "aria-controls": "chatlist",
      disabled: "",
    },
    on: {
      input: (e) => {
        const q = (e.currentTarget as HTMLInputElement).value;
        list.filter(q);
        window.clearTimeout(timer);
        // Message search waits for a pause in typing.
        if (q.trim().length >= 2) timer = window.setTimeout(() => onSearch(q), 250);
      },
    },
  });
  search.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      list.el.querySelector<HTMLElement>(".chatrow, .archive-row, .hitrow")?.focus();
    } else if (e.key === "Escape" && search.value) {
      e.stopPropagation();
      search.value = "";
      list.filter("");
    }
  });
  list.el.id = "chatlist";

  const newChat = h(
    "button",
    {
      class: "ghost-button ghost-button--icon",
      attrs: { type: "button", "aria-label": "New chat", title: "New chat (Ctrl+N)", disabled: "" },
      on: { click: onNewChat },
    },
    icon(newChatIcon),
  );

  const el = h(
    "aside",
    { class: "sidebar", attrs: { "aria-label": "Chats" } },
    h("div", { class: "sidebar__top" }, h("label", { class: "search" }, icon(icons.search), search), newChat),
    h("nav", { class: "sidebar__list", attrs: { "aria-label": "Chat list" } }, list.el),
    h(
      "footer",
      { class: "sidebar__footer" },
      h(
        "button",
        { class: "ghost-button", attrs: { type: "button" }, on: { click: onOpenCalls } },
        icon(["M5.5 3.5h2.5l1.2 3.4l-1.7 1.2a9 9 0 0 0 4.4 4.4l1.2-1.7l3.4 1.2v2.5a1.5 1.5 0 0 1-1.6 1.5A13 13 0 0 1 4 5.1a1.5 1.5 0 0 1 1.5-1.6z"]),
        h("span", { text: "Calls" }),
      ),
      h(
        "button",
        { class: "ghost-button", attrs: { type: "button" }, on: { click: onOpenSettings } },
        icon(icons.settings),
        h("span", { text: "Settings" }),
      ),
    ),
  );

  return {
    el,
    setReady(ready) {
      search.disabled = !ready;
      newChat.disabled = !ready;
    },
    focusSearch() {
      if (!search.disabled) search.focus();
    },
  };
}
