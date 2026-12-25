//! The list of voice rooms, which anyone can add to, rename and delete for everyone.

use super::*;

impl View {
    /// Takes over the rooms as they are now. Someone may have deleted the one you are in or
    /// look at.
    pub(crate) fn set_voice_rooms(
        &mut self,
        rooms: Vec<VoiceRoom>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if rooms == self.voice_rooms {
            return;
        }
        self.voice_rooms = rooms;
        if let Some(active) = self.voice.active_call
            && !self.voice_rooms.iter().any(|room| call_of(room.id) == active.call)
        {
            self.leave_voice(cx);
        }
        if self.screen == Screen::Voice && self.shown_voice_room().is_none() {
            self.run(Command::ShowBoard, window, cx);
        }
        // A pick that someone made before may be for a room that only now arrived.
        self.tell_room_backgrounds(cx);
    }

    /// Asks before deleting a voice room for everyone, whoever is in it.
    pub(crate) fn delete_voice_room(
        &mut self,
        id: VoiceRoomId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.voice_rooms.iter().find(|room| room.id == id) else {
            return;
        };
        let occupied = self.voice.participant_count(call_of(id)) > 0;
        confirm_alert(
            window,
            cx,
            format!("Delete {} for everyone?", room.name),
            occupied.then(|| "Everyone in it leaves the call.".into()),
            "Delete",
            true,
            move |v, w, cx| v.share_change(w, cx, move |db| db.delete_voice_room(id)),
        );
    }
}
