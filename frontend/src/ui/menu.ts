// Popover menus and modal dialogs, both keyboard-complete.
// Menus follow the ARIA menu pattern: arrows move, Enter activates, Escape
// closes and returns focus to the button that opened the menu.

import { h, icon } from "./dom";
import { enter, leave, over, reduced, zoomFrom } from "./motion";

export interface MenuItem {
  label: string;
  run(): void;
  danger?: boolean;
  /** A row of emoji buttons instead of one item (the reaction picker). */
  emojis?: { emoji: string; label: string; pressed: boolean; run(): void }[];
  /** After the emoji: opens the full picker. */
  more?(): void;
}

let open: { el: HTMLElement; close(): void } | null = null;

export function closeMenu(): void {
  open?.close();
}

/** Put `el` on screen next to `anchor` (or at a pointer position) until Escape
 * is handled by the caller, a press outside, or the window losing focus.
 * Returns what closes it; the focus then goes to `restore`. */
export function openPopover(el: HTMLElement, anchor: HTMLElement, at?: { x: number; y: number }, restore: HTMLElement = anchor): () => void {
  closeMenu();
  document.body.append(el);

  // Below the anchor (or the pointer), flipped to stay on screen.
  const r = at ? { left: at.x, right: at.x, top: at.y, bottom: at.y } : anchor.getBoundingClientRect();
  const m = el.getBoundingClientRect();
  const left = Math.max(8, Math.min(r.left, window.innerWidth - m.width - 8));
  const below = r.bottom + 4;
  const above = r.top - m.height - 4;
  // Too tall for either side: as low as fits.
  const top = below + m.height + 4 <= window.innerHeight ? below : above >= 8 ? above : Math.max(8, window.innerHeight - m.height - 8);
  el.style.left = `${left}px`;
  el.style.top = `${top}px`;
  // It grows out of what opened it: the pointer, or the button's middle.
  const x = (at ? at.x : (r.left + r.right) / 2) - left;
  const y = (r.top + r.bottom) / 2 - top;
  el.style.transformOrigin = `${Math.min(Math.max(0, x), m.width)}px ${Math.min(Math.max(0, y), m.height)}px`;
  enter(el, { scale: 0.8 });

  const onDown = (e: PointerEvent): void => {
    if (!el.contains(e.target as Node)) close();
  };
  const close = (): void => {
    if (open?.el !== el) return;
    document.removeEventListener("pointerdown", onDown);
    window.removeEventListener("blur", close);
    open = null;
    const active = document.activeElement;
    const loses = !active || active === document.body || el.contains(active);
    el.classList.add("menu--leaving");
    leave(el, "scale(0.92)");
    if (loses) restore.focus();
  };
  open = { el, close };
  // Defer so the opening click does not close it at once.
  window.setTimeout(() => {
    if (open?.el === el) document.addEventListener("pointerdown", onDown);
  }, 0);
  window.addEventListener("blur", close);
  return close;
}

/** Show a menu next to `anchor` (or at a pointer position). */
export function openMenu(anchor: HTMLElement, items: (MenuItem | null)[], at?: { x: number; y: number }): void {
  const menu = h("div", { class: "menu", attrs: { role: "menu" } });
  const focusables: HTMLElement[] = [];
  let last: MenuItem | null = null;
  for (const item of items) {
    if (!item) continue;
    // A hairline sets the emoji row and the destructive items apart.
    if (last && (last.emojis || (item.danger && !last.danger))) {
      menu.append(h("div", { class: "menu__line", attrs: { role: "separator" } }));
    }
    last = item;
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
      const { more } = item;
      if (more) {
        const b = h(
          "button",
          {
            class: "menu__emoji menu__emoji--more",
            attrs: { type: "button", role: "menuitem", "aria-label": "More emoji", title: "More emoji", tabindex: "-1" },
            on: {
              click: () => {
                closeMenu();
                more();
              },
            },
          },
          icon(["M10 5v10", "M5 10h10"]),
        );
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
  openPopover(menu, anchor, at);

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
  menu.addEventListener("keydown", onKey);
  focusables[0]?.focus();
}

/** A modal dialog with a title and a row of actions. */
export function openDialog(title: string, body: HTMLElement, actions: HTMLElement[]): HTMLDialogElement {
  return showModal(
    h(
      "div",
      { class: "dialog__inner" },
      h("h2", { class: "dialog__title", attrs: { id: "dialog-title" }, text: title }),
      body,
      h("div", { class: "dialog__actions" }, ...actions),
    ),
  );
}

/** Ask before something that can't be undone; the button names what it does. */
export function confirmAction(title: string, detail: string, action: string, run: () => void): void {
  const dialog = openDialog(title, h("p", { class: "lede", text: detail }), [
    h("button", { class: "button", text: "Cancel", attrs: { type: "button", autofocus: "" }, on: { click: () => dialog.close() } }),
    h("button", {
      class: "button button--danger",
      text: action,
      attrs: { type: "button" },
      on: {
        click: () => {
          dialog.close();
          run();
        },
      },
    }),
  ]);
}

export interface ModalOptions {
  variant?: string;
  /** One part of the dialog that grows out of an element on the page, and back
   * into it on closing, while the rest fades. `source` is asked both times. */
  zoom?: { el: HTMLElement; source(): HTMLElement | undefined };
  /** Runs once the dialog is laid out, before anything moves. */
  ready?(): void;
}

/** Show content as a modal. It needs an element with id `dialog-title`. */
export function showModal(content: HTMLElement, { variant = "", zoom, ready }: ModalOptions = {}): HTMLDialogElement {
  // The box has no padding of its own: a click whose target is the <dialog>
  // itself can then only be on the backdrop.
  const dialog = h("dialog", { class: `dialog ${variant}`, attrs: { "aria-labelledby": "dialog-title" } }, content);
  const scrim = h("div", { class: "scrim" });
  // Closing is immediate: focus and the page behind are back at once. What
  // animates away is only the picture of the dialog.
  const nativeClose = dialog.close.bind(dialog);
  dialog.close = (value) => {
    if (!dialog.open) return;
    nativeClose(value);
    dialog.classList.add("dialog--leaving");
    dialog.querySelector("#dialog-title")?.removeAttribute("id");
    const back = zoom?.source();
    if (zoom && back && !reduced()) zoom.el.animate({ transform: over(zoom.el, back) }, { duration: 200, easing: "ease-in", fill: "forwards" });
    leave(dialog, zoom ? "none" : "scale(0.96)");
    leave(scrim, "none");
  };
  dialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    dialog.close();
  });
  // Closed some other way (the browser insists): nothing left to animate.
  dialog.addEventListener("close", () => {
    if (dialog.classList.contains("dialog--leaving")) return;
    dialog.remove();
    scrim.remove();
  });
  // A click on the backdrop (the dialog box itself, outside its content) closes it.
  dialog.addEventListener("click", (e) => {
    if (e.target === dialog) dialog.close();
  });
  document.body.append(scrim, dialog);
  dialog.showModal();
  ready?.();
  const from = zoom?.source();
  if (zoom) enter(dialog);
  else enter(dialog, { y: 10, scale: 0.95 });
  if (zoom && from) zoomFrom(zoom.el, from);
  return dialog;
}
