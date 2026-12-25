#![forbid(unsafe_code)]

//! The stream of one page of the server's browser: pictures come in, and what is done to the page
//! goes out.
//!
//! It has a socket and a thread of its own, so that a click never waits behind other work, and a
//! second thread that unpacks the pictures. Only the newest picture counts.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use tungstenite::{Bytes, Error as WsError, Message};
use url::Url;

use super::http::{
    Socket, SocketError, SocketWakeReceiver, SocketWakeSender, connect_socket, fetch_descriptor,
    mint_ws_ticket, set_nonblocking, wait_socket_or_wake,
};
use super::{ClientEvent, EventSink, SessionAuth};
use crate::protocol::{HostSetup, PageInput, PageNews};

/// How long a page may take to send its first picture.
const FIRST_PICTURE: Duration = Duration::from_secs(10);
/// When the first picture is asked for again. The server now and then loses it to a change of size
/// at the start, and a page that stands still sends no other.
const ASK_AGAIN: [Duration; 3] =
    [Duration::from_millis(1500), Duration::from_secs(4), Duration::from_secs(7)];
/// How often the server hears of a new size while the panel is being dragged.
const ROOM_EVERY: Duration = Duration::from_millis(120);
/// How often a refused sign-in is tried again.
const MAX_REFUSALS: u32 = 3;
/// Pictures are asked for smaller only when that is worth it.
const WORTH_SHRINKING: f32 = 0.85;

/// What to watch.
#[derive(Debug)]
pub struct BrowserWatch {
    /// Tells its events from those of a page watched before.
    pub id: u64,
    pub thread_id: String,
    pub tab_id: String,
    /// How large the page is on screen, and how many pixels that has.
    pub size: [f32; 2],
    pub pixels: [u32; 2],
    /// Where the pictures go.
    pub screen: rune::Pixels,
    pub input: mpsc::Receiver<PageInput>,
    pub wake_tx: SocketWakeSender,
    pub wake_rx: SocketWakeReceiver,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PageEvent {
    Connected,
    /// It connects again by itself.
    Lost,
    /// The first picture since it connected is there.
    Drawn,
    /// It is connected, but no picture came.
    NotDrawn,
    News(Box<PageNews>),
    /// The tab was closed.
    Gone,
    /// This sign-in can't see the page.
    Refused,
    NeedsSetup(HostSetup),
    Unavailable(String),
}

/// How to reach the server. A renewed sign-in is put into the one that the stream has.
#[derive(Clone)]
pub(super) struct Login {
    pub(super) agent: ureq::Agent,
    pub(super) base_url: String,
    pub(super) auth: SessionAuth,
    /// Pinned environment ID verified before sending authenticated ticket requests.
    pub(super) expected_environment_id: Option<String>,
}

impl Login {
    /// The address of `path` below the page streams, with a ticket that lets one request in.
    pub(super) fn media_url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, SocketError> {
        let url = format!("{}/api/preview-stream/{path}", self.base_url);
        let mut url = Url::parse(&url).map_err(|e| SocketError::Other(e.to_string()))?;
        url.query_pairs_mut().extend_pairs(query);
        if !matches!(self.auth, SessionAuth::None) {
            if let Some(expected) = self.expected_environment_id.as_deref() {
                let descriptor =
                    fetch_descriptor(&self.agent, &self.base_url).map_err(SocketError::Other)?;
                if descriptor.environment_id != expected {
                    return Err(SocketError::Refused(
                        "Server identity changed; refused to authenticate browser stream."
                            .to_owned(),
                    ));
                }
            }
            let ticket = mint_ws_ticket(&self.agent, &self.base_url, "media", &self.auth)?;
            url.query_pairs_mut().append_pair("wsTicket", &ticket);
        }
        Ok(url)
    }
}

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A page that is being watched, until this is dropped.
pub(super) struct BrowserStream {
    stop: Arc<AtomicBool>,
    wake: SocketWakeSender,
    login: Arc<Mutex<Login>>,
    /// Shared with the `Pictures` decoder thread so dropping the stream immediately discards any
    /// queued JPEG frame and wakes the decoder thread to exit even while `Follower` is blocked on
    /// network connect.
    pictures_tray: Arc<(Mutex<Tray>, Condvar)>,
}

impl BrowserStream {
    pub(super) fn start(login: Login, watch: BrowserWatch, sink: &EventSink) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let wake = watch.wake_tx.clone();
        let login = Arc::new(Mutex::new(login));
        let room = Room { size: watch.size, pixels: watch.pixels };
        let pictures = Pictures::new(watch.id, watch.screen.clone(), sink.clone());
        let pictures_tray = Arc::clone(&pictures.tray);
        let follower = Follower {
            stop: Arc::clone(&stop),
            login: Arc::clone(&login),
            pictures,
            sink: sink.clone(),
            watch,
            waiting: VecDeque::new(),
            room,
            failures: 0,
            refusals: 0,
        };
        thread::spawn(move || follower.run());
        Self { stop, wake, login, pictures_tray }
    }

