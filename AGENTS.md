# Duplex

Duplex is a information tool targeted for teams that work on multiple
projects.

## Chat

- Provide a main workspace chat and a chat for each project by default.
- Allow users to create additional chat channels.
- Synchronize messages and attachment metadata immediately.
- Support sharing benchmark results and arbitrary files.
- Transfer attachment contents strictly on demand.
- Display attachment availability based on connected peers.
- Persist chat history locally and synchronize missed messages upon reconnection.
- Support message replies, edits and deletions.
- Show writing indicator when user starts typing.

## Files

- Watch project directories with configurable exclusion patterns.
- Use BLAKE3 for content hashing and integrity verification.
- Avoid transferring files already available locally.
- Synchronize metadata immediately and file contents lazily.
- Support resumable file transfers.
- Prevent synchronization loops caused by remote changes.
- Apply file changes atomically and prevent silent overwrites.

## Sync Engine

- Use Quinn with rustls and TLS 1.3.
- Use X25519MLKEM768 for hybrid post-quantum key exchange.
- Use Ed25519 for peer identity and authentication.
- Prefer ChaCha20-Poly1305 for authenticated encryption.
- Do not implement custom cryptographic primitives.
- Do not silently downgrade cryptographic security.
- Keep cryptographic implementations replaceable.
- Use the executor that comes with GPUI, do not roll another executor.
- Connections are peer to peer quic connections.
- Utilizing quic streams to reduce latency and connection count.
- File edits on the editor are live synced with the users currently opened that file.
If the file is not opened on a user its lazily synced with him.

## Executor

- Use GPUI's executor for application tasks.
- Do not introduce another general-purpose executor.
- Keep non-UI subsystems independent of GPUI.
- Adapt transport runtime requirements at the application boundary.
- Never block the UI thread.

## UI

- Read and follow [DESIGN.md](DESIGN.md) for all UI changes.

- GPUI is chosen as the UI framework.
- Do not overexplain UI elements with text, make elements simple so user can understand
just by looking at it.

## Rules

- Prefer simple and predictable implementations.
- Prefer stack allocations when practical.
- Prefer heap allocation over unnecessary code complexity.
- Avoid unnecessary allocations, copies and serialization.
- Avoid quadratic or worse algorithms on unbounded data.
- Consider constant factors alongside algorithmic complexity.
- Prefer ownership and message passing over shared mutable state.
- Minimize lock contention.
- Use lock-free structures where they provide measurable benefits.
- Do not introduce unsafe code without a concrete justification.
- Do not commit unless I say you to commit.
- Do not run macOS or Linux cross-target builds/checks on Windows (only build and test for the host Windows target).

## Project Structure

- Use a single Cargo workspace.
- Divide major subsystems into independent crates.
- Prefer modular file structure over big files that contain everything.
- Avoid circular crate dependencies.
- Keep subsystems independently testable without launching the UI.