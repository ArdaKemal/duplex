//! Geometry of the project graph: where nodes sit, how the camera frames them and how
//! connections are routed. Everything here is in graph units, which are logical pixels at
//! 100% zoom, with the origin at the top center of the root node.

pub const ROOT_HEIGHT: f32 = 72.;
pub const ROOT_MAX_WIDTH: f32 = 360.;
pub const NODE_WIDTH: f32 = 228.;
pub const NODE_HEIGHT: f32 = 112.;
pub const GAP: f32 = 24.;
/// Vertical spacing between stacked nodes in 1-column spine mode.
pub const VERTICAL_GAP: f32 = 16.;
/// Horizontal offset from the left spine to each node in 1-column mode.
pub const SPINE_INSET: f32 = 24.;
/// Between the root and the first row, and between rows. Connections run through the middle.
pub const DROP: f32 = 48.;
pub const CORNER: f32 = 8.;

pub const PIN_HEIGHT: f32 = 40.;
const PIN_GAP: f32 = 6.;
/// Between a project and the first pin below it.
const PIN_DROP: f32 = 10.;
/// Pins of a project are set in from its left edge, past the branch they hang on.
const PIN_INSET: f32 = 26.;
/// Where that branch leaves the project: below the middle of its icon.
const PIN_BRANCH: f32 = 14.;
/// Between the workspace and the first of its own pins.
const PIN_SHELF: f32 = 18.;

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

    /// Where the branch with the pins of this node starts.
    pub fn branch(self) -> (f32, f32) {
        (self.x + PIN_BRANCH, self.y + NODE_HEIGHT)
    }

    /// Height of the horizontal run feeding this node.
    pub fn bus(self) -> f32 {
        self.y - DROP / 2.
    }
}

/// Where a pin goes. All of them are [`PIN_HEIGHT`] tall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

impl Slot {
    /// The middle of the edge that its branch comes from.
    pub fn anchor(self, branch: f32) -> (f32, f32) {
        let x = if self.x < branch {
            self.x + self.width
        } else {
            self.x
        };
        (x, self.y + PIN_HEIGHT / 2.)
    }
}

/// What hangs on what: how many pins to show below the workspace and below each project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tree {
    pub pins: usize,
    pub projects: Vec<usize>,
}

impl Tree {
    /// The slot below the root also holds the "new project" node of an empty workspace.
    fn nodes(&self) -> &[usize] {
        if self.projects.is_empty() {
            &[0]
        } else {
            &self.projects
        }
    }
}

/// Height of `count` stacked pins.
fn stack(count: usize) -> f32 {
    (count as f32 * (PIN_HEIGHT + PIN_GAP) - PIN_GAP).max(0.)
}

/// Height of a project together with its pins.
fn node_height(pins: usize) -> f32 {
    if pins == 0 {
        NODE_HEIGHT
    } else {
        NODE_HEIGHT + PIN_DROP + stack(pins)
    }
}

/// An arrangement to choose from, before anything is placed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Plan {
    columns: usize,
    /// Everything hangs on one spine at the left.
    vertical: bool,
    width: f32,
    height: f32,
}

impl Plan {
    fn rows(tree: &Tree, columns: usize) -> Self {
        let nodes = tree.nodes();
        let across = columns as f32 * (NODE_WIDTH + GAP) - GAP;
        let shelf = if tree.pins == 0 {
            0.
        } else {
            2. * NODE_WIDTH + GAP
        };
        let rows: f32 = nodes
            .chunks(columns)
            .map(|row| DROP + node_height(row.iter().copied().max().unwrap_or(0)))
            .sum();
        Self {
            columns,
            vertical: false,
            width: across.max(ROOT_MAX_WIDTH).max(shelf),
            height: ROOT_HEIGHT + Self::shelf(tree) + rows,
        }
    }

    fn spine(tree: &Tree) -> Self {
        let nodes = tree.nodes();
        let stacked: f32 = nodes.iter().map(|pins| node_height(*pins)).sum();
        Self {
            columns: 1,
            vertical: true,
            width: SPINE_INSET + NODE_WIDTH,
            height: ROOT_HEIGHT
                + DROP
                + Self::spine_pins(tree)
                + stacked
                + (nodes.len() - 1) as f32 * VERTICAL_GAP,
        }
    }

    /// Height that the pins of the workspace add on both sides of the trunk.
    fn shelf(tree: &Tree) -> f32 {
        match tree.pins {
            0 => 0.,
            pins => PIN_SHELF + stack(pins.div_ceil(2)),
        }
    }

    /// The same when they hang on the spine, above the projects.
    fn spine_pins(tree: &Tree) -> f32 {
        match tree.pins {
            0 => 0.,
            pins => stack(pins) + VERTICAL_GAP,
        }
    }

