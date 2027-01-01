//! The cached Ludusavi manifest: status, in-process cache and refresh.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::Result;
use chrono::{DateTime, Utc};
use keepsake_saves::model::Manifest;
use keepsake_saves::resolver::manifest::{HttpManifestFetcher, ManifestFetcher, ManifestStore, RefreshPolicy, SyncSource, MANIFEST_URL};
use serde::Deserialize;

/// What the settings page shows about the cached manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestStatus {
    pub cached: bool,
    pub fetched_at: Option<DateTime<Utc>>,
    pub url: String,
}

/// The result of one refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestRefreshOutcome {
    pub source: SyncSource,
    pub entries: usize,
}

/// The four refresh outcomes the UI distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshState {
    Updated,
    NotModified,
    FreshCache,
    Fallback,
}

impl RefreshState {
    pub fn of(source: SyncSource) -> Self {
        match source {
            SyncSource::Updated => Self::Updated,
            SyncSource::NotModified => Self::NotModified,
            SyncSource::FreshCache => Self::FreshCache,
            SyncSource::CachedFallback => Self::Fallback,
        }
    }
}

type FileSig = Option<(u64, Option<SystemTime>)>;

fn file_sig(path: &Path) -> FileSig {
    fs::metadata(path).ok().map(|meta| (meta.len(), meta.modified().ok()))
}

#[derive(Default)]
struct Cached {
    sig: Option<(FileSig, FileSig)>,
    manifest: Option<Arc<Manifest>>,
}

/// Process-wide cache of `<data_root>/manifest`'s files. The cached manifest
/// is reloaded whenever `manifest.yaml` or `manifest.meta.json` changes
/// (length and modified time).
pub struct ManifestCache {
    store: ManifestStore,
    cached: Mutex<Cached>,
}

#[derive(Deserialize)]
struct MetaFile {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    fetched_at: Option<DateTime<Utc>>,
}

impl ManifestCache {
    pub fn new(data_root: &Path) -> Self {
        Self { store: ManifestStore::new(data_root.join("manifest")), cached: Mutex::new(Cached::default()) }
    }

    pub fn store(&self) -> &ManifestStore {
        &self.store
    }

