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

    /// The pane `by` places from the focused one, wrapping.
    pub fn step(&self, by: isize) -> String {
        let panes = self.root.panes();
        let at = panes.iter().position(|p| *p == self.focused).unwrap_or(0) as isize;
        panes[(at + by).rem_euclid(panes.len() as isize) as usize].clone()
    }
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
