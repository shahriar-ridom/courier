// The call screen (full pane, or a slim bar while you keep chatting) and the
// call history list.

import type { CallInfo, CallRecord } from "../ipc/generated";
import { avatar, shortWhen } from "./chats";
import { h, icon } from "./dom";
import { formatDuration } from "./media";

export const callIcons = {
  phone: ["M5.5 3.5h2.5l1.2 3.4l-1.7 1.2a9 9 0 0 0 4.4 4.4l1.2-1.7l3.4 1.2v2.5a1.5 1.5 0 0 1-1.6 1.5A13 13 0 0 1 4 5.1a1.5 1.5 0 0 1 1.5-1.6z"],
  hangup: ["M2.5 11.5c4.3-4 10.7-4 15 0l-1.6 2.2l-3-1.1v-2.2a8.5 8.5 0 0 0-5.8 0v2.2l-3 1.1z"],
  mic: ["M10 2.5a2.5 2.5 0 0 0-2.5 2.5v5a2.5 2.5 0 0 0 5 0V5A2.5 2.5 0 0 0 10 2.5z", "M5 9.5a5 5 0 0 0 10 0", "M10 14.5v3"],
  micOff: ["M7.5 7.5V10a2.5 2.5 0 0 0 4.2 1.8", "M12.5 8V5a2.5 2.5 0 0 0-4.7-1.2", "M5 9.5a5 5 0 0 0 8.4 3.6", "M15 9.5a5 5 0 0 1-.4 2", "M10 14.5v3", "M3.5 3.5l13 13"],
  collapse: ["M5 8l5 5l5-5"],
  incoming: ["M14.5 5.5l-9 9", "M5.5 8.5v6h6"],
  outgoing: ["M5.5 14.5l9-9", "M8.5 5.5h6v6"],
};

export interface CallActions {
  accept(): void;
  decline(): void;
  hangup(): void;
  mute(muted: boolean): void;
}

const STATUS: Record<CallInfo["phase"], string> = {
  ringing: "Incoming voice call",
  calling: "Calling…",
  connecting: "Connecting…",
  active: "",
  ended: "Call ended",
};

function roundButton(label: string, paths: string[], kind: "danger" | "accept" | "plain", onClick: () => void, pressed?: boolean): HTMLElement {
  const b = h(
    "button",
    {
      class: `call-button call-button--${kind}`,
      attrs: { type: "button", "aria-label": label, ...(pressed !== undefined ? { "aria-pressed": String(pressed) } : {}) },
      on: { click: onClick },
    },
    icon(paths),
  );
  return h("div", { class: "call-control" }, b, h("span", { class: "call-control__label", text: label }));
}

export class CallView {
  /** Full call screen, shown over the main pane. */
  readonly screen: HTMLElement;
  /** Slim bar at the top of the main pane while the screen is collapsed. */
  readonly bar: HTMLElement;
  private call: CallInfo | null = null;
  private collapsed = false;
  private timer: number | undefined;
  private endTimer: number | undefined;
  private readonly status: HTMLElement;
  private readonly barStatus: HTMLElement;

  constructor(private readonly actions: CallActions, private readonly onLayout: () => void) {
    this.status = h("p", { class: "call__status", attrs: { "aria-live": "polite" } });
    this.screen = h("section", { class: "call", attrs: { "aria-label": "Call" } });
    this.barStatus = h("span", { class: "call-bar__status" });
    this.bar = h(
      "button",
      {
        class: "call-bar",
        attrs: { type: "button" },
        on: {
          click: () => {
            this.collapsed = false;
            this.onLayout();
            this.focusPrimary();
          },
        },
      },
      icon(callIcons.phone),
      this.barStatus,
      h("span", { class: "call-bar__hint", text: "Return to call" }),
    );
  }

  get active(): boolean {
    return this.call !== null && this.call.phase !== "ended";
  }

  /** Whether the full screen should cover the main pane right now. */
  get expanded(): boolean {
    return this.call !== null && !this.collapsed;
  }

  get showBar(): boolean {
    return this.active && this.collapsed;
  }

  update(call: CallInfo | null): void {
    window.clearTimeout(this.endTimer);
    const fresh = call !== null && call.id !== this.call?.id;
    if (call === null && this.call?.phase === "ended") {
      // Keep "Call ended" up briefly, then step aside.
      this.endTimer = window.setTimeout(() => {
        this.call = null;
        this.stopTicker();
        this.onLayout();
      }, 1800);
      return;
    }
    this.call = call;
    if (fresh) this.collapsed = false;
    if (!call) {
      this.stopTicker();
      this.onLayout();
      return;
    }
    if (call.phase === "active") this.startTicker();
    else this.stopTicker();
    this.render();
    this.onLayout();
    if (fresh) this.focusPrimary();
  }

  private startTicker(): void {
    if (this.timer !== undefined) return;
    this.timer = window.setInterval(() => this.tick(), 1000);
    this.tick();
  }

