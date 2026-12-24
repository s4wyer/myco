//! Idle-evicted metadata & edge-only backlink index: stores zero file contents and
//! drops all cached state after 1h idle so idle RSS and background wakeups stay near zero.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::interwiki::InterwikiTable;
use crate::links::{Backlink, BacklinkGraph};
use crate::share::{self, ShareRecord};
use crate::timeutil;
use crate::topbar::{self, TopBarLink};
use crate::wiki::{AttachmentEntry, PageMedia, Wiki};

const PATH_CACHE_TTL: Duration = Duration::from_secs(10);
const CONFIG_CACHE_TTL: Duration = Duration::from_secs(120);
const GRAPH_CACHE_TTL: Duration = Duration::from_secs(3600);
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(3600);

struct CachedPaths {
    pages: Arc<Vec<String>>,
    dir_files: HashMap<PathBuf, Vec<(String, u64)>>,
    fetched_at: Instant,
}

#[derive(Clone)]
struct CachedConfig {
    topbar: Arc<Vec<TopBarLink>>,
    interwiki: Arc<InterwikiTable>,
    fetched_at: Instant,
}

#[derive(Clone)]
struct CachedShares {
    records: Arc<Vec<ShareRecord>>,
    fetched_at: Instant,
}

struct CachedGraph {
    pages: Arc<Vec<String>>,
    graph: Arc<BacklinkGraph>,
    built_at: Instant,
}

struct IndexState {
    paths: Option<CachedPaths>,
    config: Option<CachedConfig>,
    shares: Option<CachedShares>,
    backlinks: Option<CachedGraph>,
    last_used: Instant,
    idle_timer_armed: bool,
    rebuilding: bool,
    pending_rebuild: bool,
    rebuilding_paths: bool,
    paths_gen: u64,
    evict_gen: u64,
}

impl Default for IndexState {
    fn default() -> Self {
        Self {
            paths: None,
            config: None,
            shares: None,
            backlinks: None,
            last_used: Instant::now(),
            idle_timer_armed: false,
            rebuilding: false,
            pending_rebuild: false,
            rebuilding_paths: false,
            paths_gen: 0,
            evict_gen: 0,
        }
    }
}

impl IndexState {
    fn has_any(&self) -> bool {
        self.paths.is_some()
            || self.config.is_some()
            || self.shares.is_some()
            || self.backlinks.is_some()
            || self.rebuilding
    }
}

#[derive(Clone)]
pub struct PageIndex {
    inner: Arc<Mutex<IndexState>>,
    stale_after: Duration,
    idle_evict_after: Duration,
}

