//! The command line. `run` is the app; the rest talk to a running one.

use std::ffi::OsString;
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use hopdesk_core::gate::Gate;
use hopdesk_core::layout::Monitor;
use hopdesk_core::wire::Os;
use hopdesk_net::lan::PeerEntry;
use hopdesk_platform::fake::Fake;
use hopdesk_platform::{Platform, Shell};
use lexopt::prelude::*;
use serde_json::json;

use crate::app::{App, Options};
use crate::config::{data_dir, make_private_dir};
use crate::meet::quoted;
use crate::web::{Web, TOKEN_HEADER};
use crate::{logfile, os};

const HELP: &str = "\
One keyboard and mouse for all your devices.

Usage: hopdesk [--profile NAME] [COMMAND]

  run                  run the app (the default)
      --name NAME        what other devices call this one
      --background       do not open the settings page, even the first time
      --peer HOST:PORT   reach a device where discovery does not; may repeat
      --port PORT        listen on this port, as for a firewall rule
      --virtual          be a pretend computer, shown on its settings page, to
                         try hopdesk on one machine
      --virtual-os OS    windows (the default), macos or linux
      --verbose          say more in the log
  open                 open the settings page, and start the app if need be
  settings             open the settings page
  status               show the devices and who has control
  nearby               show the devices on this network that can be linked
  link DEVICE          link with one of them, or answer one that asks
  code                 make a code, for a device that is not found
  link CODE            link this device with a code from another
      --leave            with a code: leave the devices it is linked with now
  unlink DEVICE        unlink a device
  lock | unlock        keep the pointer on this device, or let it go again
  back                 bring the pointer back to this device
  speedtest [DEVICE]   measure round trips to a connected device
      --seconds N        for this long (10)
  quit                 stop the running app

  --profile NAME       a separate identity and settings
  --version, --help
";

struct Args {
    profile: String,
    command: String,
    word: Option<String>,
    name: Option<String>,
    peers: Vec<PeerEntry>,
    port: u16,
    pretend: bool,
    pretend_os: Os,
    verbose: bool,
    background: bool,
    /// Started by the task that runs it as administrator.
    by_task: bool,
    leave: bool,
    seconds: f64,
}

/// `Ok(None)` when help or the version was asked for and has been printed.
fn parse(args: impl Iterator<Item = OsString>) -> Result<Option<Args>, String> {
    let mut out = Args {
        profile: "default".into(),
        command: String::new(),
        word: None,
        name: None,
        peers: Vec::new(),
        port: 0,
        pretend: false,
        pretend_os: Os::Windows,
        verbose: false,
        background: false,
        by_task: false,
        leave: false,
        seconds: 10.0,
    };
    let mut parser = lexopt::Parser::from_iter(args);
    let text = |e: lexopt::Error| e.to_string();
    let value = |parser: &mut lexopt::Parser| {
        let value = parser.value().map_err(text)?;
        value.string().map_err(text)
    };
    while let Some(arg) = parser.next().map_err(text)? {
        match arg {
            Long("help") | Short('h') => {
                print!("{HELP}");
                return Ok(None);
            }
            Long("version") | Short('V') => {
                println!("hopdesk {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            Long("profile") => {
                out.profile = value(&mut parser)?;
                let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
                if !out.profile.contains(|c: char| c.is_ascii_alphanumeric())
                    || !out.profile.chars().all(plain)
                {
                    return Err("a profile name is letters, digits, '-', '_' and '.'".into());
                }
            }
            Long("name") => out.name = Some(value(&mut parser)?),
            Long("peer") => {
                let entry = PeerEntry::parse(&value(&mut parser)?).map_err(|e| e.to_string())?;
                out.peers.push(entry);
            }
            Long("port") => {
                out.port = value(&mut parser)?.parse().map_err(|_| "a port is a number")?
            }
            Long("virtual") => out.pretend = true,
            Long("virtual-os") => {
                out.pretend_os =
                    Os::from_name(&value(&mut parser)?).ok_or("it is windows, macos or linux")?;
            }
            Long("verbose") => out.verbose = true,
            Long("background") => out.background = true,
            Long("leave") => out.leave = true,
            Long("by-task") => out.by_task = true,
            Long("seconds") => {
                out.seconds =
                    value(&mut parser)?.parse().map_err(|_| "--seconds takes a number")?;
            }
            Value(word) if out.command.is_empty() => out.command = word.string().map_err(text)?,
            Value(word) if out.word.is_none() => out.word = Some(word.string().map_err(text)?),
            other => return Err(other.unexpected().to_string()),
        }
    }
    Ok(Some(out))
}

pub fn main(args: impl Iterator<Item = OsString>) -> ExitCode {
    let done = match parse(args) {
        Ok(None) => return ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}\nTry: hopdesk --help");
            return ExitCode::from(2);
        }
        Ok(Some(args)) if matches!(args.command.as_str(), "" | "run" | "open") => run(args),
        // What the settings page starts with an administrator's rights.
        Ok(Some(Args { command, word: Some(user), .. })) if command == "as-admin" => {
            os::admin::install_for(&user).map_err(|e| e.to_string())
        }
        Ok(Some(args)) => ask(&args),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            log::error!("{why}");
            if log::max_level() == log::LevelFilter::Off {
                eprintln!("{why}");
            }
            ExitCode::FAILURE
        }
    }
}

