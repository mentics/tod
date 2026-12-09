//! Parts of an opening captured alongside the text that assembled them.

use std::fmt;
use std::ops::{Deref, Range};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::interview::context::estimate_tokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Fragment,
    RoleDoc,
    Skill,
    Guidance,
    CodebaseRules,
    Dynamic,
}

impl PartKind {
    fn key(self) -> &'static str {
        match self {
            Self::Fragment => "fragment",
            Self::RoleDoc => "role_doc",
            Self::Skill => "skill",
            Self::Guidance => "guidance",
            Self::CodebaseRules => "codebase_rules",
            Self::Dynamic => "dynamic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextPart {
    pub kind: PartKind,
    pub name: String,
    pub hash: Option<String>,
    pub tokens: i64,
    pub grown_guidance: bool,
    #[serde(skip)]
    span: Range<usize>,
}

#[derive(Debug, Default, Clone)]
pub struct OpeningContext {
    text: String,
    parts: Vec<ContextPart>,
}

impl OpeningContext {
    pub fn into_text(self) -> String {
        self.text
    }

    pub(crate) fn grown_text(&self) -> impl Iterator<Item = &str> {
        self.parts
            .iter()
            .filter(|part| part.grown_guidance)
            .map(|part| &self.text[part.span.clone()])
    }

    pub fn parts(&self) -> &[ContextPart] {
        &self.parts
    }

    pub(crate) fn stamp(
        &self,
        phase: String,
        launch: tod_agent::AgentLaunchOptions,
    ) -> tod_store::context_versions::Stamp {
        let parts = self
            .parts
            .iter()
            .map(|part| tod_store::context_versions::Part {
                kind: part.kind.key().into(),
                name: part.name.clone(),
                hash: part.hash.clone(),
                tokens: part.tokens,
                grown_guidance: part.grown_guidance,
            })
            .collect();
        tod_store::context_versions::Stamp {
            phase,
            launch,
            overlay_commit: None,
            tokens: estimate_tokens(&self.text),
            parts,
        }
    }

    pub(crate) fn separator(&mut self, text: &str) {
        self.text.push_str(text);
    }

    pub(crate) fn push(&mut self, kind: PartKind, name: impl Into<String>, text: &str) {
        self.push_with_identity(kind, name, text, text);
    }

    /// Count the full rendering. For a skill, the portable instruction text
    /// identifies the version even if the checkout path in its lead-in moves.
    pub(crate) fn push_with_identity(
        &mut self,
        kind: PartKind,
        name: impl Into<String>,
        text: &str,
        identity: &str,
    ) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.parts.push(ContextPart {
            kind,
            name: name.into(),
            hash: (kind != PartKind::Dynamic).then(|| format!("{:x}", Sha256::digest(identity))),
            tokens: estimate_tokens(text),
            span: start..self.text.len(),
            grown_guidance: matches!(
                kind,
                PartKind::Skill | PartKind::Guidance | PartKind::CodebaseRules
            ),
        });
    }

    pub(crate) fn dynamic(&mut self, name: &str, text: &str) {
        self.push(PartKind::Dynamic, name, text);
    }

    pub(crate) fn trim(&mut self) {
        let end = self.text.trim_end().len();
        let start = end - self.text[..end].trim_start().len();
        self.trim_to(start..end);
    }

    fn trim_to(&mut self, keep: Range<usize>) {
        for part in &mut self.parts {
            let start = part.span.start.clamp(keep.start, keep.end);
            let end = part.span.end.clamp(keep.start, keep.end);
            part.tokens = estimate_tokens(&self.text[start..end]);
            part.span = start - keep.start..end - keep.start;
        }
        self.text.truncate(keep.end);
        self.text.drain(..keep.start);
    }

    pub(crate) fn append_paragraph(&mut self, name: &str, text: &str) {
        self.trim_to(0..self.text.trim_end().len());
        self.separator("\n\n");
        self.dynamic(name, text);
    }

    pub(crate) fn push_dynamic_guidance(&mut self, name: &str, text: &str) {
        if !text.is_empty() {
            self.push(PartKind::Dynamic, name, text);
            self.parts
                .last_mut()
                .expect("part was just appended")
                .grown_guidance = true;
        }
    }

    pub(crate) fn extend(&mut self, mut other: Self) {
        let offset = self.text.len();
        self.text.push_str(&other.text);
        for part in &mut other.parts {
            part.span = part.span.start + offset..part.span.end + offset;
        }
        self.parts.extend(other.parts);
    }

    pub(crate) fn adjust_for_remote(mut self) -> Self {
        let Some(index) = self.parts.iter().position(|part| part.name == "data_root") else {
            return self;
        };
        let part = &mut self.parts[index];
        let adjusted = crate::dynamic::for_remote_agent(self.text[part.span.clone()].into());
        self.text.replace_range(part.span.clone(), &adjusted);
        let old_end = part.span.end;
        part.span.end = part.span.start + adjusted.len();
        part.tokens = estimate_tokens(&adjusted);
        let new_end = part.span.end;
        for part in &mut self.parts[index + 1..] {
            part.span = part.span.start - old_end + new_end..part.span.end - old_end + new_end;
        }
        self
    }
}

impl Deref for OpeningContext {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for OpeningContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}