impl Default for PageIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl PageIndex {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(IndexState::default())),
            stale_after: GRAPH_CACHE_TTL,
            idle_evict_after: IDLE_EVICT_AFTER,
        }
    }

    fn with_state<T>(&self, arm: bool, f: impl FnOnce(&mut IndexState) -> T) -> T {
        let (res, spawn_reaper) = {
            let mut st = lock_state(&self.inner);
            st.last_used = Instant::now();
            let res = f(&mut st);
            let spawn_reaper = if arm && !st.idle_timer_armed && st.has_any() {
                st.idle_timer_armed = true;
                true
            } else {
                false
            };
            (res, spawn_reaper)
        };
        if spawn_reaper {
            self.spawn_idle_reaper();
        }
        res
    }

    pub fn get(&self, wiki: &Wiki) -> io::Result<Arc<Vec<String>>> {
        if let Some((pages, stale)) = self.with_state(true, |st| {
            st.paths
                .as_ref()
                .map(|c| (Arc::clone(&c.pages), c.fetched_at.elapsed() >= PATH_CACHE_TTL))
        }) {
            if stale {
                self.spawn_paths_refresh(wiki);
            }
            return Ok(pages);
        }

        let pages = Arc::new(wiki.list_pages()?);
        self.with_state(true, |st| {
            st.paths = Some(CachedPaths {
                pages: Arc::clone(&pages),
                dir_files: HashMap::new(),
                fetched_at: Instant::now(),
            });
        });
        Ok(pages)
    }

    pub fn topbar(&self, wiki: &Wiki) -> Arc<Vec<TopBarLink>> {
        self.get_config(wiki).topbar
    }

    pub fn interwiki(&self, wiki: &Wiki) -> Arc<InterwikiTable> {
        self.get_config(wiki).interwiki
    }

    fn get_config(&self, wiki: &Wiki) -> CachedConfig {
        if let Some(cfg) = self.with_state(true, |st| {
            st.config
                .as_ref()
                .filter(|c| c.fetched_at.elapsed() < CONFIG_CACHE_TTL)
                .cloned()
        }) {
            return cfg;
        }

        let cfg = CachedConfig {
            topbar: Arc::new(topbar::load(wiki)),
            interwiki: Arc::new(InterwikiTable::load(wiki)),
            fetched_at: Instant::now(),
        };
        self.with_state(true, |st| st.config = Some(cfg.clone()));
        cfg
    }

    pub fn page_media_and_attachments(
        &self,
        wiki: &Wiki,
        page: &str,
    ) -> (Option<PageMedia>, Vec<AttachmentEntry>) {
        let dir = wiki.asset_dir_for_page(page);
        if let Some((res, stale)) = self.with_state(true, |st| {
            let cached = st.paths.as_ref()?;
            let files = cached.dir_files.get(&dir)?;
            Some((
                Wiki::media_and_attachments_from_files(page, files),
                cached.fetched_at.elapsed() >= PATH_CACHE_TTL,
            ))
        }) {
            if stale {
                self.spawn_paths_refresh(wiki);
            }
            return res;
        }

        let files = wiki.list_dir_non_myco_files(&dir);
        let res = Wiki::media_and_attachments_from_files(page, &files);
        self.with_state(true, |st| {
            if let Some(cached) = st.paths.as_mut() {
                cached.dir_files.insert(dir, files);
            }
        });
        res
    }

    fn spawn_paths_refresh(&self, wiki: &Wiki) {
        let Some((paths_gen, dirs_to_refresh)) = self.with_state(false, |st| {
            if st.rebuilding_paths {
                return None;
            }
            st.rebuilding_paths = true;
            let dirs = st
                .paths
                .as_ref()
                .map_or_default(|c| c.dir_files.keys().cloned().collect::<Vec<_>>());
            Some((st.paths_gen, dirs))
        }) else {
            return;
        };

        let inner = Arc::clone(&self.inner);
        let wiki = wiki.clone();
        let spawned = std::thread::Builder::new()
            .name("myco-paths".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let rebuilt = wiki.list_pages().ok().map(|pages| {
                    let mut dir_files = HashMap::with_capacity(dirs_to_refresh.len());
                    for dir in dirs_to_refresh {
                        dir_files.insert(dir.clone(), wiki.list_dir_non_myco_files(&dir));
                    }
                    CachedPaths {
                        pages: Arc::new(pages),
                        dir_files,
                        fetched_at: Instant::now(),
                    }
                });
                let mut st = lock_state(&inner);
                if st.paths_gen == paths_gen
                    && let Some(fresh) = rebuilt
                {
                    st.paths = Some(fresh);
                }
                st.rebuilding_paths = false;
            });

        if spawned.is_err() {
            lock_state(&self.inner).rebuilding_paths = false;
        }
    }

    pub fn shares_for_page(&self, wiki: &Wiki, page: &str) -> Vec<ShareRecord> {
        let records = match self.with_state(true, |st| {
            st.shares
                .as_ref()
                .filter(|c| c.fetched_at.elapsed() < self.stale_after)
                .map(|c| Arc::clone(&c.records))
        }) {
            Some(r) => r,
            None => {
                let fresh = Arc::new(share::list_active(wiki));
                self.with_state(true, |st| {
                    st.shares = Some(CachedShares {
                        records: Arc::clone(&fresh),
                        fetched_at: Instant::now(),
                    });
                });
                fresh
            }
        };

        if records.is_empty() {
            return Vec::new();
        }
        let now = timeutil::now_unix();
        records
            .iter()
            .filter(|r| r.page == page && (r.expires_unix == 0 || r.expires_unix > now))
            .cloned()
            .collect()
    }

    pub fn backlinks_for(&self, wiki: &Wiki, target_page: &str) -> Vec<Backlink> {
        if let Some((pages, graph, stale)) = self.with_state(true, |st| {
            st.backlinks.as_ref().map(|c| {
                (
                    Arc::clone(&c.pages),
                    Arc::clone(&c.graph),
                    c.built_at.elapsed() >= self.stale_after,
                )
            })
        }) {
            if stale {
                self.spawn_background_rebuild(wiki, false);
            }
            return graph.backlinks_for(&pages, target_page);
        }

        let pages = self.get(wiki).unwrap_or_default();
        let graph = Arc::new(BacklinkGraph::build(wiki, &pages));
        self.with_state(true, |st| {
            st.backlinks = Some(CachedGraph {
                pages: Arc::clone(&pages),
                graph: Arc::clone(&graph),
                built_at: Instant::now(),
            });
        });
        graph.backlinks_for(&pages, target_page)
    }

    pub fn refresh_backlinks_in_background(&self, wiki: &Wiki) {
        self.spawn_background_rebuild(wiki, true);
    }

    fn spawn_background_rebuild(&self, wiki: &Wiki, rerun_if_busy: bool) {
        let Some(evict_gen) = self.with_state(true, |st| {
            if st.rebuilding {
                if rerun_if_busy {
                    st.pending_rebuild = true;
                }
                return None;
            }
            st.rebuilding = true;
            st.pending_rebuild = false;
            Some(st.evict_gen)
        }) else {
            return;
        };

        let inner = Arc::clone(&self.inner);
        let wiki = wiki.clone();
        let spawned = std::thread::Builder::new()
            .name("myco-index".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                loop {
                    let rebuilt = wiki.list_pages().ok().map(|p| {
                        let pages = Arc::new(p);
                        let graph = Arc::new(BacklinkGraph::build(&wiki, &pages));
                        (pages, graph)
                    });
                    let mut st = lock_state(&inner);
                    if st.evict_gen != evict_gen {
                        st.rebuilding = false;
                        st.pending_rebuild = false;
                        break;
                    }
                    if st.pending_rebuild {
                        st.pending_rebuild = false;
                        continue;
                    }
                    if let Some((pages, graph)) = rebuilt {
                        st.backlinks = Some(CachedGraph {
                            pages,
                            graph,
                            built_at: Instant::now(),
                        });
                    }
                    st.rebuilding = false;
                    break;
                }
            });

        if spawned.is_err() {
            let mut st = lock_state(&self.inner);
            st.rebuilding = false;
            st.pending_rebuild = false;
        }
    }

    pub fn clear(&self) {
        let mut st = lock_state(&self.inner);
        st.paths = None;
        st.config = None;
        st.backlinks = None;
        st.paths_gen = st.paths_gen.wrapping_add(1);
    }

    pub fn clear_paths(&self) {
        let mut st = lock_state(&self.inner);
        st.paths = None;
        st.paths_gen = st.paths_gen.wrapping_add(1);
    }

    pub fn clear_config(&self) {
        lock_state(&self.inner).config = None;
    }

    pub fn clear_shares(&self) {
        lock_state(&self.inner).shares = None;
    }

    fn spawn_idle_reaper(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            lock_state(&self.inner).idle_timer_armed = false;
            return;
        };
        let inner = Arc::clone(&self.inner);
        let idle_evict_after = self.idle_evict_after;
        handle.spawn(async move {
            loop {
                let wait = {
                    let mut st = lock_state(&inner);
                    if !st.has_any() {
                        st.idle_timer_armed = false;
                        return;
                    }
                    let elapsed = st.last_used.elapsed();
                    if elapsed >= idle_evict_after {
                        st.paths = None;
                        st.config = None;
                        st.shares = None;
                        st.backlinks = None;
                        st.pending_rebuild = false;
                        st.paths_gen = st.paths_gen.wrapping_add(1);
                        st.evict_gen = st.evict_gen.wrapping_add(1);
                        st.idle_timer_armed = false;
                        return;
                    }
                    idle_evict_after - elapsed
                };
                tokio::time::sleep(wait).await;
            }
        });
    }
}

