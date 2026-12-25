//! Screens in the call: the one you share, who shares theirs, and the one you watch.
//!
//! Whoever shares says so with [`VoiceControl::Share`], and sends frames only to those who
//! asked with [`VoiceControl::Watch`]. Capturing, encoding and decoding run on threads of
//! their own; this only connects them to the network and to the picture on screen.

use super::*;
use crate::voice_room::ScreenPicture;
use async_channel::{Sender, unbounded};
use duplex_screen::{
    EncodedFrame, Quality, ShareEvent, Sharer, SourceId, ViewEvent, Viewer,
};
use duplex_sync::{ScreenOut, ScreenOutEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    No,
    /// Still opening, or the system asks what to share.
    Starting,
    Live,
}

#[derive(Default)]
pub(super) struct Shares {
    mine: Option<Mine>,
    watching: Option<Watching>,
    /// Says who we watch, one after the other: the last word has to arrive last.
    words: Option<Sender<(PeerId, VoiceControl)>>,
}

/// The screen you share.
struct Mine {
    call: [u8; 16],
    quality: Quality,
    /// Others know about it.
    live: bool,
    /// Missing while it starts.
    sharer: Option<Sharer>,
    out: Arc<ScreenOut>,
    viewers: Vec<PeerId>,
    /// Where you stood before you went to present, and where you present.
    stage: Option<(Tile, Tile)>,
    _events: Option<Task<()>>,
}

/// The screen you watch.
struct Watching {
    peer: PeerId,
    call: [u8; 16],
    /// Something is on screen already.
    shown: bool,
    picture: Entity<ScreenPicture>,
    viewer: Option<Arc<Viewer>>,
    _events: Option<Task<()>>,
}

enum Signal {
    Ended(Option<String>),
    Out(ScreenOutEvent),
}

impl Voice {
    pub fn sharing(&self) -> Sharing {
        match &self.shares.mine {
            None => Sharing::No,
            Some(mine) if mine.live => Sharing::Live,
            Some(_) => Sharing::Starting,
        }
    }

    /// Everyone who shares their screen in a room, you included.
    pub fn presenters(&self, call: [u8; 16]) -> Vec<PeerId> {
        let mine = self.shares.mine.as_ref();
        let me = mine.filter(|m| m.live && m.call == call).map(|_| self.me);
        let room = self.rooms.get(&call).into_iter().flatten();
        let mut presenters: Vec<PeerId> = room
            .filter(|(_, state)| state.sharing)
            .map(|(&peer, _)| peer)
            .chain(me)
            .collect();
        presenters.sort_by_key(|peer| peer.0);
        presenters
    }

    /// Whose screen you watch.
    pub fn watching(&self) -> Option<PeerId> {
        self.shares.watching.as_ref().map(|w| w.peer)
    }

    /// The picture of the screen you watch, and whether there is anything on it yet.
    pub fn watched_picture(&self) -> Option<(Entity<ScreenPicture>, bool)> {
        let watching = self.shares.watching.as_ref()?;
        Some((watching.picture.clone(), watching.shown))
    }

