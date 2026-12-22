//! Where a raw take's overlays go in the videos they share. Every overlay is recorded at its own
//! full size; a sheet is as big as what's in it when it starts, and never changes after.

use lightair_model::Id;

/// Places start on this grid (the codec's blocks), with at least [`GAP`] see-through pixels
/// between them, so no overlay's coding touches its neighbour's.
const GRID: u32 = 16;
const GAP: u32 = 16;
/// A sheet's longest side, and its most pixels: what Macs' HEVC encoders take with transparency
/// at 60 frames a second (level 5.2).
const SIDE: u32 = 4096;
const PIXELS: u64 = 8_912_896;
/// A place whose overlay hasn't shown for this long may be taken by another (a scene switch's
/// transition, still showing it, is over).
pub const LET_GO_MS: u64 = 5_000;

/// A box: left, top, width, height.
pub type At = [u32; 4];

/// A sheet laid out: its size, and which overlay goes where.
type Laid = ((u32, u32), Vec<(usize, At)>);

/// The next free position on the grid past `edge`.
fn past(edge: u32) -> u32 {
    (edge + GAP).div_ceil(GRID) * GRID
}

/// Whether two boxes are closer than a gap.
fn meet(a: &At, b: &At) -> bool {
    let apart = |i: usize| a[i] >= b[i] + b[i + 2] + GAP || b[i] >= a[i] + a[i + 2] + GAP;
    !apart(0) && !apart(1)
}

/// A place `size` big clear of `taken`, inside `within`: the highest, then the leftmost.
fn free(size: (u32, u32), taken: &[At], within: (u32, u32)) -> Option<At> {
    let edges = |i: usize| {
        let mut v: Vec<u32> = std::iter::once(0).chain(taken.iter().map(|t| past(t[i] + t[i + 2]))).collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let xs = edges(0);
    for y in edges(1) {
        for x in &xs {
            let at = [*x, y, size.0, size.1];
            if x + size.0 <= within.0 && y + size.1 <= within.1 && !taken.iter().any(|t| meet(t, &at)) {
                return Some(at);
            }
        }
    }
    None
}

/// `sizes` laid out in as few sheets as they fit, each as small as they allow: each sheet's size
/// and its places (which of `sizes`, where).
pub fn pack(sizes: &[(u32, u32)]) -> Vec<Laid> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse((sizes[*i].1, sizes[*i].0)));
    let mut out = Vec::new();
    while !order.is_empty() {
        // tried at every width its contents could make, keeping the most in, then the least area
        let mut widths: Vec<u32> = Vec::new();
        for i in &order {
            let more: Vec<u32> = widths.iter().map(|w| past(*w) + sizes[*i].0).filter(|w| *w <= SIDE).collect();
            widths.push(sizes[*i].0);
            widths.extend(more);
            widths.sort_unstable();
            widths.dedup();
            // (many overlays make many widths: enough of them)
            while widths.len() > 64 {
                let mut k = 0;
                widths.retain(|_| {
                    k += 1;
                    k % 2 == 0
                });
            }
        }
        let best = widths
            .into_iter()
            .map(|width| {
                let mut places: Vec<(usize, At)> = Vec::new();
                for i in &order {
                    let taken: Vec<At> = places.iter().map(|p| p.1).collect();
                    if let Some(at) = free(sizes[*i], &taken, (width, SIDE)) {
                        let (w, h) = extent(places.iter().map(|p| p.1).chain([at]));
                        if w as u64 * h as u64 <= PIXELS || places.is_empty() {
                            places.push((*i, at));
                        }
                    }
                }
                (extent(places.iter().map(|p| p.1)), places)
            })
            .filter(|(_, places)| !places.is_empty())
            .min_by_key(|((w, h), places)| (std::cmp::Reverse(places.len()), *w as u64 * *h as u64));
        // (one wider than a sheet may be: a sheet of its own)
        let (size, places) = best.unwrap_or_else(|| {
            let i = order[0];
            (sizes[i], vec![(i, [0, 0, sizes[i].0, sizes[i].1])])
        });
        order.retain(|i| !places.iter().any(|(p, _)| p == i));
        out.push((size, places));
    }
    out
}

fn extent(places: impl Iterator<Item = At>) -> (u32, u32) {
    places.fold((0, 0), |(w, h), [x, y, pw, ph]| (w.max(x + pw), h.max(y + ph)))
}

/// A sheet being recorded.
#[derive(Debug)]
pub struct Sheet {
    /// Its feed (its recording's key), and the scene drawn for it.
    pub key: Id,
    pub scene: Id,
    pub fps: (u32, u32),
    pub file: std::path::PathBuf,
    pub size: (u32, u32),
    pub places: Vec<Place>,
}

/// An overlay's place in a sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub source: Id,
    pub at: At,
    /// Since when its overlay hasn't shown (the take's clock; `None`: it shows).
    pub hidden_ms: Option<u64>,
}

impl Sheet {
    /// A place for `size`: what's free, or was let go (its overlay not shown for a while), at
    /// `now_ms`; the overlays that lose theirs.
    pub fn take(&mut self, source: Id, size: (u32, u32), now_ms: u64) -> Option<(At, Vec<Id>)> {
        let kept: Vec<At> = self.places.iter().filter(|p| !p.let_go(now_ms)).map(|p| p.at).collect();
        // empty room first: nothing is lost
        let all: Vec<At> = self.places.iter().map(|p| p.at).collect();
        let at = free(size, &all, self.size).or_else(|| free(size, &kept, self.size))?;
        let lost: Vec<Id> = self.places.iter().filter(|p| meet(&p.at, &at)).map(|p| p.source).collect();
        self.places.retain(|p| !lost.contains(&p.source));
        self.places.push(Place { source, at, hidden_ms: None });
        Some((at, lost))
    }

    /// Which of its overlays show now.
    pub fn note(&mut self, showing: &[Id], now_ms: u64) {
        for p in &mut self.places {
            p.hidden_ms = if showing.contains(&p.source) { None } else { p.hidden_ms.or(Some(now_ms)) };
        }
    }
}

impl Place {
    fn let_go(&self, now_ms: u64) -> bool {
        self.hidden_ms.is_some_and(|t| now_ms >= t + LET_GO_MS)
    }
}

#[cfg(test)]
mod tests;
