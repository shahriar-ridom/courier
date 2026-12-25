<p align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.courier.Courier.svg" width="112" alt="">
</p>

<h1 align="center">Courier</h1>

<p align="center">An unofficial WhatsApp client for the Linux desktop.</p>

Courier puts your WhatsApp chats and calls in a native GTK window. It does not
load WhatsApp Web: a Rust core speaks the protocol through
[whatsapp-rust](https://github.com/jlucaso1/whatsapp-rust), and WebKitGTK draws
Courier's own interface.

> [!WARNING]
> Courier is not made, approved or supported by WhatsApp or Meta. Unofficial
> clients go against WhatsApp's terms of service, and an account that uses one
> can be blocked. Don't use it with an account you can't afford to lose.

**Contents:** [Features](#features) · [Install](#install) ·
[First start](#first-start) · [Updates](#updates) ·
[Privacy and security](#privacy-and-security) · [Shortcuts](#shortcuts) ·
[Troubleshooting](#troubleshooting) · [Build from source](#build-from-source) ·
[Publishing a release](#publishing-a-release) · [Limits](#limits)

## Features

**Chats**
- Send, reply, react, edit, delete and forward
- Search all messages; pin, archive and mute chats
- Typing indicators, read receipts, emoji picker

**Media**
- Pictures, videos, documents and voice notes; stickers are shown
- Paste from the clipboard, or drop files on the window

**Calls**
- One-to-one voice and video calls, with echo cancellation
- Screen sharing through the desktop's own picker
- Call history, and a choice of microphone and speaker

**Desktop**
- Notifications with a reply field where the desktop supports it
- Tray icon, unread badge, start at login
- Follows the system's light or dark style and accent colour

## Install

Download the file for your system from the [Releases page](https://github.com/shahriar-ridom/courier/releases). All
builds are for 64-bit Intel and AMD computers (x86_64).

| System | File |
| --- | --- |
| Debian 13+, Ubuntu 25.04+ and relatives | `courier_VERSION_amd64.deb` |
| Fedora 42+, openSUSE Tumbleweed | `courier-VERSION-1.x86_64.rpm` |
| Arch, CachyOS, EndeavourOS, Manjaro | `courier-VERSION-1-x86_64.pkg.tar.zst` |
| Ubuntu 24.04, Mint 22 and anything else | `Courier-VERSION-x86_64.AppImage` |
| Any system with the libraries below | `courier-VERSION-linux-x86_64.tar.gz` |

Replace `VERSION` with the number you downloaded.

**Debian and Ubuntu**

```bash
sudo apt install ./courier_VERSION_amd64.deb
```

**Fedora**

```bash
sudo dnf install ./courier-VERSION-1.x86_64.rpm
```

**openSUSE Tumbleweed**

```bash
sudo zypper install --allow-unsigned-rpm ./courier-VERSION-1.x86_64.rpm
```

**Arch**

```bash
sudo pacman -U ./courier-VERSION-1-x86_64.pkg.tar.zst
```

**AppImage**

```bash
chmod +x Courier-VERSION-x86_64.AppImage && ./Courier-VERSION-x86_64.AppImage
```

Keep it in a folder you can write to, so that it can update itself. On Ubuntu,
read [AppImage and AppArmor](#appimage-and-apparmor) first.

**Plain archive**

Unpack it where it should stay, then run `install.sh` from inside to add
Courier to the app menu (`install.sh --remove` takes it out again). It needs
GTK 4.14, libadwaita 1.6, WebKitGTK 6.0 (2.48), GStreamer 1.0 with the base and
good plugins, Opus and glibc 2.39, or newer.

**To check a download**, put `SHA256SUMS` from the same release beside it:

```bash
sha256sum --ignore-missing -c SHA256SUMS
```

### For calls

Voice and video need a few GStreamer plugins that some systems leave out. The
AppImage has them built in.

| System | Command |
| --- | --- |
| Debian, Ubuntu | `sudo apt install gstreamer1.0-plugins-{bad,ugly} gstreamer1.0-{libav,pipewire}` |
| Fedora | `sudo dnf install gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 pipewire-gstreamer` |
| Arch | `sudo pacman -S gst-plugins-{bad,ugly} gst-libav gst-plugin-pipewire` |

Screen sharing also needs an xdg-desktop-portal backend with ScreenCast. GNOME,
KDE Plasma and most Wayland compositors have one.

## First start

1. Open Courier. On your phone, open WhatsApp and go to **Settings › Linked
   devices › Link a device**.
2. Scan the code, or choose to link with your phone number instead.
3. Leave Courier open until your chats have arrived. Closing it during the
   first sync can leave the link half finished.

Courier keeps its encryption key in the system keyring (GNOME Keyring, KWallet
or another Secret Service). Without one, it asks you to choose a passphrase or
a session that is forgotten when Courier quits.

## Updates

Courier asks GitHub for a newer release shortly after it starts and every six
hours. When there is one, a prompt appears in the window, and a notification if
the window is in the background. Nothing is downloaded until you press
**Update**. Then Courier:

1. downloads the file that matches how it was installed,
2. compares it with the release's `SHA256SUMS`,
3. installs it, and
4. offers to restart.

| Installed from | What Update does |
| --- | --- |
| `.deb`, `.rpm`, Arch package | Runs `apt-get`, `dnf`, `zypper` or `pacman`. The desktop asks for your password. |
| AppImage, plain archive | Replaces the program where it is. No password. |
| Anything else, or an image-based system such as Silverblue | Opens the download page. |

**Settings › Updates** has a button to check now and a switch to turn the
automatic check off. A copy built from source does not check for updates.

## Privacy and security

- Chats and account keys are stored in encrypted databases (SQLCipher).
  Downloaded media and profile photos are ordinary files that only your user
  can read.
- There are no analytics and no servers of Courier's own. It talks to WhatsApp,
  and to GitHub for updates.
- The interface runs in WebKit's sandbox, and its page may not open network
  connections.
- Logs leave out message text, keys and phone numbers.

[SECURITY.md](SECURITY.md) has the threat model, including what the updater
does and does not protect against.

| Folder | Contents |
| --- | --- |
| `~/.config/courier` | Settings |
| `~/.local/share/courier` | Encrypted chats and keys |
| `~/.cache/courier` | Downloaded media |

To remove everything, use **Settings › Unlink this computer** first, uninstall
Courier, then delete these folders.

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl` `N` | New chat |
| `Ctrl` `K` or `Ctrl` `F` | Search |
| `Esc` | Close the chat |
| `Ctrl` `,` | Settings |
| `Ctrl` `+` / `-` / `0` | Text size |
| `F11` | Full screen |
| `Ctrl` `W` | Close the window (with a tray, Courier keeps running) |
| `Ctrl` `Q` | Quit |

`courier --background` starts hidden in the tray.

## Troubleshooting

**No tray icon.** GNOME needs the
[AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/).
Without a tray, closing the window quits Courier.

**A call has no sound or no picture.** Install the plugins under
[For calls](#for-calls).

**The update fails without asking for a password.** Your session has no polkit
agent, which is common with plain window managers. Start one, such as
`polkit-gnome` or `hyprpolkitagent`, or install the package by hand.

**See what went wrong.** Start Courier from a terminal with more logging:

```bash
COURIER_LOG=courier=debug,courier_core=debug courier
```

### AppImage and AppArmor

Ubuntu 23.10 and newer stop ordinary programs from creating a sandbox. WebKit
needs one, so there the AppImage explains this and doesn't start. The steps
below give the permission to `bwrap`, the sandbox helper that WebKit uses. The
cost: any program can then create a sandbox through `bwrap`, which is what
Ubuntu restricts.

```bash
sudo apt install bubblewrap
```

```bash
printf 'abi <abi/4.0>,\ninclude <tunables/global>\nprofile bwrap /usr/bin/bwrap flags=(unconfined) {\n  userns,\n}\n' | sudo tee /etc/apparmor.d/bwrap
```

```bash
sudo apparmor_parser -r /etc/apparmor.d/bwrap
```

If the AppImage reports that FUSE is missing, start it with
`APPIMAGE_EXTRACT_AND_RUN=1` in front.

## Build from source

You need Rust 1.95, Node.js 20.19 (or 22.12) and the development files for GTK
4.14, libadwaita 1.6, WebKitGTK 6.0 (2.48) and GStreamer, or newer.

| System | Command |
| --- | --- |
| Arch | `sudo pacman -S rust nodejs npm gtk4 libadwaita webkitgtk-6.0 gst-plugins-base openssl opus` |
| Debian, Ubuntu | `sudo apt install build-essential cmake clang nodejs npm libgtk-4-dev libadwaita-1-dev libwebkitgtk-6.0-dev libgstreamer-plugins-base1.0-dev libssl-dev` and Rust from [rustup.rs](https://rustup.rs) |

```bash
npm --prefix frontend ci
```

```bash
npm --prefix frontend run build
```

```bash
cargo build --release -p courier
```

```bash
data/install.sh
```

The last step adds the build to your app menu. [DEVELOPMENT.md](DEVELOPMENT.md)
covers debugging, tests and building the packages,
[ARCHITECTURE.md](ARCHITECTURE.md) how the parts fit together, and
[ROADMAP.md](ROADMAP.md) what is done and what is next.

## Publishing a release

1. Push your changes.
2. On GitHub, create a release with a new tag such as `v0.2.0`, and publish it.

The [release workflow](.github/workflows/release.yml) does the rest. It builds
all five files with the version from the tag, installs each in a clean
container, and attaches them. If one of them doesn't install, none are
attached. Installed copies see the update once everything is there.

- The repository must be public, or Courier can't see its releases.
- Leave GitHub's "immutable releases" setting off: the files are added after
  publishing.
- A release marked as a pre-release gets files but isn't offered as an update.
- To build again for the same tag, run the workflow by hand from the Actions
  tab.

## Limits

- No group calls, status updates or channels.
- When Courier turns on the video in a call, the phone doesn't show it. Video
  that the phone turns on works both ways.
- Packages are for x86_64 only.

## Licence

[MIT](LICENSE). WhatsApp is a trademark of its owner. The AppImage also
contains GTK, WebKitGTK, GStreamer, FFmpeg and other libraries under their own
licences, listed inside it in `usr/share/doc`.
