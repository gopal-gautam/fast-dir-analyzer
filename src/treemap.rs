//! Squarified treemap layout (Bruls, Huizing, van Wijk), independent of the GUI.

use crate::scan::{dflag, fattr};
use crate::tree::{SizeMode, Tree};
use crate::view::Item;

/// Axis-aligned rectangle in screen units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub fn inset(self, d: f32) -> R {
        R {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - 2.0 * d).max(0.0),
            h: (self.h - 2.0 * d).max(0.0),
        }
    }
}

/// Worst aspect ratio of a row with the given areas laid along a side of length `side`.
fn worst(row: &[f64], side: f64) -> f64 {
    let sum: f64 = row.iter().sum();
    let (mn, mx) = row
        .iter()
        .fold((f64::MAX, 0f64), |(a, b), &v| (a.min(v), b.max(v)));
    let s2 = side * side;
    (s2 * mx / (sum * sum)).max(sum * sum / (s2 * mn))
}

/// Rectangles (same order as `sizes`) whose areas are proportional to `sizes`.
/// Zero sizes get an empty rectangle.
pub fn squarify(sizes: &[u64], b: R) -> Vec<R> {
    let mut out = vec![
        R {
            x: b.x,
            y: b.y,
            w: 0.0,
            h: 0.0
        };
        sizes.len()
    ];
    let total: u64 = sizes.iter().sum();
    if total == 0 || b.w <= 0.0 || b.h <= 0.0 {
        return out;
    }
    // Indices of non-zero items, largest first.
    let mut idx: Vec<usize> = (0..sizes.len()).filter(|&i| sizes[i] > 0).collect();
    idx.sort_unstable_by(|&a, &c| sizes[c].cmp(&sizes[a]));
    let scale = (b.w as f64 * b.h as f64) / total as f64;
    let areas: Vec<f64> = idx.iter().map(|&i| sizes[i] as f64 * scale).collect();

    let (mut x, mut y, mut w, mut h) = (b.x as f64, b.y as f64, b.w as f64, b.h as f64);
    let mut start = 0;
    while start < areas.len() {
        let side = w.min(h);
        let mut end = start + 1;
        while end < areas.len()
            && worst(&areas[start..=end], side) <= worst(&areas[start..end], side)
        {
            end += 1;
        }
        let row = &areas[start..end];
        let sum: f64 = row.iter().sum();
        if w >= h {
            // Column on the left of width sum/h.
            let cw = if h > 0.0 { sum / h } else { 0.0 };
            let mut cy = y;
            for (k, a) in row.iter().enumerate() {
                let rh = if cw > 0.0 { a / cw } else { 0.0 };
                out[idx[start + k]] = R {
                    x: x as f32,
                    y: cy as f32,
                    w: cw as f32,
                    h: rh as f32,
                };
                cy += rh;
            }
            x += cw;
            w -= cw;
        } else {
            let rh = if w > 0.0 { sum / w } else { 0.0 };
            let mut cx = x;
            for (k, a) in row.iter().enumerate() {
                let cw = if rh > 0.0 { a / rh } else { 0.0 };
                out[idx[start + k]] = R {
                    x: cx as f32,
                    y: y as f32,
                    w: cw as f32,
                    h: rh as f32,
                };
                cx += cw;
            }
            y += rh;
            h -= rh;
        }
        start = end;
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub rect: R,
    pub item: Item,
    /// 0 = direct child of the laid-out directory.
    pub depth: u32,
}

/// Smallest block worth drawing or descending into.
const MIN_SIDE: f32 = 3.0;
/// Room for a folder's caption above its nested blocks.
const HEADER: f32 = 14.0;

/// Nested treemap of `dir`'s contents, `max_depth` levels deep.
pub fn layout(
    t: &Tree,
    dir: u32,
    bounds: R,
    max_depth: u32,
    mode: SizeMode,
    files: bool,
) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = vec![(dir, bounds, 0u32)];
    while let Some((d, rect, depth)) = stack.pop() {
        let mut items: Vec<(Item, u64)> = t
            .dir(d)
            .children
            .iter()
            .filter(|&&c| t.dir(c).flags & dflag::REMOVED == 0)
            .map(|&c| (Item::Dir(c), t.size(c, mode)))
            .collect();
        if files {
            items.extend(
                t.files_of(d)
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.attrs & fattr::REMOVED == 0)
                    .map(|(i, f)| {
                        (
                            Item::File {
                                dir: d,
                                idx: i as u32,
                            },
                            f.size(mode),
                        )
                    }),
            );
        }
        let sizes: Vec<u64> = items.iter().map(|x| x.1).collect();
        for ((item, _), r) in items.into_iter().zip(squarify(&sizes, rect)) {
            if r.w < MIN_SIDE || r.h < MIN_SIDE {
                continue;
            }
            out.push(Node {
                rect: r,
                item,
                depth,
            });
            if let Item::Dir(c) = item {
                if depth + 1 < max_depth && r.w > 4.0 * MIN_SIDE && r.h > HEADER + 2.0 * MIN_SIDE {
                    let inner = R {
                        x: r.x + 2.0,
                        y: r.y + HEADER,
                        w: r.w - 4.0,
                        h: r.h - HEADER - 2.0,
                    };
                    stack.push((c, inner, depth + 1));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::sample;

    fn area(r: &R) -> f32 {
        r.w * r.h
    }

    #[test]
    fn squarify_areas_proportional() {
        let sizes = [600u64, 300, 60, 30, 10];
        let bounds = R {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 250.0,
        };
        let rects = squarify(&sizes, bounds);
        let total: u64 = sizes.iter().sum();
        for (s, r) in sizes.iter().zip(&rects) {
            let want = area(&bounds) * *s as f32 / total as f32;
            assert!(
                (area(r) - want).abs() <= want * 0.01 + 0.01,
                "{s}: {} vs {want}",
                area(r)
            );
        }
    }

    #[test]
    fn squarify_inside_bounds_and_non_overlapping() {
        let sizes = [5u64, 4, 3, 3, 2, 1, 1, 1];
        let b = R {
            x: 10.0,
            y: 20.0,
            w: 300.0,
            h: 100.0,
        };
        let rects = squarify(&sizes, b);
        for r in &rects {
            assert!(r.x >= b.x - 0.01 && r.y >= b.y - 0.01);
            assert!(r.x + r.w <= b.x + b.w + 0.01 && r.y + r.h <= b.y + b.h + 0.01);
        }
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let (a, c) = (&rects[i], &rects[j]);
                let ox = (a.x + a.w).min(c.x + c.w) - a.x.max(c.x);
                let oy = (a.y + a.h).min(c.y + c.h) - a.y.max(c.y);
                assert!(ox <= 0.01 || oy <= 0.01, "rects {i} and {j} overlap");
            }
        }
    }

    #[test]
    fn squarify_zero_sizes_get_empty_rects() {
        let rects = squarify(
            &[0, 10, 0],
            R {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
        );
        assert_eq!(rects.len(), 3);
        assert_eq!(area(&rects[0]), 0.0);
        assert!((area(&rects[1]) - 100.0).abs() < 0.01);
        assert!(
            squarify(
                &[0, 0],
                R {
                    x: 0.0,
                    y: 0.0,
                    w: 10.0,
                    h: 10.0
                }
            )
            .iter()
            .all(|r| area(r) == 0.0)
        );
    }

    #[test]
    fn layout_nests_children_with_depth() {
        let t = sample();
        let nodes = layout(
            &t,
            0,
            R {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
            2,
            SizeMode::Logical,
            true,
        );
        // root's children: dir sub, a.TXT, b.jpg ; sub's children: 3 files
        assert_eq!(nodes.iter().filter(|n| n.depth == 0).count(), 3);
        assert_eq!(nodes.iter().filter(|n| n.depth == 1).count(), 3);
        let one = layout(
            &t,
            0,
            R {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
            1,
            SizeMode::Logical,
            true,
        );
        assert!(one.iter().all(|n| n.depth == 0));
    }
}
