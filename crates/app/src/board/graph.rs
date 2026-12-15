//! Geometry of the project graph: where nodes sit, how the camera frames them and how
//! connections are routed. Everything here is in graph units, which are logical pixels at
//! 100% zoom, with the origin at the top center of the root node.

pub const ROOT_HEIGHT: f32 = 64.;
pub const ROOT_MAX_WIDTH: f32 = 360.;
pub const NODE_WIDTH: f32 = 216.;
pub const NODE_HEIGHT: f32 = 108.;
pub const GAP: f32 = 24.;
/// Vertical spacing between stacked nodes in 1-column spine mode.
pub const VERTICAL_GAP: f32 = 16.;
/// Horizontal offset from the left spine to each node in 1-column mode.
pub const SPINE_INSET: f32 = 24.;
/// Between the root and the first row, and between rows. Connections run through the middle.
pub const DROP: f32 = 44.;
pub const CORNER: f32 = 8.;

/// Names are unreadable below this, so fitting stops here too and larger graphs are panned.
pub const MIN_ZOOM: f32 = 0.5;
pub const MAX_ZOOM: f32 = 1.6;
/// Nodes drop to an icon and a name below this zoom.
pub const DETAIL_ZOOM: f32 = 0.68;
const MARGIN: f32 = 24.;
/// How much of the graph always stays within reach while panning.
const KEEP_VISIBLE: f32 = 96.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// Left edge.
    pub x: f32,
    pub y: f32,
}

impl Spot {
    pub fn center(self) -> f32 {
        self.x + NODE_WIDTH / 2.
    }

    /// Height of the horizontal run feeding this node.
    pub fn bus(self) -> f32 {
        self.y - DROP / 2.
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    count: usize,
    columns: usize,
    pub width: f32,
    pub height: f32,
}

impl Layout {
    /// Picks the arrangement that stays largest inside the available area. Wrapped multi-column
    /// rows use an even number of columns so the trunk passes through a middle gutter without
    /// touching a node. When horizontal space is tight, falls back to a 1-column vertical spine.
    pub fn choose(count: usize, width: f32, height: f32) -> Self {
        let mut best = Self::new(count, count.max(1));
        let mut columns = count.saturating_sub(1) & !1;
        while columns >= 2 {
            let next = Self::new(count, columns);
            if next.fit(width, height) > best.fit(width, height) + 0.001 {
                best = next;
            }
            columns -= 2;
        }
        if count > 1 {
            let vertical = Self::new(count, 1);
            let two_col_width = 2. * NODE_WIDTH + GAP + 2. * MARGIN;
            let narrow_for_two = width < two_col_width * 0.92 && height >= width;
            if narrow_for_two
                || vertical.fit(width, height) > best.fit(width, height) + 0.001
                || ((width - 2. * MARGIN) / (2. * NODE_WIDTH + GAP) < DETAIL_ZOOM)
            {
                return vertical;
            }
        }
        if best.fit(width, height) < MIN_ZOOM && best.columns > 2 {
            // Nothing fits whole. Fill the width, so there is only one direction to pan in.
            let slots = (width - 2. * MARGIN) / MIN_ZOOM / (NODE_WIDTH + GAP);
            let columns = (slots as usize & !1).max(2);
            if columns < count {
                return Self::new(count, columns);
            }
        }
        best
    }

    pub fn is_vertical(&self) -> bool {
        self.columns == 1 && self.count > 1
    }

    pub fn root_max_width(&self) -> f32 {
        if self.is_vertical() {
            SPINE_INSET + NODE_WIDTH
        } else {
            ROOT_MAX_WIDTH
        }
    }

    /// X coordinate of the left vertical trunk in 1-column spine mode.
    pub fn spine_x(&self) -> f32 {
        -(SPINE_INSET + NODE_WIDTH) / 2.
    }

    fn new(count: usize, columns: usize) -> Self {
        if columns == 1 && count > 1 {
            let width = SPINE_INSET + NODE_WIDTH;
            let height = ROOT_HEIGHT
                + DROP
                + count as f32 * NODE_HEIGHT
                + count.saturating_sub(1) as f32 * VERTICAL_GAP;
            return Self {
                count,
                columns: 1,
                width,
                height,
            };
        }
        // The slot below the root also holds the "new project" node of an empty workspace.
        let rows = count.max(1).div_ceil(columns);
        let across = columns as f32 * (NODE_WIDTH + GAP) - GAP;
        Self {
            count,
            columns,
            width: across.max(ROOT_MAX_WIDTH),
            height: ROOT_HEIGHT + rows as f32 * (DROP + NODE_HEIGHT),
        }
    }

