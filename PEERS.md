# Connecting Duplex peers

Select your profile at the bottom of the sidebar to switch, create or join a workspace. The gallery lists memberships available on this device. Each workspace stays connected while you switch. Duplex reopens the last selection on startup.

The original workspace stays in Duplex's app data directory (`%LOCALAPPDATA%\Duplex` on Windows, `~/Library/Application Support/Duplex` on macOS, `$XDG_DATA_HOME/Duplex` or `~/.local/share/Duplex` on Linux). Additional workspaces keep their own database, device key, peer configuration and files under `workspaces/<workspace-id>` in that directory. A workspace directory may contain a `peers.txt` with optional `listen` and `relay` lines; devices join workspaces by invite or device link. Additional workspaces use an automatically assigned UDP port unless you set a distinct `listen` address.

Every authenticated connection starts two-way synchronization automatically. Devices belong to a workspace through invite or device-link approval and share one governance history. Equal project and channel names within the same scope merge.

## Connect through a workspace invite

Run `cargo run -p duplex-relay` on a reachable host and open **TCP and UDP on port 47840**. To use a different port, pass the same listen address for both protocols with `cargo run -p duplex-relay -- 0.0.0.0:50000`. Configure the relay in Settings or put `relay example.org:47840` in the workspace's `peers.txt`.

Use matching client versions. The peer protocol uses `duplex/peer/1` for rendezvous and `duplex/chat/1` for direct addresses. The forwarding protocol remains v2. Keep device clocks synchronized. Each device opens a fresh TCP connection with new routing keys every 15 minutes. Clock skew can interrupt relaying near the boundary.

The relay has no workspace or approver directory. New invites include up to 32 fallback device fingerprints in addition to the inviter and owner. Share codes privately. Issue a new code to include newly delegated approvers. Older invites still target their inviter and owner. An invalid or inactive code looks like an offline peer.

The relay assists UDP hole punching and forwards packets when direct UDP fails. It carries the initial QUIC handshake and encrypted rendezvous traffic. Both peers use their QUIC sockets for STUN discovery, exchange candidates privately and run ICE checks in both directions. A valid invite or device link allows its holder and host to see each other's network addresses before approval.

Duplex waits for a direct path before sending join details, governance history, chat or file data. If ICE cannot establish a path within three seconds, Duplex starts those streams over the relay and keeps trying UDP. A working direct path stays in use even when the relay reconnects.

In **Users**, **Direct** means sync packets go straight between devices. **Relayed** means they travel through the TCP relay. A member with devices on both paths shows **Direct + relay**. The relay connection stays open for rendezvous and fallback. Switching paths preserves existing QUIC streams.

If a firewall or NAT prevents direct UDP, synchronization continues through the relay and Duplex retries the direct path. A TCP-only relay still supports sync and peers can try local addresses. For mapped address discovery, use the updated relay and a UDP listener with the same IP family as the relay connection.

## Relay privacy

- The server maps temporary Ed25519 verification keys to live sockets. It forwards packets directly, drops them on congestion or when the destination is offline, and removes routes on disconnect. There is no payload queue, disk storage, or offline delivery. Network and frame buffers exist during forwarding.
- Each device stores an independent random X25519 seed in its local workspace database. Only the public key enters signed governance history. Each pair derives its own routes, bound to both devices and their admission events. Membership changes rotate the primary routes. A pair that missed a change can reconnect through a separate time-limited route to catch up. A device drops both routes for a peer when it applies the revocation.
- Ed25519 identity checks and hybrid TLS key exchange remain mandatory for the QUIC session. The relay protocol contains no workspace IDs, roles, device fingerprints or permanent public keys.
- The relay sees IPs, ports, route associations, traffic timing, sizes and observable QUIC headers. It can correlate sessions, drop traffic or record ciphertext if modified. Rotation does not guarantee anonymity.
- Protect the database, identity file and invitation codes. The invitation hash in governance history allows discovery of that invite's temporary route while it remains valid. A routing key alone grants no access to workspace contents.

## Governance synchronization

Peers exchange checkpoints for verified prefixes of the signed event history. A dedicated ordered QUIC stream carries missing events in batches of up to 64, with a 2 MiB maximum per frame. Joining devices receive the full history in batches and verify it against the owner fingerprint before adoption. SQLite commits the event delta and any resolved requests together before in-memory membership changes become visible.

Every device replays the history in the same order, so the same events produce the same membership in any delivery order. An event that its author was not allowed to make stays in the history without effect and does not block later events. A member removal, device revocation or withdrawn approval permission also voids the affected events that it had not seen. An action that races its author's revocation never takes effect, and a removed device cannot act through an outdated copy of the history. If two devices revoke each other at the same time, every device applies the same one of the two revocations.

## Managed workspace connections

Each device connects directly to active workspace peers (using fingerprint order so only one side dials each pair), up to a limit of 64 simultaneous managed sessions per device.

Workspace devices exchange per-author revision numbers and pass along signed metadata from other active devices, including when the original author goes offline. Receivers verify the original Ed25519 signature against the workspace and current membership. Peers retain the latest signed message snapshot and signed revision references. A deletion replaces the snapshot with a deletion marker. The relay has no workspace history or offline queue. File contents transfer on demand over a session with a source, and editor operations go directly to connected collaborators.

## Sharing files

Use the paperclip to select files, then send with or without text. Duplex snapshots the selected content in the local workspace.files directory. The sender must be online for the first download. Use Save as to export an already cached copy, including offline.

Select Download and choose a new destination. Pause keeps partial bytes. Resume prompts for a destination and requests the remaining bytes. An active transfer automatically resumes when the original sender reconnects. After restarting Duplex, use Resume to continue from disk.

Duplex checks the BLAKE3 digest before publishing a download and refuses to overwrite an existing file. Deleting the last local message sharing a file prevents new requests for it. Previously received copies and local cache entries remain on disk.
