//! The order and nesting of tasks and groups, as an indented list.
//!
//! Changes are made to the list of lines and then put back with `set_lines`, so that the
//! order, the groups' parents and the tasks' groups cannot disagree.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{GroupId, Project, TaskId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Item {
    Task(TaskId),
    Group(GroupId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub item: Item,
    /// 0 is not in any group.
    pub depth: usize,
}

impl Project {
    /// A damaged file can have two tasks with one ID, or a group inside itself.
    fn can_be_outlined(&self) -> bool {
        let mut tasks = HashSet::new();
        let parents: HashMap<_, _> = self.groups.iter().map(|g| (g.id, g.parent)).collect();
        // Following parents from each group in turn, skipping those known to reach the top.
        let mut fine = HashSet::new();
        self.tasks.iter().all(|t| tasks.insert(t.id))
            && parents.len() == self.groups.len()
            && self.groups.iter().all(|g| {
                let (mut path, mut at) = (HashSet::new(), Some(g.id));
                while let Some(id) = at.filter(|id| !fine.contains(id)) {
                    if !path.insert(id) {
                        return false;
                    }
                    at = parents.get(&id).copied().flatten();
                }
                fine.extend(path);
                true
            })
    }

    /// Every task and group in order. If the project is too damaged for that, only its tasks.
    pub fn lines(&self) -> Vec<Line> {
        if !self.can_be_outlined() {
            return self.tasks.iter().map(|t| Line { item: Item::Task(t.id), depth: 0 }).collect();
        }
        let known: HashMap<Item, usize> =
            self.outline.iter().enumerate().map(|(i, item)| (*item, i)).collect();
        let parents: HashMap<GroupId, Option<GroupId>> =
            self.groups.iter().map(|g| (g.id, g.parent.filter(|p| *p != g.id))).collect();
        let real = |id: Option<GroupId>| id.filter(|id| parents.contains_key(id));

        // Anything the outline does not mention goes last, and a group with its first task.
        let mut order: HashMap<Item, usize> = HashMap::new();
        for (i, t) in self.tasks.iter().enumerate() {
            let item = Item::Task(t.id);
            let place = known.get(&item).copied().unwrap_or(self.outline.len() + i);
            order.insert(item, place);
            let mut at = real(t.group);
            while let Some(id) = at {
                let group = Item::Group(id);
                if known.contains_key(&group) || order.get(&group).is_some_and(|o| *o <= place) {
                    break;
                }
                order.insert(group, place);
                at = real(parents[&id]);
            }
        }
        for g in &self.groups {
            let item = Item::Group(g.id);
            match known.get(&item) {
                Some(place) => order.insert(item, *place),
                None => order.insert(item, order.get(&item).copied().unwrap_or(usize::MAX)),
            };
        }

        let mut inside: HashMap<Option<GroupId>, Vec<Item>> = HashMap::new();
        for g in &self.groups {
            inside.entry(real(g.parent)).or_default().push(Item::Group(g.id));
        }
        for t in &self.tasks {
            inside.entry(real(t.group)).or_default().push(Item::Task(t.id));
        }
        for items in inside.values_mut() {
            items.sort_by_key(|item| order[item]);
            items.reverse(); // taken from the end below
        }
        let mut lines = Vec::with_capacity(self.tasks.len() + self.groups.len());
        let mut open = vec![inside.remove(&None).unwrap_or_default()];
        while let Some(items) = open.last_mut() {
            let Some(item) = items.pop() else {
                open.pop();
                continue;
            };
            lines.push(Line { item, depth: open.len() - 1 });
            if let Item::Group(id) = item {
                open.push(inside.remove(&Some(id)).unwrap_or_default());
            }
        }
        lines
    }

    /// Puts back an edited list. What is no longer in it is deleted, with its links.
    /// A line that is deeper than anything it could be inside is brought out.
    pub fn set_lines(&mut self, lines: &[Line]) {
        if !self.can_be_outlined() {
            return;
        }
        let mut tasks: HashMap<_, _> = self.tasks.drain(..).map(|t| (t.id, t)).collect();
        let mut groups: HashMap<_, _> = self.groups.drain(..).map(|g| (g.id, g)).collect();
        self.outline.clear();
        let mut parents: Vec<GroupId> = vec![];
        for line in lines {
            parents.truncate(line.depth);
            let parent = parents.last().copied();
            match line.item {
                Item::Task(id) => {
                    let Some(mut task) = tasks.remove(&id) else { continue };
                    task.group = parent;
                    self.tasks.push(task);
                }
                Item::Group(id) => {
                    let Some(mut group) = groups.remove(&id) else { continue };
                    group.parent = parent;
                    self.groups.push(group);
                    parents.push(id);
                }
            }
            self.outline.push(line.item);
        }
        if !tasks.is_empty() {
            self.links.retain(|l| !tasks.contains_key(&l.from) && !tasks.contains_key(&l.to));
        }
    }

