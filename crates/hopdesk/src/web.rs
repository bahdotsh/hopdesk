//! The settings page, on 127.0.0.1 only.
//!
//! Any website can make a browser send requests to this computer, so each one
//! must name this server as its host, must not come from another site, and
//! must carry a token that only this user's files and the page's own address
//! hold.

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use hopdesk_net::LINKED_ALREADY;
use hopdesk_platform::Shell;
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::app::App;
use crate::config::write_private;
use crate::os::autostart;

pub const TOKEN_HEADER: &str = "X-Hopdesk-Token";
const MOST: usize = 64 * 1024;
/// A speed test holds one of these for as long as it runs.
const THREADS: usize = 4;

const FILES: [(&str, &str, &str); 3] = [
    ("/", "text/html; charset=utf-8", include_str!("../web/index.html")),
    ("/app.js", "text/javascript; charset=utf-8", include_str!("../web/app.js")),
    ("/style.css", "text/css; charset=utf-8", include_str!("../web/style.css")),
];

const HEADERS: [(&str, &str); 4] = [
    (
        "Content-Security-Policy",
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("Cache-Control", "no-store"),
];

pub struct Web {
    server: Arc<Server>,
    threads: Vec<JoinHandle<()>>,
    runtime: PathBuf,
    pub url: String,
}

struct Desk {
    app: Arc<App>,
    token: String,
    hosts: [String; 2],
}

struct Answer {
    status: u16,
    kind: &'static str,
    body: String,
}

impl Answer {
    fn json(status: u16, value: &Value) -> Answer {
        Answer { status, kind: "application/json", body: value.to_string() }
    }

    fn error(status: u16, why: &str) -> Answer {
        Answer::json(status, &json!({ "error": why }))
    }
}

/// Takes as long whatever is wrong, so that time tells nothing.
fn same(a: &str, b: &str) -> bool {
    let differ = a.bytes().zip(b.bytes()).fold(0, |all, (x, y)| all | (x ^ y));
    a.len() == b.len() && differ == 0
}

impl Web {
    pub fn start(app: &Arc<App>) -> io::Result<Web> {
        let server = Arc::new(Server::http("127.0.0.1:0").map_err(io::Error::other)?);
        let port = server.server_addr().to_ip().map(|at| at.port()).unwrap_or_default();
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        let token = BASE64_URL_SAFE_NO_PAD.encode(secret);
        let runtime = app.root().join("runtime.json");
        let pid = std::process::id();
        write_private(&runtime, &json!({ "port": port, "token": token, "pid": pid }))?;
        // After the '#', so the browser never sends it anywhere.
        let url = format!("http://127.0.0.1:{port}/#{token}");
        let desk = Arc::new(Desk {
            app: app.clone(),
            token,
            hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        });
        let threads = (0..THREADS).map(|_| {
            let (server, desk) = (server.clone(), desk.clone());
            std::thread::Builder::new().name("web".into()).spawn(move || {
                while let Ok(request) = server.recv() {
                    desk.serve(request);
                }
            })
        });
        let threads = threads.collect::<io::Result<_>>()?;
        app.set_url(url.clone());
        Ok(Web { server, threads, runtime, url })
    }

    /// After the app has stopped, so that no request still waits for it.
    pub fn stop(self) {
        let _ = std::fs::remove_file(&self.runtime);
        for _ in &self.threads {
            self.server.unblock();
        }
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

impl Desk {
    fn serve(&self, mut request: Request) {
        let act = std::panic::AssertUnwindSafe(|| self.answer(&mut request));
        let answer = std::panic::catch_unwind(act)
            .unwrap_or_else(|_| Answer::error(500, "something in hopdesk broke"));
        let mut response = Response::from_data(answer.body).with_status_code(answer.status);
        for (name, value) in HEADERS.into_iter().chain([("Content-Type", answer.kind)]) {
            if let Ok(header) = Header::from_bytes(name, value) {
                response.add_header(header);
            }
        }
        let _ = request.respond(response);
    }

    fn answer(&self, request: &mut Request) -> Answer {
        let header = |name: &'static str| {
            let found = request.headers().iter().find(|h| h.field.equiv(name));
            found.map(|h| h.value.as_str().to_owned())
        };
        let text = |body: &str| Answer { status: 403, kind: "text/plain", body: body.into() };
        if !header("Host").is_some_and(|host| self.hosts.contains(&host)) {
            return text("wrong host"); // another name for us: DNS rebinding
        }
        let ours = |origin: &String| {
            origin.strip_prefix("http://").is_some_and(|o| self.hosts.iter().any(|h| h == o))
        };
        if !header("Origin").as_ref().is_none_or(ours) {
            return text("wrong origin");
        }
        let path = request.url().to_owned();
        let Some(action) = path.strip_prefix("/api/") else {
            let file = FILES.iter().find(|(at, ..)| *at == path);
            return match (file, request.method()) {
                (Some((_, kind, body)), Method::Get) => {
                    Answer { status: 200, kind, body: (*body).to_owned() }
                }
                _ => Answer { status: 404, kind: "text/plain", body: "not found".into() },
            };
        };
        if !same(&header(TOKEN_HEADER).unwrap_or_default(), &self.token) {
            return Answer::error(401, "wrong token");
        }
        match (request.method(), action) {
            (Method::Get, "state") => return Answer::json(200, &self.app.state()),
            (Method::Post, _) => {}
            _ => return Answer::error(405, "that is not how to ask"),
        }
        let mut body = Vec::new();
        let read = request.as_reader().take(MOST as u64 + 1).read_to_end(&mut body);
        if read.is_err() || body.len() > MOST {
            return Answer::error(413, "that is too long");
        }
        match serde_json::from_slice::<Value>(&body) {
            Ok(body) if body.is_object() => self.act(action, &body),
            _ => Answer::error(400, "send a JSON object"),
        }
    }

    fn quit(&self) -> Answer {
        let app = self.app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100)); // the answer goes first
            app.quit();
        });
        Answer::json(200, &json!({ "ok": true }))
    }

    fn act(&self, action: &str, body: &Value) -> Answer {
        let app = &self.app;
        let word = |name: &str| body[name].as_str().ok_or_else(|| format!("missing {name}"));
        let mut extra = None;
        let done = match action {
            "code" => app.new_code().map(|_| ()),
            "link" => {
                word("code").and_then(|code| app.use_code(code, body["leave"] == json!(true)))
            }
            "ask" => word("address").and_then(|address| app.ask_device(address)),
            "answer" => {
                let shown = body["number"].as_str().unwrap_or_default();
                app.answer_device(body["yes"] == json!(true), shown)
            }
            "unlink" => word("address").and_then(|address| app.unlink(address)),
            "places" => app.set_places(&body["places"]),
            "settings" => {
                app.change_settings(body);
                Ok(())
            }
            "autostart" => match body["on"].as_bool() {
                Some(on) => autostart::set_enabled(on).map_err(|e| e.to_string()),
                None => Err("missing on".into()),
            },
            "back" => {
                app.bring_back();
                Ok(())
            }
            "files" => {
                app.ask_files_permission();
                Ok(())
            }
            "permission" => {
                app.ask_permission();
                Ok(())
            }
            "speedtest" => word("address").and_then(|address| {
                let seconds = body["seconds"].as_f64().unwrap_or(10.0);
                extra = Some(app.speedtest(address, seconds)?);
                Ok(())
            }),
            "admin" => {
                let on = body["on"].as_bool().ok_or_else(|| "missing on".to_owned());
                match on.and_then(|on| app.set_admin(on)) {
                    Ok(()) => return self.quit(),
                    Err(why) => Err(why),
                }
            }
            "quit" => return self.quit(),
            _ => return Answer::error(404, "no such action"),
        };
        if let Err(why) = done {
            if why == LINKED_ALREADY {
                return Answer::json(409, &json!({ "error": why, "leave": true }));
            }
            return Answer::error(400, &why);
        }
        let mut view = app.state();
        if let Some(report) = extra {
            view["report"] = report;
        }
        Answer::json(200, &view)
    }
}
