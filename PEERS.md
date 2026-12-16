# Connecting Duplex peers

Select your profile at the bottom of the sidebar to switch, create or join a workspace. The gallery lists memberships available on this device. Each workspace stays connected while you switch. Duplex reopens the last selection on startup.

The original workspace stays in `%LOCALAPPDATA%\Duplex`. Additional workspaces keep their own database, device key, peer configuration and files under `%LOCALAPPDATA%\Duplex\workspaces\<workspace-id>`. For manual pairing, use the fingerprint and `peers.txt` in the corresponding directory. Additional workspaces use an automatically assigned UDP port unless you set a distinct `listen` address.

Every authenticated connection starts two-way synchronization automatically. Pair only devices that belong to the same team workspace. A paired device receives existing and future local messages across all channels, including project channels. Equal project and channel names within the same scope merge.

## Pair two installations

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
- No relay, automatic discovery or NAT traversal is provided. Diagnostics go to stderr. Start with `cargo run -p duplex-app` to see them.

## Sharing files

Use the paperclip to select files, then send with or without text. Duplex snapshots the selected content in the local workspace.files directory. The sender must be online for the first download. Use Save as to export an already cached copy, including offline.

Select Download and choose a new destination. Pause keeps partial bytes. Resume prompts for a destination and requests the remaining bytes. An active transfer automatically resumes when the original sender reconnects. After restarting Duplex, use Resume to continue from disk.

Duplex checks the BLAKE3 digest before publishing a download and refuses to overwrite an existing file. Deleting the last local message sharing a file prevents new requests for it. Previously received copies and local cache entries remain on disk.
