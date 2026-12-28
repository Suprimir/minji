// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What Blitz leaves out of tables: their titles, the widths of some columns, and the
//! borders that cells share when they are not all equal.

use std::{collections::HashMap, fmt::Write, sync::Arc};

use blitz_dom::{
    BaseDocument, CopyStyleGetters, LocalName, Node, NodeId, QualName, local_name,
    node::SpecialElementData, ns,
};
use kurbo::Rect as Area;
use style::{
    computed_values::{
        border_collapse::T as Collapse, position::T as Position, table_layout::T as TableLayout,
    },
    values::{
        computed::{BorderStyle, Color as StyleColor, Size, table::CaptionSide},
        specified::box_::{DisplayInside, DisplayOutside},
    },
};

use super::{
    dom,
    frames::{self, Shape, Side},
    pages::{Break, Breaks},
    text::Lines,
    vertical::Turn,
};
use crate::Rect;

/// A title is out of the table, in a space that is made for it. The borders are those that
/// the `border` of a table gives, in any book that does not say another thing.
pub(super) const CSS: &str = "table>caption{display:block!important;\
    position:absolute!important;float:none!important;width:auto!important;\
    height:auto!important;inset-inline:0!important}\
    :where(table[border]:not([border=\"0\"])){border:1px outset gray}\
    :where(table[border]:not([border=\"0\"])>tr>:is(td,th),\
    table[border]:not([border=\"0\"])>:is(thead,tbody,tfoot)>tr>:is(td,th))\
    {border:1px inset gray}";
/// Those of a chapter.
const MAX_CAPTIONS: usize = 2000;
/// Places for cells in a table, and columns that one takes. A larger table keeps the
/// borders of Blitz.
const MAX_PLACES: usize = 200_000;
const MAX_SPAN: usize = 1000;

#[derive(Default)]
pub(super) struct Tables {
    captions: Vec<Caption>,
    shared: Vec<Shared>,
    /// The `style` of the elements that have a changed one, without what depends on the
    /// layout.
    styles: HashMap<NodeId, String>,
    shapes: Vec<Shape>,
}

struct Caption {
    table: NodeId,
    node: NodeId,
    is_above: bool,
    /// Whether the table needs it to place the title.
    is_static: bool,
}

/// A table with shared borders. It and its first cell have others without color, so that
/// Blitz does not draw them, and here are their own.
struct Shared {
    table: NodeId,
    cell: NodeId,
    /// Top, right, bottom and left.
    of_table: [StyleColor; 4],
    /// Only the top one.
    of_cell: StyleColor,
}

/// The cells of a table that start in a row, with their columns and how many they take.
type Row = Vec<(NodeId, usize, usize)>;

impl Tables {
    /// Changes the styles before anything has its place. They have to be known.
    pub fn prepare(document: &mut BaseDocument, is_vertical: bool) -> Self {
        let mut tables = Self::default();
        let mut changes = Vec::new();
        let mut spans = Vec::new();
        for table in dom::elements(document) {
            let Some(style) = table.primary_styles().filter(|_| is_table(table)) else {
                continue;
            };
            for &child in &table.children {
                let Some(caption) = document.get_node(child) else {
                    continue;
                };
                let name = caption.element_data().map(|element| &*element.name.local);
                let look = caption.primary_styles();
                let Some(look) = look.filter(|look| {
                    let is_seen = !look.clone_display().is_none();
                    name == Some("caption") && is_seen && tables.captions.len() < MAX_CAPTIONS
                }) else {
                    continue;
                };
                tables.captions.push(Caption {
                    table: table.id,
                    node: child,
                    is_above: look.get_inherited_table().caption_side == CaptionSide::Top,
                    is_static: style.clone_position() == Position::Static,
                });
            }
            let rows = rows(document, table, &mut spans);
            if is_vertical {
                continue;
            }
            if style.clone_table_layout() == TableLayout::Auto {
                changes.extend(widths(document, table, &rows));
            }
            let first = rows.iter().flatten().next();
            let first = first.and_then(|(cell, ..)| document.get_node(*cell));
            if style.clone_border_collapse() == Collapse::Collapse
                && let Some(cell) = first
                && let Some(look) = cell.primary_styles()
            {
                let border = style.get_border();
                tables.shared.push(Shared {
                    table: table.id,
                    cell: cell.id,
                    of_table: [
                        border.border_top_color.clone(),
                        border.border_right_color.clone(),
                        border.border_bottom_color.clone(),
                        border.border_left_color.clone(),
                    ],
                    of_cell: look.get_border().border_top_color.clone(),
                });
                let hide = "border-color:transparent!important".to_owned();
                changes.push((table.id, hide));
                let hide = "border-top-color:transparent!important".to_owned();
                changes.push((cell.id, hide));
            }
        }
        for (cell, name, span) in spans {
            let name = QualName::new(None, ns!(), name);
            let mut mutator = document.mutate();
            mutator.set_attribute(cell, name, &span.to_string());
        }
        let mut joined: HashMap<NodeId, String> = HashMap::new();
        for (element, change) in changes {
            let all = joined.entry(element).or_default();
            all.push_str(&change);
            all.push(';');
        }
        for (element, change) in joined {
            let style = tables.set(document, element, &change);
            tables.styles.insert(element, style);
        }
        tables.make_no_space(document);
        tables
    }

