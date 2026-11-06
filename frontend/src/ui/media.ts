// Attachments inside bubbles, the picture viewer, and file size formatting.

import type { ChatMessage } from "../ipc/generated";
import { h, icon } from "./dom";
import { openDialog } from "./menu";

export interface MediaActions {
  download(chat: string, id: string): Promise<void>;
  save(chat: string, id: string): void;
  open(chat: string, id: string): void;
  error(message: string): void;
}

const sizeFmt = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });

export function formatSize(bytes: number | undefined | null): string {
  if (!bytes) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${sizeFmt.format(bytes / 1024)} KB`;
  if (bytes < 1024 ** 3) return `${sizeFmt.format(bytes / 1024 ** 2)} MB`;
  return `${sizeFmt.format(bytes / 1024 ** 3)} GB`;
}

export function formatDuration(secs: number | undefined | null): string {
  const s = Math.max(0, Math.round(secs ?? 0));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

export const mediaIcons = {
  play: ["M7 4.5v11l9-5.5z"],
  doc: ["M5.5 2.5h6l3.5 3.5v11.5h-9.5z", "M11.5 2.5V6H15", "M8 10h5", "M8 13h5"],
  download: ["M10 3.5v9", "M6 9l4 4l4-4", "M4 16.5h12"],
  mic: ["M10 2.5a2.5 2.5 0 0 0-2.5 2.5v5a2.5 2.5 0 0 0 5 0V5A2.5 2.5 0 0 0 10 2.5z", "M5 9.5a5 5 0 0 0 10 0", "M10 14.5v3"],
  clip: ["M15.5 9l-5.8 5.8a3.5 3.5 0 0 1-5-5l6.3-6.3a2.3 2.3 0 0 1 3.3 3.3l-6.2 6.2a1.2 1.2 0 0 1-1.7-1.7L12 5.8"],
  trash: ["M4 5.5h12", "M8 5.5V3.5h4v2", "M5.5 5.5l.8 11h7.4l.8-11"],
};

/** Box size for a picture or video, keeping its aspect inside the bubble. */
function frame(w?: number, hgt?: number, max = 300): { width: number; height: number } {
  if (!w || !hgt) return { width: max, height: Math.round(max * 0.66) };
  const scale = Math.min(max / w, 360 / hgt, 1);
  return { width: Math.max(120, Math.round(w * scale)), height: Math.max(80, Math.round(hgt * scale)) };
}

/** Full-window viewer for a picture. */
export function openViewer(m: ChatMessage, actions: MediaActions): void {
  const media = m.media!;
  const img = h("img", { class: "viewer__img", attrs: { src: media.url, alt: m.text ?? "Photo" } });
  const dialog = openDialog(m.text ?? "Photo", h("div", { class: "viewer" }, img), [
    h("button", { class: "button", text: "Open", attrs: { type: "button" }, on: { click: () => actions.open(m.chat, m.id) } }),
    h("button", { class: "button", text: "Save as…", attrs: { type: "button" }, on: { click: () => actions.save(m.chat, m.id) } }),
    h("button", { class: "button button--primary", text: "Close", attrs: { type: "button" }, on: { click: () => dialog.close() } }),
  ]);
  dialog.classList.add("dialog--viewer");
}

/** The attachment part of a bubble, or null for plain text. */
export function mediaBlock(m: ChatMessage, downloading: boolean, actions: MediaActions): HTMLElement | null {
  const media = m.media;
  if (!media || m.revoked) return null;
  const fail = (e: unknown): void => actions.error(e instanceof Error ? e.message : "The attachment couldn't be loaded.");

  switch (m.kind) {
    case "image": {
      const box = frame(media.width, media.height);
      const button = h("button", {
        class: "media media--image",
        attrs: { type: "button", "aria-label": m.text ? `Photo: ${m.text}. Open` : "Photo. Open" },
        on: { click: () => openViewer(m, actions) },
      });
      button.style.width = `${box.width}px`;
      button.style.aspectRatio = `${box.width} / ${box.height}`;
      if (media.thumb_url) button.style.backgroundImage = `url("${media.thumb_url}")`;
      const img = h("img", { attrs: { src: media.url, alt: "", loading: "lazy", decoding: "async" } });
      img.addEventListener("load", () => button.classList.add("media--loaded"));
      img.addEventListener("error", () => button.classList.add("media--failed"));
      button.append(img);
      return button;
    }
    case "sticker": {
      const img = h("img", { class: "media media--sticker", attrs: { src: media.url, alt: "Sticker", loading: "lazy" } });
      return img;
    }
    case "video": {
      const box = frame(media.width, media.height);
      if (media.downloaded) {
        const video = h("video", {
          class: "media media--video",
          attrs: { src: media.url, controls: "", preload: "metadata", ...(media.thumb_url ? { poster: media.thumb_url } : {}) },
        });
        video.style.width = `${box.width}px`;
        return video;
      }
      const button = h(
        "button",
        {
          class: `media media--image media--pending${downloading ? " media--busy" : ""}`,
          attrs: { type: "button", "aria-label": `Video, ${formatSize(media.size)}. Download` },
          on: { click: () => void actions.download(m.chat, m.id).catch(fail) },
        },
        h(
          "span",
          { class: "media__badge" },
          downloading ? h("span", { class: "spinner", attrs: { "aria-hidden": "true" } }) : icon(mediaIcons.play),
          h("span", { text: [formatDuration(media.duration), formatSize(media.size)].filter(Boolean).join("  ") }),
        ),
      );
      button.style.width = `${box.width}px`;
      button.style.aspectRatio = `${box.width} / ${box.height}`;
      if (media.thumb_url) button.style.backgroundImage = `url("${media.thumb_url}")`;
      return button;
    }
    case "audio": {
      const audio = h("audio", { attrs: { src: media.url, controls: "", preload: "none" } });
      return h(
        "div",
        { class: `media media--audio${media.voice ? " media--voice" : ""}` },
        media.voice ? h("span", { class: "media__voice-icon", attrs: { "aria-label": "Voice note" } }, icon(mediaIcons.mic)) : null,
        audio,
        media.duration ? h("span", { class: "media__meta", text: formatDuration(media.duration) }) : null,
      );
    }
    case "document": {
      const name = media.file_name || m.text || "Document";
      return h(
        "div",
        { class: "media media--doc" },
        icon(mediaIcons.doc),
        h(
          "div",
          { class: "media__doc-text" },
          h("span", { class: "media__doc-name", text: name }),
          h("span", { class: "media__meta", text: [formatSize(media.size), media.mime?.split("/")[1]?.toUpperCase()].filter(Boolean).join("  ") }),
        ),
        h("button", {
          class: "button",
          text: "Open",
          attrs: { type: "button" },
          on: { click: () => actions.open(m.chat, m.id) },
        }),
        h(
          "button",
          { class: "ghost-button ghost-button--icon", attrs: { type: "button", "aria-label": `Save ${name}`, title: "Save as…" }, on: { click: () => actions.save(m.chat, m.id) } },
          icon(mediaIcons.download),
        ),
      );
    }
    default:
      return null;
  }
}
