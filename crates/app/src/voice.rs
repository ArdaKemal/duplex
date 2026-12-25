//! Voice call state and integration between `duplex-sync` transport and
//! `duplex-voice` audio engine. All network broadcasts and engine teardown run
//! on GPUI's background executor so the UI thread never blocks.

use super::*;
use crate::voice_room::Choice;
use duplex_rooms::Tile;
use duplex_sync::VoiceControl;
use duplex_voice::{Ears, InputLevelMonitor, VoiceConfig, VoiceEngine, VoiceEvent};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
    time::Duration,
};

const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(25);
const METER_POLL_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteVoicePeer {
    pub muted: bool,
    pub deafened: bool,
    pub speaking: bool,
    /// Where they said they stand, once they have.
    pub tile: Option<Tile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveCall {
    pub call: [u8; 16],
}

pub struct VoiceState {
    pub active_call: Option<ActiveCall>,
    pub rooms: HashMap<[u8; 16], HashMap<PeerId, RemoteVoicePeer>>,
    pub muted: bool,
    pub deafened: bool,
    mute_before_deafen: bool,
    pub local_speaking: bool,
    pub local_level: f32,
    /// Smoothed live input level in dBFS for the Settings -> Voice threshold meter.
    pub meter_level_db: f32,
    engine: Option<Arc<VoiceEngine>>,
    /// Standalone capture monitor used when Settings -> Voice is open outside a call.
    meter_monitor: Option<Arc<InputLevelMonitor>>,
    meter_task: Option<Task<()>>,
    /// Remote peers currently in `active_call`, read by the audio worker thread.
    targets: Arc<RwLock<Vec<PeerId>>>,
    /// Peers we have already announced `Join` to for the current call.
    notified_peers: HashSet<PeerId>,
    event_task: Option<Task<()>>,
    /// Where you last stood in each room, so rejoining puts you back there.
    local_tiles: HashMap<[u8; 16], Tile>,
}

impl Default for VoiceState {
    fn default() -> Self {
        Self {
            active_call: None,
            rooms: HashMap::new(),
            muted: false,
            deafened: false,
            mute_before_deafen: false,
            local_speaking: false,
            local_level: 0.0,
            meter_level_db: f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB),
            engine: None,
            meter_monitor: None,
            meter_task: None,
            targets: Arc::new(RwLock::new(Vec::new())),
            notified_peers: HashSet::new(),
            event_task: None,
            local_tiles: HashMap::new(),
        }
    }
}

impl VoiceState {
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

    /// Synchronously clears the frame sink and stops the engine on teardown.
    pub fn shutdown_sync(&mut self, changes: &duplex_sync::Changes) {
        changes.set_voice_frame_sink(None);
        self.event_task = None;
        self.meter_task = None;
        self.meter_monitor.take();
        self.engine.take();
        self.active_call = None;
        self.local_speaking = false;
        self.local_level = 0.0;
        self.meter_level_db = f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB);
        self.notified_peers.clear();
        self.refresh_targets();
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

impl View {
    /// Joins a voice room. Never called on its own: only the room's Join button joins.
    pub(super) fn join_voice(&mut self, call_bytes: [u8; 16], cx: &mut Context<Self>) {
        if self.voice.is_in_call(call_bytes) {
            return;
        }
        if self.voice.active_call.is_some() {
            self.leave_voice(cx);
        }
        let config = VoiceConfig {
            input_device: self.app_settings.voice_input_device.clone(),
            output_device: self.app_settings.voice_output_device.clone(),
            input_gain: self.app_settings.voice_input_gain_linear(),
            vad_threshold: self.app_settings.voice_vad_threshold_rms(),
            muted: self.voice.muted,
            deafened: self.voice.deafened,
            ..VoiceConfig::default()
        };

        let targets = Arc::clone(&self.voice.targets);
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
                self.error = Some(format!("Failed to start voice: {err}"));
                cx.notify();
                return;
            }
        };

