<div align="center">
  <img src="crates/app/assets/duplex.png" width="72" height="72" alt="Duplex icon" />
  <h1>Duplex</h1>
  <p>A peer-to-peer desktop workspace for teams working across multiple projects.</p>
</div>

Duplex brings together project chat, watched file folders, live collaborative editing, and member management in a native [GPUI](https://www.gpui.rs/) app, without a central server storing your messages or files.

## What it does

* **Project graph and multi-workspace layout**: Organize work across multiple workspaces and switch between them without dropping connections. Projects sit on a zoomable graph next to a file browser and detail pane, and every project automatically gets a watched local folder.
* **Team chat**: Includes a main workspace chat, a channel per project, and custom channels. Supports replies, edits, deletions, typing indicators, inline images, and on-demand file attachments with resumable downloads.
* **Lazy file sync and live editing**: File metadata syncs immediately while file contents transfer only when needed. Changes are hashed with BLAKE3, applied atomically, and conflicts are surfaced explicitly instead of silently overwritten. When teammates open the same file in the editor, edits sync live.
* **Structured data inspection**: Preview benchmark and data files (`CSV`, `TSV`, `JSON`, `JSONL`) directly inside the detail pane.
* **Peer-to-peer by default**: Devices connect directly over QUIC with TLS 1.3, hybrid post-quantum key exchange (`X25519MLKEM768`), Ed25519 device identities, and ChaCha20-Poly1305. A lightweight relay assists with UDP hole punching and falls back to forwarding when NATs or firewalls block direct traffic, without storing workspace history or payloads.
* **Themes and optional Agent Chat**: Ships with three built-in TOML themes (`Duplex`, `Zen Inspired`, `Chalk`) and supports custom themes in the app data directory. You can also point Settings at any OpenAI-compatible local or remote endpoint for project-scoped Agent Chat.

## Getting started

### Prebuilt binaries

Download the latest archive for your platform from the Releases page:

* **Windows**: Extract `Duplex-*.zip` and run `Duplex.exe`.
* **macOS (Apple Silicon)**: Extract `Duplex-*.zip` and move `Duplex.app` to `/Applications`.
* **Linux**: Extract `Duplex-*.tar.gz` and run `./install.sh` (installs to `~/.local`), or run `bin/Duplex` directly.

### Building from source

Requires a current stable Rust toolchain (edition 2024).

```bash
# Desktop app
cargo run --release -p duplex-app

# Relay server (required for connecting peers across most networks)
cargo run --release -p duplex-relay
```

On Linux, install the system development libraries required by GPUI and `aws-lc-rs` first (on Debian/Ubuntu: `pkg-config`, `cmake`, `libfontconfig1-dev`, `libfreetype-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libxcb-shape0-dev`, `libxcb-xfixes0-dev`, `libxcb-render0-dev`, `libx11-dev`, `libwayland-dev`, `libvulkan-dev`).

## Connecting peers

Duplex needs a relay server to introduce peers and assist with NAT traversal. Without a relay, connecting across networks will not work on many NAT and firewall configurations.

Run `duplex-relay` on a reachable host with **TCP and UDP port 47840** open:

```bash
duplex-relay 0.0.0.0:47840
```

Set the relay address in **Settings** (or in your workspace's `peers.txt`), then generate an invite code or device link from **Users**. Once peers connect, Duplex attempts a direct UDP path and falls back to the relay automatically if direct traffic is blocked.

See [PEERS.md](PEERS.md) for details on relay privacy, governance replication, multi-device linking, and file sharing.

## Project layout

Duplex is organized as a single Cargo workspace:

| Crate | Purpose |
| --- | --- |
| `crates/app` | GPUI desktop client (`Duplex` binary), themes, editor, and workspace views |
| `crates/sync` | QUIC transport, TLS 1.3 and PQ handshake, ICE hole punching, replication, and live CRDT editing |
| `crates/relay` | Stateless TCP/UDP relay and STUN server (`duplex-relay` binary) |
| `crates/governance` | Signed workspace membership, invites, device linking, and deterministic replay |
| `crates/files` | Directory watcher, ignore rules, BLAKE3 manifests, atomic commits, and 3-way merges |
| `crates/chat` | Channel and message domain logic |
| `crates/storage` | Local SQLite persistence, signed replication ledger, and version tracking |
| `crates/agent` | OpenAI-compatible streaming client for Agent Chat |
| `crates/update` | Background release checker, Ed25519/SHA-256 verification, and in-place self-updater |
| `crates/core` | Shared identifiers, types, and rolling logger |

## Further reading

* [PEERS.md](PEERS.md): Networking, relay setup, privacy model, and governance sync
* [DESIGN.md](DESIGN.md): Visual design system, layout geometry, and custom TOML themes

## License

MIT. See [LICENSE](LICENSE).
