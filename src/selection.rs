//! Which projects are selected in the list, and how clicks and arrow keys
//! change that, like a file explorer: click, Ctrl-click, Shift-click.
//!
//! `order` is always the list as last drawn: project ids top to bottom. A
//! project can appear more than once (e.g. as a favorite and in its folder),
//! so positions, not just ids, are remembered.

use std::collections::BTreeSet;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Selection {
    ids: BTreeSet<i64>,
    /// Where Shift-click ranges start: a project id and its list position.
    anchor: Option<(i64, usize)>,
}

impl Selection {
    pub fn ids(&self) -> &BTreeSet<i64> {
        &self.ids
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn contains(&self, id: i64) -> bool {
        self.ids.contains(&id)
    }

    /// The only selected project, if exactly one is selected.
    pub fn single(&self) -> Option<i64> {
        (self.ids.len() == 1).then(|| *self.ids.first().expect("one id"))
    }

    pub fn clear(&mut self) {
        self.ids.clear();
    }

    /// Select just `id`, anchored where it appears in `order` (if it does).
    pub fn set_one(&mut self, id: i64, order: &[i64]) {
        let index = order.iter().position(|x| *x == id).unwrap_or(0);
        self.anchor = Some((id, index));
        self.ids = BTreeSet::from([id]);
    }

    /// Select exactly `ids`, with no anchor.
    pub fn set(&mut self, ids: impl IntoIterator<Item = i64>) {
        self.ids = ids.into_iter().collect();
        self.anchor = None;
    }

    /// Keep only the ids for which `keep` is true (e.g. ones that still exist).
    pub fn retain(&mut self, keep: impl FnMut(&i64) -> bool) {
        self.ids.retain(keep);
    }

    pub fn select_all(&mut self, order: &[i64]) {
        self.ids = order.iter().copied().collect();
    }

    /// A click on the row at `index` of `order` (which shows `id`).
    ///
    /// - plain: select only it
    /// - Ctrl: add it, or remove it if already selected
    /// - Shift: select the range from the anchor to it (Ctrl+Shift adds the
    ///   range to the selection). The anchor stays put, as in Explorer.
    pub fn click(&mut self, id: i64, index: usize, ctrl: bool, shift: bool, order: &[i64]) {
        if shift
            && let Some(start) = self.anchor_index(order)
            && index < order.len()
        {
            let range = &order[start.min(index)..=start.max(index)];
            if !ctrl {
                self.ids.clear();
            }
            self.ids.extend(range.iter().copied());
            return;
        }
        if ctrl {
            if !self.ids.remove(&id) {
                self.ids.insert(id);
            }
        } else {
            self.ids = BTreeSet::from([id]);
        }
        self.anchor = Some((id, index));
    }

    /// Arrow keys: select the project `delta` rows away from the anchor and
    /// return it. If the anchored project has left the list (say its new
    /// status is hidden), moving down picks the row that took its place.
    pub fn step(&mut self, delta: i32, order: &[i64]) -> Option<i64> {
        let last = order.len().checked_sub(1)?;
        let target = match self.anchor {
            None => 0,
            Some((_, idx)) => match self.anchor_index(order) {
                Some(i) => (i as i64 + delta as i64).clamp(0, last as i64) as usize,
                None if delta > 0 => idx.min(last),
                None => idx.saturating_sub(1).min(last),
            },
        };
        let id = order[target];
        self.anchor = Some((id, target));
        self.ids = BTreeSet::from([id]);
        Some(id)
    }

    /// The anchor's position in `order`: where it was, if the same project is
    /// still there, otherwise wherever that project now appears.
    fn anchor_index(&self, order: &[i64]) -> Option<usize> {
        let (id, idx) = self.anchor?;
        if order.get(idx) == Some(&id) {
            Some(idx)
        } else {
            order.iter().position(|x| *x == id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(s: &Selection) -> Vec<i64> {
        s.ids().iter().copied().collect()
    }

    const ORDER: [i64; 6] = [10, 20, 30, 40, 50, 60];

    #[test]
    fn click_ctrl_and_shift() {
        let mut s = Selection::default();
        s.click(20, 1, false, false, &ORDER);
        assert_eq!(s.single(), Some(20));
        s.click(40, 3, true, false, &ORDER);
        assert_eq!(ids(&s), vec![20, 40]);
        s.click(20, 1, true, false, &ORDER);
        assert_eq!(ids(&s), vec![40]);

        // Shift selects from the anchor (the last plain or Ctrl click).
        s.click(30, 2, false, false, &ORDER);
        s.click(50, 4, false, true, &ORDER);
        assert_eq!(ids(&s), vec![30, 40, 50]);
        // ...and the anchor stays, so Shift upwards re-ranges from 30.
        s.click(10, 0, false, true, &ORDER);
        assert_eq!(ids(&s), vec![10, 20, 30]);
        // Ctrl+Shift adds a range.
        s.click(60, 5, true, false, &ORDER);
        s.click(50, 4, true, true, &ORDER);
        assert_eq!(ids(&s), vec![10, 20, 30, 50, 60]);
    }

    #[test]
    fn shift_without_anchor_is_a_plain_click() {
        let mut s = Selection::default();
        s.click(30, 2, false, true, &ORDER);
        assert_eq!(ids(&s), vec![30]);
    }

    #[test]
    fn anchor_follows_a_project_that_moved() {
        let mut s = Selection::default();
        s.click(30, 2, false, false, &ORDER);
        // The list was redrawn with 30 further down (e.g. a favorite added above).
        let order = [99, 10, 20, 30, 40];
        s.click(40, 4, false, true, &order);
        assert_eq!(ids(&s), vec![30, 40]);
    }

    #[test]
    fn duplicated_rows_range_by_position() {
        // 40 is a favorite: shown at the top and again in its folder.
        let order = [40, 10, 20, 30, 40, 50];
        let mut s = Selection::default();
        s.click(20, 2, false, false, &order);
        s.click(40, 4, false, true, &order);
        assert_eq!(ids(&s), vec![20, 30, 40]);
    }

    #[test]
    fn arrow_keys() {
        let mut s = Selection::default();
        assert_eq!(s.step(1, &[]), None);
        assert_eq!(s.step(1, &ORDER), Some(10), "no anchor starts at the top");
        assert_eq!(s.step(1, &ORDER), Some(20));
        assert_eq!(s.step(-1, &ORDER), Some(10));
        assert_eq!(s.step(-1, &ORDER), Some(10), "stops at the top");
        s.set_one(60, &ORDER);
        assert_eq!(s.step(1, &ORDER), Some(60), "stops at the bottom");

        // 30 is selected, then hidden by a status change: down lands on the
        // row that took its place, up on the one before.
        s.set_one(30, &ORDER);
        let without = [10, 20, 40, 50, 60];
        assert_eq!(s.step(1, &without), Some(40));
        s.set_one(30, &ORDER);
        assert_eq!(s.step(-1, &without), Some(20));
        assert_eq!(s.single(), Some(20));
    }

    #[test]
    fn select_all_and_set() {
        let mut s = Selection::default();
        s.select_all(&[1, 2, 2, 3]);
        assert_eq!(ids(&s), vec![1, 2, 3]);
        s.set([7, 8]);
        assert_eq!(ids(&s), vec![7, 8]);
        s.retain(|id| *id != 7);
        assert_eq!(s.single(), Some(8));
    }
}
