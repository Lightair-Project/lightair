//! The undo and redo history, kept small (E2-13): a step's parts (the media, each canvas and
//! compound clip, the multicams, the variables) are shared with the step below it wherever they're
//! the same, so a long history holds each unchanged canvas once instead of once a step. A step is
//! put back together whole only when it's undone or redone.

use std::collections::BTreeMap;
use std::sync::Arc;

use lightair_model::Id;
use lightair_render::multicam::Multicam;
use lightair_render::sequence::{Canvas, Media, Variable};

use super::{FileEdit, Version};

/// A [`Version`] as the history keeps it.
#[derive(Clone)]
pub(super) struct Step {
    pub(super) media: Arc<Vec<Media>>,
    pub(super) proxies: bool,
    pub(super) canvases: Vec<Arc<Canvas>>,
    pub(super) compounds: Vec<Arc<Canvas>>,
    multicams: Arc<Vec<Multicam>>,
    variables: Arc<Vec<Variable>>,
    values: Arc<BTreeMap<String, serde_json::Value>>,
    pub(super) canvas: Id,
    pub(super) files: Vec<FileEdit>,
}

/// `now`, or the part of `near` that's the same (shared, not copied).
fn shared<T: PartialEq>(now: T, near: Option<&Arc<T>>) -> Arc<T> {
    match near {
        Some(a) if **a == now => a.clone(),
        _ => Arc::new(now),
    }
}

impl Step {
    /// `v`, sharing what's the same with `below` (the step under it).
    fn of(v: Version, below: Option<&Step>) -> Step {
        let canvases = |now: Vec<Canvas>, then: Option<&Vec<Arc<Canvas>>>| -> Vec<Arc<Canvas>> {
            now.into_iter()
                .map(|c| {
                    let near = then.and_then(|t| t.iter().find(|o| o.id == c.id));
                    shared(c, near)
                })
                .collect()
        };
        Step {
            media: shared(v.media, below.map(|b| &b.media)),
            proxies: v.proxies,
            canvases: canvases(v.canvases, below.map(|b| &b.canvases)),
            compounds: canvases(v.compounds, below.map(|b| &b.compounds)),
            multicams: shared(v.multicams, below.map(|b| &b.multicams)),
            variables: shared(v.variables, below.map(|b| &b.variables)),
            values: shared(v.values, below.map(|b| &b.values)),
            canvas: v.canvas,
            files: v.files,
        }
    }

    /// The whole project as the step has it (its parts copied out where they're still shared).
    fn version(self) -> Version {
        Version {
            media: Arc::unwrap_or_clone(self.media),
            proxies: self.proxies,
            canvases: self.canvases.into_iter().map(Arc::unwrap_or_clone).collect(),
            compounds: self.compounds.into_iter().map(Arc::unwrap_or_clone).collect(),
            multicams: Arc::unwrap_or_clone(self.multicams),
            variables: Arc::unwrap_or_clone(self.variables),
            values: Arc::unwrap_or_clone(self.values),
            canvas: self.canvas,
            files: self.files,
        }
    }
}

/// One way of the history (back or forward), the newest step last.
#[derive(Default)]
pub(super) struct Steps(Vec<Step>);

impl Steps {
    /// `v` on top, sharing what's unchanged with the step below.
    pub(super) fn push(&mut self, v: Version) {
        let step = Step::of(v, self.0.last());
        self.0.push(step);
    }

    /// The newest step, whole.
    pub(super) fn pop(&mut self) -> Option<Version> {
        self.0.pop().map(Step::version)
    }

    pub(super) fn last(&self) -> Option<&Step> {
        self.0.last()
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, Step> {
        self.0.iter()
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}