    pub(super) fn renew(&self, login: Login) {
        *lock(&self.login) = login;
    }
}

impl Drop for BrowserStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.wake();
        let (tray, wake) = &*self.pictures_tray;
        {
            let mut held = lock(tray);
            held.newest = None;
            held.done = true;
        }
        wake.notify_one();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Room {
    size: [f32; 2],
    pixels: [u32; 2],
}

impl Room {
    fn size_wire(self) -> serde_json::Value {
        let [width, height] = self.size.map(|side| side.round() as u32);
        json!({ "type": "resize", "width": width, "height": height })
    }
}

/// The most pixels worth asking for, if `asked` is what the server sends now.
fn worth_asking(asked: [u32; 2], wanted: [u32; 2]) -> bool {
    let grows = wanted[0] > asked[0] || wanted[1] > asked[1];
    let shrinks = |side: usize| (wanted[side] as f32) < asked[side] as f32 * WORTH_SHRINKING;
    grows || (shrinks(0) && shrinks(1))
}

/// Adds `next` to what waits to be sent. A pointer that moves on makes its last place moot, and
/// wheel steps add up.
fn line_up(waiting: &mut VecDeque<PageInput>, next: PageInput) {
    match (waiting.back_mut(), next) {
        (Some(last @ PageInput::Move { .. }), next @ PageInput::Move { .. }) => *last = next,
        (
            Some(PageInput::Wheel { at, by, mods }),
            PageInput::Wheel { at: now, by: more, mods: held },
        ) if *mods == held => {
            *at = now;
            *by = [by[0] + more[0], by[1] + more[1]];
        }
        (_, next) => waiting.push_back(next),
    }
}

/// Why a stream ended.
enum End {
    Stopped,
    Lost,
    Refused,
    /// There is nothing to wait for.
    For(PageEvent),
}

struct Follower {
    stop: Arc<AtomicBool>,
    login: Arc<Mutex<Login>>,
    pictures: Pictures,
    sink: EventSink,
    watch: BrowserWatch,
    waiting: VecDeque<PageInput>,
    room: Room,
    failures: u32,
    refusals: u32,
}

impl Follower {
    fn say(&self, news: PageEvent) {
        if !self.is_stopped() {
            self.sink.emit(ClientEvent::BrowserPage { watch: self.watch.id, news });
        }
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn run(mut self) {
        loop {
            let end = match self.connect() {
                Ok(socket) => {
                    self.say(PageEvent::Connected);
                    let end = self.follow(socket);
                    self.say(PageEvent::Lost);
                    end
                }
                Err(SocketError::Refused(_)) => End::Refused,
                Err(SocketError::Other(_)) => End::Lost,
            };
            let wait = match end {
                End::Stopped => return,
                End::For(news) => return self.say(news),
                End::Refused => {
                    self.refusals += 1;
                    if self.refusals >= MAX_REFUSALS {
                        return self.say(PageEvent::Refused);
                    }
                    Duration::from_secs(1) * (self.refusals - 1)
                }
                End::Lost => {
                    let wait = Duration::from_millis(500) * 2u32.pow(self.failures.min(5));
                    self.failures += 1;
                    wait.min(Duration::from_secs(10))
                }
            };
            let until = Instant::now() + wait;
            while Instant::now() < until {
                if self.is_stopped() {
                    return;
                }
                // What was done to the page before it was back isn't meant for what it shows then.
                self.take_input();
                self.waiting.clear();
                thread::sleep(Duration::from_millis(25));
            }
        }
    }

    fn connect(&self) -> Result<Socket, SocketError> {
        if self.is_stopped() {
            return Err(SocketError::Other("stopped".to_owned()));
        }
        let login = lock(&self.login).clone();
        let [width, height] = self.room.pixels.map(|side| side.max(1).to_string());
        let mut url = login.media_url(
            "ws",
            &[
                ("threadId", &self.watch.thread_id),
                ("tabId", &self.watch.tab_id),
                ("maxWidth", &width),
                ("maxHeight", &height),
            ],
        )?;
        if self.is_stopped() {
            return Err(SocketError::Other("stopped".to_owned()));
        }
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|()| SocketError::Other("Not a web address".to_owned()))?;
        connect_socket(&url)
    }

