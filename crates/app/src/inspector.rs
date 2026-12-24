use super::*;
use crate::{board::categorize_file, design::*};
use duplex_files::Hash;
use gpui_component::{scroll::ScrollbarAxis, text::TextView};
use std::path::Path;

pub(crate) const MAX_PREVIEW_BYTES: u64 = 4 * 1024 * 1024;
const MAX_TABLE_ROWS: usize = 500;
const MAX_JSON_ITEMS: usize = 500;
/// Narrowest a table column ever gets; a wider table scrolls sideways
/// instead of squeezing its columns (and clipping their contents) away.
const COLUMN_MIN_WIDTH: f32 = 88.;

pub fn is_structured(name: &str) -> bool {
    extension(name).is_some()
}

fn extension(name: &str) -> Option<&'static str> {
    let ext = Path::new(name).extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("csv") {
        Some("CSV")
    } else if ext.eq_ignore_ascii_case("tsv") {
        Some("TSV")
    } else if ext.eq_ignore_ascii_case("json") {
        Some("JSON")
    } else if ext.eq_ignore_ascii_case("jsonl") || ext.eq_ignore_ascii_case("ndjson") {
        Some("JSONL")
    } else if is_markdown(name) {
        Some("Markdown")
    } else {
        None
    }
}

pub fn is_markdown(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// Whether a link inside rendered markdown may leave the app. The text comes
/// from other people and agents, so only ordinary web and mail links do.
fn is_safe_link(url: &str) -> bool {
    !url.bytes().any(|b| b.is_ascii_control() || b == b' ')
        && url.split_once(':').is_some_and(|(scheme, _)| {
            ["http", "https", "mailto"]
                .iter()
                .any(|safe| scheme.eq_ignore_ascii_case(safe))
        })
}

pub struct Table {
    cols: usize,
    data: String,
    cells: Vec<std::ops::Range<usize>>,
}

impl Table {
    pub fn row_count(&self) -> usize {
        if self.cols == 0 {
            0
        } else {
            (self.cells.len() / self.cols).saturating_sub(1)
        }
    }

    pub fn header(&self, col: usize) -> &str {
        self.cells
            .get(col)
            .map(|r| &self.data[r.clone()])
            .unwrap_or("")
    }

    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.cells
            .get((row + 1) * self.cols + col)
            .map(|r| &self.data[r.clone()])
            .unwrap_or("")
    }
}

pub enum Data {
    Table(Table),
    Json(serde_json::Value),
    Markdown(SharedString),
}

pub enum State {
    Loading { _job: Task<()> },
    Ready(Data),
    Error(String),
}

pub struct Inspector {
    pub name: String,
    pub format: &'static str,
    pub state: State,
    /// Both-axis scroll state for the panel body, so its scrollbars (and the
    /// sideways range of a wide table) come from one tracked handle.
    pub scroll: ScrollHandle,
    /// Own-entity scrollbar so scroll/fade ticks do not rebuild the whole view.
    pub scrollbar: Entity<crate::chat::ScrollbarView>,
}

fn parse_delimited(input: &str, delim: u8) -> Data {
    let mut data = String::with_capacity(input.len());
    let mut cells: Vec<std::ops::Range<usize>> = Vec::new();
    let mut cols: Option<usize> = None;
    let mut row_start = 0usize;
    let mut row_has_content = false;
    let mut field_start = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut in_quotes = false;

    let finish_row = |cols: &mut Option<usize>,
                      cells: &mut Vec<std::ops::Range<usize>>,
                      data: &mut String,
                      row_start: &mut usize,
                      row_has_content: &mut bool| {
        if !*row_has_content {
            cells.truncate(*row_start);
            return;
        }
        let width = cells.len() - *row_start;
        let target = *cols.get_or_insert(width);
        if width < target {
            let empty = data.len()..data.len();
            cells.resize(*row_start + target, empty);
        } else if width > target {
            cells.truncate(*row_start + target);
        }
        *row_start = cells.len();
        *row_has_content = false;
    };

    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    data.push('"');
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                let ch = input[i..].chars().next().unwrap();
                data.push(ch);
                i += ch.len_utf8();
            }
        } else if b == b'"' && data.len() == field_start {
            in_quotes = true;
            i += 1;
        } else if b == delim {
            if data.len() > field_start {
                row_has_content = true;
            }
            cells.push(field_start..data.len());
            field_start = data.len();
            i += 1;
        } else if b == b'\r' || b == b'\n' {
            if data.len() > field_start {
                row_has_content = true;
            }
            cells.push(field_start..data.len());
            field_start = data.len();
            finish_row(
                &mut cols,
                &mut cells,
                &mut data,
                &mut row_start,
                &mut row_has_content,
            );
            if b == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            let ch = input[i..].chars().next().unwrap();
            data.push(ch);
            i += ch.len_utf8();
        }
    }
    if data.len() > field_start || cells.len() > row_start {
        if data.len() > field_start {
            row_has_content = true;
        }
        cells.push(field_start..data.len());
        finish_row(
            &mut cols,
            &mut cells,
            &mut data,
            &mut row_start,
            &mut row_has_content,
        );
    }

    Data::Table(Table {
        cols: cols.unwrap_or(0),
        data,
        cells,
    })
}