  private stopTicker(): void {
    window.clearInterval(this.timer);
    this.timer = undefined;
  }

  private elapsed(): string {
    const since = this.call?.since;
    return since ? formatDuration(Date.now() / 1000 - since) : "";
  }

  private tick(): void {
    const c = this.call;
    if (!c) return;
    const text = c.phase === "active" ? this.elapsed() : c.end_reason || STATUS[c.phase];
    this.status.textContent = c.muted && c.phase === "active" ? `${text}  Muted` : text;
    this.barStatus.textContent = `${c.name}  ${c.phase === "active" ? this.elapsed() : STATUS[c.phase]}`;
  }

  private focusPrimary(): void {
    requestAnimationFrame(() =>
      this.screen.querySelector<HTMLElement>(".call-button--accept, .call-button--danger")?.focus(),
    );
  }

  private render(): void {
    const c = this.call!;
    const controls: HTMLElement[] = [];
    if (c.phase === "ringing") {
      controls.push(roundButton("Decline", callIcons.hangup, "danger", () => this.actions.decline()));
      controls.push(roundButton("Answer", callIcons.phone, "accept", () => this.actions.accept()));
    } else if (c.phase !== "ended") {
      controls.push(
        roundButton(c.muted ? "Unmute" : "Mute", c.muted ? callIcons.micOff : callIcons.mic, "plain", () => this.actions.mute(!c.muted), c.muted),
      );
      controls.push(roundButton(c.phase === "active" ? "End call" : "Cancel", callIcons.hangup, "danger", () => this.actions.hangup()));
    }
    const collapse =
      c.phase !== "ended"
        ? h(
            "button",
            {
              class: "ghost-button call__collapse",
              attrs: { type: "button", "aria-label": "Back to chats while the call continues" },
              on: {
                click: () => {
                  this.collapsed = true;
                  this.onLayout();
                },
              },
            },
            icon(callIcons.collapse),
            h("span", { text: "Chats" }),
          )
        : null;
    const portrait = avatar({ id: c.peer, name: c.name, ...(c.avatar ? { avatar: c.avatar } : {}) }, "md");
    portrait.classList.add("call__avatar");
    this.screen.className = `call call--${c.phase}`;
    this.screen.replaceChildren(
      collapse ?? h("span"),
      h(
        "div",
        { class: "call__who" },
        h("div", { class: "call__ring" }, portrait),
        h("h1", { class: "call__name", text: c.name }),
        this.status,
      ),
      h("div", { class: "call__controls" }, ...controls),
    );
    this.tick();
  }
}

const OUTCOME_TEXT: Record<CallRecord["outcome"], string> = {
  answered: "",
  missed: "Missed",
  declined: "Declined",
  cancelled: "No answer",
  elsewhere: "Answered elsewhere",
  failed: "Failed",
};

/** The Calls view: newest first, each row calls back. */
export function callsView(records: CallRecord[], canCall: boolean, onCall: (peer: string) => void, onBack: () => void): HTMLElement {
  const rows = records.map((r) => {
    const missed = r.outcome === "missed";
    const detail = [
      r.incoming ? "Incoming" : "Outgoing",
      r.outcome === "answered" && r.duration ? formatDuration(r.duration) : OUTCOME_TEXT[r.outcome],
    ]
      .filter(Boolean)
      .join(", ");
    const dirIcon = icon(r.incoming ? callIcons.incoming : callIcons.outgoing);
    dirIcon.classList.add("calls__dir");
    return h(
      "li",
      { class: `calls__row${missed ? " calls__row--missed" : ""}` },
      avatar({ id: r.peer, name: r.name }, "md"),
      h(
        "div",
        { class: "calls__text" },
        h("span", { class: "calls__name", text: r.name }),
        h("span", { class: "calls__detail" }, dirIcon, h("span", { text: detail })),
      ),
      h("span", { class: "chatrow__when", text: shortWhen(r.ts) }),
      h(
        "button",
        {
          class: "ghost-button ghost-button--icon",
          attrs: { type: "button", "aria-label": `Call ${r.name}`, ...(canCall ? {} : { disabled: "" }) },
          on: { click: () => onCall(r.peer) },
        },
        icon(callIcons.phone),
      ),
    );
  });
  return h(
    "section",
    { class: "calls", attrs: { "aria-labelledby": "calls-title" } },
    h(
      "header",
      { class: "settings__header" },
      h(
        "button",
        { class: "ghost-button", attrs: { type: "button", "aria-label": "Back to chats" }, on: { click: onBack } },
        icon(["M12 4.5L6.5 10L12 15.5"]),
      ),
      h("h1", { attrs: { id: "calls-title" }, text: "Calls" }),
    ),
    rows.length
      ? h("ul", { class: "calls__list" }, ...rows)
      : h("p", { class: "muted calls__empty", text: "Calls you make or get while Courier runs appear here." }),
  );
}