    /// Adds something to the style that an element has in the book.
    fn set(&mut self, document: &mut BaseDocument, element: NodeId, added: &str) -> String {
        let own = self.styles.entry(element).or_insert_with(|| {
            let node = document.get_node(element);
            let style = node.and_then(|node| node.attr(local_name!("style")));
            style.unwrap_or_default().to_owned()
        });
        let name = QualName::new(None, ns!(), local_name!("style"));
        let style = format!("{added}{own}");
        document.mutate().set_attribute(element, name, &style);
        style
    }

    /// Before placing the chapter, which says how much the titles need.
    pub fn make_no_space(&mut self, document: &mut BaseDocument) {
        for index in 0..self.captions.len() {
            let Caption {
                table, is_static, ..
            } = self.captions[index];
            let position = "position:relative!important;";
            self.set(document, table, if is_static { position } else { "" });
        }
    }

    /// Makes space for the titles, and says if the chapter has to be placed again.
    pub fn make_space(&mut self, document: &mut BaseDocument) -> bool {
        let turn = Turn::of(document);
        // Above and below each table.
        let mut spaces: HashMap<NodeId, [f32; 2]> = HashMap::new();
        let mut changes = Vec::new();
        for caption in &self.captions {
            let nodes = [caption.table, caption.node].map(|node| document.get_node(node));
            let [Some(table), Some(node)] = nodes else {
                continue;
            };
            let [_, border, _] = around(table).map(|sides| turn.sides(sides));
            let layout = node.final_layout();
            let [margin, ..] = around(node).map(|sides| turn.sides(sides));
            let height = if turn.right().is_some() {
                layout.size.width
            } else {
                layout.size.height
            };
            let space = spaces.entry(caption.table).or_default();
            let (space, border, side, other) = if caption.is_above {
                (&mut space[0], border.top, "end", "start")
            } else {
                (&mut space[1], border.bottom, "start", "end")
            };
            changes.push((
                caption.node,
                format!(
                    "inset-block-{side}:calc(100% + {}px)!important;\
                     inset-block-{other}:auto!important;",
                    border + *space,
                ),
            ));
            *space += (margin.top + height + margin.bottom).max(0.0);
        }
        for caption in &self.captions {
            let Some([above, below]) = spaces.remove(&caption.table) else {
                continue;
            };
            let mut style = String::new();
            if caption.is_static {
                style.push_str("position:relative!important;");
            }
            for (space, side, is_above) in [(above, "start", true), (below, "end", false)] {
                if space > 0.0 {
                    let margin = margin(document, caption.table, turn, is_above) + space;
                    let _ = write!(style, "margin-block-{side}:{margin}px!important;");
                }
            }
            changes.push((caption.table, style));
        }
        let has_changed = !changes.is_empty();
        for (element, change) in changes {
            self.set(document, element, &change);
        }
        has_changed
    }

    /// A title is in the same page as its table.
    pub fn join(&self, breaks: &mut HashMap<NodeId, Breaks>) {
        for caption in &self.captions {
            let table = breaks.entry(caption.table).or_default();
            let (before, after) = if caption.is_above {
                (std::mem::take(&mut table.before), Break::Avoid)
            } else {
                (Break::Avoid, std::mem::take(&mut table.after))
            };
            let caption = breaks.entry(caption.node).or_default();
            caption.before = before;
            caption.after = after;
        }
    }