    /// Shares a screen or window in the call you are in; `None` lets the system ask which.
    pub fn start_share(
        &mut self,
        source: Option<SourceId>,
        quality: Quality,
        cx: &mut Context<Self>,
    ) {
        let (signals, heard) = unbounded();
        let Some(mine) = self.prepare_share(quality, signals.clone()) else {
            return;
        };
        let out = mine.out.clone();
        let on_event = Arc::new(move |event| match event {
            ShareEvent::Frame(frame) => out.send(frame.seq, frame.keyframe, frame.data),
            ShareEvent::Ended(error) => {
                let _ = signals.try_send(Signal::Ended(error));
            }
        });
        let (started, wait) = async_channel::bounded(1);
        // A thread of its own, because it may wait for someone to answer the system's dialog.
        // If they gave up on it here meanwhile, the sharer comes back and is dropped there.
        let thread = std::thread::Builder::new().name("duplex-share-start".into());
        if let Err(error) = thread.spawn(move || {
            let _ = started.send_blocking(Sharer::start(source, quality, on_event));
        }) {
            self.shares.mine = None;
            cx.emit(Failed(format!("Could not share the screen: {error}")));
            return;
        }
        mine._events = Some(cx.spawn(async move |weak, cx| {
            let Ok(started) = wait.recv().await else {
                return;
            };
            if weak
                .update(cx, |voice, cx| voice.share_started(started, cx))
                .is_err()
            {
                return;
            }
            while let Ok(signal) = heard.recv().await {
                let update = weak.update(cx, |voice, cx| voice.on_share_signal(signal, cx));
                if update.is_err() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// Makes a share that nobody knows about yet, if you are in a call without one.
    fn prepare_share(&mut self, quality: Quality, signals: Sender<Signal>) -> Option<&mut Mine> {
        let call = self.active_call?.call;
        if self.shares.mine.is_some() {
            return None;
        }
        let out = self.changes.screen_out(
            call,
            Arc::new(move |event| {
                let _ = signals.try_send(Signal::Out(event));
            }),
        );
        Some(self.shares.mine.insert(Mine {
            call,
            quality,
            live: false,
            sharer: None,
            out: Arc::new(out),
            viewers: Vec::new(),
            stage: None,
            _events: None,
        }))
    }

    fn share_started(&mut self, started: anyhow::Result<Sharer>, cx: &mut Context<Self>) {
        let Some(mine) = self.shares.mine.as_mut() else {
            return;
        };
        match started {
            Ok(sharer) => {
                // Both may have changed while it started, and nobody watches yet.
                sharer.set_quality(mine.quality);
                sharer.set_watched(false);
                mine.sharer = Some(sharer);
                self.go_live(cx);
            }
            Err(error) => {
                self.shares.mine = None;
                cx.emit(Failed(format!("Could not share the screen: {error:#}")));
                cx.notify();
            }
        }
    }

    fn go_live(&mut self, cx: &mut Context<Self>) {
        let Some(mine) = self.shares.mine.as_mut() else {
            return;
        };
        mine.live = true;
        let call = mine.call;
        self.tell_everyone(VoiceControl::Share { call, on: true }, cx);
        self.go_on_stage(cx);
        cx.notify();
    }

    fn on_share_signal(&mut self, signal: Signal, cx: &mut Context<Self>) {
        let sharer = self.shares.mine.as_ref().and_then(|m| m.sharer.as_ref());
        match signal {
            Signal::Ended(error) => {
                self.stop_share(cx);
                if let Some(error) = error {
                    cx.emit(Failed(format!("Screen sharing stopped: {error}")));
                }
            }
            Signal::Out(event) => {
                let Some(sharer) = sharer else { return };
                match event {
                    ScreenOutEvent::NeedsKeyframe => sharer.request_keyframe(),
                    ScreenOutEvent::BitrateLimit(limit) => sharer.set_bitrate_limit(limit),
                }
            }
        }
    }

    pub fn set_share_quality(&mut self, quality: Quality) {
        let Some(mine) = self.shares.mine.as_mut() else {
            return;
        };
        if std::mem::replace(&mut mine.quality, quality) != quality
            && let Some(sharer) = &mine.sharer
        {
            sharer.set_quality(quality);
        }
    }

    pub fn stop_share(&mut self, cx: &mut Context<Self>) {
        let Some(mine) = self.shares.mine.take() else {
            return;
        };
        let (call, live, stage) = (mine.call, mine.live, mine.stage);
        close(mine, cx);
        if live {
            self.tell_everyone(VoiceControl::Share { call, on: false }, cx);
        }
        if let Some((before, spot)) = stage
            && self.is_in_call(call)
            && self.local_tile() == Some(spot)
        {
            // Stays here if someone took the old place.
            self.move_to(before, cx);
        }
        cx.notify();
    }

    /// Walks to the spot beside the room's screen, unless someone else presents already.
    pub(crate) fn go_on_stage(&mut self, cx: &mut Context<Self>) {
        let Some(mine) = self.shares.mine.as_ref().filter(|m| m.live) else {
            return;
        };
        if let Some(spot) = self.shared.background(mine.call).presenter()
            && mine.stage.is_none()
            && self.presenters(mine.call) == [self.me]
        {
            self.present_from(spot, cx);
        }
    }

    fn present_from(&mut self, spot: Tile, cx: &mut Context<Self>) {
        let Some(before) = self.local_tile().filter(|&tile| tile != spot) else {
            return;
        };
        self.move_to(spot, cx);
        if self.local_tile() == Some(spot)
            && let Some(mine) = self.shares.mine.as_mut()
        {
            mine.stage = Some((before, spot));
        }
    }

    /// Opens the screen someone in the call shares.
    pub fn watch(&mut self, peer: PeerId, cx: &mut Context<Self>) {
        let Some(call) = self.active_call.map(|a| a.call) else {
            return;
        };
        if self.watching() == Some(peer) || !self.shares_in(call, peer) {
            return;
        }
        self.stop_watching(cx);
        let (events, heard) = unbounded();
        let viewer = match start_viewer(events) {
            Ok(viewer) => viewer,
            Err(error) => {
                cx.emit(Failed(format!("Could not show the screen: {error:#}")));
                return;
            }
        };
        // Weak, so closing decides when it stops, and on which thread.
        let frames = viewer.as_ref().map(Arc::downgrade).unwrap_or_default();
        let decoded = frames.clone();
        self.changes
            .set_screen_frame_sink(Some(Arc::new(move |frame| {
                if (frame.peer, frame.call) == (peer, call)
                    && let Some(viewer) = frames.upgrade()
                {
                    viewer.push(EncodedFrame {
                        seq: frame.seq,
                        keyframe: frame.keyframe,
                        data: frame.payload,
                    });
                }
            })));
        let task = cx.spawn(async move |weak, cx| {
            while let Ok(event) = heard.recv().await {
                let update = match event {
                    ViewEvent::NeedsKeyframe => {
                        weak.update(cx, |voice, cx| voice.ask_for_screen(cx))
                    }
                    ViewEvent::Picture => {
                        let viewer = decoded.clone();
                        let image = cx
                            .background_spawn(async move {
                                ScreenPicture::image(viewer.upgrade()?.take_picture()?)
                            })
                            .await;
                        // An older event already showed the newest picture.
                        let Some(image) = image else { continue };
                        weak.update(cx, |voice, cx| voice.show_picture(image, cx))
                    }
                };
                if update.is_err() {
                    return;
                }
            }
        });
        self.shares.watching = Some(Watching {
            peer,
            call,
            shown: false,
            picture: cx.new(|_| ScreenPicture::default()),
            viewer,
            _events: Some(task),
        });
        self.ask_for_screen(cx);
        cx.notify();
    }

    pub(crate) fn show_picture(&mut self, image: Arc<gpui::RenderImage>, cx: &mut Context<Self>) {
        let Some(watching) = self.shares.watching.as_mut() else {
            return;
        };
        let first = !std::mem::replace(&mut watching.shown, true);
        watching.picture.update(cx, |p, cx| p.show(Some(image), cx));
        // Only the picture itself renders again after that.
        if first {
            cx.notify();
        }
    }

    /// Asks for the screen you watch, starting with a frame that needs none before it. The
    /// viewer repeats this until one comes.
    fn ask_for_screen(&mut self, cx: &mut Context<Self>) {
        if let Some((peer, call)) = self.shares.watching.as_ref().map(|w| (w.peer, w.call)) {
            self.tell(peer, VoiceControl::Watch { call, on: true }, cx);
        }
    }

    /// Closes the screen you watch, so nobody sends it anymore.
    pub fn stop_watching(&mut self, cx: &mut Context<Self>) {
        let Some(watching) = self.shares.watching.take() else {
            return;
        };
        self.changes.set_screen_frame_sink(None);
        let (peer, call) = (watching.peer, watching.call);
        watching.picture.update(cx, |p, cx| p.show(None, cx));
        close(watching.viewer, cx);
        self.tell(peer, VoiceControl::Watch { call, on: false }, cx);
        cx.notify();
    }

    fn shares_in(&self, call: [u8; 16], peer: PeerId) -> bool {
        let room = self.rooms.get(&call);
        room.and_then(|r| r.get(&peer)).is_some_and(|p| p.sharing)
    }

    pub(crate) fn hear_share(
        &mut self,
        peer: PeerId,
        call: [u8; 16],
        on: bool,
        cx: &mut Context<Self>,
    ) {
        if on {
            // Like mute, it may overtake the join it follows.
            let room = self.rooms.entry(call).or_default();
            room.entry(peer).or_default().sharing = true;
        } else if let Some(state) = self.rooms.get_mut(&call).and_then(|r| r.get_mut(&peer)) {
            state.sharing = false;
        }
        self.settle_shares(cx);
    }

    /// Someone wants to see your screen, or needs a whole picture of it again.
    pub(crate) fn hear_watch(&mut self, peer: PeerId, call: [u8; 16], on: bool) {
        let here = self.rooms.get(&call).is_some_and(|r| r.contains_key(&peer));
        let Some(mine) = self
            .shares
            .mine
            .as_mut()
            .filter(|m| m.live && m.call == call)
        else {
            return;
        };
        let known = mine.viewers.contains(&peer);
        if on && here {
            if !known {
                mine.viewers.push(peer);
                mine.viewers_changed();
            }
            if let Some(sharer) = &mine.sharer {
                sharer.request_keyframe();
            }
        } else if known {
            mine.viewers.retain(|&p| p != peer);
            mine.viewers_changed();
        }
    }

    /// Forgets viewers who left, and closes a screen that is not shared anymore.
    pub(super) fn settle_shares(&mut self, cx: &mut Context<Self>) {
        if let Some(mine) = self.shares.mine.as_mut() {
            let before = mine.viewers.len();
            let room = self.rooms.get(&mine.call);
            mine.viewers
                .retain(|peer| room.is_some_and(|r| r.contains_key(peer)));
            if mine.viewers.len() != before {
                mine.viewers_changed();
            }
        }
        if let Some(watching) = &self.shares.watching
            && !self.shares_in(watching.call, watching.peer)
        {
            self.stop_watching(cx);
        }
    }

    /// Ends everything as you leave the call. Leaving says the rest to everyone.
    pub(super) fn leave_shares(&mut self, cx: &mut Context<Self>) {
        self.stop_watching(cx);
        if let Some(mine) = self.shares.mine.take() {
            if let Some((before, spot)) = mine.stage
                && let Some(tile) = self.local_tiles.get_mut(&mine.call)
                && *tile == spot
            {
                // Rejoining should not put you in front of everyone.
                *tile = before;
            }
            close(mine, cx);
        }
    }

    fn tell_everyone(&self, control: VoiceControl, cx: &mut Context<Self>) {
        broadcast_voice(
            self.changes.clone(),
            self.changes.voice_ready_peers(),
            vec![control],
            cx.background_executor().clone(),
        );
    }

    /// Tells one peer, after everything said this way before.
    fn tell(&mut self, peer: PeerId, control: VoiceControl, cx: &mut Context<Self>) {
        let changes = self.changes.clone();
        let words = self.shares.words.get_or_insert_with(|| {
            let (words, said) = unbounded::<(PeerId, VoiceControl)>();
            cx.background_spawn(async move {
                while let Ok((peer, control)) = said.recv().await {
                    if let Err(err) = changes.send_voice_control(peer, &control).await {
                        duplex_core::log_warn!("voice", "send control to {peer:?} failed: {err}");
                    }
                }
            })
            .detach();
            words
        });
        let _ = words.try_send((peer, control));
    }
}

impl Mine {
    fn viewers_changed(&self) {
        self.out.set_viewers(self.viewers.clone());
        if let Some(sharer) = &self.sharer {
            sharer.set_watched(!self.viewers.is_empty());
        }
    }
}

/// Tests show pictures of their own: threads from outside would make them random.
fn start_viewer(events: Sender<ViewEvent>) -> anyhow::Result<Option<Arc<Viewer>>> {
    if cfg!(test) {
        return Ok(None);
    }
    let viewer = Viewer::start(Arc::new(move |event| {
        let _ = events.try_send(event);
    }))?;
    Ok(Some(Arc::new(viewer)))
}

/// Stopping waits for threads, so it never happens on the UI thread.
fn close<T: Send + 'static>(what: T, cx: &App) {
    cx.background_spawn(async move { drop(what) }).detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;
    use gpui::TestAppContext;

    const CALL: [u8; 16] = [7; 16];

    fn voice(cx: &mut TestAppContext, dir: &std::path::Path) -> Entity<Voice> {
        let voice = Voice::new(
            Default::default(),
            PeerId::generate(),
            Vec::new(),
            dir,
            Uuid::new_v4(),
        );
        let voice = cx.new(|_| voice);
        voice.update(cx, |v, _| v.active_call = Some(ActiveCall { call: CALL }));
        voice
    }

    fn enter(v: &mut Voice, call: [u8; 16]) -> PeerId {
        let peer = PeerId::generate();
        v.rooms.entry(call).or_default().insert(peer, Default::default());
        peer
    }

    fn go_live(v: &mut Voice, cx: &mut Context<Voice>) {
        assert!(v.prepare_share(Quality::default(), unbounded().0).is_some());
        assert_eq!(v.sharing(), Sharing::Starting);
        assert!(!v.presenters(CALL).contains(&v.me), "told before it runs");
        v.go_live(cx);
        assert_eq!(v.sharing(), Sharing::Live);
    }

    fn viewers(v: &Voice) -> &[PeerId] {
        &v.shares.mine.as_ref().expect("not sharing").viewers
    }

    #[gpui::test]
    fn only_people_in_the_room_who_ask_get_your_screen(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            let (a, b) = (enter(v, CALL), enter(v, CALL));
            let elsewhere = enter(v, [8; 16]);
            v.hear_watch(a, CALL, true);
            go_live(v, cx);
            assert!(viewers(v).is_empty(), "watched before it was shared");
            v.hear_watch(a, CALL, true);
            v.hear_watch(b, CALL, true);
            // Again, for a whole picture.
            v.hear_watch(a, CALL, true);
            v.hear_watch(elsewhere, CALL, true);
            v.hear_watch(elsewhere, [8; 16], true);
            assert_eq!(viewers(v), [a, b]);
            v.hear_watch(a, CALL, false);
            assert_eq!(viewers(v), [b]);
            // They leave without a word about the screen.
            v.rooms.get_mut(&CALL).unwrap().remove(&b);
            v.settle_shares(cx);
            assert!(viewers(v).is_empty());
            assert_eq!(v.sharing(), Sharing::Live);
        });
    }

    #[gpui::test]
    fn whoever_joins_later_hears_about_the_share(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            let share = VoiceControl::Share { call: CALL, on: true };
            assert!(!v.announcement(CALL).contains(&share));
            v.prepare_share(Quality::default(), unbounded().0);
            assert!(!v.announcement(CALL).contains(&share), "not running yet");
            v.go_live(cx);
            assert!(v.announcement(CALL).contains(&share));
            assert!(!v.announcement([8; 16]).iter().any(|c| matches!(c, VoiceControl::Share { .. })));
            v.stop_share(cx);
            assert!(!v.announcement(CALL).contains(&share));
        });
    }