fn push_scalar(out: &mut String, value: &serde_json::Value) {
    use std::fmt::Write;
    match value {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        serde_json::Value::Number(n) => {
            let _ = write!(out, "{n}");
        }
        serde_json::Value::String(s) => out.push_str(s),
        other => {
            let _ = write!(out, "{other}");
        }
    }
}

fn format_scalar(value: &serde_json::Value) -> String {
    let mut s = String::new();
    push_scalar(&mut s, value);
    s
}

fn objects_to_table(items: &[serde_json::Value]) -> Option<Data> {
    if items.is_empty() || !items.iter().all(|v| v.is_object()) {
        return None;
    }
    let mut headers: Vec<&str> = Vec::new();
    for item in items {
        if let Some(map) = item.as_object() {
            for key in map.keys() {
                if !headers.contains(&key.as_str()) {
                    headers.push(key.as_str());
                }
            }
        }
    }
    let cols = headers.len();
    let mut data = String::new();
    let mut cells = Vec::with_capacity((items.len() + 1) * cols);
    for h in &headers {
        let start = data.len();
        data.push_str(h);
        cells.push(start..data.len());
    }
    for item in items {
        let map = item.as_object().unwrap();
        for h in &headers {
            let start = data.len();
            if let Some(v) = map.get(*h) {
                push_scalar(&mut data, v);
            }
            cells.push(start..data.len());
        }
    }
    Some(Data::Table(Table { cols, data, cells }))
}

pub fn parse(name: &str, bytes: &[u8]) -> anyhow::Result<(&'static str, Data)> {
    let fmt = extension(name).ok_or_else(|| anyhow::anyhow!("Unsupported format"))?;
    let text = std::str::from_utf8(bytes)?;
    let data = match fmt {
        "CSV" => parse_delimited(text, b','),
        "TSV" => parse_delimited(text, b'\t'),
        "JSON" => {
            let value: serde_json::Value = serde_json::from_str(text)?;
            if let Some(items) = value.as_array()
                && let Some(table) = objects_to_table(items)
            {
                table
            } else {
                Data::Json(value)
            }
        }
        "JSONL" => {
            let mut items = Vec::new();
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    items.push(serde_json::from_str::<serde_json::Value>(trimmed)?);
                }
            }
            if let Some(table) = objects_to_table(&items) {
                table
            } else {
                Data::Json(serde_json::Value::Array(items))
            }
        }
        "Markdown" => Data::Markdown(text.to_owned().into()),
        _ => anyhow::bail!("Unsupported format"),
    };
    Ok((fmt, data))
}

