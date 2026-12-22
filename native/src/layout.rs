//! A terminal tab's panes: a tree of splits whose leaves are sessions
//! (design/README.md, Terminal: "per-tab layout tree").

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    /// Side by side: "split right".
    Row,
    /// Stacked: "split down".
    Column,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Pane(String),
    /// Two or more children, each with its share of the space (sizes sum to 1).
    Split { dir: Dir, children: Vec<Node>, sizes: Vec<f32> },
}

fn even(n: usize) -> Vec<f32> {
    vec![1.0 / n as f32; n]
}

impl Node {
    /// The sessions in it, left to right, top to bottom.
    pub fn panes(&self) -> Vec<String> {
        match self {
            Node::Pane(id) => vec![id.clone()],
            Node::Split { children, .. } => children.iter().flat_map(Node::panes).collect(),
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        match self {
            Node::Pane(p) => p == id,
            Node::Split { children, .. } => children.iter().any(|c| c.contains(id)),
        }
    }

    /// Puts `new` beside `target` (after it). A split the same way as its
    /// parent becomes another sibling, so three panes in a row share a third
    /// each; otherwise the pane turns into a split of its own.
    pub fn split(&mut self, target: &str, new: String, dir: Dir) -> bool {
        match self {
            Node::Pane(p) if p == target => {
                let old = std::mem::replace(self, Node::Pane(String::new()));
                *self = Node::Split { dir, children: vec![old, Node::Pane(new)], sizes: even(2) };
                true
            }
            Node::Pane(_) => false,
            Node::Split { dir: d, children, sizes } => {
                if *d == dir {
                    if let Some(i) = children.iter().position(|c| matches!(c, Node::Pane(p) if p == target)) {
                        children.insert(i + 1, Node::Pane(new));
                        *sizes = even(children.len());
                        return true;
                    }
                }
                children.iter_mut().any(|c| c.split(target, new.clone(), dir))
            }
        }
    }

    /// Takes a pane out; a split left with one child becomes that child.
    /// None when nothing is left.
    pub fn remove(self, id: &str) -> Option<Node> {
        match self {
            Node::Pane(p) if p == id => None,
            Node::Pane(_) => Some(self),
            Node::Split { dir, children, sizes } => {
                let (children, sizes): (Vec<_>, Vec<_>) =
                    children.into_iter().zip(sizes).filter_map(|(c, s)| c.remove(id).map(|c| (c, s))).unzip();
                match children.len() {
                    0 => None,
                    1 => children.into_iter().next(),
                    _ => {
                        let total: f32 = sizes.iter().sum();
                        Some(Node::Split { dir, children, sizes: sizes.iter().map(|s| s / total).collect() })
                    }
                }
            }
        }
    }

    /// Drops every pane `keep` says no to; None when nothing is left.
    pub fn retain(self, keep: &impl Fn(&str) -> bool) -> Option<Node> {
        self.panes().into_iter().filter(|p| !keep(p)).fold(Some(self), |n, p| n.and_then(|n| n.remove(&p)))
    }

    /// Puts `new` beside `target`, before it (left or above) or after it.
    /// As `split`: the same way as its parent adds a sibling.
    pub fn place(&mut self, target: &str, new: String, dir: Dir, before: bool) -> bool {
        match self {
            Node::Pane(p) if p == target => {
                let old = std::mem::replace(self, Node::Pane(String::new()));
                let children = if before { vec![Node::Pane(new), old] } else { vec![old, Node::Pane(new)] };
                *self = Node::Split { dir, children, sizes: even(2) };
                true
            }
            Node::Pane(_) => false,
            Node::Split { dir: d, children, sizes } => {
                if *d == dir
                    && let Some(i) = children.iter().position(|c| matches!(c, Node::Pane(p) if p == target))
                {
                    children.insert(if before { i } else { i + 1 }, Node::Pane(new));
                    *sizes = even(children.len());
                    return true;
                }
                children.iter_mut().any(|c| c.place(target, new.clone(), dir, before))
            }
        }
    }

    /// Swaps two panes' places.
    pub fn swap(&mut self, a: &str, b: &str) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        const HOLD: &str = "\0swap";
        self.replace(a, HOLD) && self.replace(b, a) && self.replace(HOLD, b)
    }

    /// The split at `path` (child indexes from here), if there is one.
    pub fn split_at_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
        match path.split_first() {
            None => matches!(self, Node::Split { .. }).then_some(self),
            Some((&i, rest)) => match self {
                Node::Split { children, .. } => children.get_mut(i)?.split_at_mut(rest),
                Node::Pane(_) => None,
            },
        }
    }

    /// Puts `new` in `old`'s place.
    pub fn replace(&mut self, old: &str, new: &str) -> bool {
        match self {
            Node::Pane(p) if p == old => {
                *p = new.to_string();
                true
            }
            Node::Pane(_) => false,
            Node::Split { children, .. } => children.iter_mut().any(|c| c.replace(old, new)),
        }
    }
}