    #[gpui::test]
    fn you_watch_one_screen_until_it_ends(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            let (a, b) = (enter(v, CALL), enter(v, CALL));
            let elsewhere = enter(v, [8; 16]);
            v.watch(a, cx);
            assert_eq!(v.watching(), None, "nothing to watch");
            for (peer, call) in [(a, CALL), (b, CALL), (elsewhere, [8; 16])] {
                v.hear_share(peer, call, true, cx);
            }
            assert_eq!(v.presenters(CALL).len(), 2);
            v.watch(elsewhere, cx);
            assert_eq!(v.watching(), None, "in another room");
            v.watch(a, cx);
            assert_eq!(v.watching(), Some(a));
            v.watch(b, cx);
            assert_eq!(v.watching(), Some(b));
            v.hear_share(a, CALL, false, cx);
            assert_eq!(v.watching(), Some(b));
            v.hear_share(b, CALL, false, cx);
            assert_eq!(v.watching(), None);
            assert!(v.presenters(CALL).is_empty());

            v.hear_share(a, CALL, true, cx);
            v.watch(a, cx);
            // Their connection breaks.
            v.rooms.remove(&CALL);
            v.settle_shares(cx);
            assert_eq!(v.watching(), None);
        });
    }

    #[gpui::test]
    fn a_picture_shows_once_it_is_there(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            let a = enter(v, CALL);
            v.hear_share(a, CALL, true, cx);
            v.watch(a, cx);
            assert!(!v.watched_picture().unwrap().1);
            let picture = duplex_screen::Picture {
                width: 2,
                height: 1,
                pixels: vec![255; 8],
            };
            let image = ScreenPicture::image(picture).unwrap();
            v.show_picture(image.clone(), cx);
            assert!(v.watched_picture().unwrap().1);
            // One that was still on its way when it closed.
            v.stop_watching(cx);
            v.show_picture(image, cx);
            assert!(v.watched_picture().is_none());
        });
    }

    #[gpui::test]
    fn leaving_ends_both_and_puts_you_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            let a = enter(v, CALL);
            let (seat, spot) = two_places(v);
            v.local_tiles.insert(CALL, seat);
            v.hear_share(a, CALL, true, cx);
            v.watch(a, cx);
            go_live(v, cx);
            v.present_from(spot, cx);
            assert_eq!(v.local_tile(), Some(spot));
            v.leave(cx);
            assert_eq!(v.watching(), None);
            assert_eq!(v.sharing(), Sharing::No);
            assert_eq!(v.local_tiles[&CALL], seat);
            // The room is still there for the others, and so is their screen.
            assert_eq!(v.presenters(CALL), [a]);
        });
    }

    /// A free tile, and the one to present from.
    fn two_places(v: &Voice) -> (Tile, Tile) {
        let background = v.shared.background(CALL);
        let tiles = (0..duplex_rooms::MAX_ROWS)
            .flat_map(|y| (0..duplex_rooms::MAX_COLS).map(move |x| Tile { x, y }));
        let mut free = tiles.filter(|&t| background.walkable(t));
        (free.next().unwrap(), background.presenter().unwrap())
    }

    #[gpui::test]
    fn the_presenter_goes_to_the_screen_and_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            let (seat, spot) = two_places(v);
            let a = enter(v, CALL);
            v.local_tiles.insert(CALL, seat);
            go_live(v, cx);
            v.present_from(spot, cx);
            assert_eq!(v.local_tile(), Some(spot));
            v.stop_share(cx);
            assert_eq!(v.local_tile(), Some(seat));

            // Someone took the old place meanwhile.
            go_live(v, cx);
            v.present_from(spot, cx);
            v.rooms.get_mut(&CALL).unwrap().get_mut(&a).unwrap().tile = Some(seat);
            v.stop_share(cx);
            assert_eq!(v.local_tile(), Some(spot));

            // The spot is taken, so you present from where you are.
            v.local_tiles.insert(CALL, seat);
            v.rooms.get_mut(&CALL).unwrap().get_mut(&a).unwrap().tile = Some(spot);
            go_live(v, cx);
            v.present_from(spot, cx);
            assert_eq!(v.local_tile(), Some(seat));
            v.stop_share(cx);
            assert_eq!(v.local_tile(), Some(seat));
        });
    }

    #[gpui::test]
    fn in_a_room_with_a_screen_only_the_first_goes_up(cx: &mut TestAppContext) {
        use duplex_rooms::Kind;
        let dir = tempfile::tempdir().unwrap();
        voice(cx, dir.path()).update(cx, |v, cx| {
            for kind in Kind::BACKGROUNDS {
                v.rooms.clear();
                v.set_room_background(CALL, kind, cx);
                let spot = kind.presenter().unwrap();
                let (seat, _) = two_places(v);
                assert_ne!(seat, spot);
                v.local_tiles.insert(CALL, seat);
                go_live(v, cx);
                assert_eq!(v.local_tile(), Some(spot));
                // You see the room you present in, even if that is next door.
                assert!(duplex_rooms::scene(v.inside(CALL)).screen.is_some());
                v.stop_share(cx);
                assert_eq!(v.local_tile(), Some(seat));

                let a = enter(v, CALL);
                v.hear_share(a, CALL, true, cx);
                go_live(v, cx);
                assert_eq!(v.local_tile(), Some(seat));
                v.stop_share(cx);
            }
        });
    }
}
