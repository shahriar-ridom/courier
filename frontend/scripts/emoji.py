#!/usr/bin/env python3
"""Write src/ui/emoji-data.ts from the emoji list GTK 4 ships.

GTK's list is made from Emojibase (MIT) and Unicode CLDR. Run this again
after a GTK update to pick up new emoji:  python3 scripts/emoji.py
"""
import collections
import json
import pathlib

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk  # noqa: E402,F401  (Gtk loads the resource)

GROUPS = {0: "Smileys", 1: "People", 3: "Animals and nature", 4: "Food and drink", 5: "Travel and places",
          6: "Activities", 7: "Objects", 8: "Symbols", 9: "Flags"}
TONE = 0x1F3FB
# Without a skin tone these need U+FE0F to show in colour.
TEXT_FIRST = {0x261D, 0x26F9, 0x270C, 0x270D, 0x1F3CB, 0x1F3CC, 0x1F574, 0x1F575, 0x1F590}

data = Gio.resources_lookup_data("/org/gtk/libgtk/emoji/en.data", 0)
rows = GLib.Variant.new_from_bytes(GLib.VariantType.new("a(aussasasu)"), data, True).unpack()

groups = collections.defaultdict(list)
for codes, name, _, words, _, group in rows:
    if group not in GROUPS:
        continue
    out = ""
    for i, code in enumerate(codes):
        if code in (0, TONE):
            out += "^" if codes[i - 1] in TEXT_FIRST else "~"
        else:
            out += chr(code)
    known = set(name.lower().replace(":", "").split())
    extra = [w for w in words if w.lower() not in known]
    groups[group].append(f"{out}\t{name}\t{' '.join(extra)}")

lines = ["// Made by scripts/emoji.py. Do not edit.",
         "// One emoji a line: characters, name, more search words, split by tabs.",
         "// A skin tone goes where ~ or ^ is; without one, ^ becomes U+FE0F.",
         "",
         "export const EMOJI: [group: string, rows: string][] = ["]
for key, label in GROUPS.items():
    lines.append(f"  [{json.dumps(label)}, {json.dumps(chr(10).join(groups[key]), ensure_ascii=False)}],")
lines += ["];", ""]
path = pathlib.Path(__file__).parent.parent / "src/ui/emoji-data.ts"
path.write_text("\n".join(lines), encoding="utf-8")
print(sum(map(len, groups.values())), "emoji,", path.stat().st_size // 1024, "KB")
