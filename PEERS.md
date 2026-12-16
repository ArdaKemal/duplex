# Connecting Duplex peers

Select your profile at the bottom of the sidebar to switch, create or join a workspace. The gallery lists memberships available on this device. Each workspace stays connected while you switch. Duplex reopens the last selection on startup.

The original workspace stays in `%LOCALAPPDATA%\Duplex`. Additional workspaces keep their own database, device key, peer configuration and files under `%LOCALAPPDATA%\Duplex\workspaces\<workspace-id>`. For manual pairing, use the fingerprint and `peers.txt` in the corresponding directory. Additional workspaces use an automatically assigned UDP port unless you set a distinct `listen` address.

Every authenticated connection starts two-way synchronization automatically. Pair only devices that belong to the same team workspace. A paired device receives existing and future local messages across all channels, including project channels. Equal project and channel names within the same scope merge.

## Connect through a workspace invite

Run `cargo run -p duplex-relay` on a reachable host and open **TCP and UDP on port 47840**. To use a different port, pass the same listen address for both protocols with `cargo run -p duplex-relay -- 0.0.0.0:50000`. Configure the relay in Settings or put `relay example.org:47840` in the workspace's `peers.txt`.

Upgrade the relay and all clients together. Protocol v2 rejects the old registration and directory messages. Keep device clocks synchronized. Each device opens a fresh TCP connection with new routing keys every 15 minutes. Clock skew can interrupt relaying near the boundary.

The relay has no workspace or approver directory. New invites include up to 32 fallback device fingerprints in addition to the inviter and owner. Share codes privately. Issue a new code to include newly delegated approvers. Older invites still target their inviter and owner. An invalid or inactive code looks like an offline peer.

The relay assists UDP hole punching and forwards packets when direct UDP fails. It carries the initial QUIC handshake and encrypted rendezvous traffic. Both peers use their QUIC sockets for STUN discovery, exchange candidates privately and run ICE checks in both directions. A valid invite or device link allows its holder and host to see each other's network addresses before approval.

Duplex waits for a direct path before sending join details, governance history, chat or file data. If ICE cannot establish a path within three seconds, Duplex starts those streams over the relay and keeps trying UDP. A working direct path stays in use even when the relay reconnects.

In **Users**, **Direct** means sync packets go straight between devices. **Relayed** means they travel through the TCP relay. A member with devices on both paths shows **Direct + relay**. The relay connection stays open for rendezvous and fallback. Switching paths preserves existing QUIC streams.

If a firewall or NAT prevents direct UDP, synchronization continues through the relay and Duplex retries the direct path. A TCP-only relay still supports sync and peers can try local addresses. For mapped address discovery, use the updated relay and a UDP listener with the same IP family as the relay connection.

## Relay privacy

- The server maps temporary Ed25519 verification keys to live sockets. It forwards packets directly, drops them on congestion or when the destination is offline, and removes routes on disconnect. There is no payload queue, disk storage, or offline delivery. Network and frame buffers exist during forwarding.
- Clients derive routing keys locally from the signed genesis record shared by members, or from the invite or device-link token hash. Workspace IDs, roles, permanent device keys, fingerprints and codes are absent from the relay protocol. Peer authentication still uses pinned device keys inside QUIC.
- The relay sees IPs, ports, route associations, traffic timing, sizes and observable QUIC headers. It can correlate sessions, drop traffic or record ciphertext if modified. Rotation does not guarantee anonymity.
- Treat governance records and codes as private. Anyone holding the corresponding material can derive related routing keys, including former members with a copy of the genesis record. A routing key alone grants no workspace access. For manually paired devices without a common ledger, someone who knows both public fingerprints can reconstruct the pair's relay routes.

## Pair two installations manually

1. Run Duplex on both machines. Each creates a private Ed25519 key in `%LOCALAPPDATA%\Duplex\identity.pk8` and a public fingerprint in `fingerprint.txt` alongside it. Keep the private key on that machine. Exchange and verify the public fingerprints through a trusted channel.
2. Create `peers.txt` beside each fingerprint. Use one line per peer. On A, put B's 64-character fingerprint followed by B's reachable IP and UDP port. On B, put A's fingerprint alone. Replace the placeholders below.

On A

```text
<B-fingerprint> 192.168.1.42:47838
```

On B

```text
<A-fingerprint>
```

3. Restart both installations. A dials B and retries after a disconnect. Both transfer changes immediately. Only one side needs a dial address. The default listener uses UDP port 47838 on all IPv4 interfaces. To change it, add a line such as `listen 192.168.1.42:47838`.
4. For additional devices, pair each author directly with each recipient. Remove the relevant fingerprint and restart to revoke future access.

## Scope

- Each side checks the other device's Ed25519 public key against its configured BLAKE3 fingerprint. A remote workspace change under the same key stops synchronization.
- A single bidirectional QUIC stream carries ordered chat metadata. A SQLite transaction commits the inbound revision with the message. Reconnection resumes from that revision.
- Each device publishes its own authored history. This includes replies, edits, deletion markers, and attachment names, sizes and hashes. File bytes transfer only on request.
- Manually configured addresses use direct QUIC. Diagnostics go to stderr. Start with `cargo run -p duplex-app` to see them.

## Sharing files

Use the paperclip to select files, then send with or without text. Duplex snapshots the selected content in the local workspace.files directory. The sender must be online for the first download. Use Save as to export an already cached copy, including offline.

Select Download and choose a new destination. Pause keeps partial bytes. Resume prompts for a destination and requests the remaining bytes. An active transfer automatically resumes when the original sender reconnects. After restarting Duplex, use Resume to continue from disk.

Duplex checks the BLAKE3 digest before publishing a download and refuses to overwrite an existing file. Deleting the last local message sharing a file prevents new requests for it. Previously received copies and local cache entries remain on disk.
