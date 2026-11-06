// Popover menus and modal dialogs, both keyboard-complete.
// Menus follow the ARIA menu pattern: arrows move, Enter activates, Escape
// closes and returns focus to the button that opened the menu.

import { h } from "./dom";

export interface MenuItem {
  label: string;
  run(): void;
  danger?: boolean;
  /** A row of emoji buttons instead of one item (the reaction picker). */
  emojis?: { emoji: string; label: string; pressed: boolean; run(): void }[];
}

let open: { el: HTMLElement; restore: HTMLElement | null; close(): void } | null = null;

export function closeMenu(): void {
  open?.close();
}

/** Show a menu next to `anchor` (or at a pointer position). */
export function openMenu(anchor: HTMLElement, items: (MenuItem | null)[], at?: { x: number; y: number }): void {
  closeMenu();
  const menu = h("div", { class: "menu", attrs: { role: "menu" } });
  const focusables: HTMLElement[] = [];
  for (const item of items) {
    if (!item) continue;
    if (item.emojis) {
      const row = h("div", { class: "menu__emojis", attrs: { role: "group", "aria-label": item.label } });
      for (const e of item.emojis) {
        const b = h("button", {
          class: `menu__emoji${e.pressed ? " menu__emoji--on" : ""}`,
          text: e.emoji,
          attrs: { type: "button", role: "menuitem", "aria-label": e.label, tabindex: "-1" },
          on: {
            click: () => {
              closeMenu();
              e.run();
            },
          },
        });
        row.append(b);
        focusables.push(b);
      }
      menu.append(row);
      continue;
    }
    const b = h("button", {
      class: `menu__item${item.danger ? " menu__item--danger" : ""}`,
      text: item.label,
      attrs: { type: "button", role: "menuitem", tabindex: "-1" },
      on: {
        click: () => {
          closeMenu();
          item.run();
        },
      },
    });
    menu.append(b);
    focusables.push(b);
  }
  document.body.append(menu);

  // Place below the anchor (or the pointer), flipped to stay on screen.
  const r = at ? { left: at.x, right: at.x, top: at.y, bottom: at.y } : anchor.getBoundingClientRect();
  const m = menu.getBoundingClientRect();
  const left = Math.min(Math.max(8, r.left), window.innerWidth - m.width - 8);
  const top = r.bottom + m.height + 8 > window.innerHeight ? Math.max(8, r.top - m.height - 4) : r.bottom + 4;
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;

  const onKey = (e: KeyboardEvent): void => {
    const i = focusables.indexOf(document.activeElement as HTMLElement);
    const horizontal = (document.activeElement as HTMLElement)?.classList.contains("menu__emoji");
    if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      closeMenu();
    } else if (e.key === "ArrowDown" || (horizontal && e.key === "ArrowRight")) {
      e.preventDefault();
      focusables[(i + 1) % focusables.length]?.focus();
    } else if (e.key === "ArrowUp" || (horizontal && e.key === "ArrowLeft")) {
      e.preventDefault();
      focusables[(i - 1 + focusables.length) % focusables.length]?.focus();
    } else if (e.key === "Home") {
      e.preventDefault();
      focusables[0]?.focus();
    } else if (e.key === "End") {
      e.preventDefault();
      focusables[focusables.length - 1]?.focus();
    }
  };
  const onDown = (e: PointerEvent): void => {
    if (!menu.contains(e.target as Node)) closeMenu();
  };
  menu.addEventListener("keydown", onKey);
  // Defer so the opening click does not close it at once.
  window.setTimeout(() => document.addEventListener("pointerdown", onDown), 0);
  window.addEventListener("blur", closeMenu, { once: true });

  const restore = anchor;
  open = {
    el: menu,
    restore,
    close() {
      document.removeEventListener("pointerdown", onDown);
      menu.remove();
      open = null;
      if (document.activeElement === document.body || !document.activeElement) restore?.focus();
    },
  };
  focusables[0]?.focus();
}

/** A modal dialog with a title; resolves when it closes. */
export function openDialog(title: string, body: HTMLElement, actions: HTMLElement[]): HTMLDialogElement {
  // The box has no padding of its own: a click whose target is the <dialog>
  // itself can then only be on the backdrop.
  const dialog = h(
    "dialog",
    { class: "dialog", attrs: { "aria-labelledby": "dialog-title" } },
    h(
      "div",
      { class: "dialog__inner" },
      h("h2", { class: "dialog__title", attrs: { id: "dialog-title" }, text: title }),
      body,
      h("div", { class: "dialog__actions" }, ...actions),
    ),
  );
  dialog.addEventListener("close", () => dialog.remove());
  // A click on the backdrop (the dialog box itself, outside its content) closes it.
  dialog.addEventListener("click", (e) => {
    if (e.target === dialog) dialog.close();
  });
  document.body.append(dialog);
  dialog.showModal();
  return dialog;
}