fn host_name() -> Option<String> {
    let name = if cfg!(windows) {
        std::env::var("COMPUTERNAME").ok()?
    } else {
        // What the user called this Mac, else its name on the network.
        let ask = |command: &str, args: &[&str]| {
            let out = std::process::Command::new(command).args(args).output().ok()?;
            let name = String::from_utf8(out.stdout).ok()?.trim().to_owned();
            (out.status.success() && !name.is_empty()).then_some(name)
        };
        match cfg!(target_os = "linux") {
            true => std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?.trim().to_owned(),
            false => ask("/usr/sbin/scutil", &["--get", "ComputerName"])
                .or_else(|| ask("hostname", &[]))?,
        }
    };
    Some(name.trim_end_matches(".local").to_owned()).filter(|n| !n.is_empty())
}

fn native(gate: Arc<Gate>, root: &Path) -> Result<Arc<dyn Platform>, String> {
    #[cfg(target_os = "linux")]
    return hopdesk_platform::native(gate, root);
    #[cfg(not(target_os = "linux"))]
    let _ = root; // only Linux keeps anything there
    #[cfg(any(target_os = "macos", windows))]
    return Ok(hopdesk_platform::native(gate));
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        drop(gate);
        Err("hopdesk runs on macOS, Windows and Linux; try --virtual here".into())
    }
}