    /// The cached manifest, reloading it when the files on disk changed.
    pub fn cached(&self) -> Option<Arc<Manifest>> {
        let sig = (file_sig(&self.store.manifest_path()), file_sig(&self.store.meta_path()));
        let mut guard = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached_sig) = &guard.sig {
            if *cached_sig == sig {
                return guard.manifest.clone();
            }
        }
        let manifest = self.store.load_cached().map(Arc::new);
        guard.sig = Some(sig);
        guard.manifest = manifest.clone();
        manifest
    }

    /// Drops the in-process copy so the next lookup reads the files again.
    pub fn invalidate(&self) {
        let mut guard = self.cached.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.sig = None;
        guard.manifest = None;
    }

    /// Cache status for the settings page. Unreadable or invalid metadata is
    /// treated as "no cache" instead of an error.
    pub fn status(&self) -> ManifestStatus {
        let cached = self.store.load_cached().is_some();
        let meta = fs::read_to_string(self.store.meta_path()).ok().and_then(|text| serde_json::from_str::<MetaFile>(&text).ok());
        let url = meta.as_ref().and_then(|meta| meta.url.clone()).unwrap_or_else(|| MANIFEST_URL.to_string());
        let fetched_at = if cached { meta.and_then(|meta| meta.fetched_at) } else { None };
        ManifestStatus { cached, fetched_at, url }
    }

    /// Refreshes the cache with a custom fetcher (tests) or the network one.
    pub fn refresh_with(&self, fetcher: &dyn ManifestFetcher, now: DateTime<Utc>, force: bool) -> Result<ManifestRefreshOutcome> {
        let policy = RefreshPolicy { force, ..Default::default() };
        let synced = self.store.sync(fetcher, now, &policy)?;
        self.invalidate();
        Ok(ManifestRefreshOutcome { source: synced.source, entries: synced.manifest.len() })
    }

    /// Refreshes the cache over the network. `force = false` makes no request
    /// while the cached copy is still fresh; a failed refresh with a cached
    /// copy returns `Ok` with `CachedFallback`.
    pub fn refresh(&self, force: bool) -> Result<ManifestRefreshOutcome> {
        self.refresh_with(&HttpManifestFetcher, Utc::now(), force)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepsake_saves::resolver::manifest::Fetched;
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

    const MINI: &str = "\"Test Game\":\n  steam:\n    id: 1\n  files:\n    \"<home>/saves\":\n      tags:\n        - save\n";
    const MINI_TWO: &str = "\"Test Game\":\n  steam:\n    id: 1\n  files:\n    \"<home>/saves\":\n\"Second Game\":\n  steam:\n    id: 2\n";

    struct FakeFetcher {
        responses: StdMutex<VecDeque<Result<Fetched, String>>>,
        calls: StdMutex<Vec<(String, Option<String>)>>,
    }

    impl FakeFetcher {
        fn new(responses: impl IntoIterator<Item = Result<Fetched, String>>) -> Self {
            Self { responses: StdMutex::new(responses.into_iter().collect()), calls: StdMutex::new(Vec::new()) }
        }

        fn calls(&self) -> Vec<(String, Option<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ManifestFetcher for FakeFetcher {
        fn fetch(&self, url: &str, etag: Option<&str>) -> Result<Fetched> {
            self.calls.lock().unwrap().push((url.to_string(), etag.map(str::to_string)));
            let next = self.responses.lock().unwrap().pop_front().expect("unexpected manifest request");
            next.map_err(|message| anyhow::anyhow!(message))
        }
    }

    fn modified(text: &str, etag: Option<&str>) -> Result<Fetched, String> {
        Ok(Fetched::Modified { body: text.to_string(), etag: etag.map(str::to_string) })
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn cache() -> (tempfile::TempDir, ManifestCache) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        (dir, ManifestCache::new(&data))
    }

    #[test]
    fn first_refresh_caches_manifest_and_status_reports_it() {
        let (_dir, cache) = cache();
        assert!(cache.cached().is_none());
        let status = cache.status();
        assert!(!status.cached);
        assert_eq!(status.fetched_at, None);
        assert_eq!(status.url, MANIFEST_URL);

        let fetcher = FakeFetcher::new([modified(MINI, Some("\"v1\""))]);
        let outcome = cache.refresh_with(&fetcher, at("2026-01-01T00:00:00Z"), false).unwrap();
        assert_eq!(outcome.source, SyncSource::Updated);
        assert_eq!(outcome.entries, 1);
        assert_eq!(fetcher.calls(), vec![(MANIFEST_URL.to_string(), None)]);

        let manifest = cache.cached().expect("cached manifest");
        assert_eq!(manifest.len(), 1);

        let status = cache.status();
        assert!(status.cached);
        assert_eq!(status.fetched_at, Some(at("2026-01-01T00:00:00Z")));
        assert_eq!(status.url, MANIFEST_URL);
    }

    #[test]
    fn fresh_cache_skips_the_network_and_not_modified_extends_it() {
        let (_dir, cache) = cache();
        let fetcher = FakeFetcher::new([modified(MINI, Some("\"v1\""))]);
        cache.refresh_with(&fetcher, at("2026-01-01T00:00:00Z"), false).unwrap();

        let fetcher = FakeFetcher::new([]);
        let outcome = cache.refresh_with(&fetcher, at("2026-01-01T01:00:00Z"), false).unwrap();
        assert_eq!(outcome.source, SyncSource::FreshCache);
        assert!(fetcher.calls().is_empty());

        let fetcher = FakeFetcher::new([Ok(Fetched::NotModified)]);
        let outcome = cache.refresh_with(&fetcher, at("2026-01-02T01:00:00Z"), true).unwrap();
        assert_eq!(outcome.source, SyncSource::NotModified);
        assert_eq!(outcome.entries, 1);
        assert_eq!(fetcher.calls(), vec![(MANIFEST_URL.to_string(), Some("\"v1\"".to_string()))]);
        assert_eq!(cache.status().fetched_at, Some(at("2026-01-02T01:00:00Z")));
    }

    #[test]
    fn failed_refresh_falls_back_to_cache_and_without_cache_is_an_error() {
        let (_dir, cache) = cache();
        let fetcher = FakeFetcher::new([Err("offline".into())]);
        assert!(cache.refresh_with(&fetcher, at("2026-01-01T00:00:00Z"), false).is_err());

        let fetcher = FakeFetcher::new([modified(MINI, None)]);
        cache.refresh_with(&fetcher, at("2026-01-01T00:00:00Z"), false).unwrap();

        let fetcher = FakeFetcher::new([Err("offline".into())]);
        let outcome = cache.refresh_with(&fetcher, at("2026-01-01T00:00:00Z"), true).unwrap();
        assert_eq!(outcome.source, SyncSource::CachedFallback);
        assert_eq!(outcome.entries, 1);
        assert_eq!(cache.cached().unwrap().len(), 1);
    }

    #[test]
    fn cached_manifest_reloads_when_the_files_change() {
        let (_dir, cache) = cache();
        let fetcher = FakeFetcher::new([modified(MINI, Some("\"v1\""))]);
        cache.refresh_with(&fetcher, at("2026-01-01T00:00:00Z"), false).unwrap();
        assert_eq!(cache.cached().unwrap().len(), 1);

        let fetcher = FakeFetcher::new([modified(MINI_TWO, Some("\"v2\""))]);
        let outcome = cache.refresh_with(&fetcher, at("2026-01-01T00:01:00Z"), true).unwrap();
        assert_eq!(outcome.source, SyncSource::Updated);
        assert_eq!(outcome.entries, 2);
        assert_eq!(cache.cached().unwrap().len(), 2);
    }

    #[test]
    fn invalid_metadata_is_reported_as_no_cache() {
        let (_dir, cache) = cache();
        let dir = cache.store().dir().to_path_buf();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("manifest.meta.json"), b"{ not json").unwrap();
        let status = cache.status();
        assert!(!status.cached);
        assert_eq!(status.fetched_at, None);
        assert_eq!(status.url, MANIFEST_URL);
        assert!(cache.cached().is_none());
    }

    #[test]
    fn refresh_states_cover_every_source() {
        assert_eq!(RefreshState::of(SyncSource::Updated), RefreshState::Updated);
        assert_eq!(RefreshState::of(SyncSource::NotModified), RefreshState::NotModified);
        assert_eq!(RefreshState::of(SyncSource::FreshCache), RefreshState::FreshCache);
        assert_eq!(RefreshState::of(SyncSource::CachedFallback), RefreshState::Fallback);
    }
}
