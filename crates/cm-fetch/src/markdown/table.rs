//! Collects table cells and writes a pipe table, or plain blocks for a table that only does layout.

/// Beyond this column, `colspan` and `rowspan` add no empty cells, so a small page cannot ask for a huge table.
const COLUMNS_MAX: usize = 32;

#[derive(Default)]
pub struct Cell {
    pub text: String,
    pub columns: usize,
    pub rows: usize,
    /// Holds a heading, a code block or another table, which no table cell can show.
    pub complex: bool,
}

#[derive(Default)]
pub struct Table {
    rows: Vec<Vec<Cell>>,
    /// Columns that a cell of an earlier row still covers, with the number of rows left.
    covered: Vec<usize>,
    presentation: bool,
}

pub enum Rendered {
    Grid(String),
    Blocks(Vec<String>),
}

impl Table {
    /// `presentation`: the page itself says that the table only does layout.
    pub fn new(presentation: bool) -> Self {
        Self {
            presentation,
            ..Self::default()
        }
    }

    pub fn start_row(&mut self) {
        let Some(row) = self.rows.last() else {
            self.rows.push(Vec::new());
            return;
        };
        if !row.is_empty() {
            // Columns after the last cell can be covered too.
            for left in self.covered.iter_mut().skip(row.len()) {
                *left = left.saturating_sub(1);
            }
            self.rows.push(Vec::new());
        }
    }

    pub fn add(&mut self, cell: Cell) {
        if self.rows.is_empty() {
            self.rows.push(Vec::new());
        }
        let Some(row) = self.rows.last_mut() else { return };
        while let Some(left) = self.covered.get_mut(row.len()).filter(|left| **left > 0) {
            *left -= 1;
            row.push(Cell::default());
        }
        let rows = cell.rows.max(1);
        let start = row.len();
        let end = start.saturating_add(cell.columns.max(1)).min(COLUMNS_MAX);
        row.push(cell);
        row.extend((row.len()..end).map(|_| Cell::default()));
        if self.covered.len() < end {
            self.covered.resize(end, 0);
        }
        for left in self.covered.iter_mut().take(end).skip(start) {
            *left = rows - 1;
        }
    }

    pub fn render(self) -> Rendered {
        let layout = self.presentation
            || self.rows.iter().all(|row| row.len() <= 1)
            || self.rows.iter().flatten().any(|cell| cell.complex);
        let rows = self.rows.into_iter();
        if layout {
            let cells = rows.flatten().map(|cell| cell.text);
            return Rendered::Blocks(cells.filter(|text| !text.is_empty()).collect());
        }
        let mut lines = Vec::new();
        for row in rows {
            if row.iter().all(|cell| cell.text.is_empty()) {
                continue;
            }
            let cells: Vec<String> = row.iter().map(|cell| flat(&cell.text)).collect();
            lines.push(format!("| {} |", cells.join(" | ")));
            if lines.len() == 1 {
                lines.push(format!("|{}", " --- |".repeat(row.len())));
            }
        }
        Rendered::Grid(lines.join("\n"))
    }
}

fn flat(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").replace('|', "\\|")
}