fn render_json_node(value: &serde_json::Value, depth: usize) -> AnyElement {
    match value {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return div()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child("{}")
                    .into_any_element();
            }
            let mut list = div().flex().flex_col().gap_1();
            if depth > 0 {
                list = list.pl_3().border_l_1().border_color(border::subtle());
            }
            for (k, v) in map.iter().take(MAX_JSON_ITEMS) {
                let is_container = v.is_object() || v.is_array();
                if is_container {
                    list = list.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .type_style(Type::Meta)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(accent::base())
                                    .child(k.clone()),
                            )
                            .child(render_json_node(v, depth + 1)),
                    );
                } else {
                    list = list.child(
                        div()
                            .flex()
                            .gap_2()
                            .type_style(Type::Meta)
                            .child(div().text_color(accent::base()).child(format!("{k}:")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(if v.is_null() {
                                        text::muted()
                                    } else {
                                        text::primary()
                                    })
                                    .child(format_scalar(v)),
                            ),
                    );
                }
            }
            list.into_any_element()
        }
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                return div()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child("[]")
                    .into_any_element();
            }
            let mut list = div().flex().flex_col().gap_1();
            if depth > 0 {
                list = list.pl_3().border_l_1().border_color(border::subtle());
            }
            for (i, item) in items.iter().take(MAX_JSON_ITEMS).enumerate() {
                list = list.child(
                    div()
                        .flex()
                        .gap_2()
                        .type_style(Type::Meta)
                        .child(div().text_color(text::muted()).child(format!("[{i}]")))
                        .child(div().flex_1().min_w_0().child(render_json_node(item, depth + 1))),
                );
            }
            list.into_any_element()
        }
        other => div()
            .type_style(Type::Meta)
            .text_color(if other.is_null() {
                text::muted()
            } else {
                text::primary()
            })
            .child(format_scalar(other))
            .into_any_element(),
    }
}

/// Selectable markdown as tall as its content, safe for text nobody here wrote.
pub(crate) fn markdown_view(id: impl Into<ElementId>, source: SharedString) -> TextView {
    TextView::markdown(id, source)
        .selectable(true)
        // Loading an image would tell its host who is reading, and an agent
        // could be tricked into putting file contents in the address, so every
        // image shows its alt text instead.
        .image_source(|_| {
            ImageSource::from(|_: &mut Window, _: &mut App| {
                Some(Err(gpui::ImageCacheError::Asset("Image blocked".into())))
            })
        })
        .on_link_click(|url, event, _, cx| {
            if !event.is_right_click() && is_safe_link(url) {
                cx.open_url(url);
            }
        })
}

/// Renders a markdown document that scrolls itself, laying out only what is
/// in view, so its parent must have a definite height.
fn render_markdown(source: &SharedString) -> AnyElement {
    // Keyed by the text's address, so another document starts at its top.
    markdown_view(("markdown-preview", source.as_ptr() as usize), source.clone())
        .scrollable(true)
        .p_4()
        .type_style(Type::Message)
        .text_color(text::primary())
        .into_any_element()
}

/// Renders one parsed document (a table, a JSON tree or markdown).
fn render_data(data: &Data) -> AnyElement {
    match data {
        Data::Table(t) => {
            if t.cols == 0 {
                div()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child("Empty table")
                    .into_any_element()
            } else {
                let row_count = t.row_count();
                // Wider than the pane, the table keeps this width and the
                // surrounding scroller gains a sideways range. Without an
                // explicit floor the table is clamped to the pane, its cells
                // overflow invisibly, and no scrollbar ever appears.
                let min_width = px(t.cols as f32 * COLUMN_MIN_WIDTH + 2.);
                let mut table = div()
                    .flex()
                    .flex_col()
                    .min_w(min_width)
                    .border_1()
                    .border_color(border::subtle())
                    .rounded(radius::NAV)
                    .overflow_hidden();
                table = table.child(div().flex().bg(surface::hover()).children((0..t.cols).map(
                    |col| {
                        div()
                            .flex_1()
                            .min_w(px(COLUMN_MIN_WIDTH))
                            .px_2()
                            .py_1()
                            .type_style(Type::Meta)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(text::primary())
                            .truncate()
                            .child(t.header(col).to_owned())
                    },
                )));
                for row in 0..row_count.min(MAX_TABLE_ROWS) {
                    table = table.child(
                        div()
                            .flex()
                            .when(row % 2 == 1, |d| d.bg(wash::rest()))
                            .border_t_1()
                            .border_color(border::subtle())
                            .children((0..t.cols).map(|col| {
                                div()
                                    .flex_1()
                                    .min_w(px(COLUMN_MIN_WIDTH))
                                    .px_2()
                                    .py_1()
                                    .type_style(Type::Meta)
                                    .text_color(text::primary())
                                    .truncate()
                                    .child(t.cell(row, col).to_owned())
                            })),
                    );
                }
                let mut wrapper = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .min_w(min_width)
                    .child(table);
                if row_count > MAX_TABLE_ROWS {
                    wrapper = wrapper.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(text::muted())
                            .child(format!("Showing first {MAX_TABLE_ROWS} of {row_count} rows")),
                    );
                }
                wrapper.into_any_element()
            }
        }
        Data::Json(value) => render_json_node(value, 0),
        Data::Markdown(source) => render_markdown(source),
    }
}

