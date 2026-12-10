# Tern

A native SSH client for Linux, written in Rust with [GPUI](https://www.gpui.rs).
Save your servers once, connect with a click, and keep every credential encrypted on
your own machine.

## Features

- Host vault with groups, filtering, and a list or card view. The sidebar lists your
  groups and open sessions
- Dark (Graphite) and light (Paper) themes, or follow the desktop setting, from the
  settings button at the bottom of the sidebar
- Hosts show their operating system's logo (Ubuntu, Debian, Arch, Fedora, Proxmox,
  FreeBSD, macOS, Windows and more), detected automatically on connect
- Right-click a host to connect, browse its files, edit, duplicate, copy its address or
  delete it
- **SFTP**, two ways:
  - Next to a terminal: the folder button (or `Ctrl Shift F`) opens the server's files
    in a panel beside the shell, over the same connection. Expand it to see both sides.
    Downloads from the panel go to `~/Downloads`.
  - On the SFTP page in the sidebar: pick a host and get this computer and the server
    side by side, without a terminal. The Terminal button opens a shell in the folder
    you're in.
- In the file view:
  - Drag files across, double-click them, or use Upload and Download. Files dropped in
    from your file manager are uploaded too, folders included.
  - When a file already exists you choose Replace, Keep Both or Skip, for one file or
    all of them. A replaced file is only swapped out once the new copy is complete,
    and it keeps the old file's permissions.
  - A transfer queue with speed, time left, pause, cancel and retry.
  - Get Info shows the owner and group and lets you change permissions.
  - Edit remote text files in place, then save them back.
  - Rename, duplicate, move, delete, copy a path or a ready-made `scp` command, or
    open a terminal in the current folder.
  - Keyboard shortcuts: Enter, F2, Delete, Ctrl I, Ctrl E, Ctrl Shift N and Tab to
    switch sides. Local files you delete go to the trash.
- Right-click menus on terminals (copy, paste, select all, clear scrollback, save
  output, reconnect) and on tabs (rename, duplicate, edit host, close other tabs)
- **Keychain**: generate ED25519, ECDSA (P-256/384/521) and RSA (2048/3072/4096) keys,
  import existing keys (OpenSSH, PEM, PKCS#8, with passphrase), spot keys in `~/.ssh`
  that aren't imported yet, export with an optional passphrase, and install a public key
  on any saved host in one click
- **Saved logins** in the keychain: a user name plus password or key, shared by many
  hosts and edited in one place. Tern suggests one for hosts that already sign in the
  same way
- Tabbed sessions with a GPU-rendered terminal (xterm-256color, truecolor, mouse
  reporting, bracketed paste, scrollback, selection)
- Authentication with ssh-agent, key files (with passphrase prompts), passwords and
  keyboard-interactive
- Stays connected: keepalives every 15 s, a connection check right after the computer
  wakes up, and automatic reconnection with backoff when the network drops
- Clear connection screens: a live log while connecting, plain-language advice when a
  connection fails, and a status bar under each terminal
- Host key verification on first connect, refusal on mismatch, and a page to review
  trusted keys

## Security and privacy

- **Nothing leaves your machine except the SSH connection itself.** No accounts, sync,
  telemetry or update checks.
- The vault is a single file at `~/.local/share/tern/vault`, mode `0600`. Its key is
  derived from your master password with Argon2id (64 MiB, 3 passes) and the contents
  are sealed with XChaCha20-Poly1305. The header is authenticated, and every save uses
  a fresh nonce.
- Keychain keys are stored inside the encrypted vault. Exported key files are written
  with mode `0600` and never overwrite an existing file.
- Passwords and passphrases are zeroized in memory when they are no longer needed. The
  process marks itself non-dumpable, so they don't end up in core dumps.
- Unknown host keys are shown as SHA-256 fingerprints and need your approval. A changed
  key stops the connection outright. Trusted keys go to
  `~/.local/share/tern/known_hosts`. `~/.ssh/known_hosts` is honoured but never
  written to.
- Remote programs may copy to your clipboard (OSC 52) but can never read from it. Pasted
  text has escape bytes removed in bracketed paste mode, so it can't break out of the
  paste.
- The only file outside the vault is `~/.config/tern/appearance`, which holds your theme
  choice so the lock screen can use it.
- To pick a host's logo, Tern runs one read-only command after login (`uname -s` and
  `cat /etc/os-release`) on a separate channel. The result is kept only in your vault.
- There is no password recovery. If you forget the master password, click "Forgot your
  password?" on the lock screen to erase the vault and start again. That deletes every
  host, key and saved login in it; files outside Tern, like `~/.ssh`, are not touched.

## Building

You need a recent stable Rust (developed with 1.100) and the usual GPUI dependencies on
Linux: Vulkan, Wayland and/or X11, xkbcommon, fontconfig and freetype.

```sh
cargo build --release
./target/release/tern
```

`Cargo.lock` pins `libc` to 0.2.189, because GPUI's `xattr` dependency uses a constant
that later releases removed. Avoid `cargo update -p libc` until GPUI moves on.

## Keyboard

| Action | Shortcut |
| --- | --- |
| New host (in the vault) | `Ctrl N` |
| Search hosts | `Ctrl F` |
| Next / previous tab | `Ctrl Tab` / `Ctrl Shift Tab` |
| Close tab | `Ctrl Shift W` |
| Back to the vault | `Ctrl Shift H` |
| Show or hide the files panel (or open the SFTP page) | `Ctrl Shift F` |
| Copy / paste in the terminal | `Ctrl Shift C` / `Ctrl Shift V` |
| Scroll back | `Shift PageUp` / `Shift PageDown` |
| Lock the vault | `Ctrl Shift L` |
| Quit | `Ctrl Shift Q` |

Selecting text in the terminal also copies it to the primary selection, and a middle
click pastes it.

## Tests

```sh
cargo test                 # vault, keys, terminal, plus an end-to-end SSH/SFTP test
                           # against an in-process server
scripts/test-ssh.sh        # end to end against a throwaway local sshd
```

## Not yet supported

Port forwarding, jump hosts, snippets, agent forwarding, `~/.ssh/config` import, host certificates
and IME composition in the terminal.

## Credits

Terminal emulation by [alacritty_terminal](https://github.com/alacritty/alacritty), SSH by
[russh](https://github.com/Eugeny/russh). Bundled fonts: Inter and JetBrains Mono, both
under the SIL Open Font License (see `assets/fonts`). Operating system logos from
[Simple Icons](https://simpleicons.org) (CC0); the logos themselves are trademarks of
their owners.

## License

Apache License 2.0. See [LICENSE](LICENSE).
