//! Vertical pane architecture: Sidebar | L0 (Node View) | L1 (Project) | L2 (Detail).
//!
//! Pure layout geometry and resize state live here so they stay independently testable.

use gpui::{Pixels, Point};
use std::{cell::Cell, rc::Rc};

/// Outer padding around the floating pane sheets on the recessed tray.
pub const TRAY_INSET: f32 = 6.;
/// Gutter between adjacent floating pane sheets (doubles as the resize grip).
pub const PANE_GAP: f32 = 6.;

const L0_MIN: f32 = 260.;
const L0_MAX_THREE: f32 = 440.;
const L0_MAX_TWO: f32 = 560.;
const L1_MIN: f32 = 280.;
const L1_MAX: f32 = 460.;
const L2_MIN: f32 = 340.;

/// Main-area width (excluding sidebar) at which all three panes fit without maximizing.
pub const THREE_PANE_MIN: f32 = 1080.;
/// Main-area width at which two panes fit comfortably side-by-side.
pub const TWO_PANE_MIN: f32 = 620.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    L0,
    L1,
    L2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    File,
    Chat,
    AgentChat,
}

/// Resolved visibility and pixel widths of the three content layers for the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneLayout {
    pub l0: Option<f32>,
    pub l1: Option<f32>,
    pub l2: Option<f32>,
}

