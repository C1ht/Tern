<div align="center">

<img src="assets/tern.svg" width="120" alt="Tern logo">

# Tern

**A fast, private SSH and SFTP client for Linux.**

Save your servers once, connect with a click, and keep every credential encrypted on your own machine.

[![Release](https://img.shields.io/github/v/release/C1ht/Tern?style=flat-square&color=5aa5ff)](https://github.com/C1ht/Tern/releases/latest)
[![License](https://img.shields.io/github/license/C1ht/Tern?style=flat-square&color=5aa5ff)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2024-5aa5ff?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/platform-Linux-5aa5ff?style=flat-square&logo=linux&logoColor=white)](#installation)

[Installation](#installation) •
[Features](#features) •
[Keyboard](#keyboard) •
[Security](#security-and-privacy) •
[Building](#building-from-source) •
[Roadmap](#roadmap)

</div>

<!-- Add a screenshot here: ![Tern](assets/screenshot.png) -->

## About

Tern is a native desktop app, written in Rust with [GPUI](https://www.gpui.rs), the
GPU-accelerated UI framework behind the Zed editor. It has no Electron, no web views
and no account. Your hosts, keys and passwords live in one encrypted file on your
computer, and the only thing Tern ever sends over the network is your SSH connection.

It's built for people who look after a handful (or a few hundred) servers and want:

- **One place for every server**, with groups, search and each server's own OS logo.
- **A proper file manager**, not an afterthought: drag and drop, conflict handling,
  a transfer queue and a built-in editor.
- **Sessions that survive** sleep, Wi-Fi changes and flaky networks.
- **Nothing in the cloud.**

## Features

### Hosts

- A vault of hosts with groups, filtering, and a card or list view.
- Each host shows its operating system's logo (Ubuntu, Debian, Arch, Fedora, Proxmox,
  FreeBSD, macOS, Windows and more), detected automatically on connect.
- Right-click a host to connect, browse its files, edit, duplicate, copy its address
  or delete it.

### Quick Connect

- Press <kbd>Ctrl</kbd> <kbd>K</kbd> anywhere to jump to a host, run a snippet, or
  connect to an address you type (`deploy@10.0.0.5:2222`, even `ssh -p 2222 ops@bastion`)
  without saving it first. <kbd>Tab</kbd> browses the host's files instead.

### Terminal

- Tabbed sessions with a GPU-rendered terminal: xterm-256color, truecolor, mouse
  reporting, bracketed paste, scrollback and selection.
- **Stays connected.** Keepalives every 15 seconds, a connection check as soon as the
  computer wakes up, and automatic reconnection with backoff when the network drops.
- Clear connection screens: a live log while connecting, and plain-language advice
  when something fails.
- **Find** in the scrollback with <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>F</kbd>, with
  match case and regular expressions.
- Right-click menus on the terminal (copy, paste, find, run snippet, clear scrollback,
  save output, reconnect) and on tabs (rename, duplicate, edit host, close others).

### Snippets

- Save commands you run often and run them in any terminal from Quick Connect or the
  terminal's right-click menu.
- Placeholders like `<service>` ask for a value each time, with a default you choose.
- Limit a snippet to one group of hosts, or have it typed out and wait for Enter.

### Port forwarding

- **Local**, **remote** and **dynamic** (SOCKS5) forwards through any saved host.
- Each forward has its own connection, so it keeps running when terminal tabs close,
  and it reconnects by itself after a network drop or sleep.
- Start forwards when Tern unlocks, or flip them on and off from the list. A diagram
  shows exactly where each one goes.

### SFTP

- **Two ways to open it.** As a panel next to a terminal, over the same connection.
  Or from the SFTP page, which shows your computer and the server side by side with
  no terminal.
- Drag files across, double-click them, or drop them in from your file manager.
- When a file already exists, choose **Replace**, **Keep Both** or **Skip**, for one
  file or all of them. A replaced file is only swapped out once the new copy is
  complete, and it keeps its permissions.
- A transfer queue with speed, time left, pause, cancel and retry.
- **Get Info** shows the owner and group and lets you change permissions.
- **Edit remote files in place** with the built-in editor: line numbers, changed-line
  markers, undo, and <kbd>Ctrl</kbd> <kbd>S</kbd> to save back to the server.
- Rename, duplicate, move, delete, copy a path or a ready-made `scp` command, or open
  a terminal in the current folder.

### Keychain

- Generate ED25519, ECDSA (P-256/384/521) and RSA (2048/3072/4096) keys.
- Import existing keys (OpenSSH, PEM and PKCS#8, with passphrases). Tern spots keys in
  `~/.ssh` that you haven't imported yet.
- Install a public key on any saved host in one click.
- **Saved logins**: a user name plus password or key, shared by many hosts and edited
  in one place.
- Sign in with ssh-agent, key files, passwords or keyboard-interactive (for one-time
  codes).

### Looks

- Dark and light themes, or follow your desktop's setting.
- Inter and JetBrains Mono built in, so it looks the same on every distro.

## Installation

### Arch Linux

On Arch, CachyOS, EndeavourOS and Manjaro, build a package that pacman tracks:

```sh
git clone https://github.com/C1ht/Tern && cd Tern/packaging/aur/tern-ssh-bin
makepkg -si    # the latest release; use ../tern-ssh-git to build the newest commit
```

`pacman -R tern-ssh-bin` removes it again.

### Other distros

Download a package from the **[latest release](https://github.com/C1ht/Tern/releases/latest)**.
All builds are for x86_64.

| Distro | Install with |
| --- | --- |
| Arch, CachyOS, EndeavourOS, Manjaro | `sudo pacman -U ./tern-0.1.0-1-x86_64.pkg.tar.zst` |
| Debian, Ubuntu, Linux Mint, Pop!_OS | `sudo apt install ./tern_0.1.0-1_amd64.deb` |
| Fedora, RHEL, Rocky, AlmaLinux | `sudo dnf install ./tern-0.1.0-1.x86_64.rpm` |
| openSUSE | `sudo zypper install --allow-unsigned-rpm ./tern-0.1.0-1.x86_64.rpm` |
| Anything else | the portable build, below |

**Portable build.** Runs on any distro with glibc 2.28 or newer (2019 onwards):

```sh
tar xf tern-0.1.0-x86_64-linux.tar.gz
cd tern-0.1.0-x86_64-linux
./install.sh                # installs to ~/.local; run with sudo for /usr/local
```

`./install.sh --uninstall` removes it again. You can also just run `./tern` from the
folder without installing.

**Requirements.** A GPU driver with Vulkan support (Mesa for Intel and AMD, or
NVIDIA's driver), and Wayland or X11.

To check a download, get `SHA256SUMS` from the same release and run:

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

## Keyboard

| Action | Shortcut |
| --- | --- |
| Quick Connect | <kbd>Ctrl</kbd> <kbd>K</kbd> (<kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>K</kbd> in a terminal) |
| New host | <kbd>Ctrl</kbd> <kbd>N</kbd> |
| Search hosts | <kbd>Ctrl</kbd> <kbd>F</kbd> |
| Next / previous tab | <kbd>Ctrl</kbd> <kbd>Tab</kbd> / <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>Tab</kbd> |
| Close tab | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>W</kbd> |
| Back to hosts | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>H</kbd> |
| Files panel / SFTP page | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>E</kbd> |
| Find in the terminal | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>F</kbd> |
| Copy / paste in the terminal | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>C</kbd> / <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>V</kbd> |
| Scroll back | <kbd>Shift</kbd> <kbd>PageUp</kbd> / <kbd>Shift</kbd> <kbd>PageDown</kbd> |
| Lock the vault | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>L</kbd> |
| Quit | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>Q</kbd> |

Selecting text in the terminal also copies it to the primary selection, and a middle
click pastes it. <kbd>Ctrl</kbd> <kbd>K</kbd> is left to the shell inside a terminal,
where it deletes to the end of the line.

<details>
<summary><b>File view shortcuts</b></summary>

| Action | Shortcut |
| --- | --- |
| Open folder or file | <kbd>Enter</kbd> |
| Parent folder | <kbd>Backspace</kbd> |
| Rename | <kbd>F2</kbd> |
| Delete | <kbd>Delete</kbd> |
| Get Info | <kbd>Ctrl</kbd> <kbd>I</kbd> |
| Edit file | <kbd>Ctrl</kbd> <kbd>E</kbd> |
| New folder | <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>N</kbd> |
| Select all | <kbd>Ctrl</kbd> <kbd>A</kbd> |
| Switch sides | <kbd>Tab</kbd> |
| Save in the editor | <kbd>Ctrl</kbd> <kbd>S</kbd> |

</details>

## Security and privacy

- **Nothing leaves your machine except the SSH connection itself.** No accounts, sync,
  telemetry or update checks.
- The vault is a single file at `~/.local/share/tern/vault`, mode `0600`. Its key is
  derived from your master password with Argon2id (64 MiB, 3 passes), and the contents
  are sealed with XChaCha20-Poly1305. The header is authenticated, and every save uses
  a fresh nonce.
- Keychain keys are stored inside the encrypted vault. Exported key files are written
  with mode `0600` and never overwrite an existing file.
- Passwords and passphrases are wiped from memory when they're no longer needed, and
  the process marks itself non-dumpable so they don't end up in core dumps.
- Unknown host keys are shown as SHA-256 fingerprints and need your approval. A changed
  key stops the connection outright. Trusted keys go to
  `~/.local/share/tern/known_hosts`; `~/.ssh/known_hosts` is honoured but never
  written to.
- Remote programs may copy to your clipboard (OSC 52) but can never read from it.
  Pasted text has escape bytes removed in bracketed paste mode, so it can't break out
  of the paste.
- To pick a host's logo, Tern runs one read-only command after login
  (`uname -s` and `cat /etc/os-release`) on a separate channel. The result is kept
  only in your vault.
- The only file outside the vault is `~/.config/tern/appearance`, which holds your
  theme so the lock screen can use it.

> [!WARNING]
> There is no password recovery. If you forget your master password, choose
> **Forgot your password?** on the lock screen to erase the vault and start over.
> That deletes every host, key and saved login in it. Files outside Tern, like
> `~/.ssh`, are not touched.

## Building from source

You need a recent stable Rust (developed with 1.100) and GPUI's usual Linux
dependencies.

<details>
<summary><b>Build dependencies by distro</b></summary>

```sh
# Arch
sudo pacman -S rust cmake vulkan-icd-loader wayland libxkbcommon libxcb fontconfig freetype2

# Debian / Ubuntu
sudo apt install cargo cmake libvulkan-dev libwayland-dev libxkbcommon-dev \
    libxkbcommon-x11-dev libxcb1-dev libfontconfig-dev libfreetype-dev

# Fedora
sudo dnf install cargo cmake vulkan-loader-devel wayland-devel libxkbcommon-devel \
    libxkbcommon-x11-devel libxcb-devel fontconfig-devel freetype-devel
```

</details>

```sh
git clone https://github.com/C1ht/Tern.git
cd Tern
cargo build --release
./target/release/tern
```

To build the release packages yourself, run `scripts/package.sh`. It builds against
glibc 2.28 with [zig](https://ziglang.org) and packages with
[nfpm](https://nfpm.goreleaser.com). Both are downloaded on first use and checked
against pinned checksums, and the files end up in `dist/`.

> [!NOTE]
> `Cargo.lock` pins `libc` to 0.2.189, because GPUI's `xattr` dependency uses a
> constant that later releases removed. Avoid `cargo update -p libc` until GPUI moves
> on.

### Tests

```sh
cargo test              # vault, keys, terminal, and end-to-end SSH/SFTP against an in-process server
scripts/test-ssh.sh     # end to end against a throwaway local sshd
```

## Roadmap

Tern is young. Next up:

- [x] Quick Connect (<kbd>Ctrl</kbd> <kbd>K</kbd>)
- [x] Port forwarding
- [x] Snippets
- [x] Find in terminal
- [ ] Split panes
- [ ] Jump hosts and agent forwarding
- [ ] Import from `~/.ssh/config`
- [ ] Host certificates
- [ ] IME composition in the terminal
- [ ] Self-hosted sync, end-to-end encrypted

Ideas and bug reports are welcome in
[Issues](https://github.com/C1ht/Tern/issues).

## Credits

- Terminal emulation by [alacritty_terminal](https://github.com/alacritty/alacritty).
- SSH and SFTP by [russh](https://github.com/Eugeny/russh) and
  [russh-sftp](https://github.com/AspectUnk/russh-sftp).
- UI by [GPUI](https://www.gpui.rs) from the [Zed](https://zed.dev) team.
- Fonts: [Inter](https://rsms.me/inter/) and
  [JetBrains Mono](https://www.jetbrains.com/lp/mono/), both under the SIL Open Font
  License (see `assets/fonts`).
- Operating system logos from [Simple Icons](https://simpleicons.org) (CC0). The logos
  are trademarks of their owners.

## License

Tern is licensed under the [Apache License 2.0](LICENSE).
