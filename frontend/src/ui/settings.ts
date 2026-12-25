import type { AppInfo, AudioDevice, AudioDevices, ColorScheme, MediaCache, SessionState, Settings, SettingsPatch, UpdateInfo } from "../ipc/generated";
import { formatSize } from "./media";
import { h, icon, icons } from "./dom";
import { appIcon } from "./logo";
import { updateRow, type UpdateActions } from "./update";

export interface SettingsProps {
  settings: Settings;
  info: AppInfo | null;
  session: SessionState | null;
  onChange(patch: SettingsPatch): void;
  onBack(): void;
  onUnlink(): void;
  onAbout(): void;
  update: UpdateInfo | null;
  updateActions: UpdateActions;
  cache: MediaCache | null;
  onClearCache(): void;
  devices: AudioDevices | null;
  onSelectAudio(input?: string, output?: string): void;
}

function deviceSelect(label: string, id: string, list: AudioDevice[], current: string | undefined, onPick: (v: string) => void): HTMLElement {
  const select = h(
    "select",
    { class: "input", attrs: { id, "data-focus-key": id } },
    h("option", { text: "System default", attrs: { value: "" } }),
    ...list.map((d) => h("option", { text: d.name, attrs: { value: d.id } })),
  );
  select.value = current ?? "";
  select.addEventListener("change", () => onPick(select.value));
  return h("div", { class: "row" }, h("div", { class: "row__text" }, h("label", { attrs: { for: id }, text: label })), h("span", { class: "select" }, select, icon(icons.down)));
}

const STORAGE_TEXT = {
  keyring: "Saved on this computer. The encryption key is in your keyring.",
  passphrase: "Saved on this computer, encrypted with your passphrase.",
  ephemeral: "Not saved. Courier forgets this session when it quits.",
} as const;

function accountGroup(session: SessionState | null, onUnlink: () => void): HTMLElement | null {
  if (!session || !("storage" in session) || session.state === "pairing") return null;
  return h(
    "section",
    { class: "group" },
    h("h2", { text: "Account" }),
    h(
      "div",
      { class: "row" },
      h(
        "div",
        { class: "row__text" },
        h("span", { text: "This computer" }),
        h("p", { class: "muted", text: STORAGE_TEXT[session.storage] }),
      ),
    ),
    h(
      "div",
      { class: "row" },
      h(
        "div",
        { class: "row__text" },
        h("span", { text: "Unlink this computer" }),
        h("p", { class: "muted", text: "Removes Courier from your phone's linked devices and deletes its local chats." }),
      ),
      h("button", {
        class: "button button--danger",
        text: "Unlink…",
        attrs: { type: "button", "data-focus-key": "unlink" },
        on: { click: onUnlink },
      }),
    ),
  );
}

function toggle(label: string, detail: string, checked: boolean, onChange: (v: boolean) => void, disabled = false) {
  const id = `opt-${label.toLowerCase().replace(/[^a-z]+/g, "-")}`;
  const input = h("input", {
    class: "switch",
    attrs: { type: "checkbox", role: "switch", id, "aria-describedby": `${id}-detail`, "data-focus-key": id },
    on: { change: (e) => onChange((e.currentTarget as HTMLInputElement).checked) },
  });
  input.checked = checked;
  input.disabled = disabled;
  return h(
    "div",
    { class: "row" },
    h(
      "div",
      { class: "row__text" },
      h("label", { attrs: { for: id }, text: label }),
      h("p", { class: "muted", attrs: { id: `${id}-detail` }, text: detail }),
    ),
    input,
  );
}

function schemePicker(current: ColorScheme, onChange: (v: ColorScheme) => void) {
  const options: [ColorScheme, string][] = [
    ["system", "System"],
    ["light", "Light"],
    ["dark", "Dark"],
  ];
  return h(
    "div",
    { class: "row" },
    h("div", { class: "row__text" }, h("span", { attrs: { id: "scheme-label" }, text: "Appearance" })),
    h(
      "div",
      { class: "segmented", attrs: { role: "radiogroup", "aria-labelledby": "scheme-label" } },
      ...options.map(([value, label], i) =>
        h("button", {
          text: label,
          attrs: {
            type: "button",
            role: "radio",
            "aria-checked": String(value === current),
            // Radio group pattern: one tab stop (the checked item), arrows move.
            tabindex: value === current ? "0" : "-1",
            "data-focus-key": `scheme-${value}`,
          },
          on: {
            click: () => onChange(value),
            keydown: (e) => {
              const delta = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
              if (!delta) return;
              e.preventDefault();
              const next = options[(i + delta + options.length) % options.length]!;
              const group = (e.currentTarget as HTMLElement).parentElement;
              group?.querySelector<HTMLElement>(`[data-focus-key="scheme-${next[0]}"]`)?.focus();
              onChange(next[0]);
            },
          },
        }),
      ),
    ),
  );
}

