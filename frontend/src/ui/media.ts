// Attachments inside bubbles, the picture viewer, and file size formatting.

import type { ChatMessage, MediaInfo } from "../ipc/generated";
import { h, icon } from "./dom";

export interface MediaActions {
  download(chat: string, id: string): Promise<void>;
  save(chat: string, id: string): void;
  open(chat: string, id: string): void;
  error(message: string): void;
}

/** What a bubble adds to them. */
export interface BlockActions extends MediaActions {
  view(m: ChatMessage): void;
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
  pause: ["M6 4.5h2.5v11H6z", "M11.5 4.5H14v11h-2.5z"],
  retry: ["M15.5 10a5.5 5.5 0 1 1-1.6-3.9", "M15.5 3.5v3.2h-3.2"],
  open: ["M8 4.5H4.5v11h11V12", "M11.5 4.5h4v4", "M15.5 4.5l-6 6"],
  doc: ["M5.5 2.5h6l3.5 3.5v11.5h-9.5z", "M11.5 2.5V6H15", "M8 10h5", "M8 13h5"],
  download: ["M10 3.5v9", "M6 9l4 4l4-4", "M4 16.5h12"],
  mic: ["M10 2.5a2.5 2.5 0 0 0-2.5 2.5v5a2.5 2.5 0 0 0 5 0V5A2.5 2.5 0 0 0 10 2.5z", "M5 9.5a5 5 0 0 0 10 0", "M10 14.5v3"],
  clip: ["M15.5 9l-5.8 5.8a3.5 3.5 0 0 1-5-5l6.3-6.3a2.3 2.3 0 0 1 3.3 3.3l-6.2 6.2a1.2 1.2 0 0 1-1.7-1.7L12 5.8"],
  trash: ["M4 5.5h12", "M8 5.5V3.5h4v2", "M5.5 5.5l.8 11h7.4l.8-11"],
};

/** "PDF" from "Route notes.pdf"; MIME subtypes are often unreadable. */
function fileKind(name: string): string {
  return /\.([a-z0-9]{1,5})$/i.exec(name)?.[1]?.toUpperCase() ?? "";
}

/** Box size for a picture or video, keeping its aspect inside the bubble. */
function frame(w?: number, hgt?: number, max = 300): { width: number; height: number } {
  if (!w || !hgt) return { width: max, height: Math.round(max * 0.66) };
  const scale = Math.min(max / w, 360 / hgt, 1);
  return { width: Math.max(120, Math.round(w * scale)), height: Math.max(80, Math.round(hgt * scale)) };
}