fn run(args: Args) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let not_alone = hopdesk_platform::macos::stand_alone();
    let text = |e: std::io::Error| e.to_string();
    let profile = match args.profile.as_str() {
        "default" if args.pretend => "virtual".to_owned(),
        _ => args.profile,
    };
    let root = data_dir(&profile).map_err(text)?;
    if let Ok(client) = Client::new(&profile) {
        if client.call(None).is_ok() {
            eprintln!("hopdesk is already running. This is its settings page.");
            if !args.background {
                os::open_url(&client.page());
            }
            return Ok(());
        }
    }
    make_private_dir(&root).map_err(text)?;
    logfile::start(&root, args.verbose);
    #[cfg(target_os = "macos")]
    if let Some(error) = not_alone {
        log::warn!("hopdesk has the permissions of the app that started it: {error}");
    }
    let first = !root.join("config.json").exists();

    // The task starts it with no options of the user's.
    let plain = args.name.is_none() && args.peers.is_empty() && args.port == 0;
    let plain = plain && !args.pretend && !args.verbose;
    if plain && profile == "default" && !args.by_task && os::admin::hand_over() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if profile == "default" && !args.pretend {
        if let Err(error) = os::autostart::add_to_apps() {
            log::warn!("hopdesk is not among the desktop's apps: {error}");
        }
    }

    let gate = Arc::new(Gate::default());
    let platform: Arc<dyn Platform> = if args.pretend {
        Arc::new(Fake::new(args.pretend_os, vec![Monitor::new(0, 0, 1920, 1080, 1.0)]))
    } else {
        native(gate.clone(), &root)?
    };
    let name = match args.name {
        Some(name) => name,
        None if args.pretend => "Pretend computer".into(),
        None => host_name().unwrap_or_else(|| "This computer".into()),
    };
    let app = App::start(Options {
        platform: platform.clone(),
        gate,
        root,
        key: os::store_key(&profile).map_err(text)?,
        profile,
        name,
        listen: (Ipv4Addr::UNSPECIFIED, args.port).into(),
        peers: args.peers,
        discovery: true,
    })
    .map_err(text)?;
    let web = match Web::start(&app) {
        Ok(web) => web,
        Err(error) => {
            app.stop();
            return Err(error.to_string());
        }
    };
    let quitter = platform.clone();
    if let Err(error) = ctrlc::set_handler(move || quitter.quit()) {
        log::warn!("Ctrl+C will not stop it cleanly: {error}");
    }
    log::info!("hopdesk {} is running; `hopdesk settings` opens it", env!("CARGO_PKG_VERSION"));
    if (first || args.command == "open") && !args.background {
        app.open_settings();
    }
    platform.run(app.clone());
    app.stop();
    web.stop();
    if app.again() {
        return os::admin::start_again().map_err(text);
    }
    if app.failed() {
        return Err("hopdesk stopped because something in it broke".into());
    }
    Ok(())
}

const NOT_RUNNING: &str = "hopdesk is not running. Start it with: hopdesk run";

/// Asks the running app, the way its settings page does.
struct Client {
    port: u16,
    token: String,
}

impl Client {
    fn new(profile: &str) -> Result<Client, String> {
        let path = data_dir(profile).map_err(|e| e.to_string())?.join("runtime.json");
        let raw = std::fs::read(path).map_err(|_| NOT_RUNNING)?;
        let raw: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| NOT_RUNNING)?;
        let port = raw["port"].as_u64().and_then(|p| u16::try_from(p).ok()).ok_or(NOT_RUNNING)?;
        let token = raw["token"].as_str().ok_or(NOT_RUNNING)?.to_owned();
        Ok(Client { port, token })
    }

    fn page(&self) -> String {
        format!("http://127.0.0.1:{}/#{}", self.port, self.token)
    }

    fn call(&self, ask: Option<(&str, serde_json::Value)>) -> Result<serde_json::Value, String> {
        let (method, action, body) = match &ask {
            None => ("GET", "state", String::new()),
            Some((action, body)) => ("POST", *action, body.to_string()),
        };
        let at = (Ipv4Addr::LOCALHOST, self.port).into();
        let exchange = || -> std::io::Result<Vec<u8>> {
            let mut stream = TcpStream::connect_timeout(&at, Duration::from_secs(3))?;
            stream.set_read_timeout(Some(Duration::from_secs(90)))?;
            let head = format!(
                "{method} /api/{action} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                self.port,
                self.token,
                body.len()
            );
            stream.write_all((head + &body).as_bytes())?;
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer)?;
            Ok(answer)
        };
        let answer = exchange().map_err(|_| NOT_RUNNING)?;
        let split = answer.windows(4).position(|w| w == b"\r\n\r\n").ok_or(NOT_RUNNING)?;
        let head = String::from_utf8_lossy(&answer[..split]);
        let status = head.split(' ').nth(1).unwrap_or_default();
        let value: serde_json::Value = serde_json::from_slice(&answer[split + 4..])
            .map_err(|_| format!("hopdesk answered {status}"))?;
        match value["error"].as_str() {
            Some(why) if status != "200" => Err(why.to_owned()),
            _ => Ok(value),
        }
    }
}

