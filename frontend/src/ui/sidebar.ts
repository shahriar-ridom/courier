import type { ChatList } from "./chats";
import { h, icon, icons } from "./dom";

export interface SidebarProps {
  list: ChatList;
  onOpenSettings(): void;
}

export interface Sidebar {
  el: HTMLElement;
  /** Search only makes sense once chats exist. */
  setSearchEnabled(enabled: boolean): void;
}

/** Conversation list column: search, chats, settings. */
export function sidebar({ list, onOpenSettings }: SidebarProps): Sidebar {
  const search = h("input", {
    class: "search__field",
    attrs: {
      type: "search",
      placeholder: "Search chats",
      "aria-label": "Search chats",
      "aria-controls": "chatlist",
      disabled: "",
    },
    on: { input: (e) => list.filter((e.currentTarget as HTMLInputElement).value) },
  });
  search.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      list.el.querySelector<HTMLElement>(".chatrow")?.focus();
    } else if (e.key === "Escape" && search.value) {
      search.value = "";
      list.filter("");
    }
  });
  list.el.id = "chatlist";

  const el = h(
    "aside",
    { class: "sidebar", attrs: { "aria-label": "Chats" } },
    h("label", { class: "search" }, icon(icons.search), search),
    h("div", { class: "sidebar__list" }, list.el),
    h(
      "footer",
      { class: "sidebar__footer" },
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
    setSearchEnabled(enabled) {
      search.disabled = !enabled;
    },
  };
}