/// Renders an inspector state: loading, error, or the parsed document.
fn render_state(state: &State) -> AnyElement {
    match state {
        State::Loading { .. } => div()
            .type_style(Type::Meta)
            .text_color(text::muted())
            .child("Loading…")
            .into_any_element(),
        State::Error(err) => div()
            .type_style(Type::Meta)
            .text_color(semantic::error())
            .child(err.clone())
            .into_any_element(),
        State::Ready(data) => render_data(data),
    }
}

/// The scrolling area around a previewed document, filling its flex parent.
pub(crate) fn preview_body(
    id: &'static str,
    state: &State,
    scroll: &ScrollHandle,
    scrollbar: &Entity<crate::chat::ScrollbarView>,
) -> Div {
    let body = div().relative().flex_1().min_w_0().min_h_0();
    if matches!(state, State::Ready(Data::Markdown(_))) {
        return body.child(render_state(state));
    }
    body.child(
        div()
            .id(id)
            .track_scroll(scroll)
            .size_full()
            .overflow_scroll()
            .p_4()
            .child(render_state(state)),
    )
    .child(scrollbar.clone())
}

impl View {
    pub fn inspect_file(
        &mut self,
        peer: PeerId,
        hash: Hash,
        size: u64,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(format) = extension(&name) else {
            return;
        };
        if size > MAX_PREVIEW_BYTES {
            let scroll = ScrollHandle::new();
            let scrollbar = cx.new(|_| {
                crate::chat::ScrollbarView::with_axis(
                    scroll.clone(),
                    "inspector-scrollbar",
                    ScrollbarAxis::Both,
                )
            });
            self.inspector = Some(Inspector {
                name,
                format,
                state: State::Error("File exceeds 4 MiB preview limit".into()),
                scroll,
                scrollbar,
            });
            cx.notify();
            return;
        }
        let store = self.files.store.clone();
        let changes = self.changes.clone();
        let file_name = name.clone();
        let work = cx.background_executor().spawn(async move {
            if !store.contains(hash, size) {
                changes.fetch(&store, peer, hash, size).await?;
            }
            let bytes = std::fs::read(store.path(hash))?;
            let (_, data) = parse(&file_name, &bytes)?;
            anyhow::Ok(data)
        });
        let task = cx.spawn(async move |weak, cx| {
            let result = work.await;
            weak.update(cx, |v, cx| {
                if let Some(inspector) = v.inspector.as_mut() {
                    inspector.state = match result {
                        Ok(data) => State::Ready(data),
                        Err(e) => State::Error(e.to_string()),
                    };
                    cx.notify();
                }
            })
            .ok();
        });
        let scroll = ScrollHandle::new();
        let scrollbar = cx.new(|_| {
            crate::chat::ScrollbarView::with_axis(
                scroll.clone(),
                "inspector-scrollbar",
                ScrollbarAxis::Both,
            )
        });
        self.inspector = Some(Inspector {
            name,
            format,
            state: State::Loading { _job: task },
            scroll,
            scrollbar,
        });
        cx.notify();
    }

