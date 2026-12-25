// The call screen (full pane, or a slim bar while you keep chatting) and the
// call history list.

import type { CallInfo, CallRecord, VideoSource } from "../ipc/generated";
import { avatar, shortWhen } from "./chats";
import { h, icon, icons, letter } from "./dom";
import { formatDuration } from "./media";

export const callIcons = {
  phone: icons.phone,
  hangup: ["M2.5 11.5c4.3-4 10.7-4 15 0l-1.6 2.2l-3-1.1v-2.2a8.5 8.5 0 0 0-5.8 0v2.2l-3 1.1z"],
  mic: ["M10 2.5a2.5 2.5 0 0 0-2.5 2.5v5a2.5 2.5 0 0 0 5 0V5A2.5 2.5 0 0 0 10 2.5z", "M5 9.5a5 5 0 0 0 10 0", "M10 14.5v3"],
  micOff: ["M7.5 7.5V10a2.5 2.5 0 0 0 4.2 1.8", "M12.5 8V5a2.5 2.5 0 0 0-4.7-1.2", "M5 9.5a5 5 0 0 0 8.4 3.6", "M15 9.5a5 5 0 0 1-.4 2", "M10 14.5v3", "M3.5 3.5l13 13"],
  collapse: ["M5 8l5 5l5-5"],
  video: ["M3.5 6.5a1.5 1.5 0 0 1 1.5-1.5h6.5a1.5 1.5 0 0 1 1.5 1.5v7a1.5 1.5 0 0 1-1.5 1.5H5a1.5 1.5 0 0 1-1.5-1.5z", "M13 8.8l3.5-2.3v7L13 11.2"],
  videoOff: ["M6.5 5h5a1.5 1.5 0 0 1 1.5 1.5v5", "M13 8.8l3.5-2.3v7l-2.2-1.4", "M11.8 14.8a1.5 1.5 0 0 1-.3.2H5a1.5 1.5 0 0 1-1.5-1.5v-7a1.5 1.5 0 0 1 .5-1.1", "M3.5 3.5l13 13"],
  screen: ["M3.5 4.5h13v9h-13z", "M7 16.5h6", "M10 13.5v3", "M10 11V7", "M8 8.8l2-2l2 2"],
  incoming: ["M14.5 5.5l-9 9", "M5.5 8.5v6h6"],
  outgoing: ["M5.5 14.5l9-9", "M8.5 5.5h6v6"],
};

export interface CallActions {
  accept(): void;
  decline(): void;
  hangup(): void;
  mute(muted: boolean): void;
  /** Choose what this side sends as video. */
  video(source: VideoSource): void;
  /** Answer the other side's request to switch to video. */
  videoAnswer(accept: boolean): void;
}

const STATUS: Record<CallInfo["phase"], string> = {
  ringing: "Incoming voice call",
  calling: "Calling…",
  connecting: "Connecting…",
  active: "",
  ended: "Call ended",
};