    /// Makes the stored order match what is shown.
    pub fn tidy(&mut self) {
        self.set_lines(&self.lines());
    }
}

/// The end of what is inside the line at `at`: the next line that is not deeper.
pub fn end_of(lines: &[Line], at: usize) -> usize {
    let depth = lines[at].depth;
    (at + 1..lines.len()).find(|i| lines[*i].depth <= depth).unwrap_or(lines.len())
}

/// Moves the lines `from..to` so that they start before the line that was at `before`.
fn relocate(lines: &mut Vec<Line>, from: usize, to: usize, before: usize, depth: usize) -> usize {
    let old = lines[from].depth;
    let mut block: Vec<Line> = lines.drain(from..to).collect();
    for line in &mut block {
        line.depth = line.depth - old + depth;
    }
    let at = if before >= to { before - (to - from) } else { before };
    lines.splice(at..at, block);
    at
}

/// These move the block `from..to`, whose first line must be its shallowest, and return
/// where it starts afterwards. `None` means that it cannot go that way.
pub fn move_up(lines: &mut Vec<Line>, from: usize, to: usize) -> Option<usize> {
    let depth = lines[from].depth;
    // The line before on the same level, or else the group it is in, which it then leaves.
    let target = (0..from).rev().find(|i| lines[*i].depth <= depth)?;
    let depth = lines[target].depth;
    Some(relocate(lines, from, to, target, depth))
}

pub fn move_down(lines: &mut Vec<Line>, from: usize, to: usize) -> Option<usize> {
    let depth = lines[from].depth;
    match lines.get(to) {
        Some(next) if next.depth == depth => {
            let after = end_of(lines, to);
            Some(relocate(lines, from, to, after, depth))
        }
        Some(next) => {
            let depth = next.depth;
            Some(relocate(lines, from, to, to, depth))
        }
        None if depth > 0 => Some(relocate(lines, from, to, to, depth - 1)),
        None => None,
    }
}

/// Into the group just above.
pub fn move_in(lines: &mut Vec<Line>, from: usize, to: usize) -> Option<usize> {
    let depth = lines[from].depth;
    let above = (0..from).rev().find(|i| lines[*i].depth <= depth)?;
    if lines[above].depth < depth || !matches!(lines[above].item, Item::Group(_)) {
        return None;
    }
    Some(relocate(lines, from, to, from, depth + 1))
}

