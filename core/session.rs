//! One interface's private conversation with one camera.
//!
//! The desktop window and the bar dropdown each start `venusctl watch` (or
//! `venusctl demo`) and exchange lines with it over its standard streams.
//! There is no listener, no service and nothing left running afterwards.
//!
//! A request is a JSON object on one line of at most 4096 bytes, with the
//! operation as `op` and a `seq` greater than that of the request before:
//!
//! ```text
//! {"seq":1,"op":"set","key":"zoom","value":2}
//! ```
//!
//! The bare lines `ready` (the last picture has been drawn) and `close` take
//! no number. Closing standard input is the same as `close`.
//!
//! A reply is the whole state as one JSON object, written whenever it
//! changes, with the `seq` of the last request it reflects; `@` and a base64
//! JPEG for each preview picture; or `{"event":"unplugged"}` once the camera
//! has been removed.
//!
//! Only these typed operations cross the pipe: no file names, shell commands
//! or raw camera messages. Anything else ends the session with status 2. An
//! operation the camera cannot take right now is ignored.
//!
//! A fault in this program ends the session with status 101, the one Rust
//! gives a panic, once the panic has been reported on standard error.

use crate::{
    camera::{self, Outcome},
    controls,
    device::Device,
    firmware::{self, Listing},
    i18n::{self, tr},
    json::{self, Q, num, same},
    microphone, presets,
    preview::{self, Capture, Transcoder},
    videomodes::VideoModes,
};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs,
    io::{self, Read, Write},
    os::fd::RawFd,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const LINE: usize = 4096;
const HISTORY: usize = 80;
// The status of a session which a fault in this program has ended.
const FAULT: i32 = 101;
// How long a session which has to leave waits for work with the camera.
const GRACE: Duration = Duration::from_millis(2500);

enum Event {
    /// Every whole line of one read, so a burst is taken in as one.
    Input(Vec<Vec<u8>>),
    Overlong,
    Closed,
    Signal,
    Hotplug,
    Camera(Outcome),
    Details(Value),
    Modes(VideoModes),
    Firmware(u64, Listing),
    Authorized(bool),
    Picture(String),
    Stream(String),
    /// A worker died of a bug in this program and will never answer.
    Fault(Work),
    /// A session ending after a fault has waited long enough for the camera.
    Overdue,
}

/// What is done away from the conversation, on a thread of its own.
#[derive(Clone, Copy)]
enum Work {
    Camera,
    Details,
    Modes,
    Firmware,
}

/// Applies a change to the camera's settings and reads them back: the
/// camera itself, the simulated one, or a stand-in for either in tests.
type Exchange = fn(&Device, &Value, &Value) -> Outcome;

// Work which would hold up the conversation is done on a thread of its own
// and answered with an event. A worker which dies of a bug in this program
// says so instead, after the panic has been reported as usual: nothing else
// would ever end the wait for its answer. Unwinding has by then released
// whatever the worker held of the camera.
fn worker(events: &Sender<Event>, work: Work, task: impl FnOnce() -> Event + Send + 'static) {
    let events = events.clone();
    thread::spawn(move || {
        let answer = panic::catch_unwind(AssertUnwindSafe(task)).unwrap_or(Event::Fault(work));
        let _ = events.send(answer);
    });
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Refresh {},
    Details {},
    CheckFirmware {},
    Modes {},
    Start {},
    Stop {},
    Undo {},
    Redo {},
    Access {},
    Recall {
        slot: i32,
    },
    Resolution {
        id: String,
    },
    Size {
        width: u32,
        height: u32,
    },
    Mic {
        key: String,
        value: i32,
    },
    Set {
        key: String,
        value: f64,
    },
    Auto {
        key: String,
        value: bool,
    },
    Place {
        key: String,
        x: f64,
        y: f64,
    },
    Tone {
        index: i32,
        channel: String,
        value: i32,
    },
    Save {
        slot: i32,
        name: String,
        replace: bool,
    },
}

struct Edit {
    before: Value,
    after: Value,
}

fn empty(value: &Value) -> bool {
    value.as_object().is_none_or(|members| members.is_empty())
}

fn object(value: Value) -> Value {
    if value.is_object() {
        value
    } else {
        json::object()
    }
}

struct Session {
    events: Sender<Event>,
    out: Box<dyn FnMut(&str) -> bool>,
    demo: bool,
    config: Option<PathBuf>,

    device: Device,
    exchange: Exchange,
    state: Value,
    request: Value,
    queued: Value,
    action: i32,
    working: bool,
    pending_scan: bool,
    had_camera: bool,
    error: String,
    past: Vec<Edit>,
    future: Vec<Edit>,
    saved: [Value; 3],
    names: [String; 3],
    info: Value,
    inspected: Device,
    inspecting: bool,
    listing: Listing,
    checking: bool,
    check: u64,
    authorization: Option<Arc<Mutex<Child>>>,

    modes: VideoModes,
    queried: Device,
    pending_mode: String,
    loading: bool,
    resume: bool,
    simulated: bool,
    capture: Option<Capture>,
    preview_error: String,
    size: (u32, u32),
    shown: Option<(u32, u32)>,
    transcoder: Option<Transcoder>,
    awaiting: bool,

    seq: i32,
    camera: i32,
    code: i32,
    closing: bool,
    dirty: bool,
    last: String,
}

impl Session {
    fn new(
        demo: bool,
        config: Option<PathBuf>,
        events: Sender<Event>,
        out: Box<dyn FnMut(&str) -> bool>,
    ) -> Self {
        Self {
            events,
            out,
            demo,
            config,
            device: Device::default(),
            exchange: if demo {
                |_, state, patch| camera::demo(state, patch)
            } else {
                camera::run
            },
            state: json::object(),
            request: json::object(),
            queued: json::object(),
            action: 0,
            working: false,
            pending_scan: false,
            had_camera: false,
            error: String::new(),
            past: Vec::new(),
            future: Vec::new(),
            saved: [json::object(), json::object(), json::object()],
            names: Default::default(),
            info: json::object(),
            inspected: Device::default(),
            inspecting: false,
            listing: Listing::default(),
            checking: false,
            check: 0,
            authorization: None,
            modes: VideoModes::default(),
            queried: Device::default(),
            pending_mode: String::new(),
            loading: false,
            resume: false,
            simulated: false,
            capture: None,
            preview_error: String::new(),
            size: preview::SIZE,
            shown: None,
            transcoder: Transcoder::new(),
            awaiting: false,
            seq: 0,
            camera: 0,
            code: 0,
            closing: false,
            dirty: false,
            last: String::new(),
        }
    }

    // ---- What the interface is told.

    fn online(&self) -> bool {
        !empty(&self.state)
    }
    fn editing(&self) -> bool {
        self.working && self.action == 0 && self.request.entries().len() == 1
    }
    fn can_undo(&self) -> bool {
        !self.past.is_empty() && self.online() && !self.working
    }
    fn can_redo(&self) -> bool {
        !self.future.is_empty() && self.online() && !self.working
    }
    fn running(&self) -> bool {
        self.resume
            || self.simulated
            || self
                .capture
                .as_ref()
                .is_some_and(|capture| !capture.interrupted())
    }
    fn configuring(&self) -> bool {
        self.loading || !self.pending_mode.is_empty()
    }

    // Show the most recent gesture while the camera is still verifying a
    // previous one. Presets and undo always use the confirmed state instead.
    fn controls(&self) -> Value {
        let mut display = self.state.clone();
        if self.editing() {
            let patch = if empty(&self.queued) {
                &self.request
            } else {
                &self.queued
            };
            if let Some((key, target)) = patch.entries().next() {
                let mut record = object(self.state[key].clone());
                for field in ["cur", "isAuto", "cx", "cy"] {
                    if record.has(field) && target.has(field) {
                        json::set(&mut record, field, target[field].clone());
                    }
                }
                json::set(&mut display, key, record);
            }
        }
        display
    }

    // Compare confirmed settings. Automatic measurements and tracking can
    // change while a preset is active, just as they can during readback.
    fn matches(&self) -> Vec<bool> {
        let matched =
            |preset: &Value| !empty(preset) && controls::mismatches(&self.state, preset).is_empty();
        self.saved
            .iter()
            .map(|preset| self.online() && matched(preset))
            .collect()
    }

