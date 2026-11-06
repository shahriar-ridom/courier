import type { AppInfo, AudioDevice, AudioDevices, ColorScheme, MediaCache, SessionState, Settings, SettingsPatch } from "../ipc/generated";
import { formatSize } from "./media";
import { h, icon, icons } from "./dom";

export interface SettingsProps {
  settings: Settings;
  info: AppInfo | null;
  session: SessionState | null;
  onChange(patch: SettingsPatch): void;
  onBack(): void;
  onUnlink(): void;
  cache: MediaCache | null;
  onClearCache(): void;
  devices: AudioDevices | null;
  onSelectAudio(input?: string, output?: string): void;
}

function deviceSelect(label: string, id: string, list: AudioDevice[], current: string | undefined, onPick: (v: string) => void): HTMLElement {
  const select = h(
    "select",
    { class: "input select", attrs: { id, "data-focus-key": id } },
    h("option", { text: "System default", attrs: { value: "" } }),
    ...list.map((d) => h("option", { text: d.name, attrs: { value: d.id } })),
  );
  select.value = current ?? "";
  select.addEventListener("change", () => onPick(select.value));
  return h("div", { class: "row" }, h("div", { class: "row__text" }, h("label", { attrs: { for: id }, text: label })), select);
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
        text: "Unlink",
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
          class: "segmented__item",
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
      h("p", { class: "muted", text: "Ctrl + and Ctrl − also change it." }),
    ),
    h(
      "div",
      { class: "stepper" },
      h("button", { text: "−", attrs: { type: "button", "aria-label": "Smaller text", "data-focus-key": "zoom-out" }, on: { click: () => step(-0.1) } }),
      h("output", { text: `${pct}%`, attrs: { "aria-live": "polite" } }),
      h("button", { text: "+", attrs: { type: "button", "aria-label": "Larger text", "data-focus-key": "zoom-in" }, on: { click: () => step(0.1) } }),
    ),
  );
}

export function settingsView({ settings: s, info, session, onChange, onBack, onUnlink, cache, onClearCache, devices, onSelectAudio }: SettingsProps): HTMLElement {
  const backgroundDetail = s.tray_available
    ? "Closing the window keeps Courier in the tray so messages keep arriving."
    : "No tray was found on this desktop, so closing the window quits Courier.";

  return h(
    "section",
    { class: "settings", attrs: { "aria-labelledby": "settings-title" } },
    h(
      "header",
      { class: "settings__header" },
      h(
        "button",
        { class: "ghost-button", attrs: { type: "button", "aria-label": "Back to chats", "data-focus-key": "settings-back" }, on: { click: onBack } },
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
          "Off: notifications only say that a message arrived, without the sender or text.",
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
                text: `${formatSize(cache.bytes) || "0 B"} of ${formatSize(cache.limit)}. The oldest files are removed when it fills up; they download again when you open them.`,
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
      info &&
        h(
          "section",
          { class: "group group--quiet" },
          h("h2", { text: "About" }),
          h(
            "dl",
            { class: "facts" },
            ...(
              [
                ["Courier", info.version],
                ["GTK", info.gtk],
                ["Libadwaita", info.adwaita],
                ["WebKitGTK", info.webkit],
                ["IPC protocol", `v${info.protocol}`],
              ] as const
            ).flatMap(([k, v]) => [h("dt", { text: k }), h("dd", { text: v })]),
          ),
          h("p", { class: "muted", text: "Unofficial client. Not affiliated with WhatsApp or Meta." }),
        ),
    ),
  );
}
