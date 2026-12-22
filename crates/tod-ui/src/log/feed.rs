//! The log files, followed for the whole app: one reader
//! (`tod_core::logging::reader`) polled off the UI thread, and word of each
//! change to every window. Reading, searching and marking all happen on the
//! worker threads; a window only holds what it shows.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tod_core::logging::reader::{Entry, Filter, Reader, Source, Unseen};
use tokio::{runtime::Handle, sync::watch, task::JoinHandle};

/// How often the files are looked at.
const EVERY: Duration = Duration::from_secs(1);

/// What a window is told when the logs change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// Rises whenever there are entries not read before.
    pub serial: u64,
    pub unseen: Unseen,
    /// Why a log could not be read.
    pub error: Option<String>,
    /// The files hold older entries than the ones that can be shown.
    pub older: bool,
}

#[derive(Clone)]
pub struct Feed {
    reader: Arc<Mutex<Reader>>,
    news: Arc<watch::Sender<News>>,
    handle: Handle,
    /// Where each source's entries are, to say so.
    places: Arc<Vec<(Source, PathBuf)>>,
    root: Arc<PathBuf>,
}

impl Feed {
    /// Follow the logs of the data root `root`. What was logged since
    /// `launched`, when this program started, is new to the user: the daemon
    /// it starts can fail before there is a feed.
    pub fn start(root: &Path, launched: chrono::DateTime<chrono::Utc>, handle: Handle) -> Self {
        let reader = Reader::new(root, launched);
        let places = Source::ALL.into_iter().map(|source| (source, reader.place(source))).collect();
        let feed = Self {
            reader: Arc::new(Mutex::new(reader)),
            news: Arc::new(watch::Sender::new(News::default())),
            handle,
            places: Arc::new(places),
            root: Arc::new(root.to_path_buf()),
        };
        let polled = feed.clone();
        feed.handle.spawn(async move {
            loop {
                let work = polled.clone();
                if let Err(error) = polled.handle.spawn_blocking(move || work.poll()).await {
                    // The reader broke: say so and stop, rather than show a log that no longer moves.
                    tracing::error!("The log reader stopped. {error}");
                    polled.news.send_modify(|news| news.error = Some(format!("The log reader stopped. {error}")));
                    return;
                }
                tokio::time::sleep(EVERY).await;
            }
        });
        feed
    }

    fn reader(&self) -> MutexGuard<'_, Reader> {
        // A panic while it was held leaves entries that can still be shown.
        self.reader.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn poll(&self) {
        let mut reader = self.reader();
        let (changed, error) = match reader.poll() {
            Ok(changed) => (changed, None),
            Err(error) => (true, Some(format!("Could not read a log. {error}"))),
        };
        self.tell(&reader, changed, error);
    }

    fn tell(&self, reader: &Reader, changed: bool, error: Option<String>) {
        let (unseen, older) = (reader.unseen(), reader.has_older());
        self.news.send_if_modified(|news| {
            let next = News { serial: news.serial + u64::from(changed), unseen, error, older };
            let differs = *news != next;
            *news = next;
            differs
        });
    }

    pub fn news(&self) -> watch::Receiver<News> {
        self.news.subscribe()
    }

    /// What `filter` admits, newest first.
    pub fn entries(&self, filter: Filter) -> JoinHandle<Vec<Arc<Entry>>> {
        let feed = self.clone();
        self.handle.spawn_blocking(move || feed.reader().entries(&filter))
    }

    /// The user has seen every entry read so far.
    pub fn mark_seen(&self) {
        let feed = self.clone();
        self.handle.spawn_blocking(move || {
            let mut reader = feed.reader();
            reader.mark_seen();
            let error = feed.news.borrow().error.clone();
            feed.tell(&reader, false, error);
        });
    }

    pub fn places(&self) -> &[(Source, PathBuf)] {
        &self.places
    }

    /// Where the entries of `source` (all when none) are, the data root said once.
    pub fn whereabouts(&self, source: Option<Source>) -> String {
        let files: Vec<String> = self
            .places
            .iter()
            .filter(|(each, _)| source.is_none_or(|source| source == *each))
            .map(|(_, place)| place.strip_prefix(&*self.root).unwrap_or(place).display().to_string())
            .collect();
        format!("{} in {}", files.join(", "), self.root.display())
    }
}
