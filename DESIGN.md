# Duplex interface

Use [Linear’s March 2026 design refresh](https://linear.app/now/behind-the-latest-design-refresh) as the visual reference. The values below are Duplex choices. Keep the shared GPUI styles in [design.rs](crates/app/src/design.rs) and update this guide when the conventions change.

## Layout

- Use a 224 px sidebar on the dimmer shell. Keep the workspace name and location bar aligned in 44 px rows.
- Give the main workspace a single inset surface with an 8 px outer gutter, subtle outline and rounded corners. Align the header, transcript and composer to a 20 px inset.
- Show the current scope and channel in the location bar. Add a separate view bar only when there are real view controls.
- Group navigation under sentence-case headings. Use a quiet fill for the active row. Keep creation actions in a stable location.

## Color and type

- Use PANEL for the shell, CANVAS for work, FIELD for inputs and LINE for boundaries. Keep the grays neutral to slightly warm. Separate groups with spacing before adding lines.
- Use TEXT for content and MUTED for metadata and inactive navigation. Reserve PRIMARY for the main action and local identity, ACCENT for references, SELECTION for selected text and DANGER for destructive actions or errors.
- Use Segoe UI Variable on Windows. Set navigation and utility icons at 13 px, message text at 14 px with 21 px line height, and metadata at 12 px. Use semibold sparingly.
- Keep icons small and monochrome. Avoid decorative badges, shadows, floating message cards and full-row hover fills in the transcript.

## Chat behavior

- Show one 24 px avatar and author line per consecutive author, even across pagination. Align each message with its author at a 36 px indent.
- Keep bodies selectable and preserve each message’s own reply, edit and delete targets. Reveal secondary actions without shifting the text.
- Keep the composer anchored below history. Reuse it for replies and edits. Open a separate modal for channel and project creation. Preserve drafts and pending attachments.
- Check empty, single-author and alternating-author histories. Test long names, narrow windows, cursor selection and keyboard copy after layout changes.