    /// Takes over what was done to the page. The app going away ends the stream too.
    fn take_input(&mut self) {
        loop {
            match self.watch.input.try_recv() {
                Ok(PageInput::Room { size, pixels }) => self.room = Room { size, pixels },
                Ok(input) => line_up(&mut self.waiting, input),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.stop.store(true, Ordering::Release);
                    return;
                }
            }
        }
    }

    fn follow(&mut self, mut socket: Socket) -> End {
        let connected = Instant::now();
        let mut said_not_drawn = false;
        let mut asked_again = 0;
        let mut link = Link { control: None, takes_frame_cap: false, asked: self.room, sized: None };
        let mut ends_for = None;
        let mut nonblocking = false;
        self.pictures.start_over();
        loop {
            self.take_input();
            if self.is_stopped() {
                if nonblocking {
                    set_nonblocking(&socket, false);
                }
                let _ = socket.close(None);
                return End::Stopped;
            }
            if link.has_pending_write(&self.waiting, self.room) {
                if nonblocking {
                    set_nonblocking(&socket, false);
                    nonblocking = false;
                }
                if link.write(&mut socket, &mut self.waiting, self.room).is_err() {
                    return ends_for.map_or(End::Lost, End::For);
                }
            }
            let is_late = ASK_AGAIN.get(asked_again).is_some_and(|at| connected.elapsed() > *at);
            if is_late && link.takes_frame_cap && !self.pictures.any() {
                asked_again += 1;
                // Only another size makes it look again.
                link.asked.pixels[1] += 1;
                if nonblocking {
                    set_nonblocking(&socket, false);
                    nonblocking = false;
                }
                if link.write_frame_cap(&mut socket).is_err() {
                    return ends_for.map_or(End::Lost, End::For);
                }
            }
            if !said_not_drawn && connected.elapsed() > FIRST_PICTURE && !self.pictures.any() {
                said_not_drawn = true;
                self.say(PageEvent::NotDrawn);
            }
            #[cfg(unix)]
            {
                if !nonblocking {
                    set_nonblocking(&socket, true);
                    nonblocking = true;
                }
            }
            let mut drained_empty = false;
            let max_batch = if cfg!(unix) { 32 } else { 1 };
            for _ in 0..max_batch {
                match socket.read() {
                    Ok(Message::Binary(picture)) => {
                        (self.failures, self.refusals) = (0, 0);
                        if nonblocking {
                            set_nonblocking(&socket, false);
                            #[cfg(not(unix))]
                            {
                                nonblocking = false;
                            }
                        }
                        if socket.send(Message::Text(r#"{"type":"ack"}"#.into())).is_err() {
                            return End::Lost;
                        }
                        // An empty one only measures how long the answer takes.
                        if !picture.is_empty() {
                            self.pictures.show(picture);
                        }
                        #[cfg(unix)]
                        {
                            set_nonblocking(&socket, true);
                            nonblocking = true;
                        }
                    }
                    Ok(Message::Text(said)) => {
                        let Some(news) = PageNews::from_text(&said) else {
                            continue;
                        };
                        match &news {
                            PageNews::TakesFrameCap => {
                                link.takes_frame_cap = true;
                                continue;
                            }
                            PageNews::Control(control) => {
                                let had = link.control.replace(control.clone());
                                if control.is_yours() && !had.is_some_and(|had| had.is_yours()) {
                                    link.sized = None;
                                }
                            }
                            PageNews::HostSetup(setup) => {
                                ends_for = Some(PageEvent::NeedsSetup(setup.clone()));
                                continue;
                            }
                            PageNews::Unavailable(why) => {
                                ends_for = Some(PageEvent::Unavailable(why.clone()));
                                continue;
                            }
                            _ => {}
                        }
                        self.say(PageEvent::News(Box::new(news)));
                    }
                    Ok(Message::Close(frame)) => {
                        let (code, reason) = frame.map_or((1005, String::new()), |f| {
                            (u16::from(f.code), f.reason.to_string())
                        });
                        return match code {
                            4404 => End::For(PageEvent::Gone),
                            4503 => ends_for
                                .or_else(|| {
                                    HostSetup::from_text(&reason).map(PageEvent::NeedsSetup)
                                })
                                .map_or(End::Lost, End::For),
                            4500 => End::For(ends_for.unwrap_or(PageEvent::Unavailable(reason))),
                            1008 | 4401 => End::Refused,
                            _ => End::Lost,
                        };
                    }
                    Ok(_) => {}
                    Err(WsError::Io(e))
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        drained_empty = true;
                        break;
                    }
                    Err(_) => return ends_for.map_or(End::Lost, End::For),
                }
            }
            if drained_empty {
                self.watch.wake_rx.drain();
                self.take_input();
                if self.is_stopped() || link.has_pending_write(&self.waiting, self.room) {
                    continue;
                }
                let mut wait = Duration::from_secs(5);
                if !self.pictures.any() {
                    let elapsed = connected.elapsed();
                    if !said_not_drawn {
                        wait = wait.min(FIRST_PICTURE.saturating_sub(elapsed));
                    }
                    if link.takes_frame_cap
                        && let Some(&at) = ASK_AGAIN.get(asked_again)
                    {
                        wait = wait.min(at.saturating_sub(elapsed));
                    }
                }
                if let Some(sized_at) = link.sized
                    && link.wants_resize(self.room)
                {
                    wait = wait.min(ROOM_EVERY.saturating_sub(sized_at.elapsed()));
                }
                let wait = wait.clamp(Duration::from_millis(1), Duration::from_secs(5));
                wait_socket_or_wake(&socket, &self.watch.wake_rx, wait);
            }
        }
    }
}

