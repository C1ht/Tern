# Tern

A native SSH client for Linux, written in Rust with [GPUI](https://www.gpui.rs).
Save your servers once, connect with a click, and keep every credential encrypted on
your own machine.

## Features

- Host vault with groups and search
- Hosts show their operating system's logo (Ubuntu, Debian, Arch, Fedora, Proxmox,
  FreeBSD, macOS, Windows and more), detected automatically on connect
- Right-click a host to connect, edit, duplicate, copy its address or delete it
- Tabbed sessions with a GPU-rendered terminal (xterm-256color, truecolor, mouse
  reporting, bracketed paste, scrollback, selection)
- Authentication with ssh-agent, key files (with passphrase prompts), passwords and
  keyboard-interactive
- Host key verification on first connect, refusal on mismatch, and a page to review
  trusted keys

## Security and privacy

- **Nothing leaves your machine except the SSH connection itself.** No accounts, sync,
  telemetry or update checks.
- The vault is a single file at `~/.local/share/tern/vault`, mode `0600`. Its key is
  derived from your master password with Argon2id (64 MiB, 3 passes) and the contents
  are sealed with XChaCha20-Poly1305. The header is authenticated, and every save uses
  a fresh nonce.
- Passwords and passphrases are zeroized in memory when they are no longer needed. The
  process marks itself non-dumpable, so they don't end up in core dumps.
- Unknown host keys are shown as SHA-256 fingerprints and need your approval. A changed
  key stops the connection outright. Trusted keys go to
  `~/.local/share/tern/known_hosts`. `~/.ssh/known_hosts` is honoured but never
  written to.
- Remote programs may copy to your clipboard (OSC 52) but can never read from it. Pasted
  text has escape bytes removed in bracketed paste mode, so it can't break out of the
  paste.
- To pick a host's logo, Tern runs one read-only command after login (`uname -s` and
  `cat /etc/os-release`) on a separate channel. The result is kept only in your vault.
- There is no password recovery. If you forget the master password, delete the vault
  file and start again.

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
| Copy / paste in the terminal | `Ctrl Shift C` / `Ctrl Shift V` |
| Scroll back | `Shift PageUp` / `Shift PageDown` |
| Lock the vault | `Ctrl Shift L` |
| Quit | `Ctrl Shift Q` |

Selecting text in the terminal also copies it to the primary selection, and a middle
click pastes it.

## Tests

```sh
cargo test                 # vault, terminal emulation, key encoding
scripts/test-ssh.sh        # end to end against a throwaway local sshd
```

## Not yet supported

SFTP, port forwarding, jump hosts, snippets, `~/.ssh/config` import, host certificates
and IME composition in the terminal.

## Credits

Terminal emulation by [alacritty_terminal](https://github.com/alacritty/alacritty), SSH by
[russh](https://github.com/Eugeny/russh). Bundled fonts: Inter and JetBrains Mono, both
under the SIL Open Font License (see `assets/fonts`). Operating system logos from
[Simple Icons](https://simpleicons.org) (CC0); the logos themselves are trademarks of
their owners.

## License

Apache License 2.0. See [LICENSE](LICENSE).