/// A terminal tab: its panes and the one that has focus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub root: Node,
    pub focused: String,
}

impl Tab {
    pub fn new(id: String) -> Tab {
        Tab { root: Node::Pane(id.clone()), focused: id }
    }

    /// Removes a pane; false when the tab is now empty. Focus moves to the
    /// pane that took its place in the order.
    pub fn remove(&mut self, id: &str) -> bool {
        let order = self.root.panes();
        let Some(root) = std::mem::replace(&mut self.root, Node::Pane(String::new())).remove(id) else { return false };
        self.root = root;
        if self.focused == id {
            let at = order.iter().position(|p| p == id).unwrap_or(0);
            let left = self.root.panes();
            self.focused = left[at.min(left.len() - 1)].clone();
        }
        true
    }

    /// Moves pane `id` to `zone` of pane `target`: beside it, or, in the
    /// middle, into its place (the two swap). False when nothing moved.
    pub fn move_pane(&mut self, id: &str, target: &str, zone: Zone) -> bool {
        if id == target || !self.root.contains(id) || !self.root.contains(target) {
            return false;
        }
        let (dir, before) = match zone {
            Zone::Center => return self.root.swap(id, target),
            Zone::Left => (Dir::Row, true),
            Zone::Right => (Dir::Row, false),
            Zone::Top => (Dir::Column, true),
            Zone::Bottom => (Dir::Column, false),
        };
        let Some(mut root) = std::mem::replace(&mut self.root, Node::Pane(String::new())).remove(id) else { return false };
        let placed = root.place(target, id.to_string(), dir, before);
        self.root = root;
        self.focused = id.to_string();
        placed
    }

    /// The pane `by` places from the focused one, wrapping.
    pub fn step(&self, by: isize) -> String {
        let panes = self.root.panes();
        let at = panes.iter().position(|p| *p == self.focused).unwrap_or(0) as isize;
        panes[(at + by).rem_euclid(panes.len() as isize) as usize].clone()
    }
}

/// Where a dragged pane lands on another: beside one of its edges, or in
/// the middle to swap with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

/// The zone at (x, y), each 0..1 across the target pane: the nearest edge
/// within a third of the way in, else the middle.
pub fn zone_at(x: f32, y: f32) -> Zone {
    let edges = [(x, Zone::Left), (1.0 - x, Zone::Right), (y, Zone::Top), (1.0 - y, Zone::Bottom)];
    let (d, zone) = edges.into_iter().fold((f32::MAX, Zone::Center), |best, e| if e.0 < best.0 { e } else { best });
    if d < 0.3 { zone } else { Zone::Center }
}

