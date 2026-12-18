//! Saved views: a named layout per window. Every change saves itself
//! (REQ-SAVE-01) to the data root's `saved_views` (`tod_store::saved_views`)
//! through a [`Sink`], which reports a failure instead of dropping it.

use super::layout::Layout;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path, rc::Rc};

/// Where every change goes: all the views, in order, and the current one's name.
#[derive(Clone)]
pub struct Sink(pub Rc<dyn Fn(&[SavedView], &str)>);

impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sink")
    }
}

impl PartialEq for Sink {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// What a new data root starts with: shipped configuration, copied once.
pub const SHIPPED: &str = include_str!("../../defaults/views.json");

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SavedView {
    pub name: String,
    pub layout: Layout,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Views {
    views: Vec<SavedView>,
    current: usize,
    #[serde(skip)]
    sink: Option<Sink>,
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
            sink: None,
        }
    }

    /// The shipped views (`defaults/views.json`): what a new data root starts with.
    pub fn shipped() -> Self {
        serde_json::from_str(SHIPPED).expect("defaults/views.json is a valid set of views")
    }

    /// A views file from before views were kept in the data root's database
    /// (`zgx-views.json`), if there is one. One that cannot be read is an error.
    pub fn legacy(path: &Path) -> io::Result<Option<Self>> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let views: Views = serde_json::from_str(&text)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", path.display())))?;
                Ok((!views.views.is_empty()).then_some(views))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The views as stored: each layout is the app's JSON. A layout that cannot
    /// be read is an error naming the view.
    pub fn from_rows(rows: Vec<(String, serde_json::Value)>, current: Option<&str>) -> Result<Self, String> {
        let mut views = Vec::new();
        for (name, layout) in rows {
            let layout = serde_json::from_value(layout).map_err(|error| format!("The view {name} cannot be read: {error}"))?;
            views.push(SavedView { name, layout });
        }
        if views.is_empty() {
            return Err("The data root has no views.".into());
        }
        let current = current.and_then(|name| views.iter().position(|v| v.name == name)).unwrap_or(0);
        Ok(Views { views, current, sink: None })
    }

    /// Take the views another process saved (`rows`, and the `stored_current`
    /// it shows). The window's current view and its layout stay as they are;
    /// when that view is gone (deleted or renamed elsewhere) the stored current
    /// view, else the first, opens instead, and the notice says so. Nothing is
    /// saved: this is what is already stored.
    pub fn reload(
        &mut self,
        rows: Vec<(String, serde_json::Value)>,
        stored_current: Option<&str>,
    ) -> Result<Option<String>, String> {
        let kept = self.current_name().to_string();
        let kept_layout = self.layout().clone();
        let mut fresh = Views::from_rows(rows, stored_current)?;
        match fresh.views.iter().position(|view| view.name == kept) {
            Some(index) => {
                fresh.views[index].layout = kept_layout;
                fresh.current = index;
                *self = Views { sink: self.sink.take(), ..fresh };
                Ok(None)
            }
            None => {
                let now = fresh.current_name().to_string();
                *self = Views { sink: self.sink.take(), ..fresh };
                Ok(Some(format!("The view {kept} was removed elsewhere. Showing {now}.")))
            }
        }
    }

    /// Every view as stored: its name and its layout as the app's JSON.
    pub fn rows(&self) -> Vec<(String, serde_json::Value)> {
        self.views
            .iter()
            .map(|view| (view.name.clone(), serde_json::to_value(&view.layout).expect("a layout is JSON")))
            .collect()
    }

