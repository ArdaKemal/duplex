use super::*;
use duplex_sync::Anchors;
use gpui_component::input::{RangeDecoration, RangeDecorationStyle};
use std::time::Instant;

const EDIT_TINT: Duration = Duration::from_millis(1800);

pub(super) struct PeerCursor {
    /// The author's account, which their color comes from.
    pub identity: PeerId,
    pub session: u64,
    pub revision: u64,
    pub selection: Option<Anchors>,
    highlight: Option<(Anchors, Instant)>,
}

impl PeerCursor {
    pub fn new(identity: PeerId) -> Self {
        Self { identity, session: 0, revision: 0, selection: None, highlight: None }
    }

    pub fn mark(&mut self, document: &LiveDocument, mut range: Selection) {
        // A run of typing reads as one brief highlight, even with another
        // participant inserting before it.
        if let Some((old, until)) = &self.highlight
            && *until > Instant::now()
            && let Some(previous) = document.resolve(old)
            && previous.head == range.anchor
        {
            range.anchor = previous.anchor;
        }
        self.highlight = document.anchors(range).map(|a| (a, Instant::now() + EDIT_TINT));
    }
}

impl OpenEditor {
    pub(super) fn decorate(&self, cx: &mut Context<View>) {
        let mut marks = Vec::new();
        for cursor in self.cursors.values() {
            let color = identity_color(cursor.identity);
            let mut mark = |anchors: &Anchors, alpha: f32| {
                if let Some(Selection { anchor, head }) = self.document.resolve(anchors) && anchor != head {
                    marks.push(RangeDecoration::new(anchor.min(head)..anchor.max(head))
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(fade(color, alpha).into()));
                }
            };
            if let Some((highlight, until)) = &cursor.highlight && *until > Instant::now() {
                mark(highlight, 0.16);
            }
            if let Some(selection) = &cursor.selection {
                mark(selection, 0.29);
            }
        }
        self.decorations.set(marks, cx);
    }

    pub(super) fn expire_highlights(&mut self, cx: &mut Context<View>) {
        if self.clear_highlights.is_some() { return; }
        self.clear_highlights = Some(cx.spawn(async move |weak, cx| {
            let mut delay = EDIT_TINT;
            loop {
                cx.background_executor().timer(delay).await;
                let Ok(Some(next)) = weak.update(cx, |view, cx| {
                    let ed = view.editor.as_mut()?;
                    let now = Instant::now();
                    for cursor in ed.cursors.values_mut() {
                        if cursor.highlight.as_ref().is_some_and(|(_, until)| *until <= now) {
                            cursor.highlight = None;
                        }
                    }
                    ed.decorate(cx);
                    let next = ed.cursors.values().filter_map(|c| c.highlight.as_ref().map(|h| h.1)).min();
                    if next.is_none() { ed.clear_highlights = None; }
                    cx.notify();
                    next.map(|t| t.saturating_duration_since(now))
                }) else { break };
                delay = next;
            }
        }));
    }
}

impl View {
    pub(super) fn peer_overlay(&self, ed: &OpenEditor, _: &Context<Self>) -> impl IntoElement + use<> {
        let state = ed.state.clone();
        let cursors = ed.cursors.iter().filter_map(|(&peer, cursor)| {
            let selection = ed.document.resolve(cursor.selection.as_ref()?)?;
            let name: String = self.member_display_name(peer).chars()
                .filter(|c| !c.is_control()).take(28).collect();
            Some((selection.head, identity_color(cursor.identity), SharedString::from(name)))
        }).collect::<Vec<_>>();
        // Layout belongs to GPUI. Resolve byte offsets after the editor has
        // prepainted this frame so scrolling, folding and soft wraps all agree.
        canvas(|_, _, _| (), move |bounds, _, window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let mut labels: Vec<Bounds<Pixels>> = Vec::new();
                for (at, color, name) in cursors {
                    let input = state.read(cx);
                    if at > input.text().len() || !input.text().is_char_boundary(at) { continue; }
                    let Some(caret) = input.range_to_bounds(&(at..at)) else { continue };
                    if !bounds.contains(&caret.origin) { continue; }
                    window.paint_quad(fill(Bounds::new(caret.origin, size(px(2.), caret.size.height)), color));
                    let run = TextRun {
                        len: name.len(), font: window.text_style().font(), color: surface::app().into(),
                        background_color: None, underline: None, strikethrough: None,
                    };
                    let line = window.text_system().shape_line(name, px(11.), &[run], None);
                    let width = line.width + px(10.);
                    let x = caret.origin.x.min(bounds.right() - width).max(bounds.left());
                    let y = if caret.origin.y - px(17.) >= bounds.top() {
                        caret.origin.y - px(17.)
                    } else { caret.bottom() };
                    let mut label = Bounds::new(point(x, y), size(width, px(17.)));
                    for previous in &labels {
                        if label.intersects(previous) {
                            label.origin.x = previous.right() + px(2.);
                        }
                    }
                    if label.right() > bounds.right() { continue; }
                    window.paint_quad(fill(label, color).corner_radii(px(3.)));
                    let _ = line.paint(label.origin + point(px(5.), px(0.)), label.size.height,
                                       TextAlign::Left, None, window, cx);
                    labels.push(label);
                }
            });
        }).absolute().inset_0()
    }
}