/** Voice notes and audio files: play, a seek bar, elapsed and remaining time. */
function player(media: MediaInfo, fail: (e: unknown) => void): HTMLElement {
  const audio = h("audio", { attrs: { src: media.url, preload: "none" } });
  const what = media.voice ? "voice note" : "audio";
  const play = h("button", { class: "player__play", attrs: { type: "button" } });
  const seek = h("input", {
    class: "player__seek",
    attrs: { type: "range", min: "0", max: "1000", value: "0", step: "1", "aria-label": `Position in ${what}` },
  });
  const elapsed = h("span");
  const left = h("span");
  let waiting = false;

  const length = (): number => (Number.isFinite(audio.duration) && audio.duration > 0 ? audio.duration : media.duration ?? 0);
  const paint = (): void => {
    const total = length();
    const part = total ? Math.min(1, audio.currentTime / total) : 0;
    seek.value = String(Math.round(part * 1000));
    seek.style.setProperty("--played", `${part * 100}%`);
    seek.setAttribute("aria-valuetext", `${formatDuration(audio.currentTime)} of ${formatDuration(total)}`);
    elapsed.textContent = formatDuration(audio.currentTime);
    left.textContent = total ? (audio.currentTime ? `−${formatDuration(total - audio.currentTime)}` : formatDuration(total)) : "";
  };
  const paintButton = (): void => {
    const label = `${audio.paused ? "Play" : "Pause"} ${what}`;
    play.setAttribute("aria-label", label);
    play.title = label;
    play.replaceChildren(waiting && !audio.paused ? h("span", { class: "spinner" }) : icon(audio.paused ? mediaIcons.play : mediaIcons.pause));
  };
  const setWaiting = (on: boolean) => (): void => {
    waiting = on;
    paintButton();
  };

  play.addEventListener("click", () => {
    if (!audio.paused) {
      audio.pause();
      return;
    }
    // One recording at a time.
    for (const other of document.querySelectorAll<HTMLMediaElement>("audio, video")) if (other !== audio) other.pause();
    if (audio.error) audio.load();
    // Pausing while it still loads rejects with AbortError; that is no failure.
    audio.play().catch((e: unknown) => {
      if (!(e instanceof DOMException && e.name === "AbortError")) fail(new Error(`This ${what} couldn't be played.`));
    });
  });
  seek.addEventListener("input", () => {
    const total = length();
    if (total) audio.currentTime = (Number(seek.value) / 1000) * total;
    paint();
  });
  audio.addEventListener("play", setWaiting(true));
  audio.addEventListener("waiting", setWaiting(true));
  audio.addEventListener("playing", setWaiting(false));
  audio.addEventListener("pause", setWaiting(false));
  audio.addEventListener("error", setWaiting(false));
  audio.addEventListener("timeupdate", paint);
  audio.addEventListener("loadedmetadata", paint);
  audio.addEventListener("ended", () => {
    audio.currentTime = 0;
    paint();
    paintButton();
  });
  paint();
  paintButton();
  return h(
    "div",
    { class: "player", attrs: { role: "group", "aria-label": media.voice ? "Voice note" : "Audio" } },
    play,
    h("div", { class: "player__track" }, seek, h("div", { class: "player__times" }, elapsed, left)),
    audio,
  );
}

/** The attachment part of a bubble, or null for plain text. */
export function mediaBlock(m: ChatMessage, downloading: boolean, actions: BlockActions): HTMLElement | null {
  const media = m.media;
  if (!media || m.revoked) return null;
  const fail = (e: unknown): void => actions.error(e instanceof Error ? e.message : "The attachment couldn't be loaded.");

  switch (m.kind) {
    case "image": {
      const box = frame(media.width, media.height);
      const button = h("button", {
        class: "media media--image",
        attrs: { type: "button", "aria-label": m.text ? `Photo: ${m.text}. Open` : "Photo. Open" },
      });
      button.style.width = `${box.width}px`;
      button.style.aspectRatio = `${box.width} / ${box.height}`;
      if (media.thumb_url) button.style.backgroundImage = `url("${media.thumb_url}")`;
      const img = h("img", { attrs: { src: media.url, alt: "", loading: "lazy", decoding: "async" } });
      img.addEventListener("load", () => button.classList.add("media--loaded"));
      img.addEventListener("error", () => button.classList.add("media--failed"));
      button.addEventListener("click", () => {
        if (!button.classList.contains("media--failed")) {
          actions.view(m);
          return;
        }
        button.classList.remove("media--failed");
        img.src = "";
        img.src = media.url;
      });
      button.append(img, h("span", { class: "media__badge media__retry" }, icon(mediaIcons.retry), h("span", { text: "Try again" })));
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
          h("span", { text: [media.duration ? formatDuration(media.duration) : "", formatSize(media.size)].filter(Boolean).join(" · ") || "Download" }),
        ),
      );
      button.style.width = `${box.width}px`;
      button.style.aspectRatio = `${box.width} / ${box.height}`;
      if (media.thumb_url) button.style.backgroundImage = `url("${media.thumb_url}")`;
      return button;
    }
    case "audio": {
      return player(media, fail);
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
          h("span", { class: "media__doc-name", text: name, attrs: { title: name } }),
          h("span", { class: "media__meta", text: [fileKind(name), formatSize(media.size)].filter(Boolean).join(" · ") }),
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