function roundButton(
  label: string,
  paths: string[],
  kind: "danger" | "accept" | "plain",
  onClick: () => void,
  on?: boolean,
  key?: string,
  disabled = false,
): HTMLElement {
  const b = h(
    "button",
    {
      // The label already names what a click does, so no aria-pressed on top.
      class: `call-button call-button--${kind}${on ? " call-button--on" : ""}`,
      attrs: {
        type: "button",
        "aria-label": label,
        ...(key ? { "data-focus-key": key } : {}),
        ...(disabled ? { disabled: "" } : {}),
      },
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
  /** The caller's photo, kept while the screen around it is rebuilt. */
  private photo: { key: string; portrait: HTMLElement; ambient: HTMLElement } | null = null;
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

  /** Whether the shell's video layer should show through the call screen. */
  get stage(): boolean {
    const c = this.call;
    return this.expanded && c !== null && c.video && c.phase !== "ringing" && c.phase !== "ended";
  }

  /** Shrink to the bar, so the view the user asked for can show. */
  collapse(): void {
    if (this.active) this.collapsed = true;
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
    const waiting = c.phase === "ringing" && c.video ? "Incoming video call" : STATUS[c.phase];
    const text = c.phase === "active" ? this.elapsed() : c.end_reason || waiting;
    const notes =
      c.phase === "active"
        ? [c.muted ? "Muted" : "", c.video_pending ? "Asking to switch to video…" : c.video_started_here ? "They can't see your video" : ""]
        : [];
    this.status.textContent = [text, ...notes].filter(Boolean).join(" · ");
    this.barStatus.textContent = `${c.name} · ${c.phase === "active" ? this.elapsed() : waiting}`;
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
        roundButton(c.muted ? "Unmute" : "Mute", c.muted ? callIcons.micOff : callIcons.mic, "plain", () => this.actions.mute(!c.muted), c.muted, "call-mute"),
      );
      // Our picture reaches the other side only on video they turned on
      // (ROADMAP, Phase 5 step B), so Camera and Share screen wait for that.
      const live = c.phase === "active" && c.video && !c.video_pending && !c.video_started_here;
      const camera = c.video && c.local_video === "camera";
      const sharing = c.video && c.local_video === "screen";
      controls.push(
        roundButton(
          camera ? "Camera off" : "Camera",
          camera ? callIcons.video : callIcons.videoOff,
          "plain",
          () => this.actions.video(camera ? "off" : "camera"),
          camera,
          "call-camera",
          !live,
        ),
        roundButton(
          sharing ? "Stop sharing" : "Share screen",
          callIcons.screen,
          "plain",
          () => this.actions.video(sharing ? "off" : "screen"),
          sharing,
          "call-screen",
          !live,
        ),
      );
      controls.push(roundButton(c.phase === "active" ? "End call" : "Cancel", callIcons.hangup, "danger", () => this.actions.hangup(), undefined, "call-end"));
    }
    // Why Camera and Share screen are off: they need video the other side
    // turned on (see `live` above).
    const hint =
      c.phase === "active" && !c.video_pending && (!c.video || c.video_started_here)
        ? h("p", { class: "call__hint", text: `Camera and screen sharing work once ${c.name} turns on video.` })
        : null;
    const ask =
      c.video_request && c.phase === "active"
        ? h(
            "div",
            { class: "call__ask", attrs: { role: "alert" } },
            h("span", { text: `${c.name} wants to switch to video.` }),
            h(
              "button",
              { class: "button", attrs: { type: "button", "data-focus-key": "call-video-no" }, on: { click: () => this.actions.videoAnswer(false) } },
              "Not now",
            ),
            h(
              "button",
              {
                class: "button button--primary",
                attrs: { type: "button", "data-focus-key": "call-video-yes" },
                on: { click: () => this.actions.videoAnswer(true) },
              },
              "Switch to video",
            ),
          )
        : null;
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
    const photoKey = JSON.stringify([c.peer, c.name, c.avatar]);
    if (this.photo?.key !== photoKey) {
      const portrait = avatar({ id: c.peer, name: c.name, ...(c.avatar ? { avatar: c.avatar } : {}) }, "md");
      portrait.classList.add("call__avatar");
      const ambient = h(
        "div",
        { class: "call__ambient", attrs: { "aria-hidden": "true" } },
        c.avatar ? h("img", { attrs: { src: c.avatar, alt: "", decoding: "sync" } }) : null,
      );
      this.photo = { key: photoKey, portrait, ambient };
    }
    const { portrait, ambient } = this.photo;
    // With the other side's picture up, the person shrinks to a line at
    // the top; until then they stay in the middle, over the dark stage.
    const pictured = this.stage && c.remote_video;
    const focused = document.activeElement instanceof HTMLElement ? document.activeElement.dataset.focusKey : undefined;
    this.screen.className = `call call--${c.phase}${this.stage ? " call--video scope-dark" : ""}`;
    this.screen.replaceChildren(
      this.stage
        ? ""
        : ambient,
      h(
        "div",
        { class: "call__top" },
        collapse ?? h("span"),
        pictured ? h("div", { class: "call__caption" }, h("h1", { class: "call__name", text: c.name }), this.status) : null,
      ),
      pictured
        ? h("span")
        : h(
            "div",
            { class: "call__who" },
            h("div", { class: "call__ring" }, portrait),
            h("h1", { class: "call__name", text: c.name }),
            this.status,
          ),
      h("div", { class: "call__bottom" }, ask, h("div", { class: "call__controls" }, ...controls), hint),
    );
    // The screen is rebuilt on every change; keep the keyboard where it was.
    if (focused) this.screen.querySelector<HTMLElement>(`[data-focus-key="${focused}"]`)?.focus();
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
      `${r.incoming ? "Incoming" : "Outgoing"}${r.video ? " video" : ""}`,
      r.outcome === "answered" && r.duration ? formatDuration(r.duration) : OUTCOME_TEXT[r.outcome],
    ]
      .filter(Boolean)
      .join(" · ");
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
          attrs: { type: "button", "aria-label": `Call ${r.name}`, title: `Call ${r.name}`, ...(canCall ? {} : { disabled: "" }) },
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
      { class: "view__header" },
      h(
        "button",
        { class: "ghost-button ghost-button--icon", attrs: { type: "button", "aria-label": "Back to chats", title: "Back to chats" }, on: { click: onBack } },
        icon(icons.back),
      ),
      h("h1", { attrs: { id: "calls-title" }, text: "Calls" }),
    ),
    rows.length
      ? h("ul", { class: "calls__list" }, ...rows)
      : h(
          "div",
          { class: "placeholder" },
          letter(),
          h("p", { class: "placeholder__title", text: "No calls yet" }),
          h("p", { class: "muted", text: "Calls you make or get while Courier runs appear here." }),
        ),
  );
}
