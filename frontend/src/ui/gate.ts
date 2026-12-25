// Screens shown before chats are available: storage choice, unlock, linking,
// and the states WhatsApp can put the session in. One function per state;
// each returns a fresh view, so re-rendering is a plain replace.

import type { QrCode, SessionState } from "../ipc/generated";
import { h } from "./dom";
import { appIcon } from "./logo";
import { confirmAction } from "./menu";

export interface GateActions {
  createPassphrase(passphrase: string): Promise<void>;
  unlock(passphrase: string): Promise<void>;
  useEphemeral(): Promise<void>;
  pairWithPhone(phone: string): Promise<void>;
  retry(): Promise<void>;
  reset(): Promise<void>;
}

/** Local UI state that survives re-renders of the pairing view. */
export const gateLocal = { phoneMode: false };

const SVG_NS = "http://www.w3.org/2000/svg";

/** QR modules as one SVG path: one `h1v1h-1z` run per dark cell row segment. */
function qrSvg(qr: QrCode): SVGSVGElement {
  const quiet = 2;
  const span = qr.size + quiet * 2;
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", `0 0 ${span} ${span}`);
  svg.setAttribute("class", "qr");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "Pairing code. Scan it with WhatsApp on your phone.");
  svg.setAttribute("shape-rendering", "crispEdges");
  let d = "";
  for (let y = 0; y < qr.size; y++) {
    let x = 0;
    while (x < qr.size) {
      if (qr.modules[y * qr.size + x] !== "1") {
        x++;
        continue;
      }
      const start = x;
      while (x < qr.size && qr.modules[y * qr.size + x] === "1") x++;
      d += `M${start + quiet} ${y + quiet}h${x - start}v1h-${x - start}z`;
    }
  }
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("d", d);
  svg.append(path);
  return svg;
}

/** The cancellation on a used stamp, dated today. */
function postmark(): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 210 96");
  svg.setAttribute("class", "postmark");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG_NS, "path");
  const wave = (y: number): string => `M4 ${y}c14-10 22 10 36 0s22 10 36 0s22 10 36 0`;
  path.setAttribute("d", `${[24, 40, 56, 72].map(wave).join("")}M162 4a44 44 0 1 0 0 88a44 44 0 0 0 0-88zM162 14a34 34 0 1 0 0 68a34 34 0 0 0 0-68z`);
  svg.append(path);
  const today = new Date();
  const lines = [today.toLocaleDateString(undefined, { day: "numeric", month: "short" }), String(today.getFullYear())];
  for (const [i, line] of lines.entries()) {
    const text = document.createElementNS(SVG_NS, "text");
    text.setAttribute("x", "162");
    text.setAttribute("y", String(45 + i * 17));
    text.textContent = line;
    svg.append(text);
  }
  return svg;
}

function errorLine(message: string | undefined | null): HTMLElement | null {
  return message ? h("p", { class: "gate__error", attrs: { role: "alert" }, text: message }) : null;
}

/** A form whose submit button disables while the action runs and shows its error. */
function actionForm(
  fields: HTMLElement[],
  submitLabel: string,
  run: (form: HTMLFormElement) => Promise<void>,
  focusKey: string,
): HTMLFormElement {
  const error = h("p", { class: "gate__error", attrs: { role: "alert" } });
  error.hidden = true;
  const submit = h("button", {
    class: "button button--primary",
    text: submitLabel,
    attrs: { type: "submit", "data-focus-key": `${focusKey}-submit` },
  });
  const form = h("form", { class: "gate__form" }, ...fields, error, submit);
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    submit.disabled = true;
    error.hidden = true;
    run(form)
      .catch((err: unknown) => {
        error.textContent = err instanceof Error ? err.message : String(err);
        error.hidden = false;
      })
      .finally(() => {
        submit.disabled = false;
      });
  });
  return form;
}

function field(label: string, input: HTMLInputElement, hint?: string): HTMLElement {
  const id = input.id;
  return h(
    "div",
    { class: "field" },
    h("label", { attrs: { for: id }, text: label }),
    input,
    hint ? h("p", { class: "muted", attrs: { id: `${id}-hint` }, text: hint }) : null,
  );
}

function passwordInput(id: string, autocomplete: string): HTMLInputElement {
  return h("input", {
    class: "input",
    attrs: { id, type: "password", autocomplete, required: "", "data-focus-key": id, spellcheck: "false" },
  });
}

function page(title: string, ...body: (Node | null)[]): HTMLElement {
  return h(
    "section",
    { class: "gate", attrs: { "aria-labelledby": "gate-title" } },
    h("div", { class: "gate__copy" }, appIcon("gate__icon"), h("h1", { attrs: { id: "gate-title" }, text: title }), ...body),
  );
}

