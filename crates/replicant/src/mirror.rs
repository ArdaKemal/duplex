use crate::config::MirrorPolicy;
use anyhow::Result;
use duplex_files::{Hash, Store};
use duplex_storage::{BlobKind, ReferencedBlob, WorkspaceStore};
use duplex_sync::Changes;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// Summary of one proactive mirroring and cache-pruning pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorStats {
    pub referenced: usize,
    pub already_cached: usize,
    pub fetched: usize,
    pub failed: usize,
    pub skipped_policy: usize,
    pub pruned_files: usize,
    pub pruned_bytes: u64,
}

fn store_for_blob(db: &WorkspaceStore, kind: BlobKind) -> Store {
    match kind {
        BlobKind::ChatImage(channel) => db.images(channel),
        BlobKind::Attachment
        | BlobKind::ProjectFile
        | BlobKind::PinnedImage
        | BlobKind::PinnedFile => db.files.clone(),
    }
}

fn kind_allowed(policy: &MirrorPolicy, kind: BlobKind) -> bool {
    match kind {
        BlobKind::ChatImage(_) | BlobKind::PinnedImage => policy.mirror_images,
        BlobKind::Attachment | BlobKind::PinnedFile => policy.mirror_attachments,
        BlobKind::ProjectFile => policy.mirror_files,
    }
}

/// Proactively pulls missing referenced blobs from currently connected peers
/// according to `policy`, then prunes unreferenced or over-budget blobs.
pub async fn mirror_once(
    db_path: &Path,
    changes: &Changes,
    policy: &MirrorPolicy,
) -> Result<MirrorStats> {
    let mut stats = MirrorStats::default();

    let (blobs, files_root, chat_root) = {
        let db = WorkspaceStore::open_existing(db_path)?;
        let blobs = db.referenced_blobs()?;
        (
            blobs,
            db.files.root().to_path_buf(),
            db.chat_folder().to_path_buf(),
        )
    };
    stats.referenced = blobs.len();

    // Determine which blobs are eligible and which are missing locally.
    // `referenced_blobs` returns pins first, then entries newest-first, so walking in order
    // naturally prioritizes recent content when `max_cache_bytes` is set.
    let mut keep_paths: HashSet<PathBuf> = HashSet::new();
    let mut budget_used: u64 = 0;
    let mut missing: Vec<(ReferencedBlob, Store)> = Vec::new();
    let mut seen_targets: HashSet<PathBuf> = HashSet::new();

    {
        let db = WorkspaceStore::open_existing(db_path)?;
        for blob in blobs {
            if !kind_allowed(policy, blob.kind) {
                stats.skipped_policy += 1;
                continue;
            }
            if let Some(max_file) = policy.max_file_bytes
                && blob.size > max_file
            {
                stats.skipped_policy += 1;
                continue;
            }
            let store = store_for_blob(&db, blob.kind);
            let target_path = store.path(blob.hash);
            if !seen_targets.insert(target_path.clone()) {
                continue;
            }
            if let Some(cap) = policy.max_cache_bytes
                && budget_used.saturating_add(blob.size) > cap
            {
                stats.skipped_policy += 1;
                continue;
            }
            budget_used = budget_used.saturating_add(blob.size);
            keep_paths.insert(target_path);

            if store.contains(blob.hash, blob.size) {
                stats.already_cached += 1;
            } else {
                missing.push((blob, store));
            }
        }
    }

    if !missing.is_empty() && !changes.online_peers().is_empty() {
        let probe_hashes: Vec<Hash> = {
            let mut uniq = HashSet::new();
            missing
                .iter()
                .filter_map(|(b, _)| uniq.insert(b.hash).then_some(b.hash))
                .collect()
        };
        changes.probe_sources(&probe_hashes).await;

        for (blob, store) in missing {
            match changes
                .fetch_available(&store, blob.author, blob.hash, blob.size)
                .await
            {
                Ok(()) => stats.fetched += 1,
                Err(_) => stats.failed += 1,
            }
        }
    }

    let (pruned_files, pruned_bytes) = prune_stores(&files_root, &chat_root, &keep_paths);
    stats.pruned_files = pruned_files;
    stats.pruned_bytes = pruned_bytes;
    Ok(stats)
}

/// Removes any cached blob files not in `keep_paths` from the file cache and
/// per-channel image caches (ignoring `.part` in-progress downloads).
fn prune_stores(files_root: &Path, chat_root: &Path, keep_paths: &HashSet<PathBuf>) -> (usize, u64) {
    let mut dirs = Vec::new();
    if files_root.is_dir() {
        dirs.push(files_root.to_path_buf());
    }
    if let Ok(channels) = fs::read_dir(chat_root) {
        for entry in channels.flatten() {
            let img_dir = entry.path().join("images");
            if img_dir.is_dir() {
                dirs.push(img_dir);
            }
        }
    }

    let mut pruned_files = 0usize;
    let mut pruned_bytes = 0u64;
    let mut seen_dirs: HashMap<PathBuf, ()> = HashMap::new();
    for dir in dirs {
        if seen_dirs.insert(dir.clone(), ()).is_some() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            // Only touch 64-hex-char BLAKE3 blob files; skip `.part` or temp files.
            let is_blob = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| {
                    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
                });
            if !is_blob || keep_paths.contains(&path) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                pruned_files += 1;
                pruned_bytes = pruned_bytes.saturating_add(meta.len());
            }
        }
    }
    (pruned_files, pruned_bytes)
}
