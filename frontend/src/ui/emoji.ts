// The emoji picker: for the composer and for reactions. A popover with search,
// recently used, categories and a skin tone. Arrows move through the grid.

import { h, icon, icons } from "./dom";
import { EMOJI } from "./emoji-data";
import { openPopover } from "./menu";

interface Emoji {
  /** Characters, with a mark where a skin tone goes. */
  raw: string;
  name: string;
  words: string[];
}

const COLUMNS = 8;
/** Matches --cell in chat.css. */
const CELL = 38;
const RECENT_MAX = COLUMNS * 3;
const TONES = ["", "\u{1f3fb}", "\u{1f3fc}", "\u{1f3fd}", "\u{1f3fe}", "\u{1f3ff}"];
const TONE_NAMES = ["No skin tone", "Light", "Medium-light", "Medium", "Medium-dark", "Dark"];

const TAB_ICONS: Record<string, string[]> = {
  Recent: ["M10 3.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13z", "M10 6.5V10l2.5 1.5"],
  Smileys: ["M10 3.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13z", "M7.2 11.8a3.5 3.5 0 0 0 5.6 0", "M7.5 8h0", "M12.5 8h0"],
  People: ["M10 3.5a3 3 0 1 0 0 6a3 3 0 0 0 0-6z", "M4.5 16.5a5.5 5.5 0 0 1 11 0"],
  "Animals and nature": ["M4 16c0-7 4-11.5 12-12c.5 8-3.5 12-9.5 12", "M4 16.5c2-4 4.5-6 7.5-7.5"],
  "Food and drink": ["M4.5 7h9v5a4 4 0 0 1-4 4h-1a4 4 0 0 1-4-4z", "M13.5 8.5h1a2 2 0 0 1 0 4h-1", "M7.5 4.5v-1M10.5 4.5v-1"],
  "Travel and places": ["M4 12.5v-2l1.5-4.5h9l1.5 4.5v4h-2v-2h-8v2h-2z", "M6.5 10.3h0", "M13.5 10.3h0"],
  Activities: ["M10 3.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 0 0 0-13z", "M10 3.5v13M3.5 10h13", "M5.5 5.5a6.5 6.5 0 0 1 0 9M14.5 5.5a6.5 6.5 0 0 0 0 9"],
  Objects: ["M7.5 13.5a5 5 0 1 1 5 0v1.5h-5z", "M8.5 17h3"],
  Symbols: ["M10 16S3.5 12.3 3.5 7.8A3.3 3.3 0 0 1 10 6.5a3.3 3.3 0 0 1 6.5 1.3C16.5 12.3 10 16 10 16z"],
  Flags: ["M5 17V3.5", "M5 4.5c3.5-2 6 2 10 0v7c-4 2-6.5-2-10 0"],
};

let groups: [string, Emoji[]][] | null = null;

function all(): [string, Emoji[]][] {
  groups ??= EMOJI.map(([label, rows]) => [
    label,
    rows.split("\n").map((row) => {
      const [raw = "", name = "", more = ""] = row.split("\t");
      return { raw, name, words: `${name} ${more}`.toLowerCase().split(/[\s:]+/) };
    }),
  ]);
  return groups;
}

// Kept in the web view's own storage: a convenience, and nothing depends on it.
function recall<T>(key: string, fallback: T): T {
  try {
    return (JSON.parse(localStorage.getItem(key) ?? "null") as T) ?? fallback;
  } catch {
    return fallback;
  }
}

function keep(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Storage may be off; the picker then forgets between uses.
  }
}

const savedTone = (): number => {
  const t = recall<unknown>("emoji.tone", 0);
  return typeof t === "number" && TONES[t] !== undefined ? t : 0;
};

const savedRecent = (): string[] => {
  const r = recall<unknown>("emoji.recent", []);
  return Array.isArray(r) ? r.filter((x): x is string => typeof x === "string").slice(0, RECENT_MAX) : [];
};

const spell = (raw: string, tone: number): string => raw.replace(/~/g, TONES[tone]!).replace(/\^/g, TONES[tone] || "\ufe0f");

let names: Map<string, string> | null = null;

function nameOf(char: string): string {
  if (!names) {
    names = new Map();
    for (const [, list] of all()) for (const e of list) for (let t = 0; t < TONES.length; t++) names.set(spell(e.raw, t), e.name);
  }
  return names.get(char) ?? "emoji";
}

/** Every word typed must begin a word of the emoji; names count before keywords. */
function search(query: string): Emoji[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hits: { e: Emoji; rank: number }[] = [];
  for (const [, list] of all()) {
    for (const e of list) {
      if (!terms.every((t) => e.words.some((w) => w.startsWith(t)))) continue;
      const name = e.name.toLowerCase();
      hits.push({ e, rank: name === query ? 0 : name.startsWith(terms[0]!) ? 1 : terms.every((t) => name.includes(t)) ? 2 : 3 });
    }
  }
  return hits.sort((a, b) => a.rank - b.rank).map((x) => x.e);
}

export interface EmojiPickerOptions {
  onPick(emoji: string): void;
  /** Stay open for more than one (the composer). */
  stay?: boolean;
  /** Marked as chosen (this account's reaction). */
  chosen?: string | undefined;
  at?: { x: number; y: number } | undefined;
  /** Takes the focus when the picker closes; the anchor otherwise. */
  restore?: HTMLElement;
}

export function openEmojiPicker(anchor: HTMLElement, options: EmojiPickerOptions): void {
  let tone = savedTone();
  const field = h("input", {
    class: "input emoji__search",
    attrs: { type: "search", placeholder: "Search emoji", "aria-label": "Search emoji", autocomplete: "off", spellcheck: "false" },
  });
  const tabs = h("div", { class: "emoji__tabs", attrs: { role: "group", "aria-label": "Categories" } });
  const list = h("div", { class: "emoji__list" });
  const name = h("span", { class: "emoji__name", attrs: { "aria-hidden": "true" } });
  const tones = h("div", { class: "emoji__tones", attrs: { role: "radiogroup", "aria-label": "Skin tone" } });
  const el = h(
    "div",
    { class: "menu emoji", attrs: { role: "dialog", "aria-label": "Emoji" } },
    h("div", { class: "emoji__field" }, icon(icons.search), field),
    tabs,
    list,
    h("div", { class: "emoji__foot" }, name, tones),
  );

  const cells = (): HTMLElement[] => [...list.querySelectorAll<HTMLElement>(".emoji__cell")];

  const section = (label: string, items: { char: string; name: string }[]): HTMLElement => {
    const grid = h(
      "div",
      { class: "emoji__grid" },
      ...items.map((e) =>
        h("button", {
          class: `emoji__cell${e.char === options.chosen ? " emoji__cell--on" : ""}`,
          text: e.char,
          attrs: { type: "button", tabindex: "-1", "aria-label": e.name },
        }),
      ),
    );
    // Off-screen sections are skipped when drawing; their size is known.
    grid.style.setProperty("contain-intrinsic-size", `auto ${Math.ceil(items.length / COLUMNS) * CELL}px`);
    return h("section", { class: "emoji__section", attrs: { "aria-label": label } }, h("h3", { class: "emoji__title", text: label }), grid);
  };

  const draw = (): void => {
    const query = field.value.trim();
    const shown = (e: Emoji): { char: string; name: string } => ({ char: spell(e.raw, tone), name: e.name });
    tabs.hidden = query !== "";
    if (query) {
      const hits = search(query).map(shown);
      list.replaceChildren(
        hits.length ? section("Results", hits) : h("p", { class: "muted emoji__none", text: "No emoji matches. Try another word, like “happy” or “food”." }),
      );
    } else {
      const recent = savedRecent().map((char) => ({ char, name: nameOf(char) }));
      list.replaceChildren(...(recent.length ? [section("Recent", recent)] : []), ...all().map(([label, g]) => section(label, g.map(shown))));
      tabs.replaceChildren(
        ...[...list.children].map((s) => {
          const label = s.getAttribute("aria-label")!;
          return h(
            "button",
            {
              class: "emoji__tab",
              attrs: { type: "button", tabindex: "-1", "aria-label": label, title: label },
              on: { click: () => list.scrollTo({ top: (s as HTMLElement).offsetTop }) },
            },
            icon(TAB_ICONS[label] ?? TAB_ICONS.Smileys!),
          );
        }),
      );
    }
    list.scrollTop = 0;
    const first = cells()[0];
    if (first) first.tabIndex = 0;
    mark();
  };

  const mark = (): void => {
    const sections = [...list.children] as HTMLElement[];
    const top = list.scrollTop + 8;
    const atEnd = list.scrollTop + list.clientHeight >= list.scrollHeight - 2;
    let at = 0;
    sections.forEach((s, i) => {
      if (s.offsetTop <= top) at = i;
    });
    if (atEnd && list.scrollTop > 0) at = sections.length - 1;
    [...tabs.children].forEach((t, i) => {
      t.toggleAttribute("aria-current", false);
      if (i === at) t.setAttribute("aria-current", "true");
      (t as HTMLElement).tabIndex = i === at ? 0 : -1;
    });
  };

  // One tone shows; pressing it opens the other five.
  const drawTones = (open: boolean, focus = false): void => {
    tones.replaceChildren(
      ...TONES.map((t, i) => ({ t, i }))
        .filter(({ i }) => open || i === tone)
        .map(({ t, i }) =>
          h("button", {
            class: "emoji__tone",
            text: `\u{270b}${t}`,
            attrs: { type: "button", role: "radio", "aria-checked": String(i === tone), tabindex: i === tone ? "0" : "-1", "aria-label": TONE_NAMES[i]!, title: open ? TONE_NAMES[i]! : "Skin tone" },
            on: {
              click: () => {
                if (!open) return drawTones(true, true);
                const changed = i !== tone;
                tone = i;
                keep("emoji.tone", i);
                drawTones(false, true);
                if (!changed) return;
                const top = list.scrollTop;
                draw();
                list.scrollTop = top;
              },
            },
          }),
        ),
    );
    tones.classList.toggle("emoji__tones--open", open);
    if (focus) tones.querySelector<HTMLElement>('[aria-checked="true"]')?.focus();
  };

  const close = openPopover(el, anchor, options.at, options.restore);

  const pick = (cell: HTMLElement): void => {
    const emoji = cell.textContent ?? "";
    keep("emoji.recent", [emoji, ...savedRecent().filter((r) => r !== emoji)].slice(0, RECENT_MAX));
    if (!options.stay) close();
    options.onPick(emoji);
  };

  const cellOf = (e: Event): HTMLElement | null => (e.target as HTMLElement).closest<HTMLElement>(".emoji__cell");
  // The field keeps the focus while the mouse picks, so typing goes on.
  list.addEventListener("pointerdown", (e) => e.preventDefault());
  list.addEventListener("mousedown", (e) => e.preventDefault());
  list.addEventListener("click", (e) => {
    const cell = cellOf(e);
    if (cell) pick(cell);
  });
  const show = (e: Event): void => {
    const cell = cellOf(e);
    if (cell) name.textContent = cell.getAttribute("aria-label");
  };
  list.addEventListener("pointerover", show);
  list.addEventListener("focusin", show);
  list.addEventListener("scroll", mark, { passive: true });
  field.addEventListener("input", draw);

  const focusCell = (cell: HTMLElement | undefined): void => {
    if (!cell) return;
    for (const c of list.querySelectorAll<HTMLElement>('.emoji__cell[tabindex="0"]')) c.tabIndex = -1;
    cell.tabIndex = 0;
    cell.focus({ preventScroll: true });
    cell.scrollIntoView({ block: "nearest" });
  };

  /** The cell above or below, across sections whose last row may be short. */
  const vertical = (cell: HTMLElement, by: 1 | -1): HTMLElement | undefined => {
    const row = [...cell.parentElement!.children] as HTMLElement[];
    const i = row.indexOf(cell);
    const column = i % COLUMNS;
    const same = row[i + by * COLUMNS];
    if (same) return same;
    if (by > 0 && Math.floor(i / COLUMNS) < Math.floor((row.length - 1) / COLUMNS)) return row[row.length - 1];
    const next = by > 0 ? cell.closest("section")!.nextElementSibling : cell.closest("section")!.previousElementSibling;
    if (!next) return undefined;
    const other = [...next.querySelectorAll<HTMLElement>(".emoji__cell")];
    const start = by > 0 ? 0 : Math.floor((other.length - 1) / COLUMNS) * COLUMNS;
    return other[Math.min(start + column, other.length - 1)];
  };

  el.addEventListener("keydown", (e) => {
    const target = e.target as HTMLElement;
    const stop = (): void => {
      e.preventDefault();
      e.stopPropagation();
    };
    if (e.key === "Escape") {
      stop();
      close();
      return;
    }
    if (e.key === "Tab") {
      // Around within the picker: field, category, grid, skin tone.
      stop();
      const stops = [field, tabs.hidden ? null : tabs.querySelector<HTMLElement>('[tabindex="0"]'), list.querySelector<HTMLElement>('[tabindex="0"]'), tones.querySelector<HTMLElement>('[tabindex="0"]')].filter((s) => s !== null);
      const i = stops.indexOf(target);
      stops[(i + (e.shiftKey ? -1 : 1) + stops.length) % stops.length]?.focus();
      return;
    }
    if (target === field) {
      if (e.key === "ArrowDown") {
        stop();
        focusCell(list.querySelector<HTMLElement>('[tabindex="0"]') ?? undefined);
      } else if (e.key === "Enter" && !e.isComposing) {
        stop();
        const first = field.value.trim() ? cells()[0] : undefined;
        if (first) pick(first);
      }
      return;
    }
    if (target.classList.contains("emoji__cell")) {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (step) {
        stop();
        const every = cells();
        focusCell(every[every.indexOf(target) + step]);
      } else if (e.key === "ArrowDown") {
        stop();
        focusCell(vertical(target, 1));
      } else if (e.key === "ArrowUp") {
        stop();
        const up = vertical(target, -1);
        if (up) focusCell(up);
        else field.focus();
      }
      return;
    }
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (step && (target.parentElement === tabs || target.parentElement === tones)) {
      stop();
      (target.parentElement.children[[...target.parentElement.children].indexOf(target) + step] as HTMLElement | undefined)?.focus();
    }
  });

  drawTones(false);
  draw();
  field.focus({ preventScroll: true });
}