function linkButton(label: string, onClick: () => void, key: string): HTMLButtonElement {
  return h("button", {
    class: "link-button",
    text: label,
    attrs: { type: "button", "data-focus-key": key },
    on: { click: onClick },
  });
}

function confirmReset(actions: GateActions, what: string): void {
  confirmAction(
    what,
    "This deletes the chats saved on this computer. Your phone keeps everything, and you link Courier again afterwards.",
    "Remove",
    () => void actions.reset(),
  );
}

// ---- Views -----------------------------------------------------------------

function starting(): HTMLElement {
  return page("Opening Courier", h("p", { class: "lede", text: "Unlocking your saved session…" }));
}

function needsStorage(actions: GateActions): HTMLElement {
  const pass = passwordInput("new-passphrase", "new-password");
  pass.setAttribute("minlength", "8");
  pass.setAttribute("autofocus", "");
  pass.setAttribute("aria-describedby", "new-passphrase-hint");
  const again = passwordInput("new-passphrase-again", "new-password");
  return page(
    "Choose how to keep your session",
    h(
      "p",
      { class: "lede" },
      "No keyring was found on this desktop, so Courier can't store its encryption key the usual way. Choose one:",
    ),
    h("h2", { class: "gate__option", text: "Protect it with a passphrase" }),
    actionForm(
      [
        field("Passphrase", pass, "At least 8 characters. You'll type it each time Courier starts."),
        field("Repeat passphrase", again),
      ],
      "Save with passphrase",
      async () => {
        if (pass.value !== again.value) throw new Error("The passphrases don't match.");
        await actions.createPassphrase(pass.value);
      },
      "create",
    ),
    h("h2", { class: "gate__option", text: "Or don't save it" }),
    h("p", { class: "muted", text: "Courier keeps the session in memory. You'll link your phone again after every restart." }),
    h("button", {
      class: "button",
      text: "Continue without saving",
      attrs: { type: "button", "data-focus-key": "ephemeral" },
      on: { click: () => void actions.useEphemeral() },
    }),
  );
}

function locked(state: Extract<SessionState, { state: "locked" }>, actions: GateActions): HTMLElement {
  const pass = passwordInput("passphrase", "current-password");
  pass.setAttribute("autofocus", "");
  return page(
    "Unlock Courier",
    h("p", { class: "lede", text: "Your chats on this computer are encrypted with your passphrase." }),
    errorLine(state.error),
    actionForm([field("Passphrase", pass)], "Unlock", () => actions.unlock(pass.value), "unlock"),
    linkButton("Forgot it? Remove local data", () => confirmReset(actions, "Remove Courier's local data?"), "forgot"),
  );
}

function keyUnavailable(
  state: Extract<SessionState, { state: "key_unavailable" }>,
  actions: GateActions,
): HTMLElement {
  const reason = state.keyring_reachable
    ? "Courier's key is missing from your keyring, so the saved chats can't be opened. This happens after a keyring reset."
    : "The keyring that holds Courier's key isn't running, so the saved chats can't be opened.";
  return page(
    "Your saved session is locked",
    h("p", { class: "lede", text: reason }),
    h(
      "div",
      { class: "gate__actions" },
      h("button", {
        class: "button button--primary",
        text: state.keyring_reachable ? "Try again" : "Try again after starting the keyring",
        attrs: { type: "button", "data-focus-key": "retry" },
        on: { click: () => void actions.retry() },
      }),
      h("button", {
        class: "button button--danger",
        text: "Remove local data",
        attrs: { type: "button", "data-focus-key": "reset" },
        on: { click: () => confirmReset(actions, "Remove the locked session?") },
      }),
    ),
  );
}

function storageNote(storage: string): string | null {
  if (storage === "ephemeral") return "This session isn't saved. You'll link again after Courier restarts.";
  return null;
}