    pub fn inspector_panel(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let inspector = self.inspector.as_ref()?;
        let subtitle = match &inspector.state {
            State::Ready(Data::Table(t)) => {
                format!("{} · {} rows", inspector.format, t.row_count())
            }
            _ => inspector.format.to_string(),
        };
        let header = toolbar(surface::pane_l0_bar_active())
            .rounded_tr(radius::PANE_INNER)
            .pl_4()
            .pr_2()
            .child(icon(categorize_file(&inspector.name).icon()).color(text::secondary()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Nav)
                    .text_color(text::primary())
                    .child(inspector.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(Type::Meta)
                    .text_color(text::muted())
                    .child(subtitle),
            )
            .child(
                icon_button("inspector-close", ICON_CLOSE, "Close").on_click(cx.listener(
                    |v, _, _, cx| {
                        v.inspector = None;
                        cx.notify();
                    },
                )),
            );

        Some(
            div()
                .w(px(460.))
                .max_w(relative(0.6))
                .flex_none()
                .flex()
                .flex_col()
                .rounded_tr(radius::PANE_INNER)
                .rounded_br(radius::PANE_INNER)
                .bg(surface::pane_l2_active())
                .border_l_1()
                .border_color(border::default())
                .child(header)
                .child(preview_body(
                    "inspector-body",
                    &inspector.state,
                    &inspector.scroll,
                    &inspector.scrollbar,
                ))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn parses_synthetic_benchmark_csv_tsv_json_and_jsonl() -> anyhow::Result<()> {
        assert!(is_structured("bench.csv"));
        assert!(is_structured("metrics.JSON"));
        assert!(is_structured("run.tsv"));
        assert!(is_structured("events.jsonl"));
        assert!(!is_structured("archive.zip"));

        let csv = concat!(
            "benchmark,mean_ns,stddev_ns,notes\n",
            "blake3_hash,412.5,3.2,\"simd, avx2\"\n",
            "quic_handshake,18420.0,120.4,\"hybrid \"\"pq\"\"\"\n",
        );
        let (fmt, data) = parse("bench.csv", csv.as_bytes())?;
        assert_eq!(fmt, "CSV");
        match data {
            Data::Table(t) => {
                assert_eq!(t.cols, 4);
                assert_eq!(t.header(0), "benchmark");
                assert_eq!(t.header(3), "notes");
                assert_eq!(t.row_count(), 2);
                assert_eq!(t.cell(0, 3), "simd, avx2");
                assert_eq!(t.cell(1, 3), "hybrid \"pq\"");
            }
            _ => panic!("Expected table for CSV"),
        }

        let tsv = "name\tops_per_sec\nsync\t95000\n";
        let (fmt, data) = parse("bench.tsv", tsv.as_bytes())?;
        assert_eq!(fmt, "TSV");
        assert!(matches!(data, Data::Table(ref t) if t.row_count() == 1 && t.cell(0, 1) == "95000"));

        let json_table = r#"[{"bench":"insert","us":12.4},{"bench":"query","us":3.1,"cached":true}]"#;
        let (fmt, data) = parse("results.json", json_table.as_bytes())?;
        assert_eq!(fmt, "JSON");
        match data {
            Data::Table(t) => {
                assert_eq!(t.cols, 3);
                assert_eq!(t.header(2), "cached");
                assert_eq!(t.cell(0, 0), "insert");
                assert_eq!(t.cell(0, 2), "");
                assert_eq!(t.cell(1, 2), "true");
            }
            _ => panic!("Expected table for JSON object array"),
        }

        let json_obj = r#"{"suite":"duplex","version":3,"passed":true}"#;
        let (_, data) = parse("summary.json", json_obj.as_bytes())?;
        assert!(matches!(data, Data::Json(serde_json::Value::Object(_))));

        let jsonl = "{\"step\":\"init\",\"ms\":4}\n{\"step\":\"sync\",\"ms\":18}\n";
        let (fmt, data) = parse("trace.jsonl", jsonl.as_bytes())?;
        assert_eq!(fmt, "JSONL");
        assert!(matches!(data, Data::Table(ref t) if t.row_count() == 2));

        Ok(())
    }

    #[::core::prelude::v1::test]
    fn previews_markdown_and_opens_only_web_and_mail_links() -> anyhow::Result<()> {
        assert!(is_structured("README.md") && is_structured("notes.MARKDOWN"));
        assert!(!is_markdown("bench.csv") && !is_markdown("md"));

        let (fmt, data) = parse("README.md", b"# Duplex")?;
        assert_eq!(fmt, "Markdown");
        assert!(matches!(data, Data::Markdown(ref source) if source == "# Duplex"));

        for url in ["https://example.com/a", "HTTP://example.com", "mailto:a@example.com"] {
            assert!(is_safe_link(url), "{url}");
        }
        for url in [
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "\\\\host\\share",
            "ms-settings:privacy",
            "javascript:alert(1)",
            "./other.md",
            "https://example.com/a\nb",
            "",
        ] {
            assert!(!is_safe_link(url), "{url}");
        }
        Ok(())
    }
}