    /// Finds what has to be drawn with the present layout.
    pub fn find(&mut self, document: &BaseDocument, lines: &mut Lines) {
        self.shapes.clear();
        for shared in &self.shared {
            let place = lines.place(shared.table);
            if let (Some(table), Some(place)) = (document.get_node(shared.table), place) {
                let start = (place.left, place.top);
                shared.draw(document, table, start, &mut self.shapes);
            }
        }
        // Who looks for the table wants to see its title too.
        for caption in &self.captions {
            lines.join(caption.table, caption.node);
        }
    }

    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }
}

/// The margin, the border and the padding of a box.
fn around(node: &Node) -> [Rect; 3] {
    let layout = node.final_layout();
    [layout.margin, layout.border, layout.padding].map(|sides| Rect {
        left: sides.left,
        top: sides.top,
        right: sides.right,
        bottom: sides.bottom,
    })
}

fn inside(node: &Node) -> Option<DisplayInside> {
    let kind = node.display_style()?;
    (!kind.is_none()).then(|| kind.inside())
}

fn is_table(node: &Node) -> bool {
    inside(node) == Some(DisplayInside::Table)
}

/// The space that an element has around it at one side. Blocks that follow one another
/// share theirs, but the one of a title goes after that.
fn margin(document: &BaseDocument, element: NodeId, turn: Turn, is_above: bool) -> f32 {
    // Its margin, and what separates it from the one of its content.
    let sides = |node: &Node, is_above: bool| {
        let side = |sides: Rect| if is_above { sides.top } else { sides.bottom };
        let [margin, border, padding] = around(node).map(|sides| side(turn.sides(sides)));
        (margin, border + padding)
    };
    let margin = |node: &Node, is_above| sides(node, is_above).0;
    let is_open = |node: &Node, is_above| {
        let is_text = node
            .element_data()
            .is_none_or(|element| element.inline_layout_data.is_some());
        is_block(node) && !is_text && sides(node, is_above).1 == 0.0
    };
    let in_flow = |id: NodeId| {
        let node = document.get_node(id)?;
        (!node.is_out_of_flow() && !is_floating(node)).then_some(node)
    };
    let Some(mut node) = document.get_node(element) else {
        return 0.0;
    };
    let mut most = margin(node, is_above);
    if is_floating(node) || node.is_out_of_flow() {
        return most;
    }
    while let Some(parent) = node
        .layout_parent
        .get()
        .and_then(|id| document.get_node(id))
    {
        if !is_block(parent) {
            break;
        }
        let children = parent.layout_children.borrow();
        let children = children.as_deref().unwrap_or_default();
        let Some(at) = children.iter().position(|&child| child == node.id) else {
            break;
        };
        let next = if is_above {
            children[..at].iter().rev().find_map(|&id| in_flow(id))
        } else {
            children[at + 1..].iter().find_map(|&id| in_flow(id))
        };
        if let Some(mut next) = next {
            most = most.max(margin(next, !is_above));
            while is_open(next, !is_above) {
                let children = next.layout_children.borrow();
                let mut children = children.iter().flatten().copied();
                let last = if is_above {
                    children.rev().find_map(in_flow)
                } else {
                    children.find_map(in_flow)
                };
                let Some(last) = last else {
                    break;
                };
                most = most.max(margin(last, !is_above));
                next = last;
            }
            break;
        }
        if !is_open(parent, is_above) {
            break;
        }
        most = most.max(margin(parent, is_above));
        node = parent;
    }
    most
}

fn is_block(node: &Node) -> bool {
    let is_flow = node.display_style().is_none_or(|kind| {
        kind.outside() == DisplayOutside::Block && kind.inside() == DisplayInside::Flow
    });
    is_flow && !is_floating(node) && !node.is_out_of_flow()
}

fn is_floating(node: &Node) -> bool {
    let style = node.primary_styles();
    style.is_some_and(|style| style.clone_float().is_floating())
}