function pairing(state: Extract<SessionState, { state: "pairing" }>, actions: GateActions): HTMLElement {
  const steps = gateLocal.phoneMode
    ? [
        "Open WhatsApp on your phone.",
        "Go to Settings, then Linked devices, then Link a device.",
        "Tap Link with phone number instead and type the code shown here.",
      ]
    : [
        "Open WhatsApp on your phone.",
        "Go to Settings, then Linked devices.",
        "Tap Link a device and point the camera at the code.",
      ];

  let face: HTMLElement;
  if (gateLocal.phoneMode) {
    if (state.phone_code) {
      const code = state.phone_code;
      const shown = code.length === 8 ? `${code.slice(0, 4)}-${code.slice(4)}` : code;
      face = h(
        "div",
        { class: "stamp__face stamp__face--code" },
        h("p", { class: "pair-code", attrs: { "aria-label": `Code ${code.split("").join(" ")}` }, text: shown }),
        h("p", { class: "muted", text: "Type this on your phone" }),
      );
    } else {
      const phone = h("input", {
        class: "input",
        attrs: {
          id: "phone",
          type: "tel",
          inputmode: "tel",
          autocomplete: "tel",
          placeholder: "+44 7700 900123",
          required: "",
          "data-focus-key": "phone",
          autofocus: "",
          "aria-describedby": "phone-hint",
        },
      });
      face = h(
        "div",
        { class: "stamp__face stamp__face--form" },
        actionForm(
          [field("Phone number", phone, "With country code.")],
          "Get code",
          () => actions.pairWithPhone(phone.value.replace(/[\s()-]/g, "")),
          "phone",
        ),
      );
    }
  } else if (state.qr) {
    face = h("div", { class: "stamp__face stamp__face--qr" }, qrSvg(state.qr));
  } else {
    face = h(
      "div",
      { class: "stamp__face stamp__face--expired" },
      postmark(),
      h("p", { class: "stamp__status", text: "This code expired" }),
      h("button", {
        class: "button button--primary",
        text: "Show a new code",
        attrs: { type: "button", "data-focus-key": "new-code" },
        on: { click: () => void actions.retry() },
      }),
    );
  }

  return h(
    "section",
    { class: "onboarding", attrs: { "aria-labelledby": "gate-title" } },
    h(
      "div",
      { class: "onboarding__copy" },
      appIcon("gate__icon"),
      h("h1", { attrs: { id: "gate-title" }, text: "Link Courier to your phone" }),
      h(
        "p",
        { class: "lede" },
        "Your phone keeps your account. This computer becomes a linked device with its own end-to-end encrypted session.",
      ),
      h("ol", { class: "steps" }, ...steps.map((s) => h("li", { text: s }))),
      errorLine(state.error),
      storageNote(state.storage) ? h("p", { class: "muted", text: storageNote(state.storage)! }) : null,
      linkButton(
        gateLocal.phoneMode ? "Scan a QR code instead" : "Link with phone number instead",
        () => {
          gateLocal.phoneMode = !gateLocal.phoneMode;
          window.dispatchEvent(new Event("courier:rerender"));
        },
        "pair-mode",
      ),
    ),
    h("figure", { class: "stamp", attrs: { "aria-live": "polite" } }, h("div", { class: "stamp__paper scope-light" }, face)),
  );
}

function connecting(state: Extract<SessionState, { state: "connecting" }>): HTMLElement {
  return page(
    state.syncing ? "Bringing in your chats" : "Connecting to WhatsApp",
    h(
      "p",
      { class: "lede" },
      state.syncing
        ? "Your phone is linked and sending recent chats. Keep it online until this finishes."
        : "This usually takes a few seconds.",
    ),
    h("div", { class: "progress", attrs: { role: "progressbar", "aria-label": "Connecting" } }),
  );
}

function banned(state: Extract<SessionState, { state: "banned" }>): HTMLElement {
  const hours = state.expires_in ? Math.ceil(state.expires_in / 3600) : null;
  return page(
    "WhatsApp paused this account",
    h("p", { class: "lede", text: state.reason }),
    hours ? h("p", { class: "muted", text: `The pause ends in about ${hours} ${hours === 1 ? "hour" : "hours"}.` }) : null,
    h("p", { class: "muted", text: "Courier can't send or receive until it ends. Check WhatsApp on your phone for details." }),
  );
}

function outdated(): HTMLElement {
  return page(
    "Courier needs an update",
    h("p", { class: "lede", text: "WhatsApp no longer accepts this version of Courier. Install a newer release to connect again." }),
  );
}

function failed(state: Extract<SessionState, { state: "failed" }>, actions: GateActions): HTMLElement {
  return page(
    "Courier couldn't start",
    h("p", { class: "lede", text: state.message }),
    h(
      "div",
      { class: "gate__actions" },
      h("button", {
        class: "button button--primary",
        text: "Try again",
        attrs: { type: "button", "data-focus-key": "retry" },
        on: { click: () => void actions.retry() },
      }),
      h("button", {
        class: "button button--danger",
        text: "Remove local data",
        attrs: { type: "button", "data-focus-key": "reset" },
        on: { click: () => confirmReset(actions, "Remove Courier's local data?") },
      }),
    ),
  );
}

/** The gate view for a state, or `null` when chats should be shown. */
export function gateView(state: SessionState, actions: GateActions): HTMLElement | null {
  switch (state.state) {
    case "starting":
      return starting();
    case "needs_storage":
      return needsStorage(actions);
    case "locked":
      return locked(state, actions);
    case "key_unavailable":
      return keyUnavailable(state, actions);
    case "pairing":
      return pairing(state, actions);
    case "connecting":
      return connecting(state);
    case "banned":
      return banned(state);
    case "outdated":
      return outdated();
    case "failed":
      return failed(state, actions);
    case "online":
    case "offline":
      return null;
  }
}
