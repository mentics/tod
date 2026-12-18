//! Saved views: a named layout per window. Every change saves itself
//! (REQ-SAVE-01), so the store writes its file after each mutation and reports a
//! failure instead of dropping it.

use super::layout::Layout;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SavedView {
    pub name: String,
    pub layout: Layout,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Views {
    views: Vec<SavedView>,
    current: usize,
    /// Starter views already offered: each is added once, so one the user
    /// deleted is not put back.
    #[serde(default)]
    offered: Vec<String>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    Taken,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NameError::Empty => f.write_str("A view needs a name."),
            NameError::Taken => f.write_str("A view with that name already exists."),
        }
    }
}

impl Views {
    /// A store holding only `starter`, named "Default".
    pub fn new(starter: Layout) -> Self {
        Views {
            views: vec![SavedView { name: "Default".into(), layout: starter }],
            current: 0,
            offered: Vec::new(),
            path: None,
        }
    }

    /// Add each of `starters` the store has not offered yet, after its own
    /// views. Saved when anything was added.
    pub fn offer(&mut self, starters: Vec<SavedView>) -> io::Result<()> {
        let mut added = false;
        for starter in starters {
            if self.offered.contains(&starter.name) {
                continue;
            }
            self.offered.push(starter.name.clone());
            if !self.views.iter().any(|view| view.name == starter.name) {
                self.views.push(starter);
            }
            added = true;
        }
        if added { self.save() } else { Ok(()) }
    }

    /// Load `path` or, when it does not exist yet, start from `starter`. A file that
    /// exists and cannot be read is an error, never replaced silently.
    pub fn open(path: &Path, starter: Layout) -> io::Result<Self> {
        let mut views = match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str::<Views>(&text)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", path.display())))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Views::new(starter),
            Err(error) => return Err(error),
        };
        if views.views.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} holds no views", path.display())));
        }
        views.current = views.current.min(views.views.len() - 1);
        views.path = Some(path.to_path_buf());
        Ok(views)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.views.iter().map(|view| view.name.as_str())
    }

    pub fn current_name(&self) -> &str {
        &self.views[self.current].name
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn layout(&self) -> &Layout {
        &self.views[self.current].layout
    }

    pub fn len(&self) -> usize {
        self.views.len()
    }

    /// Replace the current view's layout and save.
    pub fn update(&mut self, layout: Layout) -> io::Result<()> {
        self.views[self.current].layout = layout;
        self.save()
    }

    pub fn switch(&mut self, index: usize) -> io::Result<()> {
        if index < self.views.len() && index != self.current {
            self.current = index;
            self.save()?;
        }
        Ok(())
    }

    /// New view, empty or a copy of the view at `copy_of`; it becomes current.
    pub fn create(&mut self, name: &str, copy_of: Option<usize>) -> Result<io::Result<()>, NameError> {
        let name = self.check(name, None)?;
        let layout = copy_of.and_then(|i| self.views.get(i)).map_or_else(Layout::empty, |view| view.layout.clone());
        self.views.push(SavedView { name, layout });
        self.current = self.views.len() - 1;
        Ok(self.save())
    }

    pub fn rename(&mut self, name: &str) -> Result<io::Result<()>, NameError> {
        let name = self.check(name, Some(self.current))?;
        self.views[self.current].name = name;
        Ok(self.save())
    }

    /// Delete the current view; the previous one opens. The last view stays.
    pub fn delete(&mut self) -> io::Result<bool> {
        if self.views.len() < 2 {
            return Ok(false);
        }
        self.views.remove(self.current);
        self.current = self.current.saturating_sub(1);
        self.save()?;
        Ok(true)
    }

    fn check(&self, name: &str, except: Option<usize>) -> Result<String, NameError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(NameError::Empty);
        }
        let taken = self
            .views
            .iter()
            .enumerate()
            .any(|(i, view)| Some(i) != except && view.name.eq_ignore_ascii_case(name));
        if taken { Err(NameError::Taken) } else { Ok(name.to_string()) }
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Views {
        Views::new(Layout::starter("design"))
    }

    #[test]
    fn a_starter_view_is_offered_once() {
        let mut views = Views::new(Layout::pair("design"));
        let starter = || vec![SavedView { name: "Shepherding".into(), layout: Layout::empty() }];
        views.offer(starter()).unwrap();
        assert_eq!(views.len(), 2);
        views.offer(starter()).unwrap();
        assert_eq!(views.len(), 2, "offered once");
        views.views.pop();
        views.offer(starter()).unwrap();
        assert_eq!(views.len(), 1, "a deleted starter view is not put back");
    }

    #[test]
    fn create_copies_or_starts_empty() {
        let mut views = store();
        views.create("Review", Some(0)).unwrap().unwrap();
        assert_eq!(views.layout().len(), 3);
        views.create("Blank", None).unwrap().unwrap();
        assert_eq!(views.layout().len(), 1);
        assert_eq!(views.current_name(), "Blank");
    }

    #[test]
    fn names_are_unique_and_non_empty() {
        let mut views = store();
        assert_eq!(views.create("  ", None).unwrap_err(), NameError::Empty);
        assert_eq!(views.create("default", None).unwrap_err(), NameError::Taken);
        assert_eq!(views.rename("Default").map(|_| ()), Ok(()));
    }

    #[test]
    fn delete_opens_previous_and_keeps_last() {
        let mut views = store();
        assert!(!views.delete().unwrap());
        views.create("Two", None).unwrap().unwrap();
        assert!(views.delete().unwrap());
        assert_eq!(views.current_name(), "Default");
    }

    #[test]
    fn saves_itself_and_reloads() {
        let dir = tod_scratch();
        let path = dir.join("views.json");
        let mut views = Views::open(&path, Layout::pair("design")).unwrap();
        let mut layout = views.layout().clone();
        layout.split(super::super::layout::Axis::Vertical);
        views.update(layout.clone()).unwrap();
        views.create("Second", None).unwrap().unwrap();
        let reopened = Views::open(&path, Layout::empty()).unwrap();
        assert_eq!(reopened.current_name(), "Second");
        assert_eq!(reopened.len(), 2);
        let mut reopened = reopened;
        reopened.switch(0).unwrap();
        assert_eq!(reopened.layout(), &layout);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_a_reset() {
        let dir = tod_scratch();
        let path = dir.join("views.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(Views::open(&path, Layout::empty()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
        std::fs::remove_dir_all(dir).ok();
    }

    fn tod_scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tod-zgx-views-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