/// The rows of a table in the order in which they are seen, and the place of each cell.
/// `wrong` gets the cells that take more than there is, with the right number: they would
/// add empty rows, or be too much for Blitz.
fn rows(
    document: &BaseDocument,
    table: &Node,
    wrong: &mut Vec<(NodeId, LocalName, usize)>,
) -> Vec<Row> {
    let children = |node: &Node| {
        let children = node.children.iter();
        let children = children.filter_map(|&child| document.get_node(child));
        children.collect::<Vec<_>>()
    };
    // The heads go first and the feet at the end.
    let mut groups = children(table);
    groups.sort_by_key(|group| match inside(group) {
        Some(DisplayInside::TableHeaderGroup) => 0,
        Some(DisplayInside::TableFooterGroup) => 2,
        _ => 1,
    });
    let is_row = |node: &Node| inside(node) == Some(DisplayInside::TableRow);
    let mut found = Vec::new();
    // For how many rows a cell above takes each column.
    let mut taken: Vec<usize> = Vec::new();
    // Rows without a group are together.
    let mut parts: Vec<Vec<&Node>> = Vec::new();
    let mut is_loose = false;
    for group in groups {
        match inside(group) {
            Some(DisplayInside::TableRow) if is_loose => {
                if let Some(rows) = parts.last_mut() {
                    rows.push(group);
                }
            }
            Some(DisplayInside::TableRow) => {
                parts.push(vec![group]);
                is_loose = true;
            }
            Some(
                DisplayInside::TableRowGroup
                | DisplayInside::TableHeaderGroup
                | DisplayInside::TableFooterGroup,
            ) => {
                let rows = children(group).into_iter();
                parts.push(rows.filter(|row| is_row(row)).collect());
                is_loose = false;
            }
            _ => {}
        }
    }
    for rows in parts {
        for (number, row) in rows.iter().enumerate() {
            let left = rows.len() - number;
            let mut cells = Vec::new();
            let mut column = 0;
            for cell in children(row) {
                if inside(cell) != Some(DisplayInside::TableCell) {
                    continue;
                }
                while taken.get(column).is_some_and(|rows| *rows > 0) {
                    column += 1;
                }
                // `rest` is what zero means.
                let mut span = |name: LocalName, most: usize, rest: usize| {
                    let span: usize = cell.attr(name.clone())?.trim().parse().ok()?;
                    let right = if span == 0 { rest } else { span.min(most) };
                    if span != right {
                        wrong.push((cell.id, name, right));
                    }
                    Some(right)
                };
                let width = span(local_name!("colspan"), MAX_SPAN, 1).unwrap_or(1);
                let height = span(local_name!("rowspan"), left, left).unwrap_or(1);
                let end = column + width;
                if end <= MAX_SPAN {
                    taken.resize(taken.len().max(end), 0);
                    taken[column..end].fill(height);
                }
                cells.push((cell.id, column, width));
                column = end;
            }
            for rows in &mut taken {
                *rows = rows.saturating_sub(1);
            }
            found.push(cells);
        }
    }
    found
}

/// Blitz only looks at the first row for the widths, and there not at those that are a
/// part of the table, unless they are written as a sum.
fn widths(document: &BaseDocument, table: &Node, rows: &[Row]) -> Vec<(NodeId, String)> {
    let mut changes = Vec::new();
    let Some(first) = rows.first() else {
        return changes;
    };
    let width = |node: &Node| {
        let style = node.primary_styles()?;
        match &style.get_position().width {
            Size::LengthPercentage(width) => Some(width.0.clone()),
            _ => None,
        }
    };
    let part = |node: &Node| Some(width(node)?.to_percentage()?.0).filter(|part| *part > 0.0);
    let node = |id: NodeId| document.get_node(id);
    // Of several columns, it would be given only to the first of them.
    for &(cell, _, span) in first {
        if span > 1 && node(cell).and_then(width).is_some() {
            changes.push((cell, "width:auto!important".to_owned()));
        }
    }
    // Without a width, the table has that of its content.
    if width(table).is_none() {
        return changes;
    }
    let mut parts: HashMap<usize, f32> = HashMap::new();
    for &(cell, column, span) in rows.iter().flatten() {
        if span == 1
            && let Some(part) = node(cell).and_then(part)
        {
            let most = parts.entry(column).or_default();
            *most = most.max(part);
        }
    }
    let count = first.last().map_or(0, |(_, column, span)| column + span);
    let sum: f32 = parts.values().sum();
    // Together they are the whole table.
    let share = if sum > 1.0 || parts.len() == count {
        1.0 / sum
    } else {
        1.0
    };
    if sum > 1.0 && parts.len() < count {
        return changes;
    }
    for &(cell, column, span) in first {
        if let Some(part) = parts.get(&column).filter(|_| span == 1) {
            let part = part * share * 100.0;
            changes.push((cell, format!("width:calc({part}% + 0.01px)!important")));
        }
    }
    changes
}