    pub fn spot(&self, index: usize) -> Spot {
        if self.is_vertical() {
            return Spot {
                x: self.spine_x() + SPINE_INSET,
                y: ROOT_HEIGHT + DROP + index as f32 * (NODE_HEIGHT + VERTICAL_GAP),
            };
        }
        let row = index / self.columns;
        let in_row = (self.count.max(1) - row * self.columns).min(self.columns);
        let span = in_row as f32 * (NODE_WIDTH + GAP) - GAP;
        Spot {
            x: (index % self.columns) as f32 * (NODE_WIDTH + GAP) - span / 2.,
            y: ROOT_HEIGHT + DROP + row as f32 * (DROP + NODE_HEIGHT),
        }
    }

    fn fit(&self, width: f32, height: f32) -> f32 {
        ((width - 2. * MARGIN) / self.width)
            .min((height - 2. * MARGIN) / self.height)
            .min(1.)
    }

    fn fit_width(&self, width: f32) -> f32 {
        ((width - 2. * MARGIN) / self.width).min(1.)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Canvas position of the graph origin.
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Camera {
    pub fn fitted(layout: &Layout, width: f32, height: f32) -> Self {
        let raw = if layout.is_vertical() {
            let full = layout.fit(width, height);
            if full < DETAIL_ZOOM {
                // Keep vertical cards readable and let the user pan/scroll downward.
                layout.fit_width(width)
            } else {
                full
            }
        } else {
            layout.fit(width, height)
        };
        // Whole percentages keep glyph sizes, and so the glyph atlas, bounded.
        let zoom = (raw.clamp(MIN_ZOOM, 1.) * 100.).floor() / 100.;
        Self::at(layout, width, height, zoom)
    }

    /// Centers the graph at `zoom`, or pins its top when it is taller than the canvas.
    pub fn at(layout: &Layout, width: f32, height: f32, zoom: f32) -> Self {
        let slack = height - layout.height * zoom;
        Self {
            x: (width / 2.).round(),
            y: (slack / 2.).max(MARGIN).round(),
            zoom,
        }
    }

    /// Zooms while keeping the graph point under `(x, y)` where it is.
    pub fn zoomed(self, x: f32, y: f32, factor: f32) -> Self {
        let zoom = ((self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM) * 100.).round() / 100.;
        let ratio = zoom / self.zoom;
        Self {
            x: x - (x - self.x) * ratio,
            y: y - (y - self.y) * ratio,
            zoom,
        }
    }

    pub fn panned(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    pub fn clamped(self, layout: &Layout, width: f32, height: f32) -> Self {
        let half = layout.width * self.zoom / 2.;
        let tall = layout.height * self.zoom;
        let keep = KEEP_VISIBLE.min(width / 2.).min(height / 2.);
        Self {
            x: self.x.clamp(keep - half, width - keep + half),
            y: self.y.clamp(keep - tall, height - keep),
            zoom: self.zoom,
        }
    }
}

/// One segment of a routed connection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line(f32, f32),
    /// End point, then the corner it rounds.
    Curve((f32, f32), (f32, f32)),
}

/// Down from `from`, across at `bus`, then down into `to`, with rounded corners.
pub fn route(from: (f32, f32), bus: f32, to: (f32, f32), corner: f32) -> [Segment; 5] {
    let across = to.0 - from.0;
    let r = corner
        .min(across.abs() / 2.)
        .min(bus - from.1)
        .min(to.1 - bus)
        .max(0.);
    let side = across.signum() * r;
    [
        Segment::Line(from.0, bus - r),
        Segment::Curve((from.0 + side, bus), (from.0, bus)),
        Segment::Line(to.0 - side, bus),
        Segment::Curve((to.0, bus + r), (to.0, bus)),
        Segment::Line(to.0, to.1),
    ]
}

/// Down from `from`, left to `spine`, down to `to.1`, then right into `to`, with rounded corners.
pub fn route_vertical(
    from: (f32, f32),
    bus: f32,
    spine: f32,
    to: (f32, f32),
    corner: f32,
) -> [Segment; 7] {
    let left_run = (from.0 - spine).max(0.);
    let right_run = (to.0 - spine).max(0.);
    let r1 = corner
        .min(left_run / 2.)
        .min((bus - from.1).max(0.))
        .max(0.);
    let r2 = corner
        .min(left_run / 2.)
        .min(((to.1 - bus) / 2.).max(0.))
        .max(0.);
    let r3 = corner
        .min(right_run)
        .min(((to.1 - bus) / 2.).max(0.))
        .max(0.);
    [
        Segment::Line(from.0, bus - r1),
        Segment::Curve((from.0 - r1, bus), (from.0, bus)),
        Segment::Line(spine + r2, bus),
        Segment::Curve((spine, bus + r2), (spine, bus)),
        Segment::Line(spine, to.1 - r3),
        Segment::Curve((spine + r3, to.1), (spine, to.1)),
        Segment::Line(to.0, to.1),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spots(layout: &Layout) -> Vec<Spot> {
        (0..layout.count).map(|i| layout.spot(i)).collect()
    }

    #[test]
    fn nodes_never_overlap_and_stay_inside_the_layout() {
        for count in 1..60 {
            for (w, h) in [(560., 200.), (1048., 300.), (1688., 460.)] {
                let layout = Layout::choose(count, w, h);
                let spots = spots(&layout);
                for (i, a) in spots.iter().enumerate() {
                    assert!(a.x >= -layout.width / 2. - 0.01);
                    assert!(a.x + NODE_WIDTH <= layout.width / 2. + 0.01);
                    assert!(a.y + NODE_HEIGHT <= layout.height + 0.01);
                    for b in &spots[i + 1..] {
                        assert!((a.x - b.x).abs() >= NODE_WIDTH + GAP - 0.01 || a.y != b.y);
                    }
                }
            }
        }
    }

    #[test]
    fn connections_never_cross_node_content() {
        for count in 1..60 {
            for (w, h) in [(560., 200.), (1048., 300.), (1688., 460.)] {
                let layout = Layout::choose(count, w, h);
                let spots = spots(&layout);
                for target in &spots {
                    for other in &spots {
                        // The trunk at x = 0 passes every row above the target's bus.
                        if other.y < target.bus() {
                            assert!(
                                other.x >= GAP / 2. - 0.01
                                    || other.x + NODE_WIDTH <= -GAP / 2. + 0.01,
                                "{count} projects: trunk crosses a node"
                            );
                        }
                        // The horizontal run lies in the gap between rows.
                        let inside = other.y < target.bus() && target.bus() < other.y + NODE_HEIGHT;
                        assert!(!inside);
                    }
                }
            }
        }
    }

    #[test]
    fn few_projects_share_one_row_and_many_wrap() {
        let four = Layout::choose(4, 1208., 280.);
        assert!(spots(&four).iter().all(|s| s.y == four.spot(0).y));
        let many = Layout::choose(13, 1208., 380.);
        assert!(many.spot(12).y > many.spot(0).y);
        assert_eq!(Layout::choose(1, 1208., 280.).spot(0).center(), 0.);
    }

    #[test]
    fn graphs_too_large_to_fit_overflow_downward_only() {
        for count in [13, 40, 200] {
            let layout = Layout::choose(count, 628., 236.);
            assert!(layout.width * MIN_ZOOM <= 628., "{count} projects");
            let camera = Camera::fitted(&layout, 628., 236.);
            assert_eq!((camera.zoom, camera.y), (MIN_ZOOM, MARGIN));
        }
    }

    #[test]
    fn zoom_holds_the_point_under_the_cursor() {
        let camera = Camera {
            x: 600.,
            y: 40.,
            zoom: 1.,
        };
        let next = camera.zoomed(250., 180., 1.25);
        let graph = |c: Camera| ((250. - c.x) / c.zoom, (180. - c.y) / c.zoom);
        assert!((graph(camera).0 - graph(next).0).abs() < 0.01);
        assert!((graph(camera).1 - graph(next).1).abs() < 0.01);
        assert_eq!(camera.zoomed(0., 0., 100.).zoom, MAX_ZOOM);
        assert_eq!(camera.zoomed(0., 0., 0.001).zoom, MIN_ZOOM);
    }

    #[test]
    fn fitting_centers_and_panning_keeps_the_graph_reachable() {
        let layout = Layout::choose(4, 1208., 280.);
        let camera = Camera::fitted(&layout, 1208., 280.);
        assert_eq!((camera.x, camera.zoom), (604., 1.));
        assert!(camera.y >= MARGIN && camera.y + layout.height <= 280. - MARGIN + 1.);
        let lost = camera.panned(9000., -9000.).clamped(&layout, 1208., 280.);
        assert!(lost.x - layout.width / 2. < 1208.);
        assert!(lost.y + layout.height > 0.);
    }

    #[test]
    fn narrow_vertical_pane_uses_single_column_spine_at_readable_scale() {
        let layout = Layout::choose(4, 320., 700.);
        assert!(layout.is_vertical());
        let camera = Camera::fitted(&layout, 320., 700.);
        assert!(camera.zoom >= DETAIL_ZOOM, "zoom was {}", camera.zoom);
        let spots = spots(&layout);
        for i in 1..spots.len() {
            assert_eq!(spots[i].x, spots[0].x);
            assert!(spots[i].y >= spots[i - 1].y + NODE_HEIGHT + VERTICAL_GAP - 0.01);
        }
        assert!(layout.spine_x() < spots[0].x);
    }

    #[test]
    fn routes_end_at_the_anchor_and_straight_drops_have_no_corners() {
        let side = route((0., 64.), 86., (228., 108.), CORNER);
        assert_eq!(side[4], Segment::Line(228., 108.));
        assert_eq!(side[1], Segment::Curve((8., 86.), (0., 86.)));
        let down = route((0., 64.), 86., (0., 108.), CORNER);
        assert_eq!(down[0], Segment::Line(0., 86.));
        assert_eq!(down[3], Segment::Curve((0., 86.), (0., 86.)));
    }
}
