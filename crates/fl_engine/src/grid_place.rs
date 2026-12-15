//! 网格项目放置（CSS Grid §8；Blink `GridPlacement`）：
//! 1. 把 `grid-row / column-*` 解析成显式网格坐标系里的确定线号或「自动 + 跨度」（§8.3）；
//! 2. 确定隐式网格（含显式网格之前的负向隐式轨道）；
//! 3. 按 `grid-auto-flow` 的行 / 列方向和 sparse / dense 模式自动放置（§8.5）。
//!
//! 纯函数，不依赖排版上下文。坐标先在「显式网格第一条线为 0」的有符号系里计算，
//! 最后整体平移，使隐式网格的第一条线为 0。
use crate::style::grid_style::Line;
use std::collections::BTreeMap;

/// 一个轴的显式网格：轨道数与各条线（0..=count）的名字。
pub(super) struct AxisLines<'a> {
    pub count: usize,
    pub names: &'a [Vec<String>],
}

impl AxisLines<'_> {
    fn named(&self, name: &str) -> Vec<i32> {
        self.names
            .iter()
            .enumerate()
            .filter(|(_, n)| n.iter().any(|x| x == name))
            .map(|(i, _)| i as i32)
            .collect()
    }

    /// §8.3.1 `<整数> && <名字>?`：不够时假定所有隐式线都带这个名字。
    fn index(&self, n: i32, name: Option<&str>) -> i32 {
        let explicit_end = self.count as i32;
        match name {
            None if n > 0 => n - 1,
            None => explicit_end + 1 + n,
            Some(name) => {
                let lines = self.named(name);
                let k = lines.len() as i32;
                if n > 0 {
                    if k >= n {
                        lines[(n - 1) as usize]
                    } else {
                        explicit_end + (n - k)
                    }
                } else if k >= -n {
                    lines[(k + n) as usize]
                } else {
                    -(-n - k)
                }
            }
        }
    }

    /// 从线 `from` 向前（`forward`）或向后数第 `n` 条名为 `name` 的线（§8.3.1 span）。
    fn span_named(&self, from: i32, n: u32, name: &str, forward: bool) -> i32 {
        let lines = self.named(name);
        let n = n as i32;
        if forward {
            let after: Vec<i32> = lines.into_iter().filter(|&l| l > from).collect();
            let k = after.len() as i32;
            if k >= n {
                after[(n - 1) as usize]
            } else {
                // 显式网格之后的隐式线都带这个名字；起点已在显式网格之后时从起点数。
                (self.count as i32).max(from) + (n - k)
            }
        } else {
            let before: Vec<i32> = lines.into_iter().filter(|&l| l < from).rev().collect();
            let k = before.len() as i32;
            if k >= n {
                before[(n - 1) as usize]
            } else {
                0.min(from) - (n - k)
            }
        }
    }

    /// 单独一侧解析为确定线号；`Auto` / `Span` 返回 `None`。
    fn definite(&self, line: &Line, start_side: bool) -> Option<i32> {
        match line {
            Line::Index(n, name) => Some(self.index(*n, name.as_deref())),
            Line::Ident(name) => {
                let suffix = if start_side { "-start" } else { "-end" };
                let implicit = format!("{name}{suffix}");
                if let Some(&l) = self.named(&implicit).first() {
                    Some(l)
                } else {
                    Some(self.index(1, Some(name)))
                }
            }
            Line::Auto | Line::Span(..) => None,
        }
    }
}

/// 一个轴的解析结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resolved {
    Definite(i32, i32),
    Auto(u32),
}

fn auto_span(line: &Line) -> u32 {
    match line {
        // 命名的 span 在自动位置下按 1 处理（§8.3.1）。
        Line::Span(n, None) => *n,
        _ => 1,
    }
}

/// §8.3.1 与「放置冲突处理」：两端都确定时保证起点小于终点；两端都是 span 时丢弃结束端。
fn resolve(axis: &AxisLines, start: &Line, end: &Line, hint: Option<u32>) -> Resolved {
    let s = axis.definite(start, true);
    let e = axis.definite(end, false);
    match (s, e) {
        (Some(s), Some(e)) => {
            if e > s {
                Resolved::Definite(s, e)
            } else if e < s {
                Resolved::Definite(e, s)
            } else {
                Resolved::Definite(s, s + 1)
            }
        }
        (Some(s), None) => match end {
            Line::Span(n, None) => Resolved::Definite(s, s + *n as i32),
            Line::Span(n, Some(name)) => Resolved::Definite(s, axis.span_named(s, *n, name, true)),
            _ => Resolved::Definite(s, s + 1),
        },
        (None, Some(e)) => match start {
            Line::Span(n, None) => Resolved::Definite(e - *n as i32, e),
            Line::Span(n, Some(name)) => Resolved::Definite(axis.span_named(e, *n, name, false), e),
            _ => Resolved::Definite(e - 1, e),
        },
        (None, None) => {
            let span = if matches!(start, Line::Span(..)) {
                auto_span(start)
            } else if matches!(end, Line::Span(..)) {
                auto_span(end)
            } else {
                hint.unwrap_or(1)
            };
            Resolved::Auto(span.max(1))
        }
    }
}