    fn fit(&self, width: f32, height: f32) -> f32 {
        ((width - 2. * MARGIN) / self.width)
            .min((height - 2. * MARGIN) / self.height)
            .min(1.)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    plan: Plan,
    pub width: f32,
    pub height: f32,
    /// One for each project, or one for the first project to come.
    spots: Vec<Spot>,
}

impl Layout {
    /// Picks the arrangement that stays largest inside the available area. Wrapped multi-column
    /// rows use an even number of columns so the trunk passes through a middle gutter without
    /// touching a node. When horizontal space is tight, falls back to a 1-column vertical spine.
    pub fn choose(tree: &Tree, width: f32, height: f32) -> Self {
        Self::place(tree, Self::plan(tree, width, height))
    }

    fn plan(tree: &Tree, width: f32, height: f32) -> Plan {
        let count = tree.nodes().len();
        let mut best = Plan::rows(tree, count);
        let mut columns = (count - 1) & !1;
        while columns >= 2 {
            let next = Plan::rows(tree, columns);
            if next.fit(width, height) > best.fit(width, height) + 0.001 {
                best = next;
            }
            columns -= 2;
        }
        if count > 1 || tree.pins > 0 {
            let vertical = Plan::spine(tree);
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
                return Plan::rows(tree, columns);
            }
        }
        best
    }

    fn place(tree: &Tree, plan: Plan) -> Self {
        let nodes = tree.nodes();
        let mut spots = Vec::with_capacity(nodes.len());
        if plan.vertical {
            let mut y = ROOT_HEIGHT + DROP + Plan::spine_pins(tree);
            for pins in nodes {
                spots.push(Spot {
                    x: SPINE_INSET - plan.width / 2.,
                    y,
                });
                y += node_height(*pins) + VERTICAL_GAP;
            }
        } else {
            let mut y = ROOT_HEIGHT + Plan::shelf(tree) + DROP;
            for row in nodes.chunks(plan.columns) {
                let span = row.len() as f32 * (NODE_WIDTH + GAP) - GAP;
                spots.extend((0..row.len()).map(|column| Spot {
                    x: column as f32 * (NODE_WIDTH + GAP) - span / 2.,
                    y,
                }));
                y += node_height(row.iter().copied().max().unwrap_or(0)) + DROP;
            }
        }
        Self {
            plan,
            width: plan.width,
            height: plan.height,
            spots,
        }
    }

    fn fit(&self, width: f32, height: f32) -> f32 {
        self.plan.fit(width, height)
    }