fn lock_state(m: &Mutex<IndexState>) -> std::sync::MutexGuard<'_, IndexState> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_wiki(tag: &str) -> (PathBuf, Wiki) {
        let dir = std::env::temp_dir().join(format!("myco-idx-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wiki = Wiki::open(&dir, 1024 * 1024).unwrap();
        (dir, wiki)
    }

    #[test]
    fn caches_backlinks_refreshes_in_background_and_evicts_on_idle() {
        let (dir, wiki) = temp_wiki("dual-timer");
        wiki.write_page("a", "Links to [[b]] and [[b]] and [[wanted]].")
            .unwrap();
        wiki.write_page("b", "Target page.").unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let idx = PageIndex {
                inner: Arc::new(Mutex::new(IndexState::default())),
                stale_after: Duration::from_millis(40),
                idle_evict_after: Duration::from_millis(120),
            };

            let bl_b = idx.backlinks_for(&wiki, "b");
            assert_eq!(bl_b.len(), 1);
            assert_eq!(bl_b[0].title, "a");

            let bl_missing = idx.backlinks_for(&wiki, "wanted");
            assert_eq!(bl_missing.len(), 1);
            assert_eq!(bl_missing[0].title, "a");

            let _ = idx.topbar(&wiki);
            let _ = idx.shares_for_page(&wiki, "b");

            wiki.write_page("c", "Now links to [[b]].").unwrap();
            idx.refresh_backlinks_in_background(&wiki);
            for _ in 0..50 {
                if idx.backlinks_for(&wiki, "b").len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(idx.backlinks_for(&wiki, "b").len(), 2);

            tokio::time::sleep(Duration::from_millis(180)).await;
            let st = lock_state(&idx.inner);
            assert!(st.paths.is_none());
            assert!(st.config.is_none());
            assert!(st.shares.is_none());
            assert!(st.backlinks.is_none());
            assert!(!st.idle_timer_armed);
        });

        let _ = fs::remove_dir_all(&dir);
    }
}
