#![forbid(unsafe_code)]

//! The server's browser: its tabs, the stream of a page, and the files that go in and out.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

use tungstenite::protocol::CloseFrame;

use super::delivery::{Answer, Client};
use super::*;
use crate::client::browser_files;
use crate::client::browser_stream::{BrowserStream, Login};
use crate::client::http::build_http_agent;
use crate::protocol::{PageButton, PageInput, PageLoad, PageNews};

/// 16 by 8 red pixels.
const PICTURE: &[u8] = include_bytes!("red.jpg");

/// The part of a server that streams pages.
struct Pages {
    base_url: String,
    /// The sockets that a page was asked for on, with what was asked.
    sockets: Receiver<(String, MockWs)>,
    /// Requests for files, with their bodies.
    requests: Receiver<(String, String)>,
}

impl Pages {
    fn serve() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let (sockets_in, sockets) = mpsc::channel();
        let (requests_in, requests) = mpsc::channel();
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let Some(req) = MockHttpRequest::read(&mut stream) else {
                    continue;
                };
                if req.path.starts_with("/api/auth/") {
                    assert_eq!(req.header("authorization"), Some("Bearer tok"));
                    respond_ok(&mut stream, &json!({ "ticket": "in" }));
                } else if req.is_ws_upgrade() {
                    let ws = req.accept_ws(stream);
                    if sockets_in.send((req.path.clone(), ws)).is_err() {
                        return;
                    }
                } else {
                    let body = String::from_utf8_lossy(&req.body).into_owned();
                    let _ = requests_in.send((req.path.clone(), body));
                    if req.path.contains("/download") {
                        let part = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\n";
                        let sent = if req.path.contains("id=half") { "he" } else { "hello" };
                        let _ = stream.write_all(format!("{part}{sent}").as_bytes());
                    } else {
                        respond_ok(&mut stream, &json!({}));
                    }
                }
            }
        });
        Self { base_url, sockets, requests }
    }

    fn login(&self) -> Login {
        Login {
            agent: build_http_agent(5, 5),
            base_url: self.base_url.clone(),
            auth: SessionAuth::Bearer("tok".to_owned()),
            expected_environment_id: None,
        }
    }

    fn next(&self) -> (String, MockWs) {
        self.sockets.recv_timeout(Duration::from_secs(5)).expect("the page is asked for")
    }
}

/// A page that is being watched, and what is heard of it.
struct Watched {
    stream: BrowserStream,
    input: Sender<PageInput>,
    wake: crate::client::SocketWakeSender,
    screen: rune::Pixels,
    events: Receiver<ClientEvent>,
}

impl Watched {
    fn start(pages: &Pages) -> Self {
        let (input, given) = mpsc::channel();
        let (wake_tx, wake_rx) = crate::client::socket_wake_pair();
        let (sent, events) = mpsc::channel();
        let screen = rune::Pixels::new();
        let watch = BrowserWatch {
            id: 7,
            thread_id: "thr 1".to_owned(),
            tab_id: "tab-1".to_owned(),
            size: [600.0, 400.4],
            pixels: [1200, 801],
            screen: screen.clone(),
            input: given,
            wake_tx: wake_tx.clone(),
            wake_rx,
        };
        let sink = EventSink::new(sent, Arc::default());
        Self {
            stream: BrowserStream::start(pages.login(), watch, &sink),
            input,
            wake: wake_tx,
            screen,
            events,
        }
    }

    fn hears(&self) -> PageEvent {
        match self.events.recv_timeout(Duration::from_secs(5)) {
            Ok(ClientEvent::BrowserPage { watch: 7, news }) => news,
            other => panic!("nothing about the page: {other:?}"),
        }
    }

    fn does(&self, input: PageInput) {
        self.input.send(input).unwrap();
        self.wake.wake();
    }
}

fn control(ws: &mut MockWs, holder: &str) {
    ws.send_json(&json!({ "type": "control", "canOperate": true, "controller": holder }));
}

fn close(ws: &mut MockWs, code: u16, reason: &str) {
    let frame = CloseFrame { code: code.into(), reason: reason.to_owned().into() };
    let _ = ws.0.close(Some(frame));
    let _ = ws.0.flush();
}