/// What this connection was told so far.
struct Link {
    control: Option<crate::protocol::PageControl>,
    takes_frame_cap: bool,
    /// The room that the server knows of.
    asked: Room,
    /// When it last heard of one, unless it still has to.
    sized: Option<Instant>,
}

impl Link {
    fn wants_resize(&self, room: Room) -> bool {
        let is_yours = self.control.as_ref().is_some_and(crate::protocol::PageControl::is_yours);
        (is_yours && (self.sized.is_none() || self.asked.size != room.size))
            || (self.takes_frame_cap && worth_asking(self.asked.pixels, room.pixels))
    }

    fn has_pending_write(&self, waiting: &VecDeque<PageInput>, room: Room) -> bool {
        !waiting.is_empty()
            || (self.wants_resize(room)
                && !self.sized.is_some_and(|at| at.elapsed() < ROOM_EVERY))
    }
    fn write(
        &mut self,
        socket: &mut Socket,
        waiting: &mut VecDeque<PageInput>,
        room: Room,
    ) -> Result<(), WsError> {
        let mut send = |said: serde_json::Value| socket.send(Message::Text(said.to_string().into()));
        let (operates, is_yours) = self
            .control
            .as_ref()
            .map_or((false, false), |control| (control.can_operate, control.is_yours()));
        for input in waiting.drain(..) {
            // Whoever has the page would be disturbed, and the server refuses it.
            let may = if input == PageInput::TakeControl { operates } else { is_yours };
            if may && let Some(said) = input.to_wire() {
                send(said)?;
            }
        }
        if self.sized.is_some_and(|at| at.elapsed() < ROOM_EVERY) {
            return Ok(());
        }
        if is_yours && (self.sized.is_none() || self.asked.size != room.size) {
            send(room.size_wire())?;
            self.asked.size = room.size;
            self.sized = Some(Instant::now());
        }
        // Without it the pictures stay as large as they were when the stream began.
        if self.takes_frame_cap && worth_asking(self.asked.pixels, room.pixels) {
            self.asked.pixels = room.pixels;
            self.write_frame_cap(socket)?;
            self.sized = Some(Instant::now());
        }
        Ok(())
    }

