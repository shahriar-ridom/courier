import type { AppInfo } from "../ipc/generated";
import { h, icon, icons } from "./dom";
import { appIcon } from "./logo";

export interface AboutProps {
  info: AppInfo | null;
  onBack(): void;
  notice(message: string): void;
}

const versions = (info: AppInfo): [string, string][] => [
  ["Courier", info.version],
  ["GTK", info.gtk],
  ["Libadwaita", info.adwaita],
  ["WebKitGTK", info.webkit],
  ["IPC protocol", `v${info.protocol}`],
];

const credits: [string, string, string][] = [
  ["whatsapp-rust", "Talks to WhatsApp and encrypts your messages", "https://github.com/jlucaso1/whatsapp-rust"],
  ["GTK and libadwaita", "The window, menus and dialogs", "https://www.gtk.org"],
  ["WebKitGTK", "Draws the chats", "https://webkitgtk.org"],
  ["SQLCipher", "Encrypts what is stored on this computer", "https://www.zetetic.net/sqlcipher/"],
  ["GStreamer", "Sound and video in calls", "https://gstreamer.freedesktop.org"],
];

function fact(title: string, detail: string): HTMLElement {
  return h(
    "div",
    { class: "row" },
    h("div", { class: "row__text" }, h("span", { text: title }), h("p", { class: "muted", text: detail })),
  );
}

export function aboutView({ info, onBack, notice }: AboutProps): HTMLElement {
  const copy = (): void => {
    if (!info) return;
    navigator.clipboard
      .writeText(versions(info).map(([name, version]) => `${name} ${version}`).join("\n"))
      .then(() => notice("Versions copied"))
      .catch(() => notice("Couldn't copy."));
  };
  return h(
    "section",
    { class: "settings about", attrs: { "aria-labelledby": "about-title" } },
    h(
      "header",
      { class: "view__header" },
      h(
        "button",
        { class: "ghost-button ghost-button--icon", attrs: { type: "button", "aria-label": "Back to settings", title: "Back to settings", "data-focus-key": "about-back" }, on: { click: onBack } },
        icon(icons.back),
      ),
    ),
    h(
      "div",
      { class: "about__hero" },
      appIcon("about__icon"),
      h("h1", { attrs: { id: "about-title" }, text: "Courier" }),
      h("p", { class: "lede", text: "WhatsApp chats and calls on your Linux desktop." }),
      info && h("p", { class: "muted", text: `Version ${info.version}` }),
    ),
    h(
      "div",
      { class: "settings__body" },
      h(
        "section",
        { class: "group" },
        h("h2", { text: "Your data" }),
        fact("Chats are encrypted on this computer", "So are the keys to your account. Downloaded media and profile photos are stored as ordinary files only you can read."),
        fact("No tracking", "Courier has no ads, no analytics and no account of its own."),
      ),
      info &&
        h(
          "section",
          { class: "group" },
          h("h2", { text: "Versions" }),
          h(
            "div",
            { class: "row row--top" },
            h("dl", { class: "facts" }, ...versions(info).flatMap(([k, v]) => [h("dt", { text: k }), h("dd", { text: v })])),
            h("button", { class: "button", text: "Copy", attrs: { type: "button", title: "Copy the versions for a bug report", "data-focus-key": "copy-versions" }, on: { click: copy } }),
          ),
        ),
      h(
        "section",
        { class: "group" },
        h("h2", { text: "Built with" }),
        ...credits.map(([name, what, url]) =>
          h(
            "a",
            { class: "row row--link", attrs: { href: url, title: url } },
            h("span", { class: "row__text" }, h("span", { text: name }), h("span", { class: "muted", text: what })),
            icon(["M8 5H5.5A1.5 1.5 0 0 0 4 6.5v8A1.5 1.5 0 0 0 5.5 16h8a1.5 1.5 0 0 0 1.5-1.5V12", "M11 4h5v5", "M16 4l-7 7"]),
          ),
        ),
      ),
      h("p", { class: "muted about__legal", text: "Courier is free software under the MIT licence. It is an unofficial client, not affiliated with WhatsApp or Meta." }),
    ),
  );
}