#[test]
fn pictures_come_in_and_only_the_one_in_control_steers() {
    let pages = Pages::serve();
    let watched = Watched::start(&pages);
    let (asked, mut ws) = pages.next();
    assert_eq!(
        asked,
        "/api/preview-stream/ws?threadId=thr+1&tabId=tab-1&maxWidth=1200&maxHeight=801&wsTicket=in"
    );
    assert_eq!(watched.hears(), PageEvent::Connected);
    ws.0.send(Message::Binary(PICTURE.into())).unwrap();
    assert_eq!(ws.next_json().unwrap(), json!({ "type": "ack" }));
    assert_eq!(watched.hears(), PageEvent::Drawn);
    let (width, height, rgba) = watched.screen.to_rgba().unwrap();
    assert_eq!((width, height), (16, 8));
    assert!(rgba[0] > 200 && rgba[1] < 60 && rgba[3] == 255, "{:?}", &rgba[..4]);

    // The agent has the page, so nothing but the wish for it goes out.
    control(&mut ws, "agent");
    assert!(matches!(watched.hears(), PageEvent::News(ref n) if matches!(n.as_ref(), PageNews::Control(_))));
    watched.does(PageInput::Text("lost".to_owned()));
    watched.does(PageInput::TakeControl);
    assert_eq!(ws.next_json().unwrap(), json!({ "type": "takeControl" }));
    control(&mut ws, "you");
    assert!(matches!(watched.hears(), PageEvent::News(ref n) if matches!(n.as_ref(), PageNews::Control(_))));
    assert_eq!(ws.next_json().unwrap(), json!({ "type": "resize", "width": 600, "height": 400 }));
    watched.does(PageInput::Button {
        button: PageButton::Left, down: true, at: [3.0, 4.5], buttons: 1, clicks: 1, mods: 0,
    });
    let click = ws.next_json().unwrap();
    assert_eq!((&click["action"], &click["y"], &click["button"]), (&json!("down"), &json!(4.5), &json!("left")));

    // A larger panel is a larger page, and pictures with more pixels where the server knows how.
    ws.send_json(&json!({ "type": "frameCapSupported" }));
    watched.does(PageInput::Room { size: [900.0, 400.0], pixels: [1800, 800] });
    assert_eq!(ws.next_json().unwrap(), json!({ "type": "resize", "width": 900, "height": 400 }));
    assert_eq!(
        ws.next_json().unwrap(),
        json!({ "type": "frameCap", "maxWidth": 1800, "maxHeight": 800 })
    );

    // Leaving the page closes its stream.
    drop(watched.stream);
    assert!(ws.next_json().is_none());
}

#[test]
fn a_first_picture_that_never_came_is_asked_for_again() {
    let pages = Pages::serve();
    let watched = Watched::start(&pages);
    let (_, mut ws) = pages.next();
    assert_eq!(watched.hears(), PageEvent::Connected);
    ws.send_json(&json!({ "type": "frameCapSupported" }));
    // The server only looks again at another size.
    let again = json!({ "type": "frameCap", "maxWidth": 1200, "maxHeight": 802 });
    assert_eq!(ws.next_json().unwrap(), again);
    ws.0.send(Message::Binary(PICTURE.into())).unwrap();
    assert_eq!(ws.next_json().unwrap(), json!({ "type": "ack" }));
    assert_eq!(watched.hears(), PageEvent::Drawn);
    watched.does(PageInput::Room { size: [600.0, 400.4], pixels: [1200, 801] });
    drop(watched.stream);
    assert!(ws.next_json().is_none(), "one picture is enough");
}

#[test]
fn a_lost_page_connects_again_and_a_closed_one_does_not() {
    let pages = Pages::serve();
    let watched = Watched::start(&pages);
    drop(pages.next());
    assert_eq!([watched.hears(), watched.hears()], [PageEvent::Connected, PageEvent::Lost]);
    let (_, mut ws) = pages.next();
    assert_eq!(watched.hears(), PageEvent::Connected);
    close(&mut ws, 4404, "closed");
    assert_eq!([watched.hears(), watched.hears()], [PageEvent::Lost, PageEvent::Gone]);
    assert!(pages.sockets.recv_timeout(Duration::from_millis(900)).is_err(), "it is over");
}

#[test]
fn a_browser_that_cannot_run_says_what_it_needs() {
    let pages = Pages::serve();
    let watched = Watched::start(&pages);
    let (_, mut ws) = pages.next();
    ws.send_json(&json!({ "type": "hostSetup", "need": "libraries", "command": "fix it" }));
    close(&mut ws, 4503, "");
    let last = std::iter::from_fn(|| Some(watched.hears())).nth(2);
    let Some(PageEvent::NeedsSetup(setup)) = last else { panic!("{last:?}") };
    assert!(setup.libraries && setup.command == "fix it");

    let watched = Watched::start(&pages);
    let (_, mut ws) = pages.next();
    close(&mut ws, 4500, "Chromium went away");
    let last = std::iter::from_fn(|| Some(watched.hears())).nth(2);
    assert_eq!(last, Some(PageEvent::Unavailable("Chromium went away".to_owned())));
}