/// Moves the boundary after child `i` to `at` (0..1 across the split),
/// keeping both neighbours at least `min` and the others as they are.
pub fn drag_boundary(sizes: &mut [f32], i: usize, at: f32, min: f32) {
    if i + 1 >= sizes.len() {
        return;
    }
    let pair = sizes[i] + sizes[i + 1];
    let start: f32 = sizes[..i].iter().sum();
    let min = min.min(pair / 2.0);
    let first = (at - start).clamp(min, pair - min);
    sizes[i] = first;
    sizes[i + 1] = pair - first;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str) -> Node {
        Node::Pane(id.into())
    }

    #[test]
    fn splitting_the_same_way_adds_a_sibling() {
        let mut n = p("a");
        assert!(n.split("a", "b".into(), Dir::Row));
        assert!(n.split("b", "c".into(), Dir::Row));
        assert_eq!(n, Node::Split { dir: Dir::Row, children: vec![p("a"), p("b"), p("c")], sizes: even(3) });
    }

    #[test]
    fn splitting_across_nests() {
        let mut n = p("a");
        n.split("a", "b".into(), Dir::Row);
        n.split("b", "c".into(), Dir::Column);
        assert_eq!(n.panes(), ["a", "b", "c"]);
        let Node::Split { children, .. } = &n else { panic!() };
        assert_eq!(children[1], Node::Split { dir: Dir::Column, children: vec![p("b"), p("c")], sizes: even(2) });
        assert!(!n.split("nope", "d".into(), Dir::Row));
    }

    #[test]
    fn removing_collapses_and_moves_focus() {
        let mut t = Tab::new("a".into());
        t.root.split("a", "b".into(), Dir::Row);
        t.root.split("b", "c".into(), Dir::Column);
        t.focused = "b".into();
        assert!(t.remove("b"));
        assert_eq!(t.focused, "c", "the next pane takes focus");
        assert_eq!(t.root, Node::Split { dir: Dir::Row, children: vec![p("a"), p("c")], sizes: vec![0.5, 0.5] });
        assert!(t.remove("c"));
        assert_eq!((t.root.clone(), t.focused.clone()), (p("a"), "a".to_string()));
        assert!(!t.remove("a"), "the tab is empty");
    }

    #[test]
    fn removing_keeps_the_others_shares() {
        let n = Node::Split { dir: Dir::Row, children: vec![p("a"), p("b"), p("c")], sizes: vec![0.5, 0.25, 0.25] };
        let Some(Node::Split { sizes, .. }) = n.remove("c") else { panic!() };
        assert_eq!(sizes, [0.5 / 0.75, 0.25 / 0.75]);
    }

    #[test]
    fn retaining_prunes_and_collapses() {
        let mut n = p("a");
        n.split("a", "b".into(), Dir::Row);
        n.split("b", "c".into(), Dir::Column);
        assert_eq!(n.clone().retain(&|id| id != "b"), Some(Node::Split { dir: Dir::Row, children: vec![p("a"), p("c")], sizes: vec![0.5, 0.5] }));
        assert_eq!(n.retain(&|_| false), None);
    }

    #[test]
    fn dragging_a_boundary_moves_only_its_neighbours() {
        let mut s = vec![0.25, 0.25, 0.5];
        drag_boundary(&mut s, 1, 0.6, 0.05);
        assert!((s[0] - 0.25).abs() < 1e-6 && (s[1] - 0.35).abs() < 1e-6 && (s[2] - 0.4).abs() < 1e-6, "{s:?}");
        drag_boundary(&mut s, 0, -1.0, 0.1);
        assert!((s[0] - 0.1).abs() < 1e-6 && (s[1] - 0.5).abs() < 1e-6, "clamped at the minimum: {s:?}");
        drag_boundary(&mut s, 2, 0.9, 0.1);
        assert!((s.iter().sum::<f32>() - 1.0).abs() < 1e-6, "the last child has no boundary after it");
    }

    #[test]
    fn zones_by_where_the_pane_is_dropped() {
        assert_eq!(zone_at(0.1, 0.5), Zone::Left);
        assert_eq!(zone_at(0.95, 0.4), Zone::Right);
        assert_eq!(zone_at(0.5, 0.05), Zone::Top);
        assert_eq!(zone_at(0.4, 0.9), Zone::Bottom);
        assert_eq!(zone_at(0.5, 0.5), Zone::Center);
    }

    #[test]
    fn moving_a_pane_beside_another_or_swapping() {
        let mut t = Tab::new("a".into());
        t.root.split("a", "b".into(), Dir::Row);
        t.root.split("b", "c".into(), Dir::Row);
        // c to the left of a.
        assert!(t.move_pane("c", "a", Zone::Left));
        assert_eq!(t.root.panes(), ["c", "a", "b"]);
        assert_eq!(t.focused, "c");
        // a below b: b becomes a column.
        assert!(t.move_pane("a", "b", Zone::Bottom));
        assert_eq!(t.root.panes(), ["c", "b", "a"]);
        let Node::Split { children, .. } = &t.root else { panic!() };
        assert_eq!(children[1], Node::Split { dir: Dir::Column, children: vec![p("b"), p("a")], sizes: even(2) });
        // Swap c and a.
        assert!(t.move_pane("c", "a", Zone::Center));
        assert_eq!(t.root.panes(), ["a", "b", "c"]);
        assert!(!t.move_pane("a", "a", Zone::Left), "onto itself");
        assert!(!t.move_pane("x", "a", Zone::Left), "not in the tab");
    }

    #[test]
    fn finding_a_split_by_path() {
        let mut n = p("a");
        n.split("a", "b".into(), Dir::Row);
        n.split("b", "c".into(), Dir::Column);
        assert!(matches!(n.split_at_mut(&[]), Some(Node::Split { dir: Dir::Row, .. })));
        assert!(matches!(n.split_at_mut(&[1]), Some(Node::Split { dir: Dir::Column, .. })));
        assert!(n.split_at_mut(&[0]).is_none(), "a pane, not a split");
        assert!(n.split_at_mut(&[5]).is_none());
    }

    #[test]
    fn stepping_and_replacing() {
        let mut t = Tab::new("a".into());
        t.root.split("a", "b".into(), Dir::Row);
        assert_eq!(t.step(1), "b");
        assert_eq!(t.step(-1), "b");
        assert!(t.root.replace("b", "z"));
        assert_eq!(t.root.panes(), ["a", "z"]);
        assert!(t.root.contains("z") && !t.root.contains("b"));
    }
}
