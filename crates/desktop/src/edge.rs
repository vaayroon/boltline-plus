//! Edges of the desktop layout: where the pointer leaves towards another
//! computer, and where it comes in.
//!
//! The frontier is the outer edge of the whole layout (all screens), seen
//! from the side where the other computer is. A position along that edge is
//! given in ten-thousandths (0 = top or left end, 10000 = bottom or right
//! end), so both computers can map it to their own layout.

use crate::Screen;

/// Full scale of a position along an edge.
pub const POSITION_SCALE: u16 = 10_000;

/// A side of the desktop layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    /// The facing edge on the other computer (its left if this is right).
    pub fn opposite(self) -> Self {
        match self {
            Edge::Left => Edge::Right,
            Edge::Right => Edge::Left,
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
        }
    }
}

/// Outer bounds of the layout, inclusive.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

fn bounds(screens: &[Screen]) -> Option<Bounds> {
    let first = screens.first()?;
    let mut b = Bounds {
        left: first.x,
        top: first.y,
        right: first.x + first.width - 1,
        bottom: first.y + first.height - 1,
    };
    for s in &screens[1..] {
        b.left = b.left.min(s.x);
        b.top = b.top.min(s.y);
        b.right = b.right.max(s.x + s.width - 1);
        b.bottom = b.bottom.max(s.y + s.height - 1);
    }
    Some(b)
}