/// A border that wants a place in the table.
#[derive(Clone, Copy, PartialEq)]
struct Line {
    side: Side,
    rank: u8,
}

impl Line {
    fn of(side: Side) -> Self {
        let rank = match side.style {
            BorderStyle::Hidden => 9,
            BorderStyle::Double => 8,
            BorderStyle::Solid => 7,
            BorderStyle::Dashed => 6,
            BorderStyle::Dotted => 5,
            BorderStyle::Ridge => 4,
            BorderStyle::Outset => 3,
            BorderStyle::Groove => 2,
            BorderStyle::Inset => 1,
            BorderStyle::None => 0,
        };
        Self { side, rank }
    }

    /// Hidden borders are over all the others, and then the widest ones. Of two equal ones
    /// the first stays.
    fn put(self, place: &mut Option<Self>) {
        let key = |line: &Self| (line.rank == 9, line.side.width, line.rank);
        let is_seen = self.rank == 9 || self.side.width > 0.0;
        if is_seen && place.as_ref().is_none_or(|other| key(&self) > key(other)) {
            *place = Some(self);
        }
    }
}

impl Shared {
    /// `start` is the place of the table in CSS pixels.
    fn draw(
        &self,
        document: &BaseDocument,
        table: &Node,
        start: (f32, f32),
        shapes: &mut Vec<Shape>,
    ) {
        let context = match table.element_data().map(|element| &element.special_data) {
            Some(SpecialElementData::TableRoot(context)) => Arc::clone(context),
            _ => return,
        };
        let grid = context.computed_grid_info.borrow();
        let Some(grid) = grid.as_ref() else {
            return;
        };
        // Where the middle of each line is.
        let places = |tracks: Vec<(f32, f32)>, gap: f32| -> Vec<f32> {
            let (Some(first), Some(last)) = (tracks.first(), tracks.last()) else {
                return Vec::new();
            };
            let is_turned = first.0 > last.0;
            let away = if is_turned { -gap / 2.0 } else { gap / 2.0 };
            let edges = |&(start, end): &(f32, f32)| {
                if is_turned {
                    (end, start)
                } else {
                    (start, end)
                }
            };
            let between = tracks.windows(2);
            let between = between.map(|pair| f32::midpoint(edges(&pair[0]).1, edges(&pair[1]).0));
            std::iter::once(edges(first).0 - away)
                .chain(between)
                .chain([edges(last).1 + away])
                .collect()
        };
        let gap = context.style.gap.map(|gap| gap.into_raw().value());
        let tracks = grid.columns.positions.iter();
        let across = places(
            tracks.map(|track| (track.start, track.end)).collect(),
            gap.width,
        );
        let tracks = grid.rows.positions.iter();
        let down = places(
            tracks.map(|track| (track.start, track.end)).collect(),
            gap.height,
        );
        let (columns, rows) = (grid.columns.positions.len(), grid.rows.positions.len());
        if columns * rows == 0 || columns * rows > MAX_PLACES {
            return;
        }
        let is_rtl = across[0] > across[columns];
        // Top, start, bottom and end.
        let borders = |node: NodeId| {
            let style = document.get_node(node)?.primary_styles()?;
            let mut sides = frames::sides(&style);
            if node == self.cell {
                sides[0].color = frames::color(&style, &self.of_cell);
            } else if node == self.table {
                for (side, color) in sides.iter_mut().zip(&self.of_table) {
                    side.color = frames::color(&style, color);
                }
            }
            let [top, right, bottom, left] = sides.map(Line::of);
            let (start, end) = if is_rtl { (right, left) } else { (left, right) };
            Some([top, start, bottom, end])
        };
        let mut flat: Vec<Option<Line>> = vec![None; (rows + 1) * columns];
        let mut upright: Vec<Option<Line>> = vec![None; rows * (columns + 1)];
        let mut cells = vec![usize::MAX; rows * columns];
        let items = grid.items.iter().zip(&context.cells);
        let mut taken = 0;
        for (number, (item, cell)) in items.enumerate() {
            let line = |line: u16, count: usize| usize::from(line.saturating_sub(1)).min(count);
            let (top, bottom) = (line(item.row_start, rows), line(item.row_end, rows));
            let (left, right) = (
                line(item.column_start, columns),
                line(item.column_end, columns),
            );
            let Some(sides) = borders(cell.node_id) else {
                continue;
            };
            taken += (bottom.saturating_sub(top)) * (right.saturating_sub(left));
            // They can be one over another in damaged books.
            if top >= bottom || left >= right || taken > 4 * MAX_PLACES {
                continue;
            }
            for column in left..right {
                sides[0].put(&mut flat[top * columns + column]);
                sides[2].put(&mut flat[bottom * columns + column]);
            }
            for row in top..bottom {
                sides[1].put(&mut upright[row * (columns + 1) + left]);
                sides[3].put(&mut upright[row * (columns + 1) + right]);
                cells[row * columns + left..row * columns + right].fill(number);
            }
        }
        // The boxes around several cells: the rows, their groups and the table.
        let mut surround = |node: NodeId, top: usize, bottom: usize| {
            let Some(sides) = borders(node) else {
                return;
            };
            for (side, row) in [(sides[0], top), (sides[2], bottom)] {
                for column in 0..columns {
                    // Not through a cell of several rows.
                    let is_inside = row > 0 && row < rows && {
                        let at = row * columns + column;
                        cells[at] != usize::MAX && cells[at] == cells[at - columns]
                    };
                    if !is_inside {
                        side.put(&mut flat[row * columns + column]);
                    }
                }
            }
            for row in top..bottom {
                sides[1].put(&mut upright[row * (columns + 1)]);
                sides[3].put(&mut upright[row * (columns + 1) + columns]);
            }
        };
        let known = &context.rows[..context.rows.len().min(rows)];
        for (number, row) in known.iter().enumerate() {
            surround(row.node_id, number, number + 1);
        }
        let mut number = 0;
        for group in known.chunk_by(|a, b| a.group == b.group) {
            if let Some(node) = group[0].group {
                surround(node, number, number + group.len());
            }
            number += group.len();
        }
        surround(table.id, 0, rows);

        let scale = document.viewport().scale();
        let across: Vec<_> = across.iter().map(|x| (start.0 + x) * scale).collect();
        let down: Vec<_> = down.iter().map(|y| (start.1 + y) * scale).collect();
        let thick = |line: &Option<Line>| match line {
            Some(line) if line.rank < 9 => (line.side.width * scale).round().max(1.0),
            _ => 0.0,
        };
        // The pixels that a line takes around its middle.
        let span = |middle: f32, width: f32| {
            let from = (middle - width / 2.0).round();
            (from, from + width)
        };
        for column in 0..=columns {
            let line = |row: usize| upright[row * (columns + 1) + column];
            for run in runs(rows, line) {
                let side = line(run.start);
                let width = thick(&side);
                if let Some(line) = side.filter(|_| width > 0.0) {
                    let (x0, x1) = span(across[column], width);
                    let (y0, y1) = (down[run.start].round(), down[run.end].round());
                    let area = Area::new(x0.into(), y0.into(), x1.into(), y1.into());
                    frames::draw_side(&line.side, area, false, shapes);
                }
            }
        }
        // These go over the corners.
        for row in 0..=rows {
            let line = |column: usize| flat[row * columns + column];
            for run in runs(columns, line) {
                let side = line(run.start);
                let width = thick(&side);
                let Some(line) = side.filter(|_| width > 0.0) else {
                    continue;
                };
                let corner = |column: usize| {
                    let near = [row.checked_sub(1), (row < rows).then_some(row)];
                    let near = near.into_iter().flatten();
                    let widths = near.map(|row| thick(&upright[row * (columns + 1) + column]));
                    span(across[column], widths.fold(0.0, f32::max))
                };
                let (from, to) = (corner(run.start), corner(run.end));
                let (y0, y1) = span(down[row], width);
                let (x0, x1) = (from.0.min(to.0), from.1.max(to.1));
                let area = Area::new(x0.into(), y0.into(), x1.into(), y1.into());
                frames::draw_side(&line.side, area, true, shapes);
            }
        }
    }
}

/// The parts of a line of the table that are equal.
fn runs(
    count: usize,
    line: impl Fn(usize) -> Option<Line>,
) -> impl Iterator<Item = std::ops::Range<usize>> {
    let mut start = 0;
    std::iter::from_fn(move || {
        let known = (start < count).then(|| line(start))?;
        let from = start;
        while start < count && line(start) == known {
            start += 1;
        }
        Some(from..start)
    })
}