    fn needs_access(&self) -> bool {
        if self.demo || self.working || self.online() || self.device.hid.is_empty() {
            return false;
        }
        let Ok(path) = CString::new(self.device.hid.as_bytes()) else {
            return false;
        };
        // SAFETY: `path` is a valid NUL-terminated string for the call.
        let denied = unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::W_OK) } < 0;
        denied && io::Error::last_os_error().raw_os_error() == Some(libc::EACCES)
    }

    fn snapshot(&self) -> Value {
        json!({
            "seq": self.seq,
            "camera": self.camera,
            "demo": self.demo,
            "controls": self.controls(),
            "details": self.info,
            "readingDetails": self.inspecting,
            "firmwareUpdate": self.listing.compare(self.info["firmware"].text()),
            "online": self.online(),
            "busy": self.working,
            "cropPending": self.editing() && self.request.has("crop"),
            "canUndo": self.can_undo(),
            "canRedo": self.can_redo(),
            "needsAccess": self.needs_access(),
            "authorizing": self.authorization.is_some(),
            "error": self.error,
            "presets": self.names,
            "matches": self.matches(),
            "video": self.device.video,
            "hid": self.device.hid,
            "running": self.running(),
            "configuring": self.configuring(),
            "previewError": self.preview_error,
            "videoModes": self.modes.json(),
        })
    }

    fn write(&mut self, line: &str) {
        if !(self.out)(line) {
            self.finish();
        }
    }

    // One snapshot for everything that changed since the last one.
    fn settle(&mut self) {
        if !self.running() {
            self.awaiting = false;
        }
        if !self.dirty || self.closing {
            return;
        }
        self.dirty = false;
        let line = json::compact(&self.snapshot());
        if line != self.last {
            self.write(&line);
            self.last = line;
        }
    }

    // Complete a final gesture, including any coalesced crop edit, before
    // leaving. A queued USB write must finish and release the device.
    fn finish(&mut self) {
        self.closing = true;
        self.stop();
    }
    fn idle(&self) -> bool {
        (!self.working || self.authorization.is_some()) && !self.configuring() && !self.inspecting
    }
    fn shutdown(&mut self) {
        if let Some(capture) = self.capture.take() {
            capture.interrupt();
            capture.join();
        }
        if let Some(child) = self.authorization.take() {
            let mut child = child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    // ---- Requests.

    fn handle(&mut self, event: Event) {
        match event {
            Event::Input(lines) => lines.iter().for_each(|line| self.input(line)),
            Event::Overlong if !self.closing => {
                self.code = 2;
                self.finish();
            }
            Event::Closed | Event::Signal if !self.closing => self.finish(),
            Event::Overlong | Event::Closed | Event::Signal | Event::Hotplug | Event::Overdue => {}
            Event::Camera(outcome) => self.finished(outcome),
            Event::Details(info) => self.details_read(info),
            Event::Modes(modes) => self.modes_read(modes),
            Event::Firmware(check, listing) if check == self.check => {
                self.checking = false;
                self.listing = listing;
                self.dirty = true;
            }
            Event::Firmware(..) => {}
            Event::Authorized(granted) => self.authorized(granted),
            Event::Picture(line) => self.picture(line),
            Event::Stream(error) => self.stream_ended(error),
            Event::Fault(work) => self.fault(work),
        }
    }

    // A worker which died leaves a question nothing will ever answer, and the
    // interface would show busy for good. The session ends with a failure
    // status instead, as the original's process did when a task failed, and
    // the interface offers to start again. It leaves the way it always does:
    // the capture is stopped in order, and work another thread has on its way
    // to the camera gets a moment to finish rather than being cut off.
    fn fault(&mut self, work: Work) {
        match work {
            Work::Camera => self.working = false,
            Work::Details => self.inspecting = false,
            Work::Modes => self.loading = false,
            // Leaving never waits for the listing.
            Work::Firmware => {}
        }
        if self.code != FAULT {
            self.code = FAULT;
            let events = self.events.clone();
            thread::spawn(move || {
                thread::sleep(GRACE);
                let _ = events.send(Event::Overdue);
            });
        }
        self.finish();
    }

    fn input(&mut self, line: &[u8]) {
        if self.closing {
            return;
        }
        match line.trim_ascii() {
            b"close" => return self.finish(),
            b"ready" => {
                self.awaiting = false;
                if let Some(capture) = &self.capture {
                    capture.drawn();
                }
                return self.bars();
            }
            _ => {}
        }
        let request = json::parse(line)
            .filter(Value::is_object)
            .and_then(|mut request| {
                let seq = json::take(&mut request, "seq").int(-1);
                let request = serde_json::from_value(request).ok()?;
                (seq > self.seq).then_some((seq, request))
            });
        let accepted = request.is_some_and(|(seq, request)| {
            let known = self.dispatch(request);
            if known {
                self.seq = seq;
                self.dirty = true;
            }
            known
        });
        if !accepted {
            self.code = 2;
            self.finish();
        }
    }

    // False for a request no interface should send. One which only comes too
    // late, for a control the camera has just withdrawn, is ignored.
    fn dispatch(&mut self, request: Request) -> bool {
        let slot = |slot: i32| (1..=3).contains(&slot);
        match request {
            Request::Refresh {} => self.refresh(),
            Request::Details {} => self.read_details(),
            Request::CheckFirmware {} => self.check_firmware(),
            Request::Modes {} => self.refresh_modes(),
            Request::Start {} if self.configuring() => {}
            Request::Start {} => self.start(),
            Request::Stop {} => self.stop(),
            Request::Undo {} => self.undo(),
            Request::Redo {} => self.redo(),
            Request::Access {} => self.request_access(),
            Request::Recall { slot: number } if slot(number) => self.recall(number),
            Request::Resolution { id } if !id.is_empty() && id.encode_utf16().count() <= 32 => {
                self.set_resolution(&id)
            }
            Request::Size { width, height } => self.resize(width, height),
            Request::Mic { key, value } if microphone::accepts(&key, value) => {
                self.set_microphone(&key, value)
            }
            Request::Set { key, value } if !["spot", "tone", "crop"].contains(&key.as_str()) => {
                if self.state[&key].has("cur") {
                    self.set_value(&key, value);
                }
            }
            Request::Auto { key, value } => {
                if self.state[&key].has("isAuto") && self.controls()[&key]["isAuto"].int(0) < 2 {
                    self.set_auto(&key, value);
                }
            }
            Request::Place { key, x, y } if key == "crop" || key == "spot" => {
                self.place(&key, x, y)
            }
            Request::Tone {
                index,
                channel,
                value,
            } if (0..24).contains(&index)
                && match channel.as_str() {
                    "open" => value == 0 || value == 1,
                    "phase" | "saturation" | "value" => (-100..=100).contains(&value),
                    _ => false,
                } =>
            {
                self.set_tone(index, &channel, value);
            }
            Request::Save {
                slot: number,
                name,
                replace,
            } if slot(number) => self.save(number, &name, replace),
            _ => return false,
        }
        true
    }

    // ---- The camera's settings.

    fn refresh(&mut self) {
        self.scan(true);
    }

    fn scan(&mut self, force: bool) {
        if self.working {
            self.pending_scan = true;
            return;
        }
        let devices = if self.demo {
            vec![Device {
                serial: "example".into(),
                model: "Demo".into(),
                ..Device::default()
            }]
        } else {
            Device::discover(Path::new("/sys/class"))
        };
        // Keep a manually opened diagnostic window usable while waiting for
        // its first device. A failed HID read is not a physical removal.
        let removed = self.had_camera && devices.is_empty();
        self.had_camera = !self.demo && !devices.is_empty();
        let next = if devices.len() == 1 {
            devices[0].clone()
        } else {
            Device::default()
        };
        let unchanged = self.device == next;
        if unchanged && !force && self.online() {
            return;
        }
        if !unchanged {
            self.device = next;
            self.state = json::object();
            self.info = json::object();
            self.check += 1;
            self.checking = false;
            self.listing = Listing::default();
            self.past.clear();
            self.future.clear();
            self.camera_changed();
        }
        self.read_names();
        if devices.len() != 1 {
            self.error = if devices.is_empty() {
                tr("Connect a VenusLiv Air with a USB data cable.")
            } else {
                tr("Connect one VenusLiv Air at a time.")
            };
            self.dirty = true;
            if removed && !self.closing {
                self.write(r#"{"event":"unplugged"}"#);
            }
            return;
        }
        self.submit(json::object(), 0);
    }

    fn submit(&mut self, patch: Value, history: i32) {
        if self.working || (!empty(&patch) && !self.online()) {
            return;
        }
        self.request = patch.clone();
        self.action = history;
        self.working = true;
        self.error.clear();
        self.dirty = true;
        let (device, state, exchange) = (self.device.clone(), self.state.clone(), self.exchange);
        worker(&self.events, Work::Camera, move || {
            Event::Camera(exchange(&device, &state, &patch))
        });
    }

    fn finished(&mut self, result: Outcome) {
        let mut before = controls::snapshot(&self.state);
        self.state = object(result.state);
        self.working = false;
        self.error = result.error.clone();
        if !empty(&self.request) && self.online() {
            let after = controls::snapshot(&self.state);
            let keys: Vec<String> = controls::affected(&self.request)
                .into_iter()
                .filter(|key| {
                    let changed = !same(&before[key], &after[key])
                        || (key == "shutter" && self.request.has("flicker"));
                    changed
                        && before.has(key)
                        && after.has(key)
                        && (key != "spot" || self.request.has(key))
                })
                .collect();
            let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
            if self.action == -1 && self.error.is_empty() {
                self.future.extend(self.past.pop());
            } else if self.action == 1 && self.error.is_empty() {
                self.past.extend(self.future.pop());
            } else if !keys.is_empty() {
                self.past.push(Edit {
                    before: controls::subset(&before, &keys),
                    after: controls::subset(&after, &keys),
                });
                if self.past.len() > HISTORY {
                    self.past.remove(0);
                }
                self.future.clear();
            }
        } else if self.online() {
            if self.state["face"]["cur"].int(0) == 1 {
                json::take(&mut before, "spot");
            }
            if !empty(&before) && !controls::mismatches(&self.state, &before).is_empty() {
                self.future.clear();
                self.past.clear();
            }
        }
        if result.uncertain {
            self.error = tr("Change unverified. Refresh to check the camera. %1")
                .replace("%1", &result.error);
        }
        if !empty(&self.queued) {
            let more = std::mem::replace(&mut self.queued, json::object());
            if !self.pending_scan && self.error.is_empty() && self.online() {
                return self.submit(more, 0);
            }
        }
        if self.pending_scan {
            self.pending_scan = false;
            self.scan(false);
        }
        self.dirty = true;
    }

    // Keep at most one follow-up for the same control. Older targets would
    // make a fast sequence of drags play back after the pointer had stopped.
    fn edit(&mut self, key: &str, patch: Value) {
        if self.editing() && self.request.has(key) {
            if same(
                &patch,
                if empty(&self.queued) {
                    &self.request
                } else {
                    &self.queued
                },
            ) {
                return;
            }
            self.queued = if same(&patch, &self.request) {
                json::object()
            } else {
                patch
            };
            self.dirty = true;
            return;
        }
        self.submit(patch, 0);
    }

    fn set_value(&mut self, key: &str, number: f64) {
        if !self.state.has(key) || !number.is_finite() {
            return;
        }
        let automatic = self.state[key]["isAuto"].int(2);
        let patch = controls::change(
            &self.state,
            key,
            number,
            if automatic == 0 { 1 } else { -1 },
        );
        self.edit(key, patch);
    }

    fn set_auto(&mut self, key: &str, automatic: bool) {
        if self.state.has(key) {
            let current = self.state[key]["cur"].double(0.0);
            let patch = controls::change(&self.state, key, current, if automatic { 0 } else { 1 });
            self.submit(patch, 0);
        }
    }

    fn place(&mut self, key: &str, x: f64, y: f64) {
        if !self.state.has(key) || !x.is_finite() || !y.is_finite() {
            return;
        }
        let patch = controls::position(&self.state, key, x, y);
        if key != "crop" {
            return self.submit(patch, 0);
        }
        let (crop, target) = (&self.state[key], &patch[key]);
        if !self.working && same(&crop["cx"], &target["cx"]) && same(&crop["cy"], &target["cy"]) {
            return;
        }
        self.edit(key, patch);
    }

    fn set_tone(&mut self, index: i32, channel: &str, value: i32) {
        if self.state.has("tone") {
            let patch = controls::tone(&self.state, index, channel, value);
            self.submit(patch, 0);
        }
    }

    fn undo(&mut self) {
        if self.can_undo() {
            let patch = self
                .past
                .last()
                .map(|edit| edit.before.clone())
                .unwrap_or_default();
            self.submit(patch, -1);
        }
    }

    fn redo(&mut self) {
        if self.can_redo() {
            let patch = self
                .future
                .last()
                .map(|edit| edit.after.clone())
                .unwrap_or_default();
            self.submit(patch, 1);
        }
    }

    // ---- Presets.

    fn file(&self, slot: i32) -> PathBuf {
        presets::path(&self.device.serial, slot, self.config.as_deref())
    }

    fn read_names(&mut self) {
        for slot in 1..=3 {
            let file = self.file(slot);
            let read = presets::read(&file);
            let index = slot as usize - 1;
            self.names[index] = match &read {
                Err(_) if file.exists() => tr("Unreadable preset"),
                Err(_) => String::new(),
                Ok(data) => data["name"].text().to_owned(),
            };
            self.saved[index] = object(
                read.map(|mut data| json::take(&mut data, "settings"))
                    .unwrap_or_default(),
            );
        }
    }

    fn save(&mut self, slot: i32, name: &str, overwrite: bool) {
        if !self.online() || self.working {
            return;
        }
        self.error = presets::save(&self.file(slot), name, &self.state, overwrite)
            .err()
            .unwrap_or_default();
        if self.error.is_empty() {
            self.read_names();
        }
        self.dirty = true;
    }

    fn recall(&mut self, slot: i32) {
        if !self.online() || self.working || self.names[slot as usize - 1].is_empty() {
            return;
        }
        match presets::read(&self.file(slot)) {
            Ok(mut data) => {
                self.error.clear();
                self.submit(object(json::take(&mut data, "settings")), 0);
            }
            Err(error) => {
                self.error = error;
                self.dirty = true;
            }
        }
    }

    // ---- Device details, the microphone and the firmware listing.

    fn read_details(&mut self) {
        if !self.inspecting && (self.demo || !self.device.video.is_empty()) {
            self.inspect("", -1);
        }
    }

    fn set_microphone(&mut self, key: &str, value: i32) {
        if !self.inspecting && self.info["microphone"][format!("{key}Writable")].flag(false) {
            self.inspect(key, value);
        }
    }

    fn inspect(&mut self, key: &str, value: i32) {
        self.inspected = self.device.clone();
        self.inspecting = true;
        if !key.is_empty() {
            // Optimistic display until the sound card confirms this one edit.
            let mut mic = object(self.info["microphone"].clone());
            json::set(
                &mut mic,
                key,
                if key == "mute" {
                    Value::Bool(value != 0)
                } else {
                    num(f64::from(value))
                },
            );
            json::set(&mut self.info, "microphone", mic);
        }
        self.dirty = true;
        let (camera, previous, demo) = (self.device.clone(), self.info.clone(), self.demo);
        let key = key.to_owned();
        worker(&self.events, Work::Details, move || {
            // A mixer edit must neither query HID nor touch the imaging history.
            let mut info = match (key.is_empty(), demo) {
                (false, _) => previous.clone(),
                (true, true) => camera::demo_details(),
                (true, false) => camera::details(&camera),
            };
            let mic = if demo {
                microphone::demo(&object(previous["microphone"].clone()), &key, value)
            } else {
                microphone::run(&camera, &key, value)
            };
            json::set(&mut info, "microphone", mic);
            Event::Details(info)
        });
    }

    fn details_read(&mut self, info: Value) {
        self.inspecting = false;
        if self.inspected == self.device {
            self.info = info;
        } else if empty(&self.info) && !self.device.video.is_empty() {
            self.read_details();
        }
        self.dirty = true;
    }

    // Only the public, model-specific catalogue is fetched. The installed
    // version stays local and is compared again after a device refresh.
    fn check_firmware(&mut self) {
        if self.checking || !(self.demo || !self.device.video.is_empty()) {
            return;
        }
        self.dirty = true;
        if self.demo {
            self.listing = firmware::demo();
            return;
        }
        self.listing = Listing {
            state: firmware::State::Checking,
            ..Listing::default()
        };
        self.checking = true;
        let check = self.check;
        worker(&self.events, Work::Firmware, move || {
            Event::Firmware(check, firmware::fetch())
        });
    }

    // ---- Permission to use the camera's controls until it is unplugged.

    fn request_access(&mut self) {
        if !self.needs_access() || !Device::discover(Path::new("/sys/class")).contains(&self.device)
        {
            return;
        }
        // The stable link disappears on removal. A recycled hidraw number could
        // otherwise refer to an unrelated device while authentication is pending.
        let mut links: Vec<PathBuf> = fs::read_dir("/dev/input/by-id")
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|link| {
                let name = link.file_name().unwrap_or_default().to_string_lossy();
                name.len() >= 16 && name.starts_with("usb-") && name.ends_with("-if04-hidraw")
            })
            .collect();
        links.sort();
        self.dirty = true;
        let Some(link) = links.into_iter().find(|link| {
            fs::canonicalize(link).is_ok_and(|node| node == Path::new(&self.device.hid))
        }) else {
            self.error = tr("No stable control link. Install the Venus udev rule and reconnect.");
            return;
        };
        // SAFETY: getuid cannot fail.
        let user = unsafe { libc::getuid() };
        let prompt = Command::new("/usr/bin/pkexec")
            .args(["/usr/bin/setfacl", "-m", &format!("u:{user}:rw")])
            .arg(link)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(child) = prompt else {
            self.error = tr("Cannot start the system authentication prompt.");
            return;
        };
        self.working = true;
        self.error.clear();
        let child = Arc::new(Mutex::new(child));
        self.authorization = Some(child.clone());
        let events = self.events.clone();
        thread::spawn(move || {
            loop {
                let status = child
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .try_wait();
                match status {
                    Ok(None) => thread::sleep(Duration::from_millis(50)),
                    done => {
                        break drop(events.send(Event::Authorized(
                            done.is_ok_and(|status| status.is_some_and(|code| code.success())),
                        )));
                    }
                }
            }
        });
    }

    fn authorized(&mut self, granted: bool) {
        self.authorization = None;
        self.working = false;
        if granted {
            self.refresh();
        } else {
            self.error = tr("USB access was not granted.");
            self.dirty = true;
        }
    }

    // ---- Capture modes and the live preview.

    fn camera_changed(&mut self) {
        self.camera += 1;
        self.pending_mode.clear();
        self.stop();
        self.modes = VideoModes::default();
        self.refresh_modes();
    }

    fn refresh_modes(&mut self) {
        if !self.configuring() {
            self.query(String::new());
        }
    }

    fn query(&mut self, id: String) {
        if self.demo {
            self.modes = VideoModes::demo(&id, self.modes.current);
            self.dirty = true;
        } else if !self.device.video.is_empty() {
            self.queried = self.device.clone();
            self.loading = true;
            self.dirty = true;
            let camera = self.device.clone();
            worker(&self.events, Work::Modes, move || {
                Event::Modes(VideoModes::run(&camera, &id))
            });
        }
    }

    fn modes_read(&mut self, modes: VideoModes) {
        self.loading = false;
        if self.queried != self.device {
            return self.refresh_modes();
        }
        self.modes = modes;
        self.dirty = true;
        if std::mem::take(&mut self.resume) {
            self.start();
        }
    }

    fn set_resolution(&mut self, id: &str) {
        let current = &self.modes.current;
        if self.configuring() || id == current.id() || id == current.fourcc() {
            return;
        }
        let known = self
            .modes
            .formats(&current.id())
            .iter()
            .any(|format| format == id)
            || self.modes.choices.iter().any(|mode| mode.id() == id);
        if !known {
            return;
        }
        if !self.preview_error.is_empty() {
            self.preview_error.clear();
            self.dirty = true;
        }
        if self.capture.is_none() {
            return self.query(id.to_owned());
        }
        // Release only our own stream before changing the format. Keep its last
        // picture visible during the switch. Stop or unplug cancels the restart.
        self.resume = self.running();
        self.pending_mode = id.to_owned();
        self.dirty = true;
        if let Some(capture) = &self.capture {
            capture.interrupt();
        }
    }

    fn start(&mut self) {
        if self.capture.is_some() || (!self.demo && self.device.video.is_empty()) {
            return;
        }
        self.preview_error.clear();
        self.dirty = true;
        if self.demo {
            // Each start draws the chart once. A start that arrives while a
            // picture is still on its way adds nothing to it.
            self.simulated = true;
            if !self.awaiting {
                self.shown = None;
            }
            return self.bars();
        }
        let (pictures, ended) = (self.events.clone(), self.events.clone());
        let picture = move |line| drop(pictures.send(Event::Picture(line)));
        let ended = move |error| drop(ended.send(Event::Stream(error)));
        self.capture = Some(Capture::start(
            self.device.clone(),
            self.size,
            picture,
            ended,
        ));
    }

    fn stop(&mut self) {
        self.resume = false;
        self.simulated = false;
        if let Some(capture) = &self.capture {
            capture.interrupt();
        }
        self.preview_error.clear();
        self.dirty = true;
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.size = preview::bounded(width, height);
        if let Some(capture) = &self.capture {
            capture.resize(self.size);
        }
        self.bars();
    }

    // No file, local web server or camera in the interface. A preview is
    // opt-in, with one compressed picture in flight at a time. A picture which
    // arrives while the last one is still being drawn is dropped, as the first
    // of a stream restarted for another resolution may be. The capture reads
    // on once the interface has said `ready`.
    fn picture(&mut self, line: String) {
        if !self.closing
            && !self.awaiting
            && self
                .capture
                .as_ref()
                .is_some_and(|capture| !capture.interrupted())
        {
            self.awaiting = true;
            self.write(&line);
        }
    }

    fn bars(&mut self) {
        if self.closing || self.awaiting || !self.simulated || self.shown == Some(self.size) {
            return;
        }
        let size = self.size;
        if let Some(line) = self
            .transcoder
            .as_mut()
            .and_then(|transcoder| transcoder.bars(size).map(preview::line))
        {
            self.shown = Some(size);
            self.awaiting = true;
            self.write(&line);
        }
    }

    fn stream_ended(&mut self, error: String) {
        let Some(capture) = self.capture.take() else {
            return;
        };
        if !capture.interrupted() {
            self.preview_error = error;
        }
        capture.join();
        if !self.pending_mode.is_empty() {
            let id = std::mem::take(&mut self.pending_mode);
            return self.query(id);
        }
        self.dirty = true;
    }
}

fn serve(mut session: Session, inbox: &Receiver<Event>) -> i32 {
    session.refresh();
    if session.camera == 0 {
        session.refresh_modes();
    }
    session.camera = 0;
    session.dirty = true;
    let mut rescan: Option<Instant> = None;
    'session: loop {
        session.settle();
        if session.closing && session.idle() {
            break;
        }
        let received = match rescan {
            Some(due) => inbox.recv_deadline(due),
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let mut event = match received {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => {
                rescan = None;
                session.scan(false);
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        // Everything already waiting is answered with one snapshot.
        loop {
            match event {
                // Device nodes appear in bursts. Look once they have settled.
                Event::Hotplug => rescan = Some(Instant::now() + Duration::from_millis(300)),
                // The camera has had its moment since the fault. Never linger.
                Event::Overdue => break 'session,
                event => session.handle(event),
            }
            match inbox.try_recv() {
                Ok(next) => event = next,
                Err(_) => break,
            }
        }
    }
    session.shutdown();
    session.code
}

// Whole lines as they arrive. A line longer than the limit ends the reading.
// So does a failed read, but not one from a pipe which was left non-blocking
// and has nothing yet: `wait` returns when it is worth reading again.
fn requests(mut input: impl Read, wait: impl Fn() -> bool, events: &Sender<Event>) {
    let mut buffer = Vec::new();
    let mut block = [0u8; 4096];
    loop {
        match input.read(&mut block) {
            Ok(0) => break,
            Ok(count) => buffer.extend_from_slice(&block[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && wait() => continue,
            Err(_) => break,
        }
        let (mut lines, mut overlong) = (Vec::new(), false);
        while !buffer.is_empty() && !overlong {
            match buffer.iter().position(|&byte| byte == b'\n') {
                None if buffer.len() <= LINE => break,
                Some(end) if end <= LINE => lines.push(buffer.drain(..=end).take(end).collect()),
                _ => overlong = true,
            }
        }
        if !lines.is_empty() && events.send(Event::Input(lines)).is_err() {
            return;
        }
        if overlong {
            return drop(events.send(Event::Overlong));
        }
    }
    let _ = events.send(Event::Closed);
}

// Wait until the descriptor has something to read or has reached its end.
// False when no waiting can be done.
fn readable(fd: RawFd) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd for the call.
    let ready = unsafe { libc::poll(&mut poll, 1, -1) };
    ready >= 0 || io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
}

// What a file manager, udev or a permission change does to a device node.
fn hotplug(events: &Sender<Event>) {
    const MASK: u32 =
        libc::IN_ATTRIB | libc::IN_MOVE | libc::IN_CREATE | libc::IN_DELETE | libc::IN_DELETE_SELF;
    // SAFETY: plain system calls on a descriptor this function owns.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC);
        if fd < 0 {
            return;
        }
        for directory in [c"/dev", c"/dev/input/by-id"] {
            libc::inotify_add_watch(fd, directory.as_ptr(), MASK);
        }
        let mut buffer = [0u8; 4096];
        loop {
            let count = libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len());
            let interrupted =
                count < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted;
            if (count <= 0 && !interrupted) || (count > 0 && events.send(Event::Hotplug).is_err()) {
                break;
            }
        }
        libc::close(fd);
    }
}

/// Serve one interface over the standard streams until it closes them.
pub fn run(demo: bool) -> i32 {
    // Interfaces talk over a pipe. A terminal or a file is a mistake.
    // SAFETY: fstat fills the zeroed structure it is given.
    let kind = unsafe {
        let mut input: libc::stat = std::mem::zeroed();
        if libc::fstat(libc::STDIN_FILENO, &mut input) != 0 {
            return 2;
        }
        input.st_mode & libc::S_IFMT
    };
    if kind != libc::S_IFIFO && kind != libc::S_IFSOCK {
        return 2;
    }
    i18n::follow();
    let (events, inbox) = unbounded();
    let input = events.clone();
    thread::spawn(move || requests(io::stdin().lock(), || readable(libc::STDIN_FILENO), &input));
    if !demo {
        let watcher = events.clone();
        thread::spawn(move || hotplug(&watcher));
    }
    if let Ok(mut signals) =
        signal_hook::iterator::Signals::new([libc::SIGTERM, libc::SIGINT, libc::SIGHUP])
    {
        let stop = events.clone();
        thread::spawn(move || {
            if signals.forever().next().is_some() {
                // Finish what the camera was asked to do, but never linger.
                let _ = stop.send(Event::Signal);
                thread::sleep(GRACE);
                std::process::exit(1);
            }
        });
    }
    let out = |line: &str| {
        let mut out = io::stdout().lock();
        out.write_all(json::ascii(line).as_bytes())
            .and_then(|()| out.write_all(b"\n"))
            .and_then(|()| out.flush())
            .is_ok()
    };
    serve(Session::new(demo, None, events, Box::new(out)), &inbox)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use crossbeam_channel::TryRecvError;
    use std::{
        collections::VecDeque,
        os::fd::{AsRawFd, FromRawFd},
        sync::atomic::{AtomicU32, Ordering},
    };

    const PATIENCE: Duration = Duration::from_secs(10);

    /// The interface's end of a session with the simulated camera.
    struct Remote {
        events: Sender<Event>,
        lines: Receiver<String>,
        server: Option<thread::JoinHandle<i32>>,
        folder: PathBuf,
        seq: i32,
        line: String,
        pictures: Vec<(usize, usize)>,
        acknowledge: bool,
    }

    impl Remote {
        fn start() -> Self {
            Self::after(&[])
        }

        /// A session which finds these requests waiting as it starts, so
        /// they are read before the camera has answered anything.
        fn after(requests: &[(&str, Value)]) -> Self {
            Self::with(requests, |_| {})
        }

        /// The same, with something about the session arranged beforehand.
        fn with(requests: &[(&str, Value)], prepare: fn(&mut Session)) -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "venusctl-session-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            );
            let folder = std::env::temp_dir().join(name);
            fs::create_dir_all(&folder).unwrap();
            let (events, inbox) = unbounded();
            let (out, lines) = unbounded();
            let (sender, config) = (events.clone(), folder.clone());
            let mut remote = Self {
                events,
                lines,
                server: None,
                folder,
                seq: 0,
                line: String::new(),
                pictures: Vec::new(),
                acknowledge: true,
            };
            if !requests.is_empty() {
                let lines: Vec<String> = requests
                    .iter()
                    .map(|(op, fields)| remote.line(op, fields.clone()))
                    .collect();
                remote.write(&lines.iter().map(String::as_str).collect::<Vec<_>>());
            }
            remote.server = Some(thread::spawn(move || {
                let out = move |line: &str| out.send(line.to_owned()).is_ok();
                let mut session = Session::new(true, Some(config), sender, Box::new(out));
                prepare(&mut session);
                serve(session, &inbox)
            }));
            remote
        }

        /// A started session whose camera has been read.
        fn online() -> (Self, Value) {
            let mut remote = Self::start();
            let state = remote.settled();
            assert!(state["online"].flag(false), "{state}");
            (remote, state)
        }

        /// Lines the way one read of the pipe delivers them.
        fn write(&self, lines: &[&str]) {
            let lines = lines.iter().map(|line| line.as_bytes().to_vec()).collect();
            self.events.send(Event::Input(lines)).unwrap();
        }

        fn line(&mut self, op: &str, fields: Value) -> String {
            self.seq += 1;
            let mut request = json!({"seq": self.seq, "op": op});
            for (key, value) in fields.entries() {
                json::set(&mut request, key, value.clone());
            }
            json::compact(&request)
        }

        /// One request and the state once the camera has answered it.
        fn ask(&mut self, op: &str, fields: Value) -> Value {
            self.burst(&[(op, fields)])
        }

        /// Several requests which arrive together.
        fn burst(&mut self, requests: &[(&str, Value)]) -> Value {
            let lines: Vec<String> = requests
                .iter()
                .map(|(op, fields)| self.line(op, fields.clone()))
                .collect();
            self.write(&lines.iter().map(String::as_str).collect::<Vec<_>>());
            self.settled()
        }

        fn next(&mut self, patience: Duration) -> Option<String> {
            let line = self.lines.recv_timeout(patience).ok()?;
            if let Some(picture) = line.strip_prefix('@') {
                let header = turbojpeg::read_header(&STANDARD.decode(picture).unwrap()).unwrap();
                self.pictures.push((header.width, header.height));
                if self.acknowledge {
                    self.write(&["ready"]);
                }
            }
            Some(line)
        }

        fn settled(&mut self) -> Value {
            loop {
                let line = self.next(PATIENCE).expect("the session answers");
                if line.starts_with('@') {
                    continue;
                }
                let state = json::parse(line.as_bytes()).expect("a state is JSON");
                if state["seq"].int(-1) == self.seq
                    && !state["busy"].flag(true)
                    && !state["readingDetails"].flag(true)
                {
                    self.line = line;
                    return state;
                }
            }
        }

        /// Everything else the session writes within a moment.
        fn quiet(&mut self) -> Vec<String> {
            std::iter::from_fn(|| self.next(Duration::from_millis(150))).collect()
        }

        /// Wait until the session has sent this many pictures, however busy
        /// the machine is, and then for anything it sends beyond them.
        fn drawn(&mut self, pictures: usize) {
            while self.pictures.len() < pictures {
                self.next(PATIENCE).expect("the session sends a picture");
            }
            self.quiet();
        }

        /// The exit status, and what was still written on the way out.
        fn code(mut self) -> (i32, Vec<String>) {
            let mut rest = Vec::new();
            let deadline = Instant::now() + PATIENCE;
            loop {
                match self.lines.recv_deadline(deadline) {
                    Ok(line) => rest.push(line),
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => panic!("the session is still running"),
                }
            }
            (self.server.take().unwrap().join().unwrap(), rest)
        }

        fn close(self) -> i32 {
            self.write(&["close"]);
            self.code().0
        }
    }

    impl Drop for Remote {
        fn drop(&mut self) {
            let _ = self.events.send(Event::Closed);
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    fn zoom(state: &Value) -> f64 {
        state["controls"]["zoom"]["cur"].double(0.0)
    }

    #[test]
    fn the_first_state_describes_the_camera() {
        let (mut remote, state) = Remote::online();
        const KEYS: [&str; 23] = [
            "authorizing",
            "busy",
            "camera",
            "canRedo",
            "canUndo",
            "configuring",
            "controls",
            "cropPending",
            "demo",
            "details",
            "error",
            "firmwareUpdate",
            "hid",
            "matches",
            "needsAccess",
            "online",
            "presets",
            "previewError",
            "readingDetails",
            "running",
            "seq",
            "video",
            "videoModes",
        ];
        assert_eq!(state.keys(), KEYS);
        // Interfaces compare whole lines, so the bytes are stable too.
        let places: Vec<usize> = KEYS
            .iter()
            .map(|key| remote.line.find(&format!("\"{key}\":")).unwrap())
            .collect();
        assert!(places.is_sorted() && !remote.line.contains(": ") && !remote.line.contains('\n'));
        assert_eq!(json::compact(&state), remote.line);

        assert!(
            state["demo"].flag(false)
                && !state["running"].flag(true)
                && !state["configuring"].flag(true)
        );
        assert_eq!((state["seq"].int(-1), state["camera"].int(-1)), (0, 0));
        assert!(empty(&state["details"]) && empty(&state["firmwareUpdate"]));
        assert_eq!(state["presets"], json!(["", "", ""]));
        assert_eq!(state["matches"], json!([false, false, false]));
        assert_eq!(zoom(&state), 1.0);
        assert_eq!(state["videoModes"]["current"]["id"].text(), "1920x1080@30");
        assert!(
            state["error"].text().is_empty()
                && !state["canUndo"].flag(true)
                && !state["needsAccess"].flag(true)
        );
        assert!(remote.pictures.is_empty());

        // A request which changes nothing still says that it was read.
        let mut same = remote.ask("refresh", json!({}));
        assert_eq!(json::take(&mut same, "seq"), json!(1));
        json::set(&mut same, "seq", json!(0));
        assert!(same == state);
        assert_eq!(remote.close(), 0);
    }

    #[test]
    fn edits_are_read_back_and_can_be_undone() {
        let (mut remote, _) = Remote::online();
        let saved = remote.ask("save", json!({"slot": 1, "name": "Wide", "replace": false}));
        assert_eq!(saved["presets"], json!(["Wide", "", ""]));
        assert_eq!(saved["matches"], json!([true, false, false]));
        let refused = remote.ask(
            "save",
            json!({"slot": 1, "name": "Never", "replace": false}),
        );
        assert!(!refused["error"].text().is_empty());
        assert_eq!(refused["presets"][0].text(), "Wide");

        let closer = remote.ask("set", json!({"key": "zoom", "value": 2}));
        assert_eq!(zoom(&closer), 2.0);
        assert_eq!(closer["matches"], json!([false, false, false]));
        assert!(closer["canUndo"].flag(false) && closer["error"].text().is_empty());
        let moved = remote.ask("place", json!({"key": "crop", "x": 0.68, "y": 0.65}));
        assert_eq!(moved["controls"]["crop"]["cx"].int(0), 2611);
        assert!(!moved["cropPending"].flag(true));
        assert_eq!(
            remote.ask("undo", json!({}))["controls"]["crop"]["cx"].int(0),
            1920
        );

        let undone = remote.ask("undo", json!({}));
        assert_eq!(zoom(&undone), 1.0);
        assert!(
            undone["matches"][0].flag(false)
                && undone["canRedo"].flag(false)
                && !undone["canUndo"].flag(true)
        );
        assert_eq!(zoom(&remote.ask("redo", json!({}))), 2.0);
        assert_eq!(zoom(&remote.ask("recall", json!({"slot": 1}))), 1.0);

        let beyond = remote.ask("set", json!({"key": "zoom", "value": 8}));
        assert!(!beyond["error"].text().is_empty());
        assert_eq!(zoom(&beyond), 1.0);

        // A preset damaged behind the session's back is reported, not applied.
        fs::write(presets::path("example", 1, Some(&remote.folder)), "{bad").unwrap();
        let damaged = remote.ask("recall", json!({"slot": 1}));
        assert!(!damaged["error"].text().is_empty());
        assert_eq!(zoom(&damaged), 1.0);
        assert_eq!(remote.close(), 0);
    }

    #[test]
    fn a_burst_keeps_the_first_and_the_newest_target() {
        let (mut remote, _) = Remote::online();
        let to = |value: f64| ("set", json!({"key": "zoom", "value": value}));
        assert_eq!(
            zoom(&remote.burst(&[to(1.5), to(2.0), to(2.5), to(3.0)])),
            3.0
        );
        assert_eq!(zoom(&remote.ask("refresh", json!({}))), 3.0);
        assert_eq!(zoom(&remote.ask("undo", json!({}))), 1.5);
        assert_eq!(zoom(&remote.ask("undo", json!({}))), 1.0);
        let start = remote.ask("undo", json!({}));
        assert!(
            zoom(&start) == 1.0 && !start["canUndo"].flag(true) && start["canRedo"].flag(false)
        );
        assert_eq!(zoom(&remote.ask("redo", json!({}))), 1.5);
        let end = remote.ask("redo", json!({}));
        assert!(zoom(&end) == 3.0 && !end["canRedo"].flag(true));

        // Only the control being edited takes a follow-up.
        let set = |key: &str, value: i32| ("set", json!({"key": key, "value": value}));
        let mixed = remote.burst(&[
            set("contrast", 10),
            set("saturation", 20),
            set("sharpness", 30),
        ]);
        let now = |key: &str| mixed["controls"][key]["cur"].int(0);
        assert_eq!(
            (now("contrast"), now("saturation"), now("sharpness")),
            (10, 4, 42)
        );
        assert_eq!(zoom(&remote.burst(&[to(2.0), ("undo", json!({}))])), 2.0);
        let unsaved = remote.burst(&[
            to(2.5),
            (
                "save",
                json!({"slot": 1, "name": "During", "replace": false}),
            ),
        ]);
        assert!(
            zoom(&unsaved) == 2.5
                && unsaved["presets"][0].text().is_empty()
                && unsaved["error"].text().is_empty()
        );

        // The newest target equals the one on its way: nothing follows it.
        assert_eq!(zoom(&remote.burst(&[to(1.4), to(1.6), to(1.4)])), 1.4);
        assert_eq!(zoom(&remote.ask("undo", json!({}))), 2.5);

        // A refresh waits for the edit before it. An edit never waits for a refresh.
        assert_eq!(zoom(&remote.burst(&[("refresh", json!({})), to(3.5)])), 2.5);
        assert_eq!(zoom(&remote.burst(&[to(3.5), ("refresh", json!({}))])), 3.5);

        let place = |x: f64, y: f64| ("place", json!({"key": "crop", "x": x, "y": y}));
        let dragged = remote.burst(&[place(0.2, 0.2), place(0.8, 0.8), place(0.5, 0.9)]);
        let centre = |state: &Value| {
            (
                state["controls"]["crop"]["cx"].int(0),
                state["controls"]["crop"]["cy"].int(0),
            )
        };
        assert_eq!(centre(&dragged).0, 1920);
        assert!(centre(&dragged).1 > 1080 && !dragged["cropPending"].flag(true));
        let first = remote.ask("undo", json!({}));
        assert!(centre(&first).0 < 1920 && centre(&first).1 < 1080);
        assert_eq!(centre(&remote.ask("undo", json!({}))), (1920, 1080));
        assert_eq!(remote.close(), 0);
    }

    #[test]
    fn what_the_camera_cannot_take_is_passed_over() {
        let (mut remote, first) = Remote::online();
        let unchanged = |state: &Value| {
            let mut state = state.clone();
            json::take(&mut state, "seq");
            state
        };
        let before = unchanged(&first);
        let requests = [
            ("set", json!({"key": "bogus", "value": 1})),
            ("set", json!({"key": "gamma", "value": 1})),
            ("auto", json!({"key": "zoom", "value": true})),
            ("auto", json!({"key": "bogus", "value": false})),
            ("auto", json!({"key": "iso", "value": true})),
            ("set", json!({"key": "zoom", "value": 1})),
            ("mic", json!({"key": "mute", "value": 1})),
            ("mic", json!({"key": "level", "value": 10})),
            ("undo", json!({})),
            ("redo", json!({})),
            ("recall", json!({"slot": 2})),
            ("place", json!({"key": "crop", "x": 0.1, "y": 0.9})),
            ("tone", json!({"index": 9, "channel": "phase", "value": 10})),
            ("resolution", json!({"id": "3840x2160@60"})),
            ("resolution", json!({"id": "MJPG"})),
            ("stop", json!({})),
            ("modes", json!({})),
        ];
        for (op, fields) in requests {
            let state = remote.ask(op, fields.clone());
            assert!(unchanged(&state) == before, "{op} {fields}");
            assert_eq!(state["seq"].int(-1), remote.seq);
        }
        // Numbers only have to grow.
        remote.seq = 999;
        assert_eq!(remote.ask("refresh", json!({}))["seq"].int(-1), 1000);
        remote.seq = i32::MAX - 1;
        assert_eq!(remote.ask("refresh", json!({}))["seq"].int(-1), i32::MAX);
        assert!(remote.quiet().is_empty());
        assert_eq!(remote.close(), 0);

        // Before the camera has been read there is nothing to edit yet.
        let mut early = Remote::after(&[
            ("set", json!({"key": "zoom", "value": 2})),
            ("auto", json!({"key": "iso", "value": false})),
            ("place", json!({"key": "crop", "x": 0.5, "y": 0.5})),
            ("tone", json!({"index": 0, "channel": "open", "value": 1})),
            ("save", json!({"slot": 1, "name": "x", "replace": false})),
            ("recall", json!({"slot": 1})),
        ]);
        let state = early.settled();
        assert!(unchanged(&state) == before);
        assert_eq!(early.close(), 0);
    }

    #[test]
    fn anything_else_ends_the_session() {
        let alone = [
            "",
            " ",
            "hello",
            "null",
            "[]",
            r#"[1,"refresh"]"#,
            r#"{"op":"refresh"}"#,
            r#"{"seq":1}"#,
            r#"{"seq":0,"op":"refresh"}"#,
            r#"{"seq":-1,"op":"refresh"}"#,
            r#"{"seq":1.5,"op":"refresh"}"#,
            r#"{"seq":"1","op":"refresh"}"#,
            r#"{"seq":2147483648,"op":"refresh"}"#,
            r#"{"seq":1,"op":"refresh","extra":1}"#,
            r#"{"seq":1,"op":"Refresh"}"#,
            r#"{"seq":1,"op":"raw","data":17}"#,
            r#"{"seq":1,"op":"close"}"#,
            r#"{"seq":1,"op":"ready"}"#,
            r#"{"seq":1,"op":"set","key":"zoom"}"#,
            r#"{"seq":1,"op":"set","key":"zoom","value":"2"}"#,
            r#"{"seq":1,"op":"set","key":"zoom","value":null}"#,
            r#"{"seq":1,"op":"set","key":"zoom","value":1e999}"#,
            r#"{"seq":1,"op":"set","key":"spot","value":1}"#,
            r#"{"seq":1,"op":"set","key":"crop","value":1}"#,
            r#"{"seq":1,"op":"set","key":"tone","value":1}"#,
            r#"{"seq":1,"op":"auto","key":"iso","value":1}"#,
            r#"{"seq":1,"op":"place","key":"zoom","x":0.5,"y":0.5}"#,
            r#"{"seq":1,"op":"place","key":"crop","x":0.5}"#,
            r#"{"seq":1,"op":"tone","index":24,"channel":"phase","value":0}"#,
            r#"{"seq":1,"op":"tone","index":-1,"channel":"phase","value":0}"#,
            r#"{"seq":1,"op":"tone","index":0,"channel":"open","value":2}"#,
            r#"{"seq":1,"op":"tone","index":0,"channel":"hue","value":0}"#,
            r#"{"seq":1,"op":"tone","index":0,"channel":"phase","value":101}"#,
            r#"{"seq":1,"op":"tone","index":0,"channel":"phase","value":1.5}"#,
            r#"{"seq":1,"op":"mic","key":"mute","value":2}"#,
            r#"{"seq":1,"op":"mic","key":"mute","value":true}"#,
            r#"{"seq":1,"op":"mic","key":"level","value":101}"#,
            r#"{"seq":1,"op":"mic","key":"gain","value":1}"#,
            r#"{"seq":1,"op":"recall","slot":0}"#,
            r#"{"seq":1,"op":"recall","slot":4}"#,
            r#"{"seq":1,"op":"save","slot":4,"name":"x","replace":false}"#,
            r#"{"seq":1,"op":"save","slot":1,"name":"x","replace":0}"#,
            r#"{"seq":1,"op":"save","slot":1,"name":7,"replace":false}"#,
            r#"{"seq":1,"op":"resolution","id":""}"#,
            r#"{"seq":1,"op":"resolution","id":"999999999999999999999999999999999"}"#,
            r#"{"seq":1,"op":"size","width":-1,"height":90}"#,
            r#"{"seq":1,"op":"size","width":160.5,"height":90}"#,
            r#"{"seq":1,"op":"size","width":160}"#,
        ];
        let together: [&[&str]; 3] = [
            &[r#"{"seq":1,"op":"refresh"}"#, r#"{"seq":1,"op":"undo"}"#],
            &[r#"{"seq":2,"op":"refresh"}"#, r#"{"seq":2,"op":"refresh"}"#],
            &[
                r#"{"seq":2147483647,"op":"refresh"}"#,
                r#"{"seq":2147483648,"op":"refresh"}"#,
            ],
        ];
        let cases = alone.iter().map(std::slice::from_ref).chain(together);
        for lines in cases {
            // Once the first state is out, nothing follows a bad line.
            let (remote, _) = Remote::online();
            remote.write(lines);
            let (code, rest) = remote.code();
            assert_eq!(code, 2, "{lines:?}");
            let states = rest
                .iter()
                .filter(|line| !line.contains(r#""seq":0,"#))
                .count();
            assert!(states < lines.len(), "{lines:?} {rest:?}");

            // The same before the camera has answered.
            let remote = Remote::start();
            remote.write(lines);
            assert_eq!(remote.code().0, 2, "{lines:?}");
        }
        // A line the pipe could not carry whole.
        let (remote, _) = Remote::online();
        remote.events.send(Event::Overlong).unwrap();
        assert_eq!(remote.code().0, 2);
    }

    #[test]
    fn the_preview_sends_one_picture_at_a_time() {
        let (mut remote, _) = Remote::online();
        assert!(remote.ask("start", json!({}))["running"].flag(false));
        remote.drawn(1);
        assert_eq!(remote.pictures, [(768, 432)]);

        // The interface says how large it draws, in device pixels.
        remote.ask("size", json!({"width": 352, "height": 198}));
        remote.drawn(2);
        assert_eq!(remote.pictures[1..], [(352, 198)]);

        // Nothing more is sent until the last picture has been drawn. Then
        // only the newest size is.
        remote.acknowledge = false;
        remote.ask("size", json!({"width": 640, "height": 360}));
        remote.ask("size", json!({"width": 500, "height": 500}));
        remote.ask("size", json!({"width": 320, "height": 180}));
        remote.ask("start", json!({}));
        remote.drawn(3);
        assert_eq!(remote.pictures[2..], [(640, 360)]);
        remote.acknowledge = true;
        remote.write(&["ready"]);
        remote.drawn(4);
        assert_eq!(remote.pictures[3..], [(320, 180)]);
        remote.write(&["ready", " ready\r"]);
        assert!(remote.quiet().is_empty());

        // Sizes are held to what a screen can show.
        for (asked, drawn) in [
            ((1, 1), (160, 90)),
            ((100_000, 100_000), (1280, 720)),
            ((0, 0), (160, 90)),
        ] {
            let before = remote.pictures.len();
            remote.ask("size", json!({"width": asked.0, "height": asked.1}));
            remote.drawn(before + 1);
            assert_eq!(remote.pictures[before..], [drawn]);
        }

        let count = remote.pictures.len();
        assert!(!remote.ask("stop", json!({}))["running"].flag(true));
        remote.ask("size", json!({"width": 768, "height": 432}));
        assert!(remote.quiet().is_empty());
        // Each start draws the chart once, however often it is asked for.
        let running = remote.burst(&[("start", json!({})), ("start", json!({}))]);
        assert!(running["running"].flag(false));
        remote.drawn(count + 1);
        assert_eq!(remote.pictures[count..], [(768, 432)]);
        remote.ask("start", json!({}));
        remote.drawn(count + 2);
        assert_eq!(remote.pictures[count..], [(768, 432), (768, 432)]);
        assert_eq!(remote.close(), 0);
    }

    #[test]
    fn details_the_microphone_and_capture_modes() {
        let (mut remote, _) = Remote::online();
        let details = remote.ask("details", json!({}))["details"].clone();
        assert_eq!(details["microphone"]["level"].int(0), 75);
        let checked = remote.ask("checkFirmware", json!({}));
        assert_eq!(checked["firmwareUpdate"]["status"].text(), "unlisted");
        assert_eq!(checked["details"], details);
        assert!(!checked["running"].flag(true) && !checked["canUndo"].flag(true));

        // The sound card is not part of the picture: no undo, no preset.
        assert!(
            remote.ask("mic", json!({"key": "mute", "value": 1}))["details"]["microphone"]["mute"]
                .flag(false)
        );
        let quieter = remote.ask("mic", json!({"key": "level", "value": 34}));
        let mic = &quieter["details"]["microphone"];
        assert!(
            mic["level"].int(0) == 34 && mic["mute"].flag(false) && !quieter["canUndo"].flag(true)
        );
        let both = remote.burst(&[
            ("mic", json!({"key": "level", "value": 20})),
            ("mic", json!({"key": "level", "value": 10})),
        ]);
        assert_eq!(both["details"]["microphone"]["level"].int(0), 20);

        let modes = remote.ask("resolution", json!({"id": "3840x2160@30"}))["videoModes"].clone();
        assert_eq!(modes["current"]["id"].text(), "3840x2160@30");
        let raw = remote.ask("resolution", json!({"id": "NV12"}))["videoModes"]["current"].clone();
        assert_eq!(
            (raw["id"].text(), raw["format"].text()),
            ("3840x2160@30", "NV12")
        );
        assert_eq!(remote.ask("modes", json!({}))["videoModes"]["current"], raw);

        let saved = remote.ask(
            "save",
            json!({"slot": 1, "name": " <Desk> ", "replace": false}),
        );
        assert_eq!(saved["presets"][0].text(), "<Desk>");
        assert!(remote.ask("mic", json!({"key": "mute", "value": 0}))["matches"][0].flag(false));
        let recalled = remote.ask("recall", json!({"slot": 1}));
        assert_eq!(recalled["details"]["microphone"]["mute"], json!(false));
        assert_eq!(recalled["videoModes"]["current"], raw);
        assert_eq!(remote.close(), 0);
    }

    #[test]
    fn leaving_is_always_clean() {
        // Asked to close with an edit on its way and the preview open.
        let (mut remote, _) = Remote::online();
        remote.ask("start", json!({}));
        let edit = remote.line("set", json!({"key": "zoom", "value": 2}));
        let late = remote.line("refresh", json!({}));
        remote.write(&[&edit, "close", &late, "nonsense"]);
        assert_eq!(remote.code().0, 0);

        // The interface went away, or the desktop asked the process to stop.
        for event in [Event::Closed, Event::Signal] {
            let (mut remote, _) = Remote::online();
            remote.acknowledge = false;
            remote.ask("start", json!({}));
            remote.events.send(event).unwrap();
            assert_eq!(remote.code().0, 0);
        }
        let remote = Remote::start();
        remote.events.send(Event::Closed).unwrap();
        assert_eq!(remote.code().0, 0);

        // Nobody reads the replies any more.
        let (mut remote, _) = Remote::online();
        let line = remote.line("set", json!({"key": "zoom", "value": 2}));
        let (events, server) = (remote.events.clone(), remote.server.take().unwrap());
        drop(std::mem::replace(&mut remote.lines, unbounded().1));
        events.send(Event::Input(vec![line.into_bytes()])).unwrap();
        assert_eq!(server.join().unwrap(), 0);
    }

    // A camera whose code has a bug: taking a change makes it panic.
    fn broken(_: &Device, state: &Value, patch: &Value) -> Outcome {
        assert!(empty(patch), "a bug in the camera code");
        camera::demo(state, patch)
    }

    #[test]
    fn a_worker_which_dies_ends_the_session_with_a_failure_status() {
        let mut remote = Remote::with(&[], |session| session.exchange = broken);
        assert!(remote.settled()["online"].flag(false));
        let edit = remote.line("set", json!({"key": "zoom", "value": 2}));
        remote.write(&[&edit]);
        // No answer to the edit will ever come. The session must not stay
        // busy over it for good, deaf even to being closed.
        let (code, rest) = remote.code();
        assert_eq!(code, FAULT);
        assert!(rest.len() <= 1, "{rest:?}");

        // The same wherever the bug is.
        for work in [Work::Details, Work::Modes, Work::Firmware] {
            let (remote, _) = Remote::online();
            worker(&remote.events, work, || panic!("a bug in this work"));
            assert_eq!(remote.code().0, FAULT);
        }

        // It leaves at once: the answer which cannot come is not waited for.
        for work in [Work::Camera, Work::Details, Work::Modes] {
            let (events, _inbox) = unbounded();
            let mut session = Session::new(true, None, events, Box::new(|_| true));
            match work {
                Work::Camera => session.working = true,
                Work::Details => session.inspecting = true,
                _ => session.loading = true,
            }
            assert!(!session.idle());
            session.fault(work);
            assert!(session.closing && session.idle() && session.code == FAULT);
        }
    }

    /// Held by a test for as long as its camera should keep a change waiting.
    static HOLD: Mutex<()> = Mutex::new(());

    // A camera which is slow to take a change.
    fn slow(_: &Device, state: &Value, patch: &Value) -> Outcome {
        if !empty(patch) {
            drop(HOLD.lock());
        }
        camera::demo(state, patch)
    }

    #[test]
    fn a_fault_waits_for_camera_work_but_never_for_long() {
        // Another worker dies while the camera is taking an edit.
        let begin = || {
            let mut remote = Remote::with(&[], |session| session.exchange = slow);
            remote.settled();
            let edit = remote.line("set", json!({"key": "zoom", "value": 2}));
            remote.write(&[&edit]);
            let died = Instant::now();
            remote.events.send(Event::Fault(Work::Details)).unwrap();
            remote.quiet();
            // Still there, unless this test itself was held up for too long.
            let gone = remote.lines.try_recv() == Err(TryRecvError::Disconnected);
            assert!(!gone || died.elapsed() >= GRACE, "the edit was cut off");
            remote
        };
        // The edit is finished first, as before any other way of leaving.
        let hold = HOLD.lock().unwrap();
        let remote = begin();
        drop(hold);
        assert_eq!(remote.code().0, FAULT);

        // A camera which does not finish in time is not waited for.
        let hold = HOLD.lock().unwrap();
        let remote = begin();
        remote.events.send(Event::Overdue).unwrap();
        assert_eq!(remote.code().0, FAULT);
        drop(hold);
    }

    #[test]
    fn a_restarted_stream_waits_for_the_picture_being_drawn() {
        let (events, inbox) = unbounded();
        let (out, lines) = unbounded();
        let out = move |line: &str| out.send(line.to_owned()).is_ok();
        // The session as it serves a real camera, except that the video node
        // cannot be opened: each stream ends at once, and its pictures are
        // handed over here instead. No camera is looked for or touched.
        let mut session = Session::new(false, None, events, Box::new(out));
        session.device.video = "/dev/null/video".into();
        session.modes = VideoModes::demo("", session.modes.current);
        let pictures = || -> Vec<String> {
            let sent = lines.try_iter();
            sent.filter(|line| line.starts_with('@')).collect()
        };
        let answered = |session: &mut Session| {
            session.handle(inbox.recv_timeout(PATIENCE).expect("the worker answers"));
            session.settle();
        };

        session.start();
        session.handle(Event::Picture("@first".into()));
        session.settle();
        assert_eq!(pictures(), ["@first"]);

        // Another resolution restarts the stream while that picture is still
        // being drawn: the old stream stops, then the new mode is set.
        session.set_resolution("3840x2160@30");
        answered(&mut session);
        answered(&mut session);
        assert!(session.running() && !session.configuring());

        session.handle(Event::Picture("@early".into()));
        assert!(pictures().is_empty());
        session.input(b"ready");
        session.handle(Event::Picture("@next".into()));
        assert_eq!(pictures(), ["@next"]);

        session.finish();
        answered(&mut session);
        session.shutdown();
    }

    /// A pipe which hands over one piece per read.
    struct Pieces(VecDeque<Vec<u8>>);

    impl Read for Pieces {
        fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
            let Some(mut piece) = self.0.pop_front() else {
                return Ok(0);
            };
            let count = piece.len().min(block.len());
            block[..count].copy_from_slice(&piece[..count]);
            if count < piece.len() {
                self.0.push_front(piece.split_off(count));
            }
            Ok(count)
        }
    }

    fn read(pieces: &[&[u8]]) -> Vec<String> {
        let (events, inbox) = unbounded();
        requests(
            Pieces(pieces.iter().map(|piece| piece.to_vec()).collect()),
            || false,
            &events,
        );
        drop(events);
        inbox
            .iter()
            .map(|event| match event {
                Event::Input(lines) => lines
                    .iter()
                    .map(|line| String::from_utf8_lossy(line).into_owned())
                    .collect::<Vec<_>>()
                    .join("+"),
                Event::Overlong => "overlong".into(),
                Event::Closed => "closed".into(),
                _ => "other".into(),
            })
            .collect()
    }

    #[test]
    fn requests_arrive_as_whole_lines() {
        assert_eq!(read(&[]), ["closed"]);
        assert_eq!(read(&[b"one\n"]), ["one", "closed"]);
        // What one write carried is taken in together.
        assert_eq!(
            read(&[b"one\ntwo\n\nthree\n", b"four\n"]),
            ["one+two++three", "four", "closed"]
        );
        assert_eq!(read(&[b"on", b"e\ntw", b"o\n"]), ["one", "two", "closed"]);
        assert_eq!(read(&[b"one\r\n"]), ["one\r", "closed"]);
        // An unfinished last line is not a request.
        assert_eq!(read(&[b"one\ntwo"]), ["one", "closed"]);

        let longest = "x".repeat(LINE);
        assert_eq!(
            read(&[format!("{longest}\n").as_bytes()]),
            [longest.as_str(), "closed"]
        );
        assert_eq!(
            read(&[format!("one\n{longest}x\n").as_bytes(), b"two\n"]),
            ["one", "overlong"]
        );
        assert_eq!(
            read(&[format!("{longest}x").as_bytes(), b"\n"]),
            ["overlong"]
        );
        assert_eq!(
            read(&[longest.as_bytes(), b"\n"]),
            [longest.as_str(), "closed"]
        );
    }

    #[test]
    fn an_empty_pipe_is_waited_for_and_not_taken_for_its_end() {
        // A pipe which whoever made it left non-blocking at both ends.
        let mut ends = [0; 2];
        // SAFETY: pipe2 fills in the two descriptors it has room for.
        let made = unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        assert_eq!(made, 0);
        // SAFETY: both descriptors are new and owned by nothing else.
        let (reader, mut writer) = unsafe {
            (
                fs::File::from_raw_fd(ends[0]),
                fs::File::from_raw_fd(ends[1]),
            )
        };
        let (events, inbox) = unbounded();
        let (waiting, waited) = unbounded();
        let fd = reader.as_raw_fd();
        let reading = thread::spawn(move || {
            let wait = || waiting.send(()).is_ok() && readable(fd);
            requests(reader, wait, &events);
        });

        let waits = || waited.recv_timeout(PATIENCE).is_ok();

        // Nothing has been written yet. That is not the end of the input.
        assert!(waits() && inbox.try_recv().is_err());
        writer.write_all(b"one\n").unwrap();
        let read = inbox.recv_timeout(PATIENCE);
        assert!(matches!(read, Ok(Event::Input(lines)) if lines == [b"one"]));
        assert!(waits());
        drop(writer);
        assert!(matches!(inbox.recv_timeout(PATIENCE), Ok(Event::Closed)));
        reading.join().unwrap();
    }
}
