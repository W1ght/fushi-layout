//! 表格网格：把行组、行、单元格、列与列组整理成逻辑网格（HTML §4.9.12 表格处理模型，
//! Blink `TableGroupedChildren` 与 `ComputeColumnCount` / `TableTypes::CellBlockConstraint`
//! 前的结构化步骤）。网格只描述结构，不涉及尺寸，横排与竖排共用。

use super::{Display, LayoutContext, NodeId};
use crate::style::TableRole as Role;

/// 单元格在网格中的位置。`span`、`rows` 已按 HTML 规则夹紧。
#[derive(Clone, Copy, Debug)]
pub(super) struct GridCell {
    pub id: NodeId,
    pub row: usize,
    pub column: usize,
    pub span: usize,
    pub rows: usize,
}

pub(super) struct GridRow {
    pub id: NodeId,
    pub group: Option<NodeId>,
}

pub(super) struct GridGroup {
    pub id: NodeId,
    pub role: Role,
    pub start: usize,
    pub end: usize,
}

/// 网格的一列：由哪个 `<col>`（或 `display: table-column`）以及列组定义。
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct GridColumn {
    pub col: Option<NodeId>,
    pub group: Option<NodeId>,
}

pub(super) struct TableGrid {
    pub rows: Vec<GridRow>,
    pub cells: Vec<GridCell>,
    pub groups: Vec<GridGroup>,
    /// 长度即列数。
    pub columns: Vec<GridColumn>,
    /// 列组与它覆盖的列区间 `[start, end)`。
    pub column_groups: Vec<(NodeId, usize, usize)>,
    pub captions: Vec<NodeId>,
    /// 没有单元格从此列开始、也不由列元素定义的列可以并入相邻列
    /// （Blink `TableTypes::Column::is_mergeable`），它们不分配宽度也不占用间距。
    pub mergeable: Vec<bool>,
}

impl TableGrid {
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }
}

/// HTML `colspan`：非法或 0 按 1，上限 1000。
fn parse_span(raw: Option<&str>, default: usize, max: usize) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(default)
        .clamp(1, max)
}

impl LayoutContext<'_> {
    /// 表格内部的流内子元素及其角色。文字、`display: none` 与脱离文档流的盒不生成表格盒。
    pub(super) fn table_children(&self, id: NodeId) -> Vec<(NodeId, Role)> {
        self.dom
            .node(id)
            .children
            .iter()
            .filter_map(|&c| {
                let style = self.styles.get(&c)?;
                (style.display != Display::None && !style.position.out_of_flow())
                    .then_some((c, style.table.role))
            })
            .collect()
    }

    fn is_html_cell(&self, id: NodeId) -> bool {
        matches!(self.dom.tag_name(id), Some("td" | "th"))
    }

    /// 列元素覆盖的列数：只有 HTML `<col>` / `<colgroup>` 读取 `span`。
    fn column_span(&self, id: NodeId) -> usize {
        if matches!(self.dom.tag_name(id), Some("col" | "colgroup")) {
            parse_span(self.dom.attr(id, "span"), 1, 1000)
        } else {
            1
        }
    }

    pub(super) fn table_grid(&self, id: NodeId) -> TableGrid {
        let mut captions = Vec::new();
        let mut columns = Vec::new();
        let mut column_groups = Vec::new();
        // 第一个表头组移到最前，第一个表尾组移到最后，其余行组与行保持文档顺序
        // （CSS 2.2 §17.2，Blink `TableGroupedChildren`）。
        let mut header = None;
        let mut footer = None;
        let mut body = Vec::new();
        for (child, role) in self.table_children(id) {
            match role {
                Role::Caption => captions.push(child),
                Role::Header if header.is_none() => header = Some(child),
                Role::Footer if footer.is_none() => footer = Some(child),
                Role::Header | Role::Footer | Role::Group | Role::Row => body.push((child, role)),
                Role::Column => {
                    for _ in 0..self.column_span(child) {
                        columns.push(GridColumn {
                            col: Some(child),
                            group: None,
                        });
                    }
                }
                Role::ColumnGroup => {
                    let start = columns.len();
                    let cols: Vec<NodeId> = self
                        .table_children(child)
                        .into_iter()
                        .filter_map(|(c, r)| (r == Role::Column).then_some(c))
                        .collect();
                    if cols.is_empty() {
                        for _ in 0..self.column_span(child) {
                            columns.push(GridColumn {
                                col: None,
                                group: Some(child),
                            });
                        }
                    } else {
                        for col in cols {
                            for _ in 0..self.column_span(col) {
                                columns.push(GridColumn {
                                    col: Some(col),
                                    group: Some(child),
                                });
                            }
                        }
                    }
                    column_groups.push((child, start, columns.len()));
                }
                _ => {}
            }
        }
        let mut ordered = Vec::new();
        if let Some(h) = header {
            ordered.push((h, Role::Header));
        }
        ordered.extend(body);
        if let Some(f) = footer {
            ordered.push((f, Role::Footer));
        }

        let mut raw_rows: Vec<(NodeId, Option<NodeId>)> = Vec::new();
        let mut groups = Vec::new();
        for (child, role) in ordered {
            if role == Role::Row {
                raw_rows.push((child, None));
                continue;
            }
            let start = raw_rows.len();
            for (row, _) in self
                .table_children(child)
                .into_iter()
                .filter(|(_, r)| *r == Role::Row)
            {
                raw_rows.push((row, Some(child)));
            }
            groups.push(GridGroup {
                id: child,
                role,
                start,
                end: raw_rows.len(),
            });
        }

        // HTML 的 rowspan=0 延伸至当前行组末尾；任何跨行都不能穿透行组边界。
        let mut ends = vec![0; raw_rows.len()];
        for i in (0..raw_rows.len()).rev() {
            ends[i] = if i + 1 < raw_rows.len() && raw_rows[i].1 == raw_rows[i + 1].1 {
                ends[i + 1]
            } else {
                i + 1
            };
        }
        let mut occupied = Vec::<usize>::new();
        let mut cells = Vec::new();
        let mut rows = Vec::new();
        let mut extent = 0;
        for (index, (row, group)) in raw_rows.into_iter().enumerate() {
            let mut column = 0;
            for (cell, _) in self
                .table_children(row)
                .into_iter()
                .filter(|(_, r)| *r == Role::Cell)
            {
                let html = self.is_html_cell(cell);
                let span = if html {
                    parse_span(self.dom.attr(cell, "colspan"), 1, 1000)
                } else {
                    1
                };
                while occupied.get(column).is_some_and(|end| *end > index) {
                    column += 1;
                }
                let requested = if html {
                    self.dom
                        .attr(cell, "rowspan")
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                } else {
                    1
                };
                let span_rows = if requested == 0 {
                    ends[index] - index
                } else {
                    requested.min(65534).min(ends[index] - index)
                }
                .max(1);
                if occupied.len() < column + span {
                    occupied.resize(column + span, 0);
                }
                occupied[column..column + span].fill(index + span_rows);
                cells.push(GridCell {
                    id: cell,
                    row: index,
                    column,
                    span,
                    rows: span_rows,
                });
                column += span;
            }
            extent = extent.max(column);
            rows.push(GridRow { id: row, group });
        }
        let count = extent.max(columns.len());
        columns.resize(count, GridColumn::default());
        let mut mergeable: Vec<bool> = columns
            .iter()
            .map(|c| c.col.is_none() && c.group.is_none())
            .collect();
        for cell in &cells {
            mergeable[cell.column] = false;
        }
        TableGrid {
            rows,
            cells,
            groups,
            columns,
            column_groups,
            captions,
            mergeable,
        }
    }
}