fn find(state: &serde_json::Value, wanted: Option<&str>) -> Result<String, String> {
    let all = state["devices"].as_array().cloned().unwrap_or_default();
    let others: Vec<_> = all.iter().filter(|d| d["this"] != true).collect();
    let name = |d: &serde_json::Value| d["name"].as_str().unwrap_or_default().to_owned();
    let fits = |d: &&&serde_json::Value| match wanted {
        None => d["state"] == "connected",
        Some(wanted) => d["address"] == *wanted || name(d).to_lowercase() == wanted.to_lowercase(),
    };
    match others.iter().filter(fits).collect::<Vec<_>>()[..] {
        [one] => Ok(one["address"].as_str().unwrap_or_default().to_owned()),
        _ => {
            let names: Vec<_> = others.iter().map(|d| name(d)).collect();
            let names = if names.is_empty() { "none".into() } else { names.join(", ") };
            Err(format!("name one device. Linked: {names}"))
        }
    }
}

/// The one device that `wanted` means, of those that were found and the one that
/// asks, which need not be among them.
fn pick(state: &serde_json::Value, wanted: &str) -> Result<String, String> {
    let mut all = state["found"].as_array().cloned().unwrap_or_default();
    let asks = &state["meet"];
    if asks.is_object() && all.iter().all(|d| d["address"] != asks["address"]) {
        all.push(asks.clone());
    }
    let name = |d: &serde_json::Value| d["name"].as_str().unwrap_or_default().to_owned();
    // What looks like an address is one. A device can call itself anything, and
    // so also by the address of another.
    let low = wanted.to_lowercase();
    let fits = |d: &&serde_json::Value| match low.starts_with("off1") {
        true => d["address"] == *low,
        false => name(d).to_lowercase() == low,
    };
    match all.iter().filter(fits).collect::<Vec<_>>()[..] {
        [one] => Ok(one["address"].as_str().unwrap_or_default().to_owned()),
        [] => {
            let names: Vec<_> = all.iter().map(name).collect();
            let names = if names.is_empty() { "none".into() } else { names.join(", ") };
            Err(format!("{wanted} was not found on this network. Found: {names}"))
        }
        _ => Err(format!(
            "more than one device is called {wanted}. Use its address, which `hopdesk nearby` shows."
        )),
    }
}