impl PaneLayout {
    pub fn resolve(
        main_width: f32,
        maximized: bool,
        l1_open: bool,
        l2_open: bool,
        active: Pane,
        l0_user: Option<f32>,
        l1_user: Option<f32>,
    ) -> Self {
        let w = main_width.max(1.);
        match (l1_open, l2_open) {
            (false, false) => Self {
                l0: Some(w),
                l1: None,
                l2: None,
            },
            (true, false) => {
                if w >= TWO_PANE_MIN {
                    let max_l0 = (w - L1_MIN).max(L0_MIN);
                    let default_l0 = (w * 0.44).clamp(L0_MIN, L0_MAX_TWO.min(max_l0));
                    let l0 = l0_user
                        .map(|v| v.clamp(L0_MIN, max_l0))
                        .unwrap_or(default_l0)
                        .round();
                    Self {
                        l0: Some(l0),
                        l1: Some((w - l0).max(1.)),
                        l2: None,
                    }
                } else if active == Pane::L0 {
                    Self {
                        l0: Some(w),
                        l1: None,
                        l2: None,
                    }
                } else {
                    Self {
                        l0: None,
                        l1: Some(w),
                        l2: None,
                    }
                }
            }
            (false, true) => {
                if w >= TWO_PANE_MIN {
                    let max_l0 = (w - L2_MIN).max(L0_MIN);
                    let default_l0 = (w * 0.40).clamp(L0_MIN, L0_MAX_TWO.min(max_l0));
                    let l0 = l0_user
                        .map(|v| v.clamp(L0_MIN, max_l0))
                        .unwrap_or(default_l0)
                        .round();
                    Self {
                        l0: Some(l0),
                        l1: None,
                        l2: Some((w - l0).max(1.)),
                    }
                } else if active == Pane::L0 {
                    Self {
                        l0: Some(w),
                        l1: None,
                        l2: None,
                    }
                } else {
                    Self {
                        l0: None,
                        l1: None,
                        l2: Some(w),
                    }
                }
            }
            (true, true) => {
                if maximized || w >= THREE_PANE_MIN {
                    let l0_min = L0_MIN.min(w * 0.28);
                    let l1_min = L1_MIN.min(w * 0.30);
                    let l2_min = L2_MIN.min(w * 0.36);

                    let max_l0 = (w - l1_min - l2_min).max(l0_min);
                    let default_l0 = (w * 0.28).clamp(l0_min, L0_MAX_THREE.min(max_l0));
                    let l0 = l0_user
                        .map(|v| v.clamp(l0_min, max_l0))
                        .unwrap_or(default_l0)
                        .round();

                    let max_l1 = (w - l0 - l2_min).max(l1_min);
                    let default_l1 = (w * 0.30).clamp(l1_min, L1_MAX.min(max_l1));
                    let l1 = l1_user
                        .map(|v| v.clamp(l1_min, max_l1))
                        .unwrap_or(default_l1)
                        .round();

                    Self {
                        l0: Some(l0),
                        l1: Some(l1),
                        l2: Some((w - l0 - l1).max(1.)),
                    }
                } else if w >= TWO_PANE_MIN {
                    if active == Pane::L0 {
                        let max_l0 = (w - L1_MIN).max(L0_MIN);
                        let default_l0 = (w * 0.44).clamp(L0_MIN, L0_MAX_TWO.min(max_l0));
                        let l0 = l0_user
                            .map(|v| v.clamp(L0_MIN, max_l0))
                            .unwrap_or(default_l0)
                            .round();
                        Self {
                            l0: Some(l0),
                            l1: Some((w - l0).max(1.)),
                            l2: None,
                        }
                    } else {
                        let max_l1 = (w - L2_MIN).max(L1_MIN);
                        let default_l1 = (w * 0.38).clamp(L1_MIN, L1_MAX.min(max_l1));
                        let l1 = l1_user
                            .map(|v| v.clamp(L1_MIN, max_l1))
                            .unwrap_or(default_l1)
                            .round();
                        Self {
                            l0: None,
                            l1: Some(l1),
                            l2: Some((w - l1).max(1.)),
                        }
                    }
                } else {
                    match active {
                        Pane::L0 => Self {
                            l0: Some(w),
                            l1: None,
                            l2: None,
                        },
                        Pane::L1 => Self {
                            l0: None,
                            l1: Some(w),
                            l2: None,
                        },
                        Pane::L2 => Self {
                            l0: None,
                            l1: None,
                            l2: Some(w),
                        },
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub fn visible_count(self) -> usize {
        self.l0.is_some() as usize + self.l1.is_some() as usize + self.l2.is_some() as usize
    }
}

#[derive(Default)]
pub struct PaneState {
    pub active: Pane,
    pub detail: Option<Detail>,
    pub l0_width: Option<f32>,
    pub l1_width: Option<f32>,
    pub layout: PaneLayout,
    pub main_origin: Rc<Cell<Point<Pixels>>>,
}

impl PaneState {
    pub fn prepare(&mut self, main_width: f32, maximized: bool, l1_open: bool) {
        self.layout = PaneLayout::resolve(
            main_width,
            maximized,
            l1_open,
            self.detail.is_some(),
            self.active,
            self.l0_width,
            self.l1_width,
        );
    }

    pub fn resize_l0(&mut self, position: Point<Pixels>) {
        let local_x = f32::from(position.x - self.main_origin.get().x);
        self.l0_width = Some(local_x.max(L0_MIN));
    }

    pub fn resize_l1(&mut self, position: Point<Pixels>) {
        let local_x = f32::from(position.x - self.main_origin.get().x);
        let l0 = self.layout.l0.map(|w| w + PANE_GAP).unwrap_or(0.);
        self.l1_width = Some((local_x - l0).max(L1_MIN));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximized_shows_all_three_panes_when_l2_is_open() {
        for width in [960., 1134., 1688.] {
            let layout = PaneLayout::resolve(width, true, true, true, Pane::L2, None, None);
            assert_eq!(layout.visible_count(), 3, "width {width}");
            let sum = layout.l0.unwrap() + layout.l1.unwrap() + layout.l2.unwrap();
            assert!((sum - width).abs() < 1.5, "sum {sum} != {width}");
        }
    }

    #[test]
    fn unmaximized_medium_window_shows_two_panes_when_l2_is_open() {
        let layout = PaneLayout::resolve(920., false, true, true, Pane::L2, None, None);
        assert_eq!(layout.visible_count(), 2);
        assert!(layout.l0.is_none());
        assert!(layout.l1.is_some());
        assert!(layout.l2.is_some());

        // Focusing L0 shifts the pair to L0 | L1.
        let layout_l0 = PaneLayout::resolve(920., false, true, true, Pane::L0, None, None);
        assert_eq!(layout_l0.visible_count(), 2);
        assert!(layout_l0.l0.is_some());
        assert!(layout_l0.l1.is_some());
        assert!(layout_l0.l2.is_none());
    }

    #[test]
    fn l0_fills_workspace_when_no_project_or_detail_is_open() {
        let layout = PaneLayout::resolve(1200., false, false, false, Pane::L0, None, None);
        assert_eq!(layout.l0, Some(1200.));
        assert!(layout.l1.is_none());
        assert!(layout.l2.is_none());
    }

    #[test]
    fn l0_and_l1_sit_side_by_side_when_project_selected() {
        let layout = PaneLayout::resolve(1000., false, true, false, Pane::L1, None, None);
        assert_eq!(layout.visible_count(), 2);
        assert!(layout.l0.is_some());
        assert!(layout.l1.is_some());
        assert!(layout.l2.is_none());
    }
}
