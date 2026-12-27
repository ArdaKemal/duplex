//! The dialog behind a new pin, a new note and a changed one.

use super::*;
use gpui_component::{
    dialog::DialogId,
    input::{Textarea, TextareaState},
};

/// Something that is about to be pinned.
#[derive(Clone)]
pub enum Source {
    /// Not in the workspace yet.
    Draft(Draft),
    Item(PinItem),
}

#[derive(Clone)]
pub enum Subject {
    Note(Option<ProjectId>, String),
    New(Option<ProjectId>, Vec<Source>),
    Edit(Pin),
}

pub struct PinForm {
    id: DialogId,
    subject: Subject,
    note: Option<Entity<TextareaState>>,
    why: Entity<InputState>,
    error: Option<String>,
    saving: bool,
    _submit: Vec<Subscription>,
}

/// Puts what a draft holds into the store that pins are shared from.
fn import(db: &Chat, draft: &Draft) -> anyhow::Result<PinItem> {
    let name = draft.label();
    let (mut files, mut images) =
        files::prepare(&db.files, &db.files, std::slice::from_ref(draft))?;
    Ok(match (images.pop(), files.pop()) {
        (Some(image), _) => PinItem::Image { name, image },
        (None, Some(file)) => PinItem::File {
            name,
            size: file.size,
            hash: *file.hash.as_bytes(),
        },
        (None, None) => anyhow::bail!("{name} could not be read"),
    })
}

