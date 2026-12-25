import type { AppInfo, UpdateInfo } from "../ipc/generated";
import { h } from "./dom";

export interface UpdateActions {
  check(): void;
  install(): void;
  restart(): void;
  open(url: string): void;
  later(): void;
}

const button = (text: string, key: string, run: () => void, cls = "button"): HTMLElement =>
  h("button", { class: cls, text, attrs: { type: "button", "data-focus-key": key }, on: { click: run } });

/** What can be done next, as one button; null while something is running. */
function step(u: UpdateInfo, actions: UpdateActions, key: string, cls: string): HTMLElement | null {
  const page = u.page;
  switch (u.phase) {
    case "available":
      if (u.can_install) return button("Update", key, actions.install, cls);
      return page ? button("Open download page", key, () => actions.open(page), cls) : null;
    case "ready":
      return button("Restart", key, actions.restart, cls);
    case "failed":
      return u.version ? button("Try again", key, actions.install, cls) : button("Check again", key, actions.check, cls);
    case "idle":
    case "current":
      return button("Check now", key, actions.check, cls);
    default:
      return null;
  }
}

function text(u: UpdateInfo): string {
  switch (u.phase) {
    case "checking":
      return "Checking…";
    case "current":
      return "You have the newest version.";
    case "available":
      return `Courier ${u.version} is available.`;
    case "downloading":
      return `Downloading Courier ${u.version}… ${u.percent}%`;
    case "installing":
      return `Installing Courier ${u.version}…`;
    case "ready":
      return `Courier ${u.version} is installed. Restart to use it.`;
    case "failed":
      return u.message ?? "That didn't work.";
    default:
      return "";
  }
}

/** The prompt over the current view, from the moment a version is found. */
export function updateBanner(u: UpdateInfo | null, actions: UpdateActions): HTMLElement | null {
  if (!u?.version) return null;
  const waiting = u.phase === "available" || u.phase === "ready" || u.phase === "failed";
  return h(
    "div",
    { class: "banner banner--update", attrs: { role: "status" } },
    h("span", { text: text(u) }),
    waiting && button("Later", "update-later", actions.later, "link-button"),
    u.phase === "failed" && u.page ? button("Download page", "update-page", () => actions.open(u.page!), "link-button") : null,
    step(u, actions, "update-step", "button button--primary"),
  );
}

/** The row in Settings. */
export function updateRow(u: UpdateInfo, info: AppInfo | null, actions: UpdateActions): HTMLElement {
  return h(
    "div",
    { class: "row" },
    h(
      "div",
      { class: "row__text" },
      h("span", { text: info ? `Version ${info.version}` : "Courier" }),
      h("p", { class: "muted", attrs: { role: "status" }, text: text(u) }),
    ),
    step(u, actions, "update-row-step", "button"),
  );
}