    pub fn is_vertical(&self) -> bool {
        self.plan.vertical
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

    pub fn spot(&self, index: usize) -> Spot {
        self.spots[index]
    }

    pub fn spots(&self) -> &[Spot] {
        &self.spots
    }

    /// Pins of the workspace sit on both sides of the trunk, or on the spine.
    pub fn root_pin(&self, index: usize) -> Slot {
        let step = PIN_HEIGHT + PIN_GAP;
        if self.is_vertical() {
            return Slot {
                x: self.spine_x() + SPINE_INSET,
                y: ROOT_HEIGHT + DROP + index as f32 * step,
                width: NODE_WIDTH,
            };
        }
        Slot {
            x: if index % 2 == 0 {
                -GAP / 2. - NODE_WIDTH
            } else {
                GAP / 2.
            },
            y: ROOT_HEIGHT + PIN_SHELF + (index / 2) as f32 * step,
            width: NODE_WIDTH,
        }
    }

    pub fn project_pin(&self, project: usize, index: usize) -> Slot {
        let spot = self.spot(project);
        Slot {
            x: spot.x + PIN_INSET,
            y: spot.y + NODE_HEIGHT + PIN_DROP + index as f32 * (PIN_HEIGHT + PIN_GAP),
            width: NODE_WIDTH - PIN_INSET,
        }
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
        let raw = layout.fit(width, height);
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

/// Off a vertical line at `x` to a pin beside it, with a rounded corner.
pub fn route_pin(x: f32, to: (f32, f32), corner: f32) -> [Segment; 3] {
    let run = to.0 - x;
    let r = corner.min(run.abs());
    [
        Segment::Line(x, to.1 - r),
        Segment::Curve((x + run.signum() * r, to.1), (x, to.1)),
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

    fn choose(count: usize, width: f32, height: f32) -> Layout {
        let tree = Tree {
            pins: 0,
            projects: vec![0; count],
        };
        Layout::choose(&tree, width, height)
    }

    /// Projects and pins as boxes: left, top, right, bottom.
    fn boxes(layout: &Layout, tree: &Tree) -> Vec<[f32; 4]> {
        let pin = |s: Slot| [s.x, s.y, s.x + s.width, s.y + PIN_HEIGHT];
        let mut all: Vec<_> = (0..tree.pins).map(|i| pin(layout.root_pin(i))).collect();
        for (project, spot) in layout.spots().iter().enumerate() {
            all.push([spot.x, spot.y, spot.x + NODE_WIDTH, spot.y + NODE_HEIGHT]);
            let pins = tree.nodes()[project];
            all.extend((0..pins).map(|i| pin(layout.project_pin(project, i))));
        }
        all
    }

    #[test]
    fn pins_overlap_nothing_and_stay_inside_the_layout() {
        for count in 0..24 {
            for pins in 0..7 {
                let tree = Tree {
                    pins,
                    projects: (0..count).map(|i| (i * 7 + pins) % 4).collect(),
                };
                for (w, h) in [(290., 700.), (560., 300.), (1048., 500.), (1688., 460.)] {
                    let layout = Layout::choose(&tree, w, h);
                    let boxes = boxes(&layout, &tree);
                    let half = layout.width / 2. + 0.01;
                    for (i, a) in boxes.iter().enumerate() {
                        assert!(a[0] >= -half && a[2] <= half, "{tree:?} at {w}x{h}");
                        assert!(a[1] >= ROOT_HEIGHT && a[3] <= layout.height + 0.01);
                        for b in &boxes[i + 1..] {
                            let apart =
                                a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
                            assert!(apart, "{a:?} covers {b:?}, {tree:?} at {w}x{h}");
                        }
                    }
                    let last = boxes.iter().fold(ROOT_HEIGHT, |y, b| y.max(b[3]));
                    assert!((layout.height - last).abs() < 0.01, "{tree:?} at {w}x{h}");
                    // The trunk goes down the middle to the last row it feeds.
                    if !layout.is_vertical() {
                        let end = layout.spots().last().unwrap().bus();
                        let crossed = |b: &&[f32; 4]| b[0] < 0. && b[2] > 0. && b[1] < end;
                        assert_eq!(boxes.iter().find(crossed), None, "{tree:?} at {w}x{h}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_branch_reaches_the_near_edge_of_its_pin() {
        let tree = Tree {
            pins: 2,
            projects: vec![1],
        };
        let layout = Layout::choose(&tree, 1200., 700.);
        assert_eq!(layout.root_pin(0).anchor(0.).0, -GAP / 2.);
        assert_eq!(layout.root_pin(1).anchor(0.).0, GAP / 2.);
        let branch = layout.spot(0).branch();
        let to = layout.project_pin(0, 0).anchor(branch.0);
        assert!(to.0 > branch.0 && to.1 > branch.1);
        assert_eq!(route_pin(branch.0, to, CORNER)[2], Segment::Line(to.0, to.1));
    }

    #[test]
    fn nodes_never_overlap_and_stay_inside_the_layout() {
        for count in 1..60 {
            for (w, h) in [(560., 200.), (1048., 300.), (1688., 460.)] {
                let layout = choose(count, w, h);
                let spots = layout.spots();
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
                let layout = choose(count, w, h);
                let spots = layout.spots();
                for target in spots {
                    for other in spots {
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
        let four = choose(4, 1208., 280.);
        assert!(four.spots().iter().all(|s| s.y == four.spot(0).y));
        let many = choose(13, 1208., 380.);
        assert!(many.spot(12).y > many.spot(0).y);
        assert_eq!(choose(1, 1208., 280.).spot(0).center(), 0.);
    }

    #[test]
    fn graphs_too_large_to_fit_overflow_downward_only() {
        for count in [13, 40, 200] {
            let layout = choose(count, 628., 236.);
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
        let layout = choose(4, 1208., 280.);
        let camera = Camera::fitted(&layout, 1208., 280.);
        assert_eq!((camera.x, camera.zoom), (604., 1.));
        assert!(camera.y >= MARGIN && camera.y + layout.height <= 280. - MARGIN + 1.);
        let lost = camera.panned(9000., -9000.).clamped(&layout, 1208., 280.);
        assert!(lost.x - layout.width / 2. < 1208.);
        assert!(lost.y + layout.height > 0.);
    }

    #[test]
    fn narrow_vertical_pane_uses_single_column_spine_at_readable_scale() {
        let layout = choose(4, 320., 700.);
        assert!(layout.is_vertical());
        let camera = Camera::fitted(&layout, 320., 700.);
        assert!(camera.zoom >= DETAIL_ZOOM, "zoom was {}", camera.zoom);
        let spots = layout.spots();
        for i in 1..spots.len() {
            assert_eq!(spots[i].x, spots[0].x);
            assert!(spots[i].y >= spots[i - 1].y + NODE_HEIGHT + VERTICAL_GAP - 0.01);
        }
        assert!(layout.spine_x() < spots[0].x);
    }

    #[test]
    fn compact_spine_fits_all_projects_when_details_would_overflow() {
        let layout = choose(5, 288., 532.);
        let camera = Camera::fitted(&layout, 288., 532.);
        assert!(layout.is_vertical());
        assert!(camera.zoom >= MIN_ZOOM && camera.zoom < DETAIL_ZOOM);
        assert!(camera.y + layout.height * camera.zoom <= 532.);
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