    fn write_frame_cap(&self, socket: &mut Socket) -> Result<(), WsError> {
        let [width, height] = self.asked.pixels;
        let cap = json!({ "type": "frameCap", "maxWidth": width, "maxHeight": height });
        socket.send(Message::Text(cap.to_string().into()))
    }
}

#[derive(Default)]
struct Tray {
    newest: Option<Bytes>,
    /// Whether one was shown since the stream connected.
    drawn: bool,
    done: bool,
}

/// Unpacks pictures on a thread of its own.
struct Pictures {
    tray: Arc<(Mutex<Tray>, Condvar)>,
}

impl Pictures {
    fn new(watch: u64, screen: rune::Pixels, sink: EventSink) -> Self {
        let tray: Arc<(Mutex<Tray>, Condvar)> = Arc::default();
        let shared = Arc::clone(&tray);
        thread::spawn(move || {
            let (tray, wake) = &*shared;
            loop {
                let mut held = lock(tray);
                while held.newest.is_none() && !held.done {
                    held = wake.wait(held).unwrap_or_else(PoisonError::into_inner);
                }
                if held.done {
                    return;
                }
                let Some(picture) = held.newest.take() else {
                    continue;
                };
                drop(held);
                let limits = rune_jpeg::DecodeLimits {
                    max_width: 4096,
                    max_height: 4096,
                    max_pixels: 16_777_216,
                    max_bytes: 64 * 1024 * 1024,
                    ..rune_jpeg::DecodeLimits::default()
                };
                let Ok(decoded) = rune_jpeg::decode_rgba8(&picture, limits) else {
                    continue;
                };
                screen.set(decoded.info.width, decoded.info.height, decoded.pixels);
                let is_first = !std::mem::replace(&mut lock(tray).drawn, true);
                if is_first {
                    sink.emit(ClientEvent::BrowserPage { watch, news: PageEvent::Drawn });
                }
            }
        });
        Self { tray }
    }

    fn show(&self, picture: Bytes) {
        let (tray, wake) = &*self.tray;
        lock(tray).newest = Some(picture);
        wake.notify_one();
    }

    fn any(&self) -> bool {
        lock(&self.tray.0).drawn
    }

    fn start_over(&self) {
        let mut tray = lock(&self.tray.0);
        (tray.newest, tray.drawn) = (None, false);
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        let (tray, wake) = &*self.tray;
        lock(tray).done = true;
        wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_and_wheel_steps_that_wait_become_one() {
        let mut waiting = VecDeque::new();
        let to = |x| PageInput::Move { at: [x, 0.0], buttons: 0, mods: 0 };
        let wheel = |dy, mods| PageInput::Wheel { at: [1.0, 1.0], by: [0.0, dy], mods };
        for input in [to(1.0), to(2.0), wheel(3.0, 0), wheel(4.0, 0), wheel(1.0, 2), to(5.0)] {
            line_up(&mut waiting, input);
        }
        assert_eq!(waiting, [to(2.0), wheel(7.0, 0), wheel(1.0, 2), to(5.0)]);
        line_up(&mut waiting, PageInput::Back);
        line_up(&mut waiting, PageInput::Back);
        assert_eq!(waiting.len(), 6, "each press counts");
    }

    #[test]
    fn pictures_are_asked_for_again_when_the_size_matters() {
        assert!(worth_asking([1000, 1000], [1001, 1000]));
        assert!(worth_asking([1000, 1000], [800, 800]));
        assert!(!worth_asking([1000, 1000], [900, 900]), "a little less isn't worth it");
        assert!(!worth_asking([1000, 1000], [500, 1000]));
    }
}