/// Out of its group, to just after it.
pub fn move_out(lines: &mut Vec<Line>, from: usize, to: usize) -> Option<usize> {
    let depth = lines[from].depth.checked_sub(1)?;
    let parent = (0..from).rev().find(|i| lines[*i].depth == depth)?;
    let after = end_of(lines, parent);
    Some(relocate(lines, from, to, after, depth))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Calendar, CalendarId, Group, Task};

    /// "a  B( c d ) e": capitals are groups.
    fn project(text: &str) -> Project {
        let mut p = Project {
            name: String::new(),
            start: Default::default(),
            required_finish: None,
            default_calendar: CalendarId(1),
            calendars: vec![(CalendarId(1), Calendar::standard())],
            groups: vec![],
            tasks: vec![],
            links: vec![],
            outline: vec![],
            tags: vec![],
            views: vec![],
            progress_date: None,
            baselines: vec![],
            resources: vec![],
            currency: "£".into(),
        guess: crate::usual_guess(),
        model: None,
        shared: vec![],
        };
        let (mut lines, mut depth) = (vec![], 0);
        for c in text.chars().filter(|c| *c != ' ') {
            let id = c as u64;
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                'A'..='Z' => {
                    p.groups.push(Group { id: GroupId(id), name: c.into(), parent: None });
                    lines.push(Line { item: Item::Group(GroupId(id)), depth });
                }
                _ => {
                    p.tasks.push(Task::new(TaskId(id), c, 60));
                    lines.push(Line { item: Item::Task(TaskId(id)), depth });
                }
            }
        }
        p.set_lines(&lines);
        assert_eq!(p.lines(), lines);
        p
    }
    fn show(lines: &[Line]) -> String {
        let (mut text, mut depth) = (String::new(), 0);
        for line in lines {
            for _ in depth..line.depth {
                text.push('(');
            }
            for _ in line.depth..depth {
                text.push(')');
            }
            depth = line.depth;
            let (Item::Task(TaskId(id)) | Item::Group(GroupId(id))) = line.item;
            text.push(char::from(id as u8));
        }
        text + &")".repeat(depth)
    }

    #[test]
    fn blocks_move_every_way() {
        type Move = fn(&mut Vec<Line>, usize, usize) -> Option<usize>;
        let check = |before: &str, at: char, act: Move, after: Option<&str>| {
            let mut p = project(before);
            let mut lines = p.lines();
            let from = lines
                .iter()
                .position(|l| matches!(l.item, Item::Task(TaskId(i)) | Item::Group(GroupId(i)) if i == at as u64))
                .unwrap();
            let to = end_of(&lines, from);
            let result = act(&mut lines, from, to);
            assert_eq!(result.map(|_| show(&lines)).as_deref(), after, "{before} {at}");
            if let Some(i) = result {
                assert!(matches!(lines[i].item, Item::Task(TaskId(i)) | Item::Group(GroupId(i)) if i == at as u64));
                p.set_lines(&lines);
                assert_eq!(p.lines(), lines, "it stores and reads back the same");
            }
        };
        check("aB(cd)e", 'e', move_up, Some("aeB(cd)"));
        check("aB(cd)e", 'c', move_up, Some("acB(d)e"));
        check("aB(cd)e", 'B', move_up, Some("B(cd)ae"));
        check("aB(cd)e", 'a', move_up, None);
        check("aB(cd)e", 'a', move_down, Some("B(cd)ae"));
        check("aB(cd)e", 'd', move_down, Some("aB(c)de"));
        check("aB(cd)", 'd', move_down, Some("aB(c)d"));
        check("aB(cd)e", 'e', move_down, None);
        check("aB(cd)e", 'e', move_in, Some("aB(cde)"));
        check("aB(cd)E(f)", 'E', move_in, Some("aB(cdE(f))"));
        check("aB(cd)e", 'a', move_in, None);
        check("aB(cd)e", 'd', move_in, None);
        check("aB(cd)e", 'c', move_out, Some("aB(d)ce"));
        check("aB(cD(e))", 'D', move_out, Some("aB(c)D(e)"));
        check("aB(cd)e", 'a', move_out, None);
    }

    #[test]
    fn deleting_lines_deletes_what_they_held() {
        let mut p = project("aB(cd)e");
        let id = |c: char| TaskId(c as u64);
        for (a, b) in [('a', 'c'), ('c', 'd'), ('a', 'e')] {
            p.links.push(crate::Link::new(id(a), id(b), crate::LinkKind::FinishToStart));
        }
        let mut lines = p.lines();
        lines.drain(1..end_of(&lines, 1));
        p.set_lines(&lines);
        assert_eq!(show(&p.lines()), "ae");
        assert_eq!((p.tasks.len(), p.groups.len(), p.links.len()), (2, 0, 1));
    }

    #[test]
    fn files_without_an_order_and_damaged_ones() {
        let mut p = project("aB(cD(e))fG");
        p.outline.clear();
        p.groups.reverse();
        assert_eq!(show(&p.lines()), "aB(cD(e))fG");
        p.tasks[0].group = Some(GroupId(999)); // no such group
        p.tidy();
        assert_eq!(p.tasks[0].group, None);

        let whole = p.clone();
        p.groups[0].parent = Some(p.groups[1].id);
        p.groups[1].parent = Some(p.groups[0].id);
        let broken = p.clone();
        assert_eq!(p.lines().len(), 4, "only the tasks");
        p.tidy();
        assert_eq!(p, broken, "a broken project is left alone");
        p = whole;
        p.tasks[1].id = p.tasks[0].id;
        let broken = p.clone();
        p.tidy();
        assert_eq!(p, broken);
    }
}