impl Edge {
    fn vertical(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

/// Inclusive span of a screen along the edge direction.
fn span(s: &Screen, edge: Edge) -> (i32, i32) {
    if edge.vertical() {
        (s.y, s.y + s.height - 1)
    } else {
        (s.x, s.x + s.width - 1)
    }
}

fn touches(s: &Screen, edge: Edge, b: &Bounds) -> bool {
    match edge {
        Edge::Left => s.x == b.left,
        Edge::Right => s.x + s.width - 1 == b.right,
        Edge::Top => s.y == b.top,
        Edge::Bottom => s.y + s.height - 1 == b.bottom,
    }
}

/// Span of the whole layout along the edge direction.
fn layout_span(b: &Bounds, edge: Edge) -> (i32, i32) {
    if edge.vertical() {
        (b.top, b.bottom)
    } else {
        (b.left, b.right)
    }
}

/// Rounded `n * m / d` for non-negative values.
fn scale(n: i64, m: i64, d: i64) -> i64 {
    if d == 0 { 0 } else { (2 * n * m + d) / (2 * d) }
}

/// If the pointer at `pointer` touches the outer `edge` of the layout,
/// returns its position along that edge.
pub fn crossing(screens: &[Screen], edge: Edge, pointer: (i32, i32)) -> Option<u16> {
    if distance(screens, edge, pointer)? > 0 {
        return None;
    }
    let b = bounds(screens)?;
    let along = if edge.vertical() {
        pointer.1
    } else {
        pointer.0
    };
    let on_edge = screens.iter().any(|s| {
        let (lo, hi) = span(s, edge);
        touches(s, edge, &b) && (lo..=hi).contains(&along)
    });
    if !on_edge {
        return None;
    }
    let (lo, hi) = layout_span(&b, edge);
    let p = scale(
        i64::from(along - lo),
        i64::from(POSITION_SCALE),
        i64::from(hi - lo),
    );
    Some(p.clamp(0, i64::from(POSITION_SCALE)) as u16)
}

/// Distance in pixels from the pointer to the outer `edge` (0 when touching
/// it), or `None` without screens.
pub fn distance(screens: &[Screen], edge: Edge, pointer: (i32, i32)) -> Option<i32> {
    let b = bounds(screens)?;
    let (x, y) = pointer;
    let d = match edge {
        Edge::Left => x - b.left,
        Edge::Right => b.right - x,
        Edge::Top => y - b.top,
        Edge::Bottom => b.bottom - y,
    };
    Some(d.max(0))
}

/// The point `inset` pixels inside the outer `edge`, at `position` along it,
/// on a screen that touches that edge.
pub fn entry_point(
    screens: &[Screen],
    edge: Edge,
    position: u16,
    inset: i32,
) -> Option<(i32, i32)> {
    let b = bounds(screens)?;
    let (lo, hi) = layout_span(&b, edge);
    let position = position.min(POSITION_SCALE);
    let wanted = lo
        + scale(
            i64::from(position),
            i64::from(hi - lo),
            i64::from(POSITION_SCALE),
        ) as i32;
    // The touching screen whose span is nearest to the wanted point.
    let along = screens
        .iter()
        .filter(|s| touches(s, edge, &b))
        .map(|s| {
            let (a, z) = span(s, edge);
            wanted.clamp(a, z)
        })
        .min_by_key(|p| (p - wanted).abs())?;
    Some(match edge {
        Edge::Left => (b.left + inset, along),
        Edge::Right => (b.right - inset, along),
        Edge::Top => (along, b.top + inset),
        Edge::Bottom => (along, b.bottom - inset),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: i32, y: i32, width: i32, height: i32) -> Screen {
        Screen {
            x,
            y,
            width,
            height,
        }
    }

    /// PC1: three 1920x1080 screens side by side.
    fn pc1() -> Vec<Screen> {
        vec![
            screen(1920, 0, 1920, 1080),
            screen(0, 0, 1920, 1080),
            screen(3840, 0, 1920, 1080),
        ]
    }

    /// A short screen on the left, a taller one on the right placed higher.
    fn mixed() -> Vec<Screen> {
        vec![screen(0, 0, 1920, 1080), screen(1920, -360, 2560, 1440)]
    }

    #[test]
    fn crossing_is_on_the_outer_edge_only() {
        let s = pc1();
        assert_eq!(crossing(&s, Edge::Left, (0, 0)), Some(0));
        assert_eq!(crossing(&s, Edge::Left, (0, 1079)), Some(POSITION_SCALE));
        assert_eq!(crossing(&s, Edge::Left, (0, 540)), Some(5005));
        // The border between two screens is not the outer edge.
        assert_eq!(crossing(&s, Edge::Left, (1920, 540)), None);
        assert_eq!(crossing(&s, Edge::Left, (1, 540)), None);
        assert_eq!(crossing(&s, Edge::Right, (5759, 540)), Some(5005));
        assert_eq!(crossing(&s, Edge::Right, (5758, 540)), None);
        assert_eq!(crossing(&s, Edge::Top, (2880, 0)), Some(5001));
        assert_eq!(crossing(&s, Edge::Bottom, (0, 1079)), Some(0));
        assert_eq!(crossing(&[], Edge::Left, (0, 0)), None);
    }

    #[test]
    fn crossing_needs_a_screen_on_that_edge_at_the_pointer() {
        let s = mixed();
        // Left edge only spans the short screen (y 0..1080) of a layout that
        // spans y -360..1080.
        assert_eq!(crossing(&s, Edge::Left, (0, 0)), Some(2502));
        // Top of the layout is the tall screen; the short one's top is inside.
        assert_eq!(crossing(&s, Edge::Top, (100, 0)), None);
        assert_eq!(crossing(&s, Edge::Top, (1920, -360)), Some(4287));
        assert_eq!(crossing(&s, Edge::Right, (4479, -360)), Some(0));
    }

    #[test]
    fn distance_to_the_outer_edge() {
        let s = pc1();
        assert_eq!(distance(&s, Edge::Left, (0, 10)), Some(0));
        assert_eq!(distance(&s, Edge::Left, (75, 10)), Some(75));
        assert_eq!(distance(&s, Edge::Right, (5700, 10)), Some(59));
        assert_eq!(distance(&s, Edge::Bottom, (5, 1000)), Some(79));
        assert_eq!(distance(&[], Edge::Left, (0, 0)), None);
    }

    #[test]
    fn entry_point_is_inside_the_facing_edge_at_the_same_position() {
        let s = pc1();
        assert_eq!(entry_point(&s, Edge::Right, 5005, 30), Some((5729, 540)));
        assert_eq!(entry_point(&s, Edge::Left, 0, 30), Some((30, 0)));
        assert_eq!(
            entry_point(&s, Edge::Left, POSITION_SCALE, 30),
            Some((30, 1079))
        );
        // Round trip: leaving at a position and coming back in lands there.
        let p = crossing(&s, Edge::Left, (0, 700)).unwrap();
        assert_eq!(entry_point(&s, Edge::Left, p, 0), Some((0, 700)));
        assert_eq!(entry_point(&[], Edge::Left, 0, 30), None);
    }

    #[test]
    fn entry_point_moves_to_the_nearest_screen_on_that_edge() {
        let s = mixed();
        // Position 0 on the left edge is y -360, above the short screen.
        assert_eq!(entry_point(&s, Edge::Left, 0, 30), Some((30, 0)));
        assert_eq!(
            entry_point(&s, Edge::Right, POSITION_SCALE, 30),
            Some((4449, 1079))
        );
        assert_eq!(entry_point(&s, Edge::Top, 0, 10), Some((1920, -350)));
    }

    #[test]
    fn opposite_edges() {
        assert_eq!(Edge::Left.opposite(), Edge::Right);
        assert_eq!(Edge::Top.opposite(), Edge::Bottom);
    }

    #[test]
    fn probe_outer_edge_only_and_mapping() {
        let two = [
            Screen {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            Screen {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        assert_eq!(crossing(&two, Edge::Left, (1920, 500)), None);
        assert_eq!(crossing(&two, Edge::Right, (1919, 500)), None);
        assert_eq!(crossing(&two, Edge::Left, (0, 0)), Some(0));
        assert_eq!(crossing(&two, Edge::Left, (0, 1079)), Some(10000));
        let p = crossing(&two, Edge::Left, (0, 540)).unwrap();
        let one = [Screen {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        }];
        assert_eq!(entry_point(&one, Edge::Right, p, 40), Some((2519, 720)));
        // L-shape: the bottom of the shorter screen is not the outer edge.
        let l = [
            Screen {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            Screen {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1440,
            },
        ];
        assert_eq!(crossing(&l, Edge::Bottom, (500, 1079)), None);
        assert!(crossing(&l, Edge::Bottom, (2000, 1439)).is_some());
        // Entry on the bottom edge lands on the screen that touches it.
        let (x, y) = entry_point(&l, Edge::Bottom, 0, 40).unwrap();
        assert!(x >= 1920 && y == 1399, "({x}, {y})");
    }
}
