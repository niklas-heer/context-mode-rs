//! The stack of open elements. Every operation is constant time or pays for itself by closing elements, so broken
//! HTML with many unclosed tags stays linear.

use std::collections::HashMap;

struct Entry<E> {
    name: usize,
    effect: E,
    /// State to restore when this element closes.
    same_name_before: Option<usize>,
    block_before: Option<usize>,
    scope_before: Option<usize>,
}

pub struct Tree<E> {
    stack: Vec<Entry<E>>,
    names: HashMap<Vec<u8>, usize>,
    /// Innermost open element of each name.
    last_open: Vec<Option<usize>>,
    last_block: Option<usize>,
    /// Innermost table, cell or caption. An end tag inside does not close an element outside.
    scope: Option<usize>,
}

/// Elements that an end tag cannot close from the inside of a block.
const INLINE: [&[u8]; 29] = [
    b"a", b"abbr", b"b", b"bdi", b"big", b"cite", b"code", b"data", b"del", b"em", b"font", b"i", b"ins",
    b"kbd", b"label", b"mark", b"q", b"s", b"samp", b"small", b"span", b"strike", b"strong", b"sub", b"sup",
    b"time", b"tt", b"u", b"var",
];

const CELLS: [&[u8]; 3] = [b"td", b"th", b"caption"];
const TABLE_PARTS: [&[u8]; 4] = [b"tr", b"tbody", b"thead", b"tfoot"];

impl<E> Tree<E> {
    pub fn new() -> Self {
        Self {
            stack: Vec::new(),
            names: HashMap::new(),
            last_open: Vec::new(),
            last_block: None,
            scope: None,
        }
    }

    pub fn len(&self) -> usize {
        self.stack.len()
    }

    /// Effects of the innermost elements, nearest first.
    pub fn innermost(&self) -> impl Iterator<Item = &E> {
        self.stack.iter().rev().map(|entry| &entry.effect)
    }

    pub fn push(&mut self, name: &[u8], effect: E) {
        let index = self.stack.len();
        let id = if let Some(id) = self.names.get(name) {
            *id
        } else {
            let id = self.last_open.len();
            self.names.insert(name.to_vec(), id);
            self.last_open.push(None);
            id
        };
        let same_name_before = self.last_open.get_mut(id).and_then(|slot| slot.replace(index));
        self.stack.push(Entry {
            name: id,
            effect,
            same_name_before,
            block_before: self.last_block,
            scope_before: self.scope,
        });
        if !INLINE.contains(&name) {
            self.last_block = Some(index);
        }
        if name == b"table" || CELLS.contains(&name) {
            self.scope = Some(index);
        }
    }

    /// Closes the innermost element.
    pub fn pop(&mut self) -> Option<E> {
        let entry = self.stack.pop()?;
        if let Some(slot) = self.last_open.get_mut(entry.name) {
            *slot = entry.same_name_before;
        }
        self.last_block = entry.block_before;
        self.scope = entry.scope_before;
        Some(entry.effect)
    }

    /// Index of the innermost open element with one of these names. `None` sorts before every index.
    pub fn innermost_of(&self, names: &[&[u8]]) -> Option<usize> {
        names
            .iter()
            .filter_map(|name| self.last_open.get(*self.names.get(*name)?).copied().flatten())
            .max()
    }

    /// The element that an end tag closes, if any.
    pub fn closed_by(&self, name: &[u8]) -> Option<usize> {
        let index = self.innermost_of(&[name])?;
        let border = if name == b"table" {
            None
        } else if CELLS.contains(&name) || TABLE_PARTS.contains(&name) {
            self.innermost_of(&[b"table"])
        } else if INLINE.contains(&name) {
            self.last_block.max(self.scope)
        } else {
            self.scope
        };
        (Some(index) > border).then_some(index)
    }
}