/// CSS Grid 1 §9.2 绝对定位子元素的网格线（Blink `GridItemData::ComputeOutOfFlowItemPlacement`）：
/// 先按流内规则解析（`auto` + 确定线按跨度 1、命名线、span 搜索），再把
/// - 样式里写的是 `auto` 的一侧，
/// - 落在隐式网格之外的线（平移后小于 0 或大于轨道数），
///
/// 都当作 `auto`，由调用方取网格容器的内边距边；两侧都不确定（`auto` / `span` 搭配）时两侧都是 `auto`。
/// `offset` 为显式网格之前的隐式轨道数，`count` 为隐式网格的轨道数；返回隐式网格坐标中的（起线，止线）。
pub(super) fn resolve_out_of_flow(
    axis: &AxisLines,
    start: &Line,
    end: &Line,
    offset: usize,
    count: usize,
) -> (Option<usize>, Option<usize>) {
    match resolve(axis, start, end, None) {
        Resolved::Auto(_) => (None, None),
        Resolved::Definite(a, b) => {
            let translate = |l: i32| -> Option<usize> {
                let k = l + offset as i32;
                (0..=count as i32).contains(&k).then_some(k as usize)
            };
            let a = (!matches!(start, Line::Auto))
                .then_some(a)
                .and_then(translate);
            let b = (!matches!(end, Line::Auto))
                .then_some(b)
                .and_then(translate);
            (a, b)
        }
    }
}

/// 交给放置算法的一个项目：两个轴的放置属性与 subgrid 的默认跨度。
pub(super) struct ItemSpec<'a> {
    pub column: (&'a Line, &'a Line),
    pub row: (&'a Line, &'a Line),
    /// 自动跨度提示（subgrid 未指定跨度时取其线名列表决定的轨道数）。
    pub column_hint: Option<u32>,
    pub row_hint: Option<u32>,
}

/// 放置结果：各项目在隐式网格中的轨道区间（左闭右开）。
#[derive(Clone, Debug, Default)]
pub(super) struct Placed {
    pub columns: Vec<(usize, usize)>,
    pub rows: Vec<(usize, usize)>,
    pub column_count: usize,
    pub row_count: usize,
    /// 显式网格之前的隐式轨道数。
    pub column_offset: usize,
    pub row_offset: usize,
}

/// 占用表：主轴（自动放置光标先移动的轴）宽度固定，副轴按需增长。
struct Occupancy {
    rows: BTreeMap<i32, Vec<(i32, i32)>>,
}

impl Occupancy {
    fn free(&self, p: (i32, i32), s: (i32, i32)) -> bool {
        (s.0..s.1).all(|row| match self.rows.get(&row) {
            None => true,
            Some(spans) => spans.iter().all(|&(a, b)| b <= p.0 || a >= p.1),
        })
    }

    fn mark(&mut self, p: (i32, i32), s: (i32, i32)) {
        for row in s.0..s.1 {
            self.rows.entry(row).or_default().push(p);
        }
    }
}