function zoomStepper(zoom: number, onChange: (v: number) => void) {
  const pct = Math.round(zoom * 100);
  const step = (delta: number) => onChange(Math.min(3, Math.max(0.5, Math.round((zoom + delta) * 10) / 10)));
  return h(
    "div",
    { class: "row" },
    h(
      "div",
      { class: "row__text" },
      h("span", { text: "Text size" }),
    ),
    h(
      "div",
      { class: "stepper" },
      h("button", { text: "−", attrs: { type: "button", "aria-label": "Smaller text", title: "Smaller text (Ctrl −)", "data-focus-key": "zoom-out", ...(zoom <= 0.5 ? { disabled: "" } : {}) }, on: { click: () => step(-0.1) } }),
      h("output", { text: `${pct}%`, attrs: { "aria-live": "polite" } }),
      h("button", { text: "+", attrs: { type: "button", "aria-label": "Larger text", title: "Larger text (Ctrl +)", "data-focus-key": "zoom-in", ...(zoom >= 3 ? { disabled: "" } : {}) }, on: { click: () => step(0.1) } }),
    ),
  );
}

export function settingsView({ settings: s, info, session, onChange, onBack, onUnlink, onAbout, update, updateActions, cache, onClearCache, devices, onSelectAudio }: SettingsProps): HTMLElement {
  const backgroundDetail = s.tray_available
    ? "Closing the window keeps Courier in the tray so messages keep arriving."
    : "No tray was found on this desktop, so closing the window quits Courier.";

  return h(
    "section",
    { class: "settings", attrs: { "aria-labelledby": "settings-title" } },
    h(
      "header",
      { class: "view__header" },
      h(
        "button",
        { class: "ghost-button ghost-button--icon", attrs: { type: "button", "aria-label": "Back to chats", title: "Back to chats", "data-focus-key": "settings-back" }, on: { click: onBack } },
        icon(icons.back),
      ),
      h("h1", { attrs: { id: "settings-title" }, text: "Settings" }),
    ),
    h(
      "div",
      { class: "settings__body" },
      accountGroup(session, onUnlink),
      h(
        "section",
        { class: "group" },
        h("h2", { text: "Running" }),
        toggle("Keep running in the background", backgroundDetail, s.run_in_background && s.tray_available,
          (v) => onChange({ run_in_background: v }), !s.tray_available),
        toggle("Start when you log in", "Courier opens hidden in the tray at login.", s.start_at_login,
          (v) => onChange({ start_at_login: v })),
      ),
      h(
        "section",
        { class: "group" },
        h("h2", { text: "Display" }),
        schemePicker(s.color_scheme, (v) => onChange({ color_scheme: v })),
        zoomStepper(s.zoom, (v) => onChange({ zoom: v })),
      ),
      h(
        "section",
        { class: "group" },
        h("h2", { text: "Notifications" }),
        toggle(
          "Show message text",
          "When off, a notification only says that a message or reaction arrived, not who sent it.",
          s.message_previews,
          (v) => onChange({ message_previews: v }),
        ),
      ),
      devices &&
        h(
          "section",
          { class: "group" },
          h("h2", { text: "Calls" }),
          deviceSelect("Microphone", "mic-select", devices.inputs, devices.input, (v) => onSelectAudio(v, undefined)),
          deviceSelect("Speaker", "spk-select", devices.outputs, devices.output, (v) => onSelectAudio(undefined, v)),
        ),
      cache &&
        h(
          "section",
          { class: "group" },
          h("h2", { text: "Storage" }),
          h(
            "div",
            { class: "row" },
            h(
              "div",
              { class: "row__text" },
              h("span", { text: "Downloaded media" }),
              h("p", {
                class: "muted",
                text: `${formatSize(cache.bytes) || "0 B"} of ${formatSize(cache.limit)}. The oldest files go first when it fills up, and download again when you open them.`,
              }),
            ),
            h("button", {
              class: "button",
              text: "Clear",
              attrs: { type: "button", "data-focus-key": "clear-cache" },
              on: { click: onClearCache },
            }),
          ),
        ),
      h(
        "section",
        { class: "group" },
        h("h2", { text: "Writing" }),
        toggle("Check spelling", "Uses the languages of your system locale.", s.spell_check,
          (v) => onChange({ spell_check: v })),
      ),
      update &&
        update.phase !== "off" &&
        h(
          "section",
          { class: "group" },
          h("h2", { text: "Updates" }),
          updateRow(update, info, updateActions),
          toggle("Check for updates", "Asks GitHub for a new version when Courier starts and every few hours. Nothing is downloaded until you say so.", s.check_updates,
            (v) => onChange({ check_updates: v })),
        ),
      h(
        "section",
        { class: "group" },
        h("h2", { text: "About" }),
        h(
          "button",
          { class: "row row--link", attrs: { type: "button", "data-focus-key": "open-about" }, on: { click: onAbout } },
          appIcon("row__icon"),
          h(
            "span",
            { class: "row__text" },
            h("span", { text: "Courier" }),
            h("span", { class: "muted", text: info ? `Version ${info.version}` : "Unofficial WhatsApp client" }),
          ),
          icon(["M8 5.5L12.5 10L8 14.5"]),
        ),
      ),
    ),
  );
}