impl View {
    pub fn open_pin_form(
        &mut self,
        subject: Subject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pins.form.is_some() {
            return;
        }
        let (title, action, glyph) = match &subject {
            Subject::Note(..) => ("New note", "Pin", ICON_NOTE),
            Subject::New(..) => ("Pin to board", "Pin", ICON_PIN),
            Subject::Edit(pin) if matches!(pin.item, PinItem::Note(_)) => {
                ("Note", "Save", ICON_NOTE)
            }
            Subject::Edit(_) => ("Edit pin", "Save", ICON_PIN),
        };
        let text = match &subject {
            Subject::Note(_, text) => Some(text.clone()),
            Subject::Edit(Pin {
                item: PinItem::Note(text),
                ..
            }) => Some(text.clone()),
            _ => None,
        };
        let reason = match &subject {
            Subject::Edit(pin) => pin.why.clone(),
            _ => String::new(),
        };
        let note = text.map(|text| {
            cx.new(|cx| {
                let mut state = TextareaState::new(window, cx)
                    .placeholder("Write a note")
                    .auto_grow(4, 14);
                state.set_value(text, window, cx);
                state
            })
        });
        let why = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("Why? (optional)");
            state.set_value(reason, window, cx);
            state
        });
        let mut submit = vec![cx.subscribe_in(&why, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_pin(window, cx);
            }
        })];
        if let Some(note) = &note {
            submit.push(cx.subscribe_in(note, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { secondary: true, .. }) {
                    this.submit_pin(window, cx);
                }
            }));
        }
        // Shown as they will be on the board.
        let items: Vec<(Glyph, Rgba, SharedString)> = match &subject {
            Subject::New(_, sources) => sources
                .iter()
                .map(|source| match source {
                    Source::Draft(draft) => {
                        let name = draft.label();
                        let category = categorize_file(&name);
                        match draft {
                            Draft::Pasted(_) => (CAT_MEDIA, semantic::info(), name.into()),
                            Draft::Path(_) => (category.icon(), category.color(), name.into()),
                        }
                    }
                    Source::Item(item) => self.item_face(item),
                })
                .collect(),
            Subject::Edit(pin) if note.is_none() => {
                let face = self.pin_face(pin);
                vec![(face.glyph, face.color, face.title)]
            }
            _ => Vec::new(),
        };
        let focus = match &note {
            Some(note) => note.focus_handle(cx),
            None => why.focus_handle(cx),
        };
        let owner = cx.weak_entity();
        let (note_field, why_field) = (note.clone(), why.clone());
        let id = window.open_dialog(cx, move |dialog, _, cx| {
            let form = owner.upgrade().and_then(|v| {
                let form = v.read(cx).pins.form.as_ref()?;
                Some((form.saving, form.error.clone()))
            });
            let (saving, error) = form.unwrap_or_default();
            let (submit, close, cancel, confirm) =
                (owner.clone(), owner.clone(), owner.clone(), owner.clone());
            let more = items.len().saturating_sub(3);
            dialog_frame(dialog)
                .w(px(if note_field.is_some() { 480. } else { 416. }))
                .title(
                    line()
                        .type_style(Type::Workspace)
                        .child(symbol_tile(glyph, accent::base(), 32.))
                        .child(title),
                )
                .close_button(false)
                .keyboard(!saving)
                .overlay_closable(!saving)
                .on_ok(move |_, w, cx| {
                    let _ = confirm.update(cx, |v, cx| v.submit_pin(w, cx));
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = close.update(cx, |v, _| v.pins.form = None);
                })
                .children(items.iter().take(3).map(|(glyph, color, title)| {
                    line()
                        .mt_1()
                        .h(px(36.))
                        .px_3()
                        .rounded(radius::NAV)
                        .bg(wash::rest())
                        .type_style(Type::Body)
                        .text_color(text::primary())
                        .child(icon(glyph).color(*color))
                        .child(div().min_w_0().truncate().child(title.clone()))
                }))
                .when(more > 0, |d| {
                    d.child(
                        div()
                            .px_3()
                            .type_style(Type::Meta)
                            .text_color(text::muted())
                            .child(format!("+{more} more")),
                    )
                })
                .map(|d| match &note_field {
                    Some(note) => d.child(
                        Textarea::new(note)
                            .mt_2()
                            .rounded(radius::BUTTON)
                            .disabled(saving),
                    ),
                    None => d.child(
                        Input::new(&why_field)
                            .mt_2()
                            .rounded(radius::BUTTON)
                            .disabled(saving),
                    ),
                })
                .when_some(error, |d, e| {
                    d.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(semantic::error())
                            .child(e),
                    )
                })
                .footer(
                    line()
                        .justify_end()
                        .child(
                            button("cancel-pin", Paint::ghost())
                                .disabled(saving)
                                .on_click(move |_, w, cx| {
                                    let _ = cancel.update(cx, |v, _| v.pins.form = None);
                                    w.close_dialog(cx)
                                })
                                .child("Cancel"),
                        )
                        .child(
                            button("confirm-pin", Paint::primary())
                                .debug_selector(|| "confirm-pin".into())
                                .disabled(saving)
                                .on_click(move |_, w, cx| {
                                    let _ = submit.update(cx, |v, cx| v.submit_pin(w, cx));
                                })
                                .child(action),
                        ),
                )
        });
        window.focus(&focus, cx);
        self.pins.form = Some(PinForm {
            id,
            subject,
            note,
            why,
            error: None,
            saving: false,
            _submit: submit,
        });
    }

    fn item_face(&self, item: &PinItem) -> (Glyph, Rgba, SharedString) {
        match item {
            PinItem::Message(id) => {
                let message = self.messages.iter().find(|m| m.id.0 == *id);
                let title = message.map(|m| split(&m.body).0).filter(|t| !t.is_empty());
                let title = title.unwrap_or_else(|| "Image or file".to_owned());
                (ICON_CHAT, semantic::info(), title.into())
            }
            PinItem::Note(text) => (ICON_NOTE, text::secondary(), split(text).0.into()),
            PinItem::ProjectFile(name)
            | PinItem::File { name, .. }
            | PinItem::Image { name, .. } => {
                let category = categorize_file(name);
                let name = name.rsplit('/').next().unwrap_or(name).to_owned();
                (category.icon(), category.color(), name.into())
            }
        }
    }

    #[cfg(test)]
    pub fn pin_inputs(&self) -> Option<(Option<Entity<TextareaState>>, Entity<InputState>)> {
        let form = self.pins.form.as_ref()?;
        Some((form.note.clone(), form.why.clone()))
    }

    pub fn submit_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.pins.form.as_mut().filter(|form| !form.saving) else {
            return;
        };
        let note = form.note.as_ref().map(|note| note.read(cx).value().to_string());
        let why = form.why.read(cx).value().to_string();
        if note.as_ref().is_some_and(|note| note.trim().is_empty()) {
            form.error = Some("Write something first".into());
            cx.notify();
            return;
        }
        form.error = None;
        form.saving = true;
        let subject = form.subject.clone();
        let changes = self.changes.clone();
        self.with_db(
            window,
            cx,
            move |db| -> anyhow::Result<()> {
                match subject {
                    Subject::Note(scope, _) => {
                        db.create_pin(scope, PinItem::Note(note.unwrap_or_default()), "")?;
                    }
                    Subject::New(scope, sources) => {
                        // Nothing is pinned unless all of it can be, so trying again repeats none.
                        let items = sources
                            .into_iter()
                            .map(|source| match source {
                                Source::Draft(draft) => import(db, &draft),
                                Source::Item(item) => Ok(item),
                            })
                            .collect::<anyhow::Result<Vec<_>>>()?;
                        // Each goes in front, so the first one ends up first.
                        for item in items.into_iter().rev() {
                            db.create_pin(scope, item, &why)?;
                        }
                    }
                    Subject::Edit(pin) => {
                        db.edit_pin(pin.id, note.as_deref(), &why)?;
                    }
                }
                changes.wake();
                Ok(())
            },
            |this, saved, window, cx| {
                match saved {
                    Ok(()) => {
                        if let Some(form) = this.pins.form.take() {
                            window.close_dialog_by_id(form.id, cx);
                        }
                    }
                    Err(e) => match this.pins.form.as_mut() {
                        Some(form) => {
                            form.saving = false;
                            form.error = Some(e.to_string());
                        }
                        None => this.error = Some(e.to_string()),
                    },
                }
                this.run(Command::Refresh, window, cx);
            },
        );
        cx.notify();
    }
}
