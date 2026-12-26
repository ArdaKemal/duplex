//! Voice call state and integration between `duplex-sync` transport and
//! `duplex-voice` audio engine. All network broadcasts and engine teardown run
//! on GPUI's background executor so the UI thread never blocks.
//!
//! [`Voice`] belongs to the workspace's worker, so a call goes on while no window is open.
//! What only a window needs, like the input meter in the settings, is in [`meter`].

mod meter;
mod share;

use super::*;
pub use meter::Meter;
pub use share::Sharing;
use crate::voice_room::{Choice, Shared, Volumes, Walks};
use duplex_chat::VoiceRoom;
use duplex_rooms::Tile;
use duplex_sync::VoiceControl;
use duplex_voice::{Ears, VoiceConfig, VoiceEngine, VoiceEvent};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
    time::Duration,
};

const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteVoicePeer {
    pub muted: bool,
    pub deafened: bool,
    pub speaking: bool,
    /// Shares their screen.
    pub sharing: bool,
    /// Where they said they stand, once they have.
    pub tile: Option<Tile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveCall {
    pub call: [u8; 16],
}

/// Something went wrong with the call that people should read about.
pub struct Failed(pub String);

pub struct Voice {
    pub(crate) changes: duplex_sync::Changes,
    /// This device.
    pub(crate) me: PeerId,
    /// The rooms there are to join.
    pub(crate) listed: Vec<VoiceRoom>,
    /// What everyone in a room shares about it.
    pub shared: Shared,
    /// How loud each person is for you.
    pub volumes: Volumes,
    pub active_call: Option<ActiveCall>,
    pub rooms: HashMap<[u8; 16], HashMap<PeerId, RemoteVoicePeer>>,
    pub muted: bool,
    pub deafened: bool,
    mute_before_deafen: bool,
    pub local_speaking: bool,
    pub local_level: f32,
    engine: Option<Arc<VoiceEngine>>,
    /// Remote peers currently in `active_call`, read by the audio worker thread.
    targets: Arc<RwLock<Vec<PeerId>>>,
    /// Peers we have already announced `Join` to for the current call.
    notified_peers: HashSet<PeerId>,
    event_task: Option<Task<()>>,
    /// Where you last stood in each room, so rejoining puts you back there.
    local_tiles: HashMap<[u8; 16], Tile>,
    /// Who is on their way in your call.
    pub(crate) walks: Walks,
    /// Moves the voices of whoever walks.
    pub(crate) walking: Option<Task<()>>,
    shares: share::Shares,
}

impl EventEmitter<Failed> for Voice {}

impl Voice {
    /// Starts with the shared picks and the volumes saved for a workspace in `dir`.
    pub fn new(
        changes: duplex_sync::Changes,
        me: PeerId,
        listed: Vec<VoiceRoom>,
        dir: &std::path::Path,
        workspace: Uuid,
    ) -> Self {
        Self {
            changes,
            me,
            listed,
            shared: Shared::load(dir.join(format!("voice-room-{workspace}.json"))),
            volumes: Volumes::load(dir.join(format!("voice-volumes-{workspace}.json"))),
            active_call: None,
            rooms: HashMap::new(),
            muted: false,
            deafened: false,
            mute_before_deafen: false,
            local_speaking: false,
            local_level: 0.0,
            engine: None,
            targets: Arc::new(RwLock::new(Vec::new())),
            notified_peers: HashSet::new(),
            event_task: None,
            local_tiles: HashMap::new(),
            walks: Default::default(),
            walking: None,
            shares: Default::default(),
        }
    }

    /// Total number of participants (including the local user if joined) in `call`.
    pub fn participant_count(&self, call: [u8; 16]) -> usize {
        let remote = self.rooms.get(&call).map_or(0, HashMap::len);
        remote + usize::from(self.active_call.is_some_and(|a| a.call == call))
    }

    pub fn is_in_call(&self, call: [u8; 16]) -> bool {
        self.active_call.is_some_and(|a| a.call == call)
    }

    /// Where you stand in the call you are in.
    pub fn local_tile(&self) -> Option<Tile> {
        self.local_tiles.get(&self.active_call?.call).copied()
    }

    /// Everyone else in the call you are in.
    pub fn peers_in_call(&self) -> impl Iterator<Item = PeerId> + '_ {
        self.active_call
            .and_then(|active| self.rooms.get(&active.call))
            .into_iter()
            .flat_map(|room| room.keys().copied())
    }

    /// How loud peers play in each of your ears, `1.0` being as sent.
    pub fn set_peer_gains(&self, gains: Vec<(PeerId, Ears)>) {
        if let Some(engine) = &self.engine {
            engine.set_peer_gains(gains);
        }
    }

    fn refresh_targets(&self) {
        let peers = self.peers_in_call().collect();
        if let Ok(mut guard) = self.targets.write() {
            *guard = peers;
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.changes.set_voice_frame_sink(None);
        self.changes.set_screen_frame_sink(None);
    }
}

pub(crate) fn broadcast_voice(
    changes: duplex_sync::Changes,
    peers: Vec<PeerId>,
    controls: Vec<VoiceControl>,
    executor: BackgroundExecutor,
) {
    if peers.is_empty() || controls.is_empty() {
        return;
    }
    executor
        .spawn(async move {
            for peer in peers {
                for control in &controls {
                    if let Err(err) = changes.send_voice_control(peer, control).await {
                        duplex_core::log_warn!("voice", "send control to {peer:?} failed: {err}");
                        break;
                    }
                }
            }
        })
        .detach();
}

impl Voice {
    /// Joins a voice room. Never called on its own: only the room's Join button joins.
    pub fn join(
        &mut self,
        call_bytes: [u8; 16],
        settings: &settings::AppSettings,
        cx: &mut Context<Self>,
    ) {
        if self.is_in_call(call_bytes) {
            return;
        }
        if self.active_call.is_some() {
            self.leave(cx);
        }
        let config = VoiceConfig {
            input_device: settings.voice_input_device.clone(),
            output_device: settings.voice_output_device.clone(),
            input_gain: settings.voice_input_gain_linear(),
            noise_suppression: settings.voice_noise_suppression,
            vad_threshold: settings.voice_vad_threshold_rms(),
            muted: self.muted,
            deafened: self.deafened,
            ..VoiceConfig::default()
        };

        let targets = Arc::clone(&self.targets);
        let send_changes = self.changes.clone();
        let engine = match VoiceEngine::start(
            config,
            Arc::new(move |seq, payload| {
                let Ok(guard) = targets.read() else {
                    return;
                };
                for &peer in guard.iter() {
                    let _ = send_changes.send_voice_frame(peer, call_bytes, seq, &payload);
                }
            }),
        ) {
            Ok(engine) => Arc::new(engine),
            Err(err) => {
                cx.emit(Failed(format!("Failed to start voice: {err}")));
                return;
            }
        };

        // Pre-apply mute state for any remote peers already in this room.
        if let Some(room) = self.rooms.get(&call_bytes) {
            for (&peer, state) in room {
                if state.muted {
                    engine.set_peer_muted(peer, true);
                }
            }
        }

        let sink_engine = Arc::downgrade(&engine);
        self.changes.set_voice_frame_sink(Some(Arc::new(move |frame| {
            if frame.call != call_bytes {
                return;
            }
            if let Some(engine) = sink_engine.upgrade() {
                engine.push_remote_frame(frame.peer, frame.seq, frame.payload);
            }
        })));

        self.active_call = Some(ActiveCall { call: call_bytes });
        // Back to where you last stood, unless someone is there now.
        let others: Vec<(PeerId, Option<Tile>)> = self.room_peers(call_bytes);
        let remembered = self.local_tiles.get(&call_bytes).copied();
        let mut people = others;
        people.push((self.me, remembered));
        if let Some(&(_, tile)) = self
            .shared
            .background(call_bytes)
            .place(&people)
            .iter()
            .find(|(p, _)| *p == self.me)
        {
            self.local_tiles.insert(call_bytes, tile);
        }
        self.local_speaking = false;
        self.local_level = 0.0;
        self.notified_peers.clear();
        self.refresh_targets();

        // Poll VoiceEvent receiver on GPUI's async task without blocking any thread.
        let events = engine.events().clone();
        let executor = cx.background_executor().clone();
        self.event_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                executor.timer(EVENT_POLL_INTERVAL).await;
                let mut batch = Vec::new();
                while let Ok(ev) = events.try_recv() {
                    batch.push(ev);
                }
                if !batch.is_empty() {
                    let res = weak.update(cx, |voice, cx| {
                        voice.apply_events(batch, cx);
                    });
                    if res.is_err() {
                        break;
                    }
                } else if weak.upgrade().is_none() {
                    break;
                }
            }
        }));

        self.engine = Some(engine);
        self.apply_person_volumes(cx);

        let peers = self.changes.voice_ready_peers();
        self.notified_peers.extend(peers.iter().copied());
        let controls = self.announcement(call_bytes);
        broadcast_voice(
            self.changes.clone(),
            peers,
            controls,
            cx.background_executor().clone(),
        );
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.active_call.take() else {
            return;
        };
        let call_bytes = active.call;
        self.leave_shares(cx);
        self.follow(cx);

        self.changes.set_voice_frame_sink(None);
        self.event_task = None;
        let engine = self.engine.take();
        self.local_speaking = false;
        self.local_level = 0.0;
        self.notified_peers.clear();
        self.refresh_targets();
        // Speaking only updates while we hear the call, so nobody is left mid-sentence.
        for room in self.rooms.values_mut() {
            for peer in room.values_mut() {
                peer.speaking = false;
            }
        }

        if let Some(engine) = engine {
            cx.background_executor()
                .spawn(async move {
                    drop(engine);
                })
                .detach();
        }

        let peers = self.changes.voice_ready_peers();
        broadcast_voice(
            self.changes.clone(),
            peers,
            vec![VoiceControl::Leave { call: call_bytes }],
            cx.background_executor().clone(),
        );
        cx.notify();
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let next = !self.muted;
        self.muted = next;
        // Unmuting while deafened also undeafens so mic state stays intuitive.
        let mut undeafened = false;
        if !next && self.deafened {
            self.deafened = false;
            undeafened = true;
            if let Some(engine) = &self.engine {
                engine.set_deafened(false);
            }
        }
        let mut controls = Vec::new();
        if let Some(active) = self.active_call {
            let call = active.call;
            if undeafened {
                controls.push(VoiceControl::Deafen { call, on: false });
            }
            controls.push(VoiceControl::Mute { call, on: next });
        }
        if next {
            self.local_speaking = false;
            self.local_level = 0.0;
        }
        if let Some(engine) = &self.engine {
            engine.set_muted(next);
        }
        if !controls.is_empty() {
            broadcast_voice(
                self.changes.clone(),
                self.changes.voice_ready_peers(),
                controls,
                cx.background_executor().clone(),
            );
        }
        cx.notify();
    }

    pub fn toggle_deafen(&mut self, cx: &mut Context<Self>) {
        let next = !self.deafened;
        self.deafened = next;

        let mute_changed = if next {
            self.mute_before_deafen = self.muted;
            if !self.muted {
                self.muted = true;
                self.local_speaking = false;
                self.local_level = 0.0;
                true
            } else {
                false
            }
        } else if self.muted != self.mute_before_deafen {
            self.muted = self.mute_before_deafen;
            true
        } else {
            false
        };

        if let Some(engine) = &self.engine {
            engine.set_deafened(next);
            if mute_changed {
                engine.set_muted(self.muted);
            }
        }

        if let Some(active) = self.active_call {
            let call = active.call;
            let mut controls = vec![VoiceControl::Deafen { call, on: next }];
            if mute_changed {
                controls.push(VoiceControl::Mute {
                    call,
                    on: self.muted,
                });
            }
            broadcast_voice(
                self.changes.clone(),
                self.changes.voice_ready_peers(),
                controls,
                cx.background_executor().clone(),
            );
        }
        cx.notify();
    }

    fn apply_events(&mut self, events: Vec<VoiceEvent>, cx: &mut Context<Self>) {
        let mut changed = false;
        for event in events {
            match event {
                VoiceEvent::Speaking { peer: None, active } => {
                    if self.local_speaking != active {
                        self.local_speaking = active;
                        changed = true;
                    }
                }
                VoiceEvent::Speaking {
                    peer: Some(peer),
                    active,
                } => {
                    if let Some(active_call) = self.active_call
                        && let Some(room) = self.rooms.get_mut(&active_call.call)
                        && let Some(state) = room.get_mut(&peer)
                        && state.speaking != active
                    {
                        state.speaking = active;
                        changed = true;
                    }
                }
                VoiceEvent::LocalLevel(level) => {
                    if (self.local_level - level).abs() > 0.0005
                        || (level == 0.0 && self.local_level != 0.0)
                    {
                        self.local_level = level;
                    }
                }
                VoiceEvent::Error(msg) => {
                    cx.emit(Failed(format!("Voice: {msg}")));
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Everything a peer needs to show you in a room: that you are in it, your mic and
    /// speaker state, and where you stand.
    fn announcement(&self, call: [u8; 16]) -> Vec<VoiceControl> {
        let mut controls = vec![VoiceControl::Join { call }];
        if self.muted {
            controls.push(VoiceControl::Mute { call, on: true });
        }
        if self.deafened {
            controls.push(VoiceControl::Deafen { call, on: true });
        }
        if let Some(tile) = self.local_tiles.get(&call) {
            controls.push(VoiceControl::Move {
                call,
                x: tile.x,
                y: tile.y,
            });
        }
        let sharing = self.sharing() == Sharing::Live;
        if sharing && self.is_in_call(call) {
            controls.push(VoiceControl::Share { call, on: true });
        }
        controls
    }

    /// The remote peers in a room with where they said they stand, in a fixed order so
    /// every peer resolves contested tiles the same way.
    pub fn room_peers(&self, call: [u8; 16]) -> Vec<(PeerId, Option<Tile>)> {
        let mut peers: Vec<(PeerId, Option<Tile>)> = self
            .rooms
            .get(&call)
            .map(|room| room.iter().map(|(&peer, state)| (peer, state.tile)).collect())
            .unwrap_or_default();
        peers.sort_by_key(|(peer, _)| peer.0);
        peers
    }

    /// Walks your bot to a free floor tile of the room you are in.
    pub fn move_to(&mut self, tile: Tile, cx: &mut Context<Self>) {
        let Some(active) = self.active_call else {
            return;
        };
        let background = self.shared.background(active.call);
        if !background.walkable(tile) || self.local_tile() == Some(tile) {
            return;
        }
        let others = self.room_peers(active.call);
        if background.place(&others).iter().any(|&(_, t)| t == tile) {
            return;
        }
        self.local_tiles.insert(active.call, tile);
        self.apply_person_volumes(cx);
        broadcast_voice(
            self.changes.clone(),
            self.changes.voice_ready_peers(),
            vec![VoiceControl::Move {
                call: active.call,
                x: tile.x,
                y: tile.y,
            }],
            cx.background_executor().clone(),
        );
        cx.notify();
    }

    pub fn drain_controls(&mut self, cx: &mut Context<Self>) {
        let controls = self.changes.take_voice_controls();
        if controls.is_empty() {
            return;
        }
        let mut targets_dirty = false;
        let mut reply_peers = Vec::new();
        for incoming in controls {
            let peer = incoming.peer;
            match incoming.control {
                VoiceControl::Join { call } => {
                    // Remove peer from any other room so each peer appears in one room.
                    let other_rooms: Vec<[u8; 16]> = self
                        .rooms
                        .keys()
                        .copied()
                        .filter(|&cid| cid != call)
                        .collect();
                    for other in other_rooms {
                        if let Some(room) = self.rooms.get_mut(&other) {
                            if room.remove(&peer).is_some()
                                && self.active_call.is_some_and(|a| a.call == other)
                            {
                                targets_dirty = true;
                                if let Some(engine) = &self.engine {
                                    engine.remove_peer(peer);
                                }
                            }
                            if room.is_empty() {
                                self.rooms.remove(&other);
                            }
                        }
                    }
                    self.rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default();
                    if self.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                        if self.notified_peers.insert(peer)
                            && self.changes.voice_ready(peer)
                        {
                            reply_peers.push(peer);
                        }
                    }
                }
                VoiceControl::Leave { call } => {
                    if let Some(room) = self.rooms.get_mut(&call) {
                        room.remove(&peer);
                        if room.is_empty() {
                            self.rooms.remove(&call);
                        }
                    }
                    if self.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                        if let Some(engine) = &self.engine {
                            engine.remove_peer(peer);
                        }
                    }
                }
                VoiceControl::Mute { call, on } => {
                    let entry = self
                        .rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default();
                    entry.muted = on;
                    if on {
                        entry.speaking = false;
                    }
                    if self.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                        if let Some(engine) = &self.engine {
                            engine.set_peer_muted(peer, on);
                        }
                    }
                }
                VoiceControl::Deafen { call, on } => {
                    let entry = self
                        .rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default();
                    entry.deafened = on;
                    if self.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                    }
                }
                VoiceControl::Background { call, scene, at } => {
                    self.hear_room_pick(call, Choice::Background, scene, at, cx);
                }
                VoiceControl::Positional { call, on, at } => {
                    self.hear_room_pick(call, Choice::Positional, on.into(), at, cx);
                }
                VoiceControl::Share { call, on } => self.hear_share(peer, call, on, cx),
                VoiceControl::Watch { call, on } => self.hear_watch(peer, call, on),
                VoiceControl::Move { call, x, y } => {
                    // Each control has its own stream, so a move can overtake the join it
                    // follows; like mute, it puts the peer in the room.
                    // Kept as sent: placement skips tiles this build has no room on.
                    self.rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default()
                        .tile = Some(Tile { x, y });
                    targets_dirty |= self.is_in_call(call);
                }
            }
        }
        if targets_dirty {
            self.refresh_targets();
            self.apply_person_volumes(cx);
            self.settle_shares(cx);
        }
        if !reply_peers.is_empty()
            && let Some(active) = self.active_call
        {
            let msg = self.announcement(active.call);
            broadcast_voice(
                self.changes.clone(),
                reply_peers,
                msg,
                cx.background_executor().clone(),
            );
        }
        cx.notify();
    }

    pub fn sync_presence(&mut self, cx: &mut Context<Self>) {
        self.tell_room_picks(cx);
        let mut offline_peers = HashSet::new();
        for room in self.rooms.values() {
            for &peer in room.keys() {
                if !self.changes.online(peer) {
                    offline_peers.insert(peer);
                }
            }
        }
        for &peer in &self.notified_peers {
            if !self.changes.online(peer) {
                offline_peers.insert(peer);
            }
        }

        let mut targets_dirty = false;
        if !offline_peers.is_empty() {
            for peer in &offline_peers {
                self.notified_peers.remove(peer);
                if let Some(engine) = &self.engine {
                    engine.remove_peer(*peer);
                }
            }
            let empty_rooms: Vec<[u8; 16]> = self
                .rooms
                .iter_mut()
                .filter_map(|(&cid, room)| {
                    let before = room.len();
                    room.retain(|peer, _| !offline_peers.contains(peer));
                    if room.len() != before
                        && self.active_call.is_some_and(|a| a.call == cid)
                    {
                        targets_dirty = true;
                    }
                    room.is_empty().then_some(cid)
                })
                .collect();
            for cid in empty_rooms {
                self.rooms.remove(&cid);
            }
        }
        if targets_dirty {
            self.refresh_targets();
            // Whoever wanted the tile of someone who left stands there now.
            self.apply_person_volumes(cx);
            self.settle_shares(cx);
        }

        if let Some(active) = self.active_call {
            let new_peers: Vec<PeerId> = self
                .changes
                .voice_ready_peers()
                .into_iter()
                .filter(|peer| self.notified_peers.insert(*peer))
                .collect();
            if !new_peers.is_empty() {
                let controls = self.announcement(active.call);
                broadcast_voice(
                    self.changes.clone(),
                    new_peers,
                    controls,
                    cx.background_executor().clone(),
                );
            }
        }
    }

    /// Takes over the rooms as they are now. Someone may have deleted the one you are in.
    pub fn set_rooms(&mut self, rooms: Vec<VoiceRoom>, cx: &mut Context<Self>) {
        if rooms == self.listed {
            return;
        }
        self.listed = rooms;
        if let Some(active) = self.active_call
            && !self.listed.iter().any(|room| voice_room::call_of(room.id) == active.call)
        {
            self.leave(cx);
        }
        // A pick that someone made before may be for a room that only now arrived.
        self.tell_room_picks(cx);
    }

    pub fn has_engine(&self) -> bool {
        self.engine.is_some()
    }

    /// Changes the running call's devices and levels, if there is one.
    pub fn with_engine(&self, change: impl FnOnce(&VoiceEngine)) {
        if let Some(engine) = &self.engine {
            change(engine);
        }
    }
}