#[test]
fn files_reach_a_page_and_downloads_are_kept_only_whole() {
    let pages = Pages::serve();
    let dir = std::env::temp_dir().join(format!("r3-page-files-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (from, to) = (dir.join("in.txt"), dir.join("out.txt"));
    std::fs::write(&from, "for the page").unwrap();
    let tab = ("thr-1", "tab-1");
    browser_files::give(&pages.login(), tab, "ask-1", std::slice::from_ref(&from)).unwrap();
    let (path, body) = pages.requests.recv().unwrap();
    assert_eq!(
        path,
        "/api/preview-stream/upload?threadId=thr-1&tabId=tab-1&chooser=ask-1&wsTicket=in"
    );
    assert!(body.contains("filename=\"in.txt\"") && body.contains("for the page"), "{body}");

    browser_files::save(&pages.login(), tab, "d1", &to).unwrap();
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "hello");
    std::fs::remove_file(&to).unwrap();
    // Pre-existing `<dest>.part` file must not be truncated or deleted on download failure.
    let existing_part = dir.join("out.txt.part");
    std::fs::write(&existing_part, "keep-me").unwrap();
    let why = browser_files::save(&pages.login(), tab, "half", &to).unwrap_err();
    assert!(why.starts_with("Could not save the file"), "{why}");
    assert_eq!(std::fs::read_to_string(&existing_part).unwrap(), "keep-me");
    std::fs::remove_file(&existing_part).unwrap();
    let left: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(left, [from], "nothing half is left");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn browser_media_refuses_mismatched_environment_identity_before_auth() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let (auth_tx, auth_rx) = mpsc::channel();
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let Some(req) = MockHttpRequest::read(&mut stream) else {
                continue;
            };
            if req.path == "/.well-known/t3/environment" {
                respond_ok(
                    &mut stream,
                    &json!({ "environmentId": "env-imposter", "label": "Other" }),
                );
            } else {
                let _ = auth_tx.send(req.path);
                respond_ok(&mut stream, &json!({ "ticket": "should-never-mint" }));
            }
        }
    });
    let login = Login {
        agent: build_http_agent(5, 5),
        base_url,
        auth: SessionAuth::Bearer("secret-tok".to_owned()),
        expected_environment_id: Some("env-expected".to_owned()),
    };
    let err = browser_files::give(&login, ("thr-1", "tab-1"), "ask-1", &[]).unwrap_err();
    assert!(err.contains("identity changed"), "{err}");
    assert!(
        auth_rx.try_recv().is_err(),
        "bearer token must never be sent after environment identity mismatch"
    );
}

#[test]
fn tabs_are_listed_opened_and_closed() {
    let tab = |id: &str, runtime: &str| json!({
        "threadId": "thr-1", "tabId": id, "runtime": runtime, "canGoBack": false, "canGoForward": false,
        "navStatus": { "_tag": "Loading", "url": "http://localhost:5173/", "title": "" },
    });
    let mut client = Client::serve(move |method, payload, _| match method {
        "preview.list" => Answer::Succeed(json!({
            "sessions": [tab("a", "server"), tab("b", "desktop")], "serverEpoch": "e", "revision": 4,
        })),
        "preview.open" if payload["url"] == "http://localhost:9/" => {
            Answer::fail_msg("There are too many tabs")
        }
        "preview.open" => Answer::Succeed(tab("c", "server")),
        "subscribeDiscoveredLocalServers" => Answer::Stream(json!([{ "servers": [
            { "url": "http://localhost:5173", "port": 5173, "processName": "vite" },
        ] }])),
        _ => Answer::Succeed(Value::Null),
    });
    let thread_id = || "thr-1".to_owned();
    client.send(ClientCommand::ListBrowserTabs { thread_id: thread_id() });
    let list = client.wait(|ev| match ev {
        ClientEvent::BrowserTabs { list, .. } => Some(list.clone()),
        _ => None,
    });
    assert_eq!((list.tabs.len(), list.revision), (1, 4), "one in another client's window is left out");
    assert_eq!(list.tabs[0].load, PageLoad::Loading);
    let opened = |client: &mut Client, url: &str| {
        client.send(ClientCommand::OpenBrowserTab { thread_id: thread_id(), url: url.to_owned() });
        client.wait(|ev| match ev {
            ClientEvent::BrowserTabOpened { result, .. } => {
                Some(result.clone().map(|tab| tab.tab_id))
            }
            _ => None,
        })
    };
    assert_eq!(opened(&mut client, "http://localhost:5173/"), Ok("c".to_owned()));
    assert_eq!(opened(&mut client, "http://localhost:9/"), Err("There are too many tabs".to_owned()));
    client.send(ClientCommand::CloseBrowserTab { thread_id: thread_id(), tab_id: "c".to_owned() });
    client.send(ClientCommand::WatchLocalSites(true));
    let sites = client.wait(|ev| match ev {
        ClientEvent::LocalSites(sites) => Some(sites.clone()),
        _ => None,
    });
    assert_eq!((sites[0].port, sites[0].process.as_deref()), (5173, Some("vite")));
    client.send(ClientCommand::WatchLocalSites(false));
    let rpcs = client.wait_for_rpcs(6);
    assert_eq!(
        rpcs[1],
        ("preview.open".to_owned(),
         json!({ "threadId": "thr-1", "url": "http://localhost:5173/", "runtime": "server" }))
    );
    assert_eq!(rpcs[3].1, json!({ "threadId": "thr-1", "tabId": "c" }));
    assert_eq!(rpcs.last().unwrap().0, "Interrupt", "nobody looks at them any more");
}