    /// Save every change through `sink` from now on.
    pub fn saving_to(mut self, sink: Sink) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Bring layouts saved before collections had ids of their own up to date:
    /// a collection id no saved collection has becomes `replacement`, and a
    /// Resolve blockers or Shepherd slot with no source takes `sources`' one,
    /// and a Lifecycle or Workflows slot (now pages of Settings) is emptied.
    /// Saved when anything changed.
    pub fn upgrade(
        &mut self,
        known: &[String],
        replacement: &str,
        sources: &[(super::layout::Panel, &str)],
    ) -> io::Result<()> {
        let before = self.views.clone();
        for view in &mut self.views {
            let slots: Vec<_> = view.layout.slots().collect();
            for slot in slots {
                match view.layout.panel(slot).cloned() {
                    Some(super::layout::Panel::Collection(id)) if !known.contains(&id) => {
                        view.layout.rename_collection(&id, replacement);
                    }
                    Some(super::layout::Panel::Lifecycle | super::layout::Panel::Workflows) => {
                        view.layout.set_panel(slot, None);
                    }
                    Some(panel) if view.layout.source(slot).is_none() => {
                        if let Some((_, id)) = sources.iter().find(|(kind, _)| *kind == panel) {
                            view.layout.set_source(slot, id);
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.views != before { self.save() } else { Ok(()) }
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

    /// Replace the current view's layout without saving, for the moments of a
    /// drag; [`Views::flush`] saves where the drag ends.
    pub fn update_unsaved(&mut self, layout: Layout) {
        self.views[self.current].layout = layout;
    }

    /// Save now: the end of a drag.
    pub fn flush(&self) -> io::Result<()> {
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
        if let Some(sink) = &self.sink {
            (sink.0)(&self.views, &self.views[self.current].name);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Views {
        Views::new(Layout::starter("design"))
    }

    #[test]
    fn the_shipped_views_are_default_blockers_and_shepherding() {
        let views = Views::shipped();
        assert_eq!(views.names().collect::<Vec<_>>(), ["Default", "Resolve blockers", "Shepherding"]);
    }

    #[test]
    fn upgrade_empties_lifecycle_and_workflows_slots() {
        let mut views = store();
        let mut layout = views.layout().clone();
        let slot = layout.slots().next().unwrap();
        layout.set_panel(slot, Some(super::super::layout::Panel::Workflows));
        views.update(layout).unwrap();
        views.upgrade(&[], "all-items", &[]).unwrap();
        assert_eq!(views.layout().panel(slot), None, "Workflows is a Settings page now");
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
    fn every_change_goes_to_the_sink_and_reads_back() {
        let saved: Rc<std::cell::RefCell<Vec<(Vec<SavedView>, String)>>> = Default::default();
        let log = saved.clone();
        let mut views = Views::shipped().saving_to(Sink(Rc::new(move |all, current| {
            log.borrow_mut().push((all.to_vec(), current.to_string()));
        })));
        let mut layout = views.layout().clone();
        layout.split(super::super::layout::Axis::Vertical);
        views.update(layout.clone()).unwrap();
        views.create("Second", None).unwrap().unwrap();
        let (all, current) = saved.borrow().last().cloned().unwrap();
        assert_eq!(current, "Second");
        let rows = all.iter().map(|v| (v.name.clone(), serde_json::to_value(&v.layout).unwrap())).collect();
        let mut reread = Views::from_rows(rows, Some(&current)).unwrap();
        assert_eq!(reread.len(), 4, "the three shipped views and the new one");
        reread.switch(0).unwrap();
        assert_eq!(reread.layout(), &layout);
    }

    #[test]
    fn a_reload_keeps_the_current_view_and_replaces_a_deleted_one() {
        let mut views = Views::shipped();
        views.switch(2).unwrap();
        let rows = |names: &[&str]| -> Vec<(String, serde_json::Value)> {
            names.iter().map(|n| (n.to_string(), serde_json::to_value(Layout::empty()).unwrap())).collect()
        };
        let own = views.layout().clone();
        let notice = views.reload(rows(&["Default", "Shepherding", "New"]), Some("Default")).unwrap();
        assert_eq!(notice, None);
        assert_eq!(views.current_name(), "Shepherding");
        assert_eq!(views.layout(), &own, "the slots stay put");
        assert_eq!(views.len(), 3);
        let notice = views.reload(rows(&["Default", "New"]), Some("New")).unwrap();
        assert!(notice.unwrap().contains("Shepherding"));
        assert_eq!(views.current_name(), "New");
        assert!(views.reload(Vec::new(), None).is_err());
    }

    #[test]
    fn a_corrupt_legacy_file_is_an_error() {
        let dir = tod_scratch();
        let path = dir.join("views.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(Views::legacy(&path).is_err());
        assert!(Views::legacy(&dir.join("none.json")).unwrap().is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    fn tod_scratch() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tod-zgx-views-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