/// CSS Grid §8.5 网格项目放置算法。`flow_column` 为 `grid-auto-flow: column`。
pub(super) fn place(
    columns: &AxisLines,
    rows: &AxisLines,
    items: &[ItemSpec],
    flow_column: bool,
    dense: bool,
) -> Placed {
    let col: Vec<Resolved> = items
        .iter()
        .map(|it| resolve(columns, it.column.0, it.column.1, it.column_hint))
        .collect();
    let row: Vec<Resolved> = items
        .iter()
        .map(|it| resolve(rows, it.row.0, it.row.1, it.row_hint))
        .collect();
    // 主轴 p：光标在一条「行」内先移动的轴（行流向时为列）。副轴 s 按需扩展。
    let (prim, sec, p_count, s_count) = if flow_column {
        (&row, &col, rows.count, columns.count)
    } else {
        (&col, &row, columns.count, rows.count)
    };
    let n = items.len();
    let mut pos_p: Vec<Option<(i32, i32)>> = vec![None; n];
    let mut pos_s: Vec<Option<(i32, i32)>> = vec![None; n];
    // 隐式网格的主轴范围：显式网格、所有确定位置、以及最宽的自动跨度。
    let mut p_min = 0i32;
    let mut p_max = p_count as i32;
    let mut s_min = 0i32;
    let mut s_max = s_count as i32;
    let mut widest_auto = 0i32;
    for i in 0..n {
        match prim[i] {
            Resolved::Definite(a, b) => {
                p_min = p_min.min(a);
                p_max = p_max.max(b);
                pos_p[i] = Some((a, b));
            }
            Resolved::Auto(span) => widest_auto = widest_auto.max(span as i32),
        }
        if let Resolved::Definite(a, b) = sec[i] {
            s_min = s_min.min(a);
            s_max = s_max.max(b);
            pos_s[i] = Some((a, b));
        }
    }
    p_max = p_max.max(p_min + widest_auto);
    let mut occ = Occupancy {
        rows: BTreeMap::new(),
    };
    // 第 1 步：两轴都确定的项目。
    for i in 0..n {
        if let (Some(p), Some(s)) = (pos_p[i], pos_s[i]) {
            occ.mark(p, s);
        }
    }
    // 第 2 步：副轴确定、主轴自动的项目，按「同一副轴起点」各自的光标（sparse）放置。
    let mut lane_cursor: BTreeMap<i32, i32> = BTreeMap::new();
    for i in 0..n {
        let (Some(s), None, Resolved::Auto(span)) = (pos_s[i], pos_p[i], prim[i]) else {
            continue;
        };
        let span = span as i32;
        let mut p = if dense {
            p_min
        } else {
            *lane_cursor.get(&s.0).unwrap_or(&p_min)
        };
        while !occ.free((p, p + span), s) {
            p += 1;
        }
        p_max = p_max.max(p + span);
        occ.mark((p, p + span), s);
        pos_p[i] = Some((p, p + span));
        lane_cursor.insert(s.0, p + span);
    }
    // 第 4 步：其余项目。光标 (cursor_s, cursor_p) 从隐式网格起点出发。
    let mut cursor_s = s_min;
    let mut cursor_p = p_min;
    for i in 0..n {
        if pos_s[i].is_some() {
            continue;
        }
        let Resolved::Auto(s_span) = sec[i] else {
            continue;
        };
        let s_span = s_span as i32;
        if dense {
            cursor_s = s_min;
            cursor_p = p_min;
        }
        if let Some(p) = pos_p[i] {
            // 主轴确定：光标移到该项目主轴起点；sparse 下若回退则进入下一副轴线。
            if !dense && p.0 < cursor_p {
                cursor_s += 1;
            }
            cursor_p = p.0;
            while !occ.free(p, (cursor_s, cursor_s + s_span)) {
                cursor_s += 1;
            }
            occ.mark(p, (cursor_s, cursor_s + s_span));
            pos_s[i] = Some((cursor_s, cursor_s + s_span));
            continue;
        }
        let Resolved::Auto(p_span) = prim[i] else {
            continue;
        };
        let p_span = p_span as i32;
        loop {
            let mut found = None;
            let mut p = cursor_p;
            while p + p_span <= p_max {
                if occ.free((p, p + p_span), (cursor_s, cursor_s + s_span)) {
                    found = Some(p);
                    break;
                }
                p += 1;
            }
            if let Some(p) = found {
                occ.mark((p, p + p_span), (cursor_s, cursor_s + s_span));
                pos_p[i] = Some((p, p + p_span));
                pos_s[i] = Some((cursor_s, cursor_s + s_span));
                cursor_p = p + p_span;
                break;
            }
            cursor_s += 1;
            cursor_p = p_min;
        }
    }
    // 统计最终范围并平移到非负坐标。
    for i in 0..n {
        if let Some((a, b)) = pos_s[i] {
            s_min = s_min.min(a);
            s_max = s_max.max(b);
        }
        if let Some((a, b)) = pos_p[i] {
            p_min = p_min.min(a);
            p_max = p_max.max(b);
        }
    }
    let shift = |v: Option<(i32, i32)>, min: i32| -> (usize, usize) {
        let (a, b) = v.unwrap_or((min, min + 1));
        ((a - min) as usize, (b - min) as usize)
    };
    let p_spans: Vec<(usize, usize)> = pos_p.iter().map(|&v| shift(v, p_min)).collect();
    let s_spans: Vec<(usize, usize)> = pos_s.iter().map(|&v| shift(v, s_min)).collect();
    let p_total = (p_max - p_min) as usize;
    let s_total = (s_max - s_min) as usize;
    if flow_column {
        Placed {
            columns: s_spans,
            rows: p_spans,
            column_count: s_total,
            row_count: p_total,
            column_offset: (-s_min) as usize,
            row_offset: (-p_min) as usize,
        }
    } else {
        Placed {
            columns: p_spans,
            rows: s_spans,
            column_count: p_total,
            row_count: s_total,
            column_offset: (-p_min) as usize,
            row_offset: (-s_min) as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec<'a>(c: (&'a Line, &'a Line), r: (&'a Line, &'a Line)) -> ItemSpec<'a> {
        ItemSpec {
            column: c,
            row: r,
            column_hint: None,
            row_hint: None,
        }
    }

    #[test]
    fn sparse_and_dense_auto_placement() {
        let names = vec![Vec::new(); 4];
        let axis = AxisLines {
            count: 3,
            names: &names,
        };
        let none = AxisLines {
            count: 0,
            names: &names[..1],
        };
        let auto = Line::Auto;
        let span2 = Line::Span(2, None);
        // 1×1、2 跨、1×1：sparse 时第三项不回填第一行的空洞。
        let items = [
            spec((&auto, &auto), (&auto, &auto)),
            spec((&span2, &auto), (&auto, &auto)),
            spec((&auto, &auto), (&auto, &auto)),
        ];
        let sparse = place(&axis, &none, &items, false, false);
        assert_eq!(sparse.columns, vec![(0, 1), (1, 3), (0, 1)]);
        assert_eq!(sparse.rows, vec![(0, 1), (0, 1), (1, 2)]);
        let items = [
            spec((&span2, &auto), (&auto, &auto)),
            spec((&span2, &auto), (&auto, &auto)),
            spec((&auto, &auto), (&auto, &auto)),
        ];
        let dense = place(&axis, &none, &items, false, true);
        assert_eq!(dense.columns, vec![(0, 2), (0, 2), (2, 3)]);
        assert_eq!(dense.rows, vec![(0, 1), (1, 2), (0, 1)]);
    }

    #[test]
    fn negative_lines_create_leading_implicit_tracks() {
        let names = vec![Vec::new(); 3];
        let axis = AxisLines {
            count: 2,
            names: &names,
        };
        let none = AxisLines {
            count: 0,
            names: &names[..1],
        };
        let a = Line::Index(-4, None);
        let auto = Line::Auto;
        let items = [spec((&a, &auto), (&auto, &auto))];
        let p = place(&axis, &none, &items, false, false);
        // -4 指向显式网格第一条线之前的一条隐式线。
        assert_eq!(p.column_offset, 1);
        assert_eq!(p.columns[0], (0, 1));
        assert_eq!(p.column_count, 3);
    }

    #[test]
    fn out_of_flow_lines_outside_the_grid_become_auto() {
        let names = vec![Vec::new(); 3];
        let axis = AxisLines {
            count: 2,
            names: &names,
        };
        let auto = Line::Auto;
        let two = Line::Index(2, None);
        let five = Line::Index(5, None);
        let span2 = Line::Span(2, None);
        // 起线 2 确定、止线 auto：止线取内边距边。
        assert_eq!(
            resolve_out_of_flow(&axis, &two, &auto, 0, 2),
            (Some(1), None)
        );
        // 第 5 条线在隐式网格之外：当作 auto。
        assert_eq!(
            resolve_out_of_flow(&axis, &two, &five, 0, 2),
            (Some(1), None)
        );
        // span 与 auto 搭配：两侧都是 auto。
        assert_eq!(
            resolve_out_of_flow(&axis, &span2, &auto, 0, 2),
            (None, None)
        );
        // 有一条前置隐式轨道时整体平移。
        assert_eq!(
            resolve_out_of_flow(&axis, &two, &span2, 1, 3),
            (Some(2), None)
        );
    }

    #[test]
    fn named_area_lines() {
        let names = vec![
            vec!["main-start".to_owned()],
            vec![],
            vec!["main-end".to_owned()],
        ];
        let axis = AxisLines {
            count: 2,
            names: &names,
        };
        let main = Line::Ident("main".into());
        let auto = Line::Auto;
        let items = [spec((&main, &main), (&auto, &auto))];
        let p = place(&axis, &axis, &items, false, false);
        assert_eq!(p.columns[0], (0, 2));
    }
}