/// Links with a device that was found, and waits until that is done. The user
/// answers in `typed`.
fn link_found(client: &Client, wanted: &str, typed: &mut impl BufRead) -> Result<(), String> {
    let address = pick(&client.call(None)?, wanted)?;
    let mut state = client.call(Some(("ask", json!({ "address": address }))))?;
    // The question that the user answered. The other device may ask again, and
    // then there is another number.
    let mut answered = json!(null);
    let mut told = false;
    loop {
        let meet = &state["meet"];
        if state["devices"].as_array().into_iter().flatten().any(|d| d["address"] == *address) {
            println!("Linked.");
            return Ok(());
        }
        if meet["address"] != *address {
            let why = state["link_result"]["reason"].as_str().filter(|why| !why.is_empty());
            return Err(why.unwrap_or("It was not linked. Try again.").to_owned());
        }
        if meet["busy"] == true && !told {
            let name = quoted(meet["name"].as_str().unwrap_or_default());
            println!("{name} takes no request now. Link with this device from there too.");
            told = true;
        }
        let to_type = meet["type"] == true;
        let number = meet["number"].as_str().unwrap_or_default();
        let open = to_type || !number.is_empty() && meet["yes"] != true;
        if open && meet["question"] != answered {
            let name = quoted(meet["name"].as_str().unwrap_or_default());
            if meet["leaves"] == true {
                println!("This device will leave the others it is linked with.");
            }
            match to_type {
                true => print!("{name} shows a number. Type it here, or nothing to say no: "),
                false => {
                    println!("Type this number on {name}, on its settings page: {number}");
                    print!("Has {name} taken it? [y/N] ");
                }
            }
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            typed.read_line(&mut line).map_err(|e| e.to_string())?;
            let line = line.trim();
            let (yes, number) = match to_type {
                true => (line.contains(|c: char| c.is_ascii_digit()), line),
                false => (matches!(line.to_lowercase().as_str(), "y" | "yes"), number),
            };
            let said = client.call(Some(("answer", json!({ "yes": yes, "number": number }))));
            if !yes {
                return said.and(Err("It was not linked.".into()));
            }
            match said {
                Ok(_) => {
                    if to_type {
                        println!("Now say yes on {name} too.");
                    }
                    answered = meet["question"].clone();
                }
                // It can be typed again, for as long as the request lasts.
                Err(why) if to_type => println!("{why}"),
                Err(why) => return Err(why),
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        state = client.call(None)?;
    }
}

fn ask(args: &Args) -> Result<(), String> {
    let known = [
        "settings",
        "status",
        "nearby",
        "code",
        "link",
        "unlink",
        "lock",
        "unlock",
        "back",
        "speedtest",
        "quit",
    ];
    let command = args.command.as_str();
    if !known.contains(&command) {
        return Err(format!("there is no command {command}. Try: hopdesk --help"));
    }
    let client = Client::new(&args.profile)?;
    let word = args.word.as_deref();
    let call = |action: &str, body| client.call(Some((action, body)));
    match command {
        "settings" => {
            client.call(None)?;
            os::open_url(&client.page());
        }
        "status" => {
            let state = client.call(None)?;
            let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
            println!("{}", text(&state["status"]));
            for d in state["devices"].as_array().into_iter().flatten() {
                let how = if d["this"] == true { "this device".into() } else { text(&d["state"]) };
                println!("  {}: {how}", text(&d["name"]));
            }
            if let Some(why) = state["permission"].as_str() {
                println!("{why}");
            }
        }
        "nearby" => {
            let state = client.call(None)?;
            let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
            let found = state["found"].as_array().cloned().unwrap_or_default();
            for d in &found {
                println!("{}  {}", text(&d["name"]), text(&d["address"]));
            }
            if found.is_empty() {
                println!("No other device that runs hopdesk was found on this network.");
            }
            // By its address: a stranger chose the name, and a shell would run
            // what is in it.
            let meet = &state["meet"];
            if meet.is_object() {
                let (name, address) = (quoted(&text(&meet["name"])), text(&meet["address"]));
                println!("{name} is being linked. Answer with: hopdesk link {address}");
            }
        }
        "link" if word.is_some_and(|word| !word.starts_with("oplink")) => {
            if args.leave {
                return Err("--leave is for a code. With a device, hopdesk asks you first.".into());
            }
            link_found(&client, word.unwrap_or_default(), &mut std::io::stdin().lock())?;
        }
        "code" => {
            let state = call("code", json!({}))?;
            println!("{}", state["code"]["text"].as_str().unwrap_or_default());
            eprintln!("On the other device: hopdesk link CODE. It works once, for ten minutes.");
        }
        "link" => {
            call(
                "link",
                json!({ "code": word.ok_or("link needs a device or a code")?, "leave": args.leave }),
            )?;
            println!("Asked the other device. `hopdesk status` shows it once it is linked.");
        }
        "unlink" => {
            let word = word.ok_or("unlink needs the device")?;
            let address = find(&client.call(None)?, Some(word))?;
            call("unlink", json!({ "address": address }))?;
        }
        "lock" | "unlock" => {
            call("settings", json!({ "locked": command == "lock" }))?;
        }
        "speedtest" => {
            let address = find(&client.call(None)?, word)?;
            let body = json!({ "address": address, "seconds": args.seconds });
            let report = &call("speedtest", body)?["report"];
            for name in ["pointer", "keys"] {
                let s = &report[name];
                println!(
                    "{name:8} sent {}, echoed {}, round trip p50 {} ms, p95 {} ms, p99 {} ms, \
                     max {} ms",
                    s["sent"], s["echoed"], s["p50_ms"], s["p95_ms"], s["p99_ms"], s["max_ms"]
                );
            }
            println!("cpu here {}%", report["cpu_percent"]);
            let met = if report["met"] == true { "met" } else { "MISSED" };
            println!("{met} the target: pointer p95 under 20 ms");
        }
        _ => {
            call(command, json!({}))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::Value as Json;

    use super::*;

    fn parsed(line: &str) -> Result<Args, String> {
        parse(["hopdesk"].into_iter().chain(line.split_whitespace()).map(OsString::from))
            .map(Option::unwrap)
    }

    #[test]
    fn options_work_before_and_after_the_command() {
        let args = parsed("--profile a.b run --virtual --virtual-os macos --peer 10.0.0.2:99");
        let args = args.unwrap();
        assert_eq!((args.profile.as_str(), args.command.as_str()), ("a.b", "run"));
        assert!(args.pretend && args.pretend_os == Os::Macos && args.peers.len() == 1);
        let args = parsed("speedtest pc --seconds 2.5").unwrap();
        assert_eq!((args.word.as_deref(), args.seconds), (Some("pc"), 2.5));
        assert_eq!(parsed("").unwrap().command, "");
    }

    #[test]
    fn mistakes_are_refused() {
        for bad in ["--what", "link a b", "--profile ../x", "--profile ..", "--port x", "--seconds"]
        {
            assert!(parsed(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_device_to_link_is_named_and_two_of_one_name_are_not_guessed_at() {
        let mut found = json!({ "meet": null, "found": [
            { "address": "off1a", "name": "Mac" },
            { "address": "off1b", "name": "PC" }, { "address": "off1c", "name": "pc" },
        ] });
        assert_eq!(pick(&found, "mac").unwrap(), "off1a");
        assert_eq!(pick(&found, "off1c").unwrap(), "off1c");
        assert!(pick(&found, "PC").unwrap_err().contains("more than one"));
        assert!(pick(&found, "phone").unwrap_err().contains("Mac, PC, pc"));
        // One that asks counts too, once, whether it was found or not.
        found["meet"] = json!({ "address": "off1d", "name": "phone" });
        assert_eq!(pick(&found, "phone").unwrap(), "off1d");
        found["meet"] = json!({ "address": "off1a", "name": "Mac" });
        assert_eq!(pick(&found, "mac").unwrap(), "off1a");
    }

    #[test]
    fn a_device_that_is_called_by_the_address_of_another_is_not_taken_for_it() {
        let found = |all: Json| json!({ "meet": null, "found": all });
        let (mac, other) = (
            json!({ "address": "off1a", "name": "Mac" }),
            json!({ "address": "off1z", "name": "off1a" }),
        );
        for wanted in ["off1a", "OFF1A"] {
            assert_eq!(pick(&found(json!([mac, other])), wanted).unwrap(), "off1a");
            assert!(pick(&found(json!([other])), wanted).is_err());
        }
        assert_eq!(pick(&found(json!([mac, other])), "off1z").unwrap(), "off1z");
    }

    /// Runs `link pc` against an app that gives these answers in turn. Also says
    /// what the app was asked to do.
    fn link_pc(typed: &str, answers: Vec<Json>) -> (Result<(), String>, Vec<(String, Json)>) {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for answer in answers {
                let mut stream = std::io::BufReader::new(listener.accept().unwrap().0);
                let (mut first, mut long) = (String::new(), 0);
                stream.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).unwrap();
                    match line.trim().split_once(": ") {
                        Some(("Content-Length", n)) => long = n.parse().unwrap(),
                        Some(_) => {}
                        None => break,
                    }
                }
                let mut body = vec![0; long];
                stream.read_exact(&mut body).unwrap();
                if let Some(action) = first.strip_prefix("POST /api/") {
                    let action = action.split(' ').next().unwrap().to_owned();
                    asked.push((action, serde_json::from_slice(&body).unwrap()));
                }
                write!(stream.get_mut(), "HTTP/1.1 200 OK\r\n\r\n{answer}").unwrap();
            }
            asked
        });
        let client = Client { port, token: "t".into() };
        let done = link_found(&client, "pc", &mut typed.as_bytes());
        (done, app.join().unwrap())
    }

    #[test]
    fn a_device_is_linked_from_the_command_line_after_a_yes() {
        let state = |number: Json, yes: bool| {
            json!({
                "found": [{ "address": "off1b", "name": "PC" }], "devices": [],
                "meet": {
                    "address": "off1b", "name": "PC", "number": number, "yes": yes,
                    "question": number,
                },
            })
        };
        let (none, shown) = (state(Json::Null, false), state(json!("123 456"), false));
        let said = state(json!("123 456"), true);
        let linked = json!({ "devices": [{ "address": "off1b" }], "meet": null });
        let ask = ("ask".to_owned(), json!({ "address": "off1b" }));
        let answer = |yes: bool| ("answer".to_owned(), json!({ "yes": yes, "number": "123 456" }));

        let start = [none.clone(), none, shown];
        let with = |more: &[&Json]| start.iter().chain(more.iter().copied()).cloned().collect();
        let (done, asked) = link_pc("y\n", with(&[&said, &said, &linked]));
        assert_eq!((done, asked), (Ok(()), vec![ask.clone(), answer(true)]));
        // The other device asked again, so there is another number to look at.
        let other = state(json!("654 321"), false);
        let (done, asked) = link_pc("y\ny\n", with(&[&said, &other, &said, &linked]));
        let again = ("answer".to_owned(), json!({ "yes": true, "number": "654 321" }));
        assert_eq!((done, asked), (Ok(()), vec![ask.clone(), answer(true), again]));
        // Anything but a yes is a no, and so is the end of the input.
        for typed in ["\n", "no\n", ""] {
            let (done, asked) = link_pc(typed, with(&[&json!({})]));
            assert!(done.is_err());
            assert_eq!(asked, [ask.clone(), answer(false)]);
        }
        // It ends elsewhere, and the reason is told.
        let over = json!({ "meet": null, "link_result": { "ok": "", "reason": "PC said no." } });
        let (done, _) = link_pc("y\n", with(&[&said, &over]));
        assert_eq!(done, Err("PC said no.".into()));
    }

    #[test]
    fn the_number_of_a_device_that_asks_is_typed_on_the_command_line() {
        let state = |to_type: bool, number: Json| {
            json!({
                "found": [{ "address": "off1b", "name": "PC" }], "devices": [],
                "meet": {
                    "address": "off1b", "name": "PC", "number": number, "type": to_type,
                    "yes": !to_type, "question": "q",
                },
            })
        };
        let (waits, said) = (state(true, Json::Null), state(false, json!("123 456")));
        let linked = json!({ "devices": [{ "address": "off1b" }], "meet": null });
        let ask = ("ask".to_owned(), json!({ "address": "off1b" }));
        let answer = |yes: bool, number: &str| {
            ("answer".to_owned(), json!({ "yes": yes, "number": number }))
        };
        let (done, asked) =
            link_pc("123456\n", vec![waits.clone(), waits.clone(), said.clone(), said, linked]);
        assert_eq!((done, asked), (Ok(()), vec![ask.clone(), answer(true, "123456")]));
        // A yes is not a number, and nothing else is one either.
        for typed in ["y\n", "\n", ""] {
            let (done, asked) = link_pc(typed, vec![waits.clone(), waits.clone(), json!({})]);
            assert!(done.is_err());
            assert_eq!(asked, [ask.clone(), answer(false, typed.trim())]);
        }
    }

    #[test]
    fn a_device_is_found_by_name_or_address_or_by_being_the_only_one() {
        let device = |name: &str, state: &str| json!({ "address": format!("off1{name}"), "name": name, "state": state, "this": false });
        let state = json!({ "devices": [
            { "address": "me", "name": "Mac", "state": "connected", "this": true },
            device("PC", "connected"), device("Old", "offline"),
        ]});
        assert_eq!(find(&state, None).unwrap(), "off1PC");
        assert_eq!(find(&state, Some("old")).unwrap(), "off1Old");
        assert_eq!(find(&state, Some("off1PC")).unwrap(), "off1PC");
        assert!(find(&state, Some("mac")).unwrap_err().contains("PC, Old"));
    }
}
