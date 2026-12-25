// Pick a contact to start a chat, or chats to forward a message to.

import type { ChatSummary, Contact } from "../ipc/generated";
import { avatar } from "./chats";
import { h } from "./dom";
import { openDialog } from "./menu";

function filterField(label: string, onInput: (q: string) => void): HTMLInputElement {
  const input = h("input", {
    class: "input",
    attrs: { type: "search", placeholder: label, "aria-label": label, autofocus: "" },
  });
  input.addEventListener("input", () => onInput(input.value.trim().toLocaleLowerCase()));
  return input;
}

/** Saved contacts plus "message a number"; resolves to a chat JID. */
export function pickContact(contacts: Contact[], onPick: (jid: string, name: string) => void): void {
  const list = h("div", { class: "picker__list", attrs: { role: "listbox", "aria-label": "Contacts" } });
  let dialog: HTMLDialogElement;
  const render = (q: string): void => {
    const digits = q.replace(/[\s()+-]/g, "");
    const rows: HTMLElement[] = [];
    if (/^\d{7,15}$/.test(digits)) {
      rows.push(
        h(
          "button",
          {
            class: "picker__row",
            attrs: { type: "button", role: "option" },
            on: {
              click: () => {
                dialog.close();
                onPick(`${digits}@s.whatsapp.net`, `+${digits}`);
              },
            },
          },
          h("span", { class: "picker__name", text: `Message +${digits}` }),
        ),
      );
    }
    for (const c of contacts) {
      if (q && !c.name.toLocaleLowerCase().includes(q) && !c.id.startsWith(digits || "\u0000")) continue;
      rows.push(
        h(
          "button",
          {
            class: "picker__row",
            attrs: { type: "button", role: "option" },
            on: {
              click: () => {
                dialog.close();
                onPick(c.id, c.name);
              },
            },
          },
          avatar({ id: c.id, name: c.name }, "sm"),
          h("span", { class: "picker__name", text: c.name }),
          h("span", { class: "muted", text: `+${c.id.split("@")[0]}` }),
        ),
      );
      if (rows.length > 200) break;
    }
    if (!rows.length) {
      rows.push(
        h("p", {
          class: "muted picker__empty",
          text: contacts.length
            ? "No contact matches. To message a number, type all of it with the country code."
            : "No saved contacts yet. To message a number, type all of it with the country code.",
        }),
      );
    }
    list.replaceChildren(...rows);
  };
  const filter = filterField("Name or number", render);
  render("");
  dialog = openDialog(
    "New chat",
    h("div", { class: "picker" }, filter, list),
    [h("button", { class: "button", text: "Cancel", attrs: { type: "button" }, on: { click: () => dialog.close() } })],
  );
  filter.focus();
}

/** Up to `max` chats; resolves with their JIDs. */
export function pickChats(chats: ChatSummary[], max: number, onPick: (ids: string[]) => void): void {
  const chosen = new Set<string>();
  const list = h("div", { class: "picker__list", attrs: { role: "group", "aria-label": "Chats" } });
  const send = h("button", {
    class: "button button--primary",
    text: "Forward",
    attrs: { type: "button", disabled: "" },
  });
  let query = "";
  const render = (): void => {
    const rows = chats
      .filter((c) => !query || c.name.toLocaleLowerCase().includes(query))
      .slice(0, 200)
      .map((c) => {
        const box = h("input", { class: "check", attrs: { type: "checkbox", id: `fw-${c.id}` } });
        box.checked = chosen.has(c.id);
        box.disabled = !box.checked && chosen.size >= max;
        box.addEventListener("change", () => {
          if (box.checked) chosen.add(c.id);
          else chosen.delete(c.id);
          send.disabled = chosen.size === 0;
          send.textContent = chosen.size > 1 ? `Forward to ${chosen.size}` : "Forward";
          render();
          list.querySelector<HTMLInputElement>(`#${CSS.escape(`fw-${c.id}`)}`)?.focus();
        });
        return h(
          "label",
          { class: "picker__row", attrs: { for: `fw-${c.id}` } },
          box,
          avatar(c, "sm"),
          h("span", { class: "picker__name", text: c.name }),
        );
      });
    list.replaceChildren(...(rows.length ? rows : [h("p", { class: "muted picker__empty", text: "No chat has that name." })]));
  };
  const filter = filterField("Search chats", (q) => {
    query = q;
    render();
  });
  render();
  const dialog = openDialog(
    "Forward message",
    h("div", { class: "picker" }, filter, h("p", { class: "muted", text: `Choose up to ${max} chats.` }), list),
    [
      h("button", { class: "button", text: "Cancel", attrs: { type: "button" }, on: { click: () => dialog.close() } }),
      send,
    ],
  );
  send.addEventListener("click", () => {
    dialog.close();
    onPick([...chosen]);
  });
  filter.focus();
}