        // Pre-apply mute state for any remote peers already in this room.
        if let Some(room) = self.voice.rooms.get(&call_bytes) {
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

        self.voice.active_call = Some(ActiveCall { call: call_bytes });
        // Back to where you last stood, unless someone is there now.
        let others: Vec<(PeerId, Option<Tile>)> = self.voice_room_peers(call_bytes);
        let remembered = self.voice.local_tiles.get(&call_bytes).copied();
        let mut people = others;
        people.push((self.peer, remembered));
        if let Some(&(_, tile)) = self
            .room_plan(call_bytes)
            .place(&people)
            .iter()
            .find(|(p, _)| *p == self.peer)
        {
            self.voice.local_tiles.insert(call_bytes, tile);
        }
        self.voice.local_speaking = false;
        self.voice.local_level = 0.0;
        self.voice.notified_peers.clear();
        self.voice.refresh_targets();

        // Poll VoiceEvent receiver on GPUI's async task without blocking any thread.
        let events = engine.events().clone();
        let executor = cx.background_executor().clone();
        self.voice.event_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                executor.timer(EVENT_POLL_INTERVAL).await;
                let mut batch = Vec::new();
                while let Ok(ev) = events.try_recv() {
                    batch.push(ev);
                }
                if !batch.is_empty() {
                    let res = weak.update(cx, |view, cx| {
                        view.apply_voice_events(batch, cx);
                    });
                    if res.is_err() {
                        break;
                    }
                } else if weak.upgrade().is_none() {
                    break;
                }
            }
        }));

        self.voice.engine = Some(engine);
        self.apply_person_volumes();
        self.sync_voice_meter(cx);

        let peers = self.changes.voice_ready_peers();
        self.voice.notified_peers.extend(peers.iter().copied());
        let controls = self.voice_announcement(call_bytes);
        broadcast_voice(
            self.changes.clone(),
            peers,
            controls,
            cx.background_executor().clone(),
        );
        cx.notify();
    }

    pub(super) fn leave_voice(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.voice.active_call.take() else {
            return;
        };
        let call_bytes = active.call;

        self.changes.set_voice_frame_sink(None);
        self.voice.event_task = None;
        let engine = self.voice.engine.take();
        self.voice.local_speaking = false;
        self.voice.local_level = 0.0;
        self.voice.notified_peers.clear();
        self.voice.refresh_targets();
        // Speaking only updates while we hear the call, so nobody is left mid-sentence.
        for room in self.voice.rooms.values_mut() {
            for peer in room.values_mut() {
                peer.speaking = false;
            }
        }
        self.sync_voice_room_ticker(cx);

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
        self.sync_voice_meter(cx);
        cx.notify();
    }

    pub(super) fn toggle_voice_mute(&mut self, cx: &mut Context<Self>) {
        let next = !self.voice.muted;
        self.voice.muted = next;
        // Unmuting while deafened also undeafens so mic state stays intuitive.
        let mut undeafened = false;
        if !next && self.voice.deafened {
            self.voice.deafened = false;
            undeafened = true;
            if let Some(engine) = &self.voice.engine {
                engine.set_deafened(false);
            }
        }
        let mut controls = Vec::new();
        if let Some(active) = self.voice.active_call {
            let call = active.call;
            if undeafened {
                controls.push(VoiceControl::Deafen { call, on: false });
            }
            controls.push(VoiceControl::Mute { call, on: next });
        }
        if next {
            self.voice.local_speaking = false;
            self.voice.local_level = 0.0;
        }
        if let Some(engine) = &self.voice.engine {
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

    pub(super) fn toggle_voice_deafen(&mut self, cx: &mut Context<Self>) {
        let next = !self.voice.deafened;
        self.voice.deafened = next;

        let mute_changed = if next {
            self.voice.mute_before_deafen = self.voice.muted;
            if !self.voice.muted {
                self.voice.muted = true;
                self.voice.local_speaking = false;
                self.voice.local_level = 0.0;
                true
            } else {
                false
            }
        } else if self.voice.muted != self.voice.mute_before_deafen {
            self.voice.muted = self.voice.mute_before_deafen;
            true
        } else {
            false
        };

        if let Some(engine) = &self.voice.engine {
            engine.set_deafened(next);
            if mute_changed {
                engine.set_muted(self.voice.muted);
            }
        }

        if let Some(active) = self.voice.active_call {
            let call = active.call;
            let mut controls = vec![VoiceControl::Deafen { call, on: next }];
            if mute_changed {
                controls.push(VoiceControl::Mute {
                    call,
                    on: self.voice.muted,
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

    pub(super) fn set_voice_input_device(
        &mut self,
        device_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.app_settings.voice_input_device = device_id.clone();
        if let Some(engine) = &self.voice.engine {
            engine.set_input_device(device_id.clone());
        }
        if let Some(monitor) = &self.voice.meter_monitor {
            monitor.set_input_device(device_id);
        }
        if let Err(e) = self.app_settings.save(&self.data_dir) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.notify();
    }

    pub(super) fn set_voice_output_device(
        &mut self,
        device_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.app_settings.voice_output_device = device_id.clone();
        if let Some(engine) = &self.voice.engine {
            engine.set_output_device(device_id);
        }
        if let Err(e) = self.app_settings.save(&self.data_dir) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.notify();
    }

    pub(super) fn set_voice_input_gain(
        &mut self,
        gain_pct: u16,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        let clamped = gain_pct.min(crate::settings::MAX_VOICE_INPUT_GAIN);
        self.app_settings.voice_input_gain = clamped;
        let linear = self.app_settings.voice_input_gain_linear();
        if let Some(engine) = &self.voice.engine {
            engine.set_input_gain(linear);
        }
        if let Some(monitor) = &self.voice.meter_monitor {
            monitor.set_input_gain(linear);
        }
        if save {
            if let Err(e) = self.app_settings.save(&self.data_dir) {
                if let Some(ui) = self.settings.as_mut() {
                    ui.error = Some(format!("Failed to save settings: {e}"));
                }
            } else if let Some(ui) = self.settings.as_mut() {
                ui.error = None;
            }
        }
        cx.notify();
    }

    pub(super) fn set_voice_vad_threshold_db(
        &mut self,
        threshold_db: i8,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        let clamped = threshold_db.clamp(
            crate::settings::MIN_VOICE_VAD_THRESHOLD_DB,
            crate::settings::MAX_VOICE_VAD_THRESHOLD_DB,
        );
        self.app_settings.voice_vad_threshold_db = clamped;
        if let Some(engine) = &self.voice.engine {
            engine.set_vad_threshold(self.app_settings.voice_vad_threshold_rms());
        }
        if save {
            if let Err(e) = self.app_settings.save(&self.data_dir) {
                if let Some(ui) = self.settings.as_mut() {
                    ui.error = Some(format!("Failed to save settings: {e}"));
                }
            } else if let Some(ui) = self.settings.as_mut() {
                ui.error = None;
            }
        }
        cx.notify();
    }

    pub(super) fn is_voice_settings_visible(&self) -> bool {
        self.screen == Screen::Settings
            && self
                .settings
                .as_ref()
                .is_some_and(|ui| ui.category == crate::settings::SettingsCategory::Voice)
    }

    pub(super) fn stop_voice_meter(&mut self, cx: &mut Context<Self>) {
        self.voice.meter_task = None;
        if let Some(monitor) = self.voice.meter_monitor.take() {
            cx.background_executor()
                .spawn(async move {
                    drop(monitor);
                })
                .detach();
        }
        self.voice.meter_level_db = f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB);
    }

    pub(super) fn sync_voice_meter(&mut self, cx: &mut Context<Self>) {
        if !self.is_voice_settings_visible() {
            self.stop_voice_meter(cx);
            return;
        }

        if self.voice.engine.is_some() {
            // Reuse the active call's capture stream rather than opening a second one.
            if let Some(monitor) = self.voice.meter_monitor.take() {
                cx.background_executor()
                    .spawn(async move {
                        drop(monitor);
                    })
                    .detach();
            }
        } else if self.voice.meter_monitor.is_none() {
            match InputLevelMonitor::start(
                self.app_settings.voice_input_device.clone(),
                self.app_settings.voice_input_gain_linear(),
            ) {
                Ok(monitor) => {
                    self.voice.meter_monitor = Some(Arc::new(monitor));
                }
                Err(err) => {
                    duplex_core::log_warn!("voice", "failed to start input level monitor: {err}");
                }
            }
        }

        if self.voice.meter_task.is_none() {
            let executor = cx.background_executor().clone();
            self.voice.meter_task = Some(cx.spawn(async move |weak, cx| {
                loop {
                    executor.timer(METER_POLL_INTERVAL).await;
                    let res = weak.update(cx, |view, cx| {
                        let rms = if view.voice.engine.is_some() {
                            if view.voice.muted {
                                0.0
                            } else {
                                view.voice.local_level
                            }
                        } else {
                            view.voice
                                .meter_monitor
                                .as_ref()
                                .map_or(0.0, |m| m.level())
                        };
                        view.update_voice_meter_level(rms, cx);
                    });
                    if res.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn update_voice_meter_level(&mut self, rms: f32, cx: &mut Context<Self>) {
        let min_db = f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB);
        let target_db = crate::settings::rms_to_db(rms);
        let prev = self.voice.meter_level_db;
        let next = if target_db >= prev {
            prev + (target_db - prev) * 0.75
        } else {
            let decayed = prev + (target_db - prev) * 0.22;
            if decayed < min_db + 0.3 && target_db <= min_db {
                min_db
            } else {
                decayed
            }
        };
        if (next - prev).abs() > 0.15 || (next == min_db && prev != min_db) {
            self.voice.meter_level_db = next;
            cx.notify();
        }
    }

    fn apply_voice_events(&mut self, events: Vec<VoiceEvent>, cx: &mut Context<Self>) {
        let mut changed = false;
        for event in events {
            match event {
                VoiceEvent::Speaking { peer: None, active } => {
                    if self.voice.local_speaking != active {
                        self.voice.local_speaking = active;
                        changed = true;
                    }
                }
                VoiceEvent::Speaking {
                    peer: Some(peer),
                    active,
                } => {
                    if let Some(active_call) = self.voice.active_call
                        && let Some(room) = self.voice.rooms.get_mut(&active_call.call)
                        && let Some(state) = room.get_mut(&peer)
                        && state.speaking != active
                    {
                        state.speaking = active;
                        changed = true;
                    }
                }
                VoiceEvent::LocalLevel(level) => {
                    if (self.voice.local_level - level).abs() > 0.0005
                        || (level == 0.0 && self.voice.local_level != 0.0)
                    {
                        self.voice.local_level = level;
                    }
                }
                VoiceEvent::Error(msg) => {
                    self.error = Some(format!("Voice: {msg}"));
                    changed = true;
                }
            }
        }
        if changed {
            self.sync_voice_room_ticker(cx);
            cx.notify();
        }
    }

    /// Everything a peer needs to show you in a room: that you are in it, your mic and
    /// speaker state, and where you stand.
    fn voice_announcement(&self, call: [u8; 16]) -> Vec<VoiceControl> {
        let mut controls = vec![VoiceControl::Join { call }];
        if self.voice.muted {
            controls.push(VoiceControl::Mute { call, on: true });
        }
        if self.voice.deafened {
            controls.push(VoiceControl::Deafen { call, on: true });
        }
        if let Some(tile) = self.voice.local_tiles.get(&call) {
            controls.push(VoiceControl::Move {
                call,
                x: tile.x,
                y: tile.y,
            });
        }
        controls
    }

    /// The remote peers in a room with where they said they stand, in a fixed order so
    /// every peer resolves contested tiles the same way.
    pub(super) fn voice_room_peers(&self, call: [u8; 16]) -> Vec<(PeerId, Option<Tile>)> {
        let mut peers: Vec<(PeerId, Option<Tile>)> = self
            .voice
            .rooms
            .get(&call)
            .map(|room| room.iter().map(|(&peer, state)| (peer, state.tile)).collect())
            .unwrap_or_default();
        peers.sort_by_key(|(peer, _)| peer.0);
        peers
    }

    /// Walks your bot to a free floor tile of the room you are in.
    pub(super) fn move_in_voice_room(&mut self, tile: Tile, cx: &mut Context<Self>) {
        let Some(active) = self.voice.active_call else {
            return;
        };
        let plan = self.room_plan(active.call);
        if !plan.walkable(tile) || self.voice.local_tile() == Some(tile) {
            return;
        }
        let others = self.voice_room_peers(active.call);
        if plan.place(&others).iter().any(|&(_, t)| t == tile) {
            return;
        }
        self.voice.local_tiles.insert(active.call, tile);
        self.apply_person_volumes();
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

    pub(super) fn drain_voice_controls(&mut self, cx: &mut Context<Self>) {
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
                        .voice
                        .rooms
                        .keys()
                        .copied()
                        .filter(|&cid| cid != call)
                        .collect();
                    for other in other_rooms {
                        if let Some(room) = self.voice.rooms.get_mut(&other) {
                            if room.remove(&peer).is_some()
                                && self.voice.active_call.is_some_and(|a| a.call == other)
                            {
                                targets_dirty = true;
                                if let Some(engine) = &self.voice.engine {
                                    engine.remove_peer(peer);
                                }
                            }
                            if room.is_empty() {
                                self.voice.rooms.remove(&other);
                            }
                        }
                    }
                    self.voice
                        .rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default();
                    if self.voice.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                        if self.voice.notified_peers.insert(peer)
                            && self.changes.voice_ready(peer)
                        {
                            reply_peers.push(peer);
                        }
                    }
                }
                VoiceControl::Leave { call } => {
                    if let Some(room) = self.voice.rooms.get_mut(&call) {
                        room.remove(&peer);
                        if room.is_empty() {
                            self.voice.rooms.remove(&call);
                        }
                    }
                    if self.voice.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                        if let Some(engine) = &self.voice.engine {
                            engine.remove_peer(peer);
                        }
                    }
                }
                VoiceControl::Mute { call, on } => {
                    let entry = self
                        .voice
                        .rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default();
                    entry.muted = on;
                    if on {
                        entry.speaking = false;
                    }
                    if self.voice.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                        if let Some(engine) = &self.voice.engine {
                            engine.set_peer_muted(peer, on);
                        }
                    }
                }
                VoiceControl::Deafen { call, on } => {
                    let entry = self
                        .voice
                        .rooms
                        .entry(call)
                        .or_default()
                        .entry(peer)
                        .or_default();
                    entry.deafened = on;
                    if self.voice.active_call.is_some_and(|a| a.call == call) {
                        targets_dirty = true;
                    }
                }
                VoiceControl::Background { call, scene, at } => {
                    self.hear_room_pick(call, Choice::Background, scene, at, cx);
                }
                VoiceControl::Positional { call, on, at } => {
                    self.hear_room_pick(call, Choice::Positional, on.into(), at, cx);
                }
                VoiceControl::Move { call, x, y } => {
                    // Each control has its own stream, so a move can overtake the join it
                    // follows; like mute, it puts the peer in the room.
                    // Kept as sent: placement skips tiles this build's plan has no room on.
                    if x < duplex_rooms::MAX_COLS && y < duplex_rooms::MAX_ROWS {
                        let tile = Tile { x, y };
                        self.voice
                            .rooms
                            .entry(call)
                            .or_default()
                            .entry(peer)
                            .or_default()
                            .tile = Some(tile);
                        targets_dirty |= self.voice.is_in_call(call);
                    }
                }
            }
        }
        if targets_dirty {
            self.voice.refresh_targets();
            self.apply_person_volumes();
        }
        if !reply_peers.is_empty()
            && let Some(active) = self.voice.active_call
        {
            let msg = self.voice_announcement(active.call);
            broadcast_voice(
                self.changes.clone(),
                reply_peers,
                msg,
                cx.background_executor().clone(),
            );
        }
        cx.notify();
    }

    pub(super) fn sync_voice_presence(&mut self, cx: &mut Context<Self>) {
        self.tell_room_picks(cx);
        let mut offline_peers = HashSet::new();
        for room in self.voice.rooms.values() {
            for &peer in room.keys() {
                if !self.changes.online(peer) {
                    offline_peers.insert(peer);
                }
            }
        }
        for &peer in &self.voice.notified_peers {
            if !self.changes.online(peer) {
                offline_peers.insert(peer);
            }
        }

        let mut targets_dirty = false;
        if !offline_peers.is_empty() {
            for peer in &offline_peers {
                self.voice.notified_peers.remove(peer);
                if let Some(engine) = &self.voice.engine {
                    engine.remove_peer(*peer);
                }
            }
            let empty_rooms: Vec<[u8; 16]> = self
                .voice
                .rooms
                .iter_mut()
                .filter_map(|(&cid, room)| {
                    let before = room.len();
                    room.retain(|peer, _| !offline_peers.contains(peer));
                    if room.len() != before
                        && self.voice.active_call.is_some_and(|a| a.call == cid)
                    {
                        targets_dirty = true;
                    }
                    room.is_empty().then_some(cid)
                })
                .collect();
            for cid in empty_rooms {
                self.voice.rooms.remove(&cid);
            }
        }
        if targets_dirty {
            self.voice.refresh_targets();
            // Whoever wanted the tile of someone who left stands there now.
            self.apply_person_volumes();
        }

        if let Some(active) = self.voice.active_call {
            let new_peers: Vec<PeerId> = self
                .changes
                .voice_ready_peers()
                .into_iter()
                .filter(|peer| self.voice.notified_peers.insert(*peer))
                .collect();
            if !new_peers.is_empty() {
                let controls = self.voice_announcement(active.call);
                broadcast_voice(
                    self.changes.clone(),
                    new_peers,
                    controls,
                    cx.background_executor().clone(),
                );
            }
        }
    }
}
