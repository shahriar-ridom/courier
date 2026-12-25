// The photo viewer: one photo over the whole window. It fits the window in
// its own proportions; wheel, double click, + and - zoom, dragging moves a
// zoomed photo, and the arrows go to the chat's other photos.

import type { ChatMessage } from "../ipc/generated";
import { h, icon, icons } from "./dom";
import { mediaIcons } from "./media";
import { showModal } from "./menu";
import { enter } from "./motion";

export interface ViewerOptions {
  /** Oldest first; holds the photo that opens. */
  photos: ChatMessage[];
  caption(m: ChatMessage): { who: string; when: string };
  /** The photo's place in the chat, if it is in view there. */
  source(m: ChatMessage): HTMLElement | undefined;
  save(m: ChatMessage): void;
  open(m: ChatMessage): void;
}

const MAX_ZOOM = 6;
const STEP = 1.5;

export function openViewer(first: ChatMessage, options: ViewerOptions): void {
  const { photos } = options;
  let at = Math.max(0, photos.findIndex((p) => p.id === first.id));
  let current = photos[at] ?? first;
  /** The photo's real size, once known. */
  let size = { width: 0, height: 0 };
  let zoom = 1;
  let x = 0;
  let y = 0;

  const button = (label: string, title: string, paths: string[], run: () => void, cls = ""): HTMLButtonElement =>
    h(
      "button",
      { class: `viewer__button ${cls}`, attrs: { type: "button", "aria-label": label, title }, on: { click: run } },
      icon(paths),
    );

  const who = h("h2", { class: "viewer__who", attrs: { id: "dialog-title" } });
  const when = h("p", { class: "viewer__when" });
  const ambient = h("img", { class: "viewer__ambient", attrs: { alt: "", draggable: "false" } });
  const img = h("img", { class: "viewer__img", attrs: { draggable: "false" } });
  const figure = h("div", { class: "viewer__figure" }, img);
  const failed = h("p", { class: "viewer__failed", attrs: { role: "status" } });
  const text = h("p", { class: "viewer__text" });
  const previous = button("Previous photo", "Previous photo (Left)", icons.back, () => go(-1), "viewer__previous");
  const next = button("Next photo", "Next photo (Right)", ["M8 4.5L13.5 10L8 15.5"], () => go(1), "viewer__next");
  const zoomOut = button("Zoom out", "Zoom out (-)", ["M5 10h10"], () => zoomBy(1 / STEP));
  const zoomIn = button("Zoom in", "Zoom in (+)", ["M10 5v10", "M5 10h10"], () => zoomBy(STEP));
  const stage = h("div", { class: "viewer__stage" }, figure, failed);
  const body = h(
    "div",
    { class: "viewer scope-dark" },
    ambient,
    stage,
    h(
      "div",
      { class: "viewer__bar" },
      h("div", { class: "viewer__heading" }, who, when),
      zoomOut,
      zoomIn,
      button("Save as…", "Save as…", mediaIcons.download, () => options.save(current)),
      button("Open in another app", "Open in another app", mediaIcons.open, () => options.open(current)),
      button("Close", "Close (Esc)", ["M5 5l10 10", "M15 5L5 15"], () => dialog.close(), "viewer__close"),
    ),
    previous,
    next,
    text,
  );

  /** How large the photo is at zoom 1: all of it, never enlarged. */
  const fit = (): { width: number; height: number } => {
    const room = stage.getBoundingClientRect();
    const scale = Math.min(room.width / size.width, room.height / size.height, 1) || 0;
    return { width: size.width * scale, height: size.height * scale };
  };

  const paint = (eased = false): void => {
    const box = fit();
    // Dragging stops where the photo's edge meets the window's.
    const over = (length: number, room: number): number => Math.max(0, (length * zoom - room) / 2);
    const limitX = over(box.width, window.innerWidth);
    const limitY = over(box.height, window.innerHeight);
    x = Math.min(limitX, Math.max(-limitX, x));
    y = Math.min(limitY, Math.max(-limitY, y));
    figure.style.width = `${box.width}px`;
    figure.style.height = `${box.height}px`;
    img.classList.toggle("viewer__img--eased", eased);
    img.style.transform = zoom === 1 ? "" : `translate(${x}px, ${y}px) scale(${zoom})`;
    body.classList.toggle("viewer--zoomed", zoom > 1);
    zoomOut.disabled = zoom <= 1;
    zoomIn.disabled = zoom >= MAX_ZOOM;
  };

  /** Zoom, keeping the point under the pointer (or the middle) in place. */
  const zoomBy = (factor: number, point?: { x: number; y: number }, eased = true): void => {
    const to = Math.min(MAX_ZOOM, Math.max(1, zoom * factor));
    const box = stage.getBoundingClientRect();
    const px = point ? point.x - (box.left + box.width / 2) : 0;
    const py = point ? point.y - (box.top + box.height / 2) : 0;
    x = px - ((px - x) * to) / zoom;
    y = py - ((py - y) * to) / zoom;
    zoom = to;
    paint(eased);
  };

  const show = (): void => {
    const media = current.media!;
    const info = options.caption(current);
    who.textContent = info.who;
    when.textContent = info.when;
    text.textContent = current.text ?? "";
    text.hidden = !current.text;
    failed.textContent = "";
    zoom = 1;
    x = 0;
    y = 0;
    size = { width: media.width || 1200, height: media.height || 900 };
    // The preview from the message stands in until the photo has loaded.
    figure.style.backgroundImage = media.thumb_url ? `url("${media.thumb_url}")` : "";
    ambient.src = media.thumb_url ?? media.url;
    img.alt = current.text || "Photo";
    img.src = media.url;
    previous.disabled = at <= 0;
    next.disabled = at >= photos.length - 1;
    previous.hidden = next.hidden = photos.length < 2;
    paint();
  };

  const go = (by: 1 | -1): void => {
    const to = photos[at + by];
    if (!to) return;
    at += by;
    current = to;
    const focused = document.activeElement;
    show();
    enter(figure, { x: by * 40 });
    // A button that just became disabled drops the focus; keep it inside.
    if (focused === previous && previous.disabled) next.focus();
    if (focused === next && next.disabled) previous.focus();
  };

  img.addEventListener("load", () => {
    // The file knows best: sizes in messages can be missing, or turned.
    size = { width: img.naturalWidth || size.width, height: img.naturalHeight || size.height };
    figure.style.backgroundImage = "";
    paint();
  });
  img.addEventListener("error", () => {
    failed.textContent = "This photo couldn't be loaded. Close it and try again.";
  });

  stage.addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      const lines = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16 : 1;
      zoomBy(Math.exp(-Math.max(-120, Math.min(120, e.deltaY * lines)) / 300), { x: e.clientX, y: e.clientY }, false);
    },
    { passive: false },
  );
  let drag: { x: number; y: number; moved: boolean } | null = null;
  stage.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    drag = { x: e.clientX, y: e.clientY, moved: false };
    stage.setPointerCapture(e.pointerId);
  });
  stage.addEventListener("pointermove", (e) => {
    if (!drag) return;
    const dx = e.clientX - drag.x;
    const dy = e.clientY - drag.y;
    if (!drag.moved && Math.hypot(dx, dy) < 4) return;
    drag = { x: e.clientX, y: e.clientY, moved: true };
    if (zoom === 1) return;
    x += dx;
    y += dy;
    paint();
  });
  stage.addEventListener("pointerup", (e) => {
    const moved = drag?.moved;
    drag = null;
    // A plain click beside the photo closes it.
    const r = img.getBoundingClientRect();
    const inside = e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
    if (moved === false && !inside) dialog.close();
  });
  stage.addEventListener("pointercancel", () => (drag = null));
  stage.addEventListener("dblclick", (e) => {
    if (zoom > 1) zoomBy(1 / zoom);
    else zoomBy(2.5, { x: e.clientX, y: e.clientY });
  });

  const dialog = showModal(body, {
    variant: "dialog--viewer",
    zoom: {
      el: figure,
      source: () => {
        // On the way back it leaves from its place in the window, unzoomed.
        if (zoom > 1) {
          zoom = 1;
          paint(true);
        }
        return options.source(current);
      },
    },
    ready: show,
  });
  dialog.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    const run: Record<string, () => void> = {
      ArrowLeft: () => go(-1),
      ArrowRight: () => go(1),
      "+": () => zoomBy(STEP),
      "=": () => zoomBy(STEP),
      "-": () => zoomBy(1 / STEP),
      "0": () => zoomBy(1 / zoom),
    };
    if (!run[e.key]) return;
    e.preventDefault();
    run[e.key]!();
  });
  const resized = new ResizeObserver(() => paint());
  resized.observe(stage);
  dialog.addEventListener("close", () => resized.disconnect());
  body.querySelector<HTMLElement>(".viewer__close")?.focus({ preventScroll: true });
}
