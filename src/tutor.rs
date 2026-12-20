//! Help › Ask the Tutor: a local AI that teaches you how to use this app.
//!
//! It answers from the app's own README (built in) and a short map of its
//! tabs, using a model you run yourself with Ollama (https://ollama.com). It's
//! optional and only in the standalone app: inside a DAW the Help tab just
//! points to it, so nothing here ever runs near the audio thread.
//!
//! Settings (environment): OLLAMA_URL (default http://127.0.0.1:11434),
//! TUTOR_MODEL, TUTOR_NUM_CTX (default 8192).
//!
//! Shared by Wildo's apps. Only the standard library, serde_json and egui.

use nih_plug_egui::egui::{self, Color32, RichText};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEFAULT_URL: &str = "http://127.0.0.1:11434";
const PREFERRED: &[&str] = &["qwen3:8b", "qwen3:4b", "qwen3", "llama3.1", "llama3.2", "gemma3", "mistral"];
const DOC_BUDGET: usize = 9000;
const HISTORY_TURNS: usize = 6;

// ================================================================ HTTP
struct Endpoint {
    host: String,
    port: u16,
    base: String,
}

fn endpoint() -> Option<Endpoint> {
    let url = std::env::var("OLLAMA_URL").unwrap_or_else(|_| DEFAULT_URL.into());
    parse_url(&url)
}

fn parse_url(url: &str) -> Option<Endpoint> {
    let rest = url.trim().trim_end_matches('/').strip_prefix("http://")?;
    let (hostport, base) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, String::new()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport.to_string(), 80),
    };
    Some(Endpoint { host, port, base })
}

/// Reads an HTTP/1.1 body that may be chunked.
struct Body<R: BufRead> {
    inner: R,
    chunked: bool,
    left: usize,
    done: bool,
}

impl<R: BufRead> Read for Body<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if !self.chunked {
            return self.inner.read(buf);
        }
        if self.left == 0 {
            let mut line = String::new();
            self.inner.read_line(&mut line)?;
            if line.trim().is_empty() {
                line.clear();
                self.inner.read_line(&mut line)?; // the CRLF after the previous chunk
            }
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk"))?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = size;
        }
        let want = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            self.done = true;
        }
        self.left -= n;
        Ok(n)
    }
}

fn request(ep: &Endpoint, method: &str, path: &str, body: Option<&str>, timeout: Duration) -> io::Result<(u16, BufReader<Body<BufReader<TcpStream>>>)> {
    let addr = (ep.host.as_str(), ep.port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address"))?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(timeout))?;
    let mut w = stream.try_clone()?;
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        ep.base,
        ep.host,
        ep.port,
        body.len()
    );
    w.write_all(req.as_bytes())?;
    w.flush()?;
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let code: u16 = line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let mut chunked = false;
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        let l = line.to_ascii_lowercase();
        if l.starts_with("transfer-encoding:") && l.contains("chunked") {
            chunked = true;
        }
    }
    Ok((code, BufReader::new(Body { inner: r, chunked, left: 0, done: false })))
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Status {
    pub available: bool,
    pub models: Vec<String>,
    pub model: String,
}

fn models() -> Vec<String> {
    let Some(ep) = endpoint() else { return vec![] };
    let Ok((200, mut r)) = request(&ep, "GET", "/api/tags", None, Duration::from_secs(4)) else { return vec![] };
    let mut s = String::new();
    if r.read_to_string(&mut s).is_err() {
        return vec![];
    }
    let v: serde_json::Value = serde_json::from_str(&s).unwrap_or_default();
    v["models"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["name"].as_str().map(String::from)).filter(|n| !n.to_lowercase().contains("embed")).collect())
        .unwrap_or_default()
}

pub fn pick(models: &[String], wanted: &str) -> String {
    let env = std::env::var("TUTOR_MODEL").unwrap_or_default();
    for w in [wanted, env.as_str()] {
        if !w.is_empty() {
            if let Some(m) = models.iter().find(|m| *m == w || **m == format!("{w}:latest")) {
                return m.clone();
            }
        }
    }
    for p in PREFERRED {
        if let Some(m) = models.iter().find(|m| *m == p || m.starts_with(&format!("{p}:"))) {
            return m.clone();
        }
    }
    models.first().cloned().unwrap_or_default()
}

pub fn status() -> Status {
    let models = models();
    let model = pick(&models, "");
    Status { available: !model.is_empty(), models, model }
}

enum Event {
    Piece(String),
    Error(String),
    Done,
}

fn error_text(code: u16, mut r: impl Read) -> String {
    let mut s = String::new();
    let _ = r.read_to_string(&mut s);
    serde_json::from_str::<serde_json::Value>(&s)
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| format!("Ollama said {code}"))
}

fn chat(messages: serde_json::Value, model: String, stop: Arc<AtomicBool>, send: impl Fn(Event)) {
    let Some(ep) = endpoint() else {
        return send(Event::Error("OLLAMA_URL must look like http://host:port".into()));
    };
    let num_ctx: u32 = std::env::var("TUTOR_NUM_CTX").ok().and_then(|v| v.parse().ok()).unwrap_or(8192);
    let mut body = serde_json::json!({"model": model, "messages": messages, "stream": true, "think": false,
                                      "options": {"num_ctx": num_ctx, "temperature": 0.3}});
    let mut reply = request(&ep, "POST", "/api/chat", Some(&body.to_string()), Duration::from_secs(300));
    if let Ok((code, r)) = reply {
        if code != 200 {
            let e = error_text(code, r);
            if !e.to_lowercase().contains("think") {
                return send(Event::Error(e));
            }
            body.as_object_mut().unwrap().remove("think"); // a model that can't switch thinking off
            reply = request(&ep, "POST", "/api/chat", Some(&body.to_string()), Duration::from_secs(300));
        } else {
            reply = Ok((code, r));
        }
    }
    let r = match reply {
        Ok((200, r)) => r,
        Ok((code, r)) => return send(Event::Error(error_text(code, r))),
        Err(e) => return send(Event::Error(format!("Couldn't reach Ollama at {}:{}: {e}", ep.host, ep.port))),
    };
    let mut hide = ThinkFilter::default();
    for line in r.lines() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        if let Some(e) = v["error"].as_str() {
            return send(Event::Error(e.into()));
        }
        let t = hide.feed(v["message"]["content"].as_str().unwrap_or(""));
        if !t.is_empty() {
            send(Event::Piece(t));
        }
        if v["done"].as_bool() == Some(true) {
            break;
        }
    }
    send(Event::Done);
}

/// Drops <think>…</think> blocks that some models write into the reply.
#[derive(Default)]
pub struct ThinkFilter {
    inside: bool,
    buf: String,
}

impl ThinkFilter {
    pub fn feed(&mut self, text: &str) -> String {
        self.buf.push_str(text);
        let mut out = String::new();
        loop {
            let tag = if self.inside { "</think>" } else { "<think>" };
            if let Some(i) = self.buf.find(tag) {
                if !self.inside {
                    out.push_str(&self.buf[..i]);
                }
                self.buf.drain(..i + tag.len());
                self.inside = !self.inside;
                continue;
            }
            let mut keep = 0;
            for k in (1..tag.len().min(self.buf.len() + 1)).rev() {
                if self.buf.is_char_boundary(self.buf.len() - k) && tag.starts_with(&self.buf[self.buf.len() - k..]) {
                    keep = k;
                    break;
                }
            }
            let cut = self.buf.len() - keep;
            if !self.inside {
                out.push_str(&self.buf[..cut]);
            }
            self.buf.drain(..cut);
            break;
        }
        out
    }
}

// ================================================================ the manual
pub fn split_sections(md: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut body = String::new();
    let mut in_code = false;
    let flush = |path: &[String], body: &str, out: &mut Vec<(String, String)>| {
        let b = body.trim();
        if !b.is_empty() {
            let t = if path.is_empty() { "Introduction".to_string() } else { path.join(" › ") };
            out.push((t, b.to_string()));
        }
    };
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if !in_code && (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
            flush(&path, &body, &mut out);
            body.clear();
            path.truncate(hashes - 1);
            path.push(line[hashes..].trim().trim_end_matches('#').trim().to_string());
        } else if !line.trim_start().starts_with("![") && !line.trim_start().starts_with('<') {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&path, &body, &mut out);
    out
}

const STOP: &[&str] = &["the", "and", "are", "can", "does", "for", "from", "how", "into", "its", "that", "then", "there", "this",
    "use", "using", "want", "what", "when", "where", "which", "who", "why", "will", "with", "you", "your", "get", "set", "make", "work", "way", "just", "like"];

fn terms(q: &str) -> Vec<String> {
    q.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '+' || c == '#'))
        .filter(|w| w.len() > 2 && !STOP.contains(w))
        .map(String::from)
        .collect()
}

fn clip(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    let cut = s[..end].rfind(' ').unwrap_or(end);
    format!("{} …", &s[..cut])
}

pub fn pick_sections(sections: &[(String, String)], question: &str) -> Vec<(String, String)> {
    if sections.is_empty() {
        return vec![];
    }
    let qs = terms(question);
    let mut scored: Vec<(usize, usize)> = sections
        .iter()
        .enumerate()
        .map(|(i, (t, b))| {
            let (t, b) = (t.to_lowercase(), b.to_lowercase());
            (qs.iter().map(|w| 3 * t.matches(w.as_str()).count() + b.matches(w.as_str()).count().min(5)).sum(), i)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut chosen = vec![0usize];
    let mut used = sections[0].1.len().min(900);
    for (s, i) in scored {
        if s == 0 {
            break;
        }
        let size = (sections[i].0.len() + sections[i].1.len()).min(2500);
        if chosen.contains(&i) || used + size > DOC_BUDGET {
            continue;
        }
        chosen.push(i);
        used += size;
    }
    chosen.sort();
    let many = chosen.len() > 1;
    chosen
        .into_iter()
        .map(|i| (sections[i].0.clone(), clip(&sections[i].1, if i == 0 && many { 900 } else { 2500 })))
        .collect()
}

const SYSTEM: &str = "You are the built-in tutor for {app}. You teach the user how to use {app}: what its parts do and how to get things done, step by step.

Rules:
- Answer only from the manual excerpts and the window map below. Use the exact names of tabs, buttons and controls from them, in bold, like **Help** or **REC**.
- Give numbered steps for how-to questions, and keep answers short. Offer to go deeper.
- If the manual and the map don't cover something, say so plainly and suggest where in the app to look. Never invent features, settings or shortcuts.
- If asked for a tour or lesson, walk through the main parts in order, one or two sentences each, then suggest a first thing to try.

Window map of {app}:
{map}

Manual excerpts:
{docs}";

pub fn build_messages(app: &str, map: &str, sections: &[(String, String)], history: &[(bool, String)], question: &str) -> serde_json::Value {
    let docs: Vec<String> = pick_sections(sections, question).into_iter().map(|(t, b)| format!("## {t}\n{b}")).collect();
    let system = SYSTEM.replace("{app}", app).replace("{map}", map).replace("{docs}", &docs.join("\n\n"));
    let mut msgs = vec![serde_json::json!({"role": "system", "content": system})];
    let skip = history.len().saturating_sub(2 * HISTORY_TURNS);
    for (user, text) in &history[skip..] {
        msgs.push(serde_json::json!({"role": if *user { "user" } else { "assistant" }, "content": text}));
    }
    msgs.push(serde_json::json!({"role": "user", "content": question}));
    serde_json::Value::Array(msgs)
}

// ================================================================ the window
#[derive(Default)]
pub struct Tutor {
    pub open: bool,
    status: Status,
    checking: Option<Mutex<Receiver<Status>>>,
    checked: Option<Instant>,
    model: String,
    history: Vec<(bool, String)>,
    input: String,
    stream: Option<Mutex<Receiver<Event>>>,
    stop: Arc<AtomicBool>,
    answer: String,
    error: String,
    sections: Option<Vec<(String, String)>>,
}

const QUICK: &[(&str, &str)] = &[
    ("Give me a tour", "Give me a quick tour of this app: what each main part is for."),
    ("How do I start?", "I'm new. What should I do first, step by step?"),
    ("What's on this screen?", "Explain what's on the main window and what each part does."),
];

impl Tutor {
    fn check(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.checking {
            let got = rx.lock().map(|r| r.try_recv()).unwrap_or(Err(TryRecvError::Disconnected));
            match got {
                Ok(st) => {
                    if self.model.is_empty() || !st.models.contains(&self.model) {
                        self.model = st.model.clone();
                    }
                    self.status = st;
                    self.checking = None;
                }
                Err(TryRecvError::Disconnected) => self.checking = None,
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
            }
            return;
        }
        if self.checked.map_or(true, |t| t.elapsed() > Duration::from_secs(20)) {
            self.checked = Some(Instant::now());
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(status());
                ctx.request_repaint();
            });
            self.checking = Some(Mutex::new(rx));
        }
    }

    fn busy(&self) -> bool {
        self.stream.is_some()
    }

    fn ask(&mut self, ctx: &egui::Context, app: &str, map: &str, manual: &str, question: String) {
        let q = question.trim().to_string();
        if q.is_empty() || self.busy() {
            return;
        }
        let sections = self.sections.get_or_insert_with(|| split_sections(manual));
        let msgs = build_messages(app, map, sections, &self.history, &q);
        self.history.push((true, q));
        self.answer.clear();
        self.error.clear();
        self.input.clear();
        self.stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let (stop, model, ctx) = (self.stop.clone(), self.model.clone(), ctx.clone());
        std::thread::spawn(move || {
            chat(msgs, model, stop, |e| {
                let _ = tx.send(e);
                ctx.request_repaint();
            })
        });
        self.stream = Some(Mutex::new(rx));
    }

    fn poll(&mut self) {
        let Some(rx) = &self.stream else { return };
        loop {
            let got = rx.lock().map(|r| r.try_recv()).unwrap_or(Err(TryRecvError::Disconnected));
            match got {
                Ok(Event::Piece(t)) => self.answer.push_str(&t),
                Ok(Event::Error(e)) => self.error = e,
                Ok(Event::Done) | Err(TryRecvError::Disconnected) => {
                    if self.answer.trim().is_empty() {
                        if matches!(self.history.last(), Some((true, _))) {
                            self.history.pop();
                        }
                    } else {
                        self.history.push((false, std::mem::take(&mut self.answer)));
                    }
                    self.stream = None;
                    return;
                }
                Err(TryRecvError::Empty) => return,
            }
        }
    }
}

/// In the Help tab: a button that opens the tutor, or a note on how to get it.
pub fn help_button(ui: &mut egui::Ui, t: &mut Tutor, standalone: bool, accent: Color32) {
    if !standalone {
        ui.label(RichText::new("Open the standalone app to learn it with the built-in AI tutor.").small().weak());
        return;
    }
    t.check(ui.ctx());
    if t.status.available {
        if ui.button(RichText::new("Ask the Tutor…").color(accent)).on_hover_text("Learn this app with a local AI tutor (Ollama)").clicked() {
            t.open = true;
        }
    } else {
        ui.label(RichText::new("For a built-in AI tutor, install Ollama (ollama.com) and pull a model, such as qwen3:8b.").small().weak());
    }
}

/// Call every frame from the editor: draws the tutor window when it's open.
pub fn window(ctx: &egui::Context, t: &mut Tutor, app: &str, map: &str, manual: &str, accent: Color32) {
    if !t.open {
        return;
    }
    t.check(ctx);
    t.poll();
    let mut open = true;
    let mut ask: Option<String> = None;
    egui::Window::new(format!("{app} Tutor"))
        .open(&mut open)
        .default_size([520.0, 460.0])
        .resizable(true)
        .collapsible(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Model");
                egui::ComboBox::from_id_salt("tutor-model").selected_text(t.model.clone()).show_ui(ui, |ui| {
                    for m in &t.status.models {
                        ui.selectable_value(&mut t.model, m.clone(), m);
                    }
                });
                if ui.add_enabled(!t.busy(), egui::Button::new("New conversation")).clicked() {
                    t.history.clear();
                    t.error.clear();
                }
            });
            ui.separator();
            let h = (ui.available_height() - 64.0).max(80.0);
            egui::ScrollArea::vertical().max_height(h).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                if t.history.is_empty() && !t.busy() {
                    ui.label(RichText::new(format!("Hi! I can show you around {app}. Ask how to do something, or pick a button below.")).italics());
                }
                for (user, text) in &t.history {
                    if *user {
                        ui.label(RichText::new(format!("You: {text}")).strong().color(accent));
                    } else {
                        markdown(ui, text);
                    }
                    ui.add_space(6.0);
                }
                if t.busy() {
                    if t.answer.is_empty() {
                        ui.label(RichText::new("Thinking…").italics().weak());
                    } else {
                        markdown(ui, &t.answer);
                    }
                }
                if !t.error.is_empty() {
                    ui.colored_label(Color32::from_rgb(224, 80, 63), format!("Couldn't get an answer: {}", t.error));
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (label, q) in QUICK {
                    if ui.add_enabled(!t.busy(), egui::Button::new(*label).small()).clicked() {
                        ask = Some(q.to_string());
                    }
                }
            });
            ui.horizontal(|ui| {
                let w = ui.available_width() - 60.0;
                let r = ui.add(egui::TextEdit::singleline(&mut t.input).hint_text(format!("Ask how to do something in {app}…")).desired_width(w));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if t.busy() {
                    if ui.button("Stop").clicked() {
                        t.stop.store(true, Ordering::Relaxed);
                    }
                } else if ui.button("Ask").clicked() || enter {
                    ask = Some(t.input.clone());
                }
            });
            ui.label(RichText::new("Answers come from your local model and this app's manual; they can be wrong.").small().weak());
        });
    if let Some(q) = ask {
        t.ask(ctx, app, map, manual, q);
    }
    if !open {
        t.open = false;
        t.stop.store(true, Ordering::Relaxed);
    }
    if t.busy() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

/// Just enough Markdown for tutor answers: headings, lists and **bold**.
fn markdown(ui: &mut egui::Ui, text: &str) {
    for line in text.lines() {
        let l = line.trim_end();
        if l.trim().is_empty() {
            ui.add_space(4.0);
            continue;
        }
        let (heading, l) = match l.trim_start().strip_prefix('#') {
            Some(_) => (true, l.trim_start().trim_start_matches('#').trim()),
            None => (false, l),
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (i, part) in l.split("**").enumerate() {
                if part.is_empty() {
                    continue;
                }
                let mut rt = RichText::new(part.replace('`', ""));
                if i % 2 == 1 || heading {
                    rt = rt.strong();
                }
                ui.label(rt);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const MANUAL: &str = "# Demo\n\nA demo app.\n\n## Installing\n\nRun it.\n\n## Exporting loops\n\nUse **Export** to save a loop as WAV.\n\n```\n# not a heading\n```\n\n## Troubleshooting\n\nCheck the cable.\n";

    #[test]
    fn sections_and_picking() {
        let s = split_sections(MANUAL);
        let titles: Vec<_> = s.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(titles, ["Demo", "Demo › Installing", "Demo › Exporting loops", "Demo › Troubleshooting"]);
        assert!(s[2].1.contains("# not a heading"));
        let p: Vec<_> = pick_sections(&s, "How do I export a loop?").into_iter().map(|x| x.0).collect();
        assert_eq!(p[0], "Demo");
        assert!(p.contains(&"Demo › Exporting loops".to_string()) && !p.contains(&"Demo › Troubleshooting".to_string()));
    }

    #[test]
    fn think_filter_across_pieces() {
        let mut f = ThinkFilter::default();
        let out: String = ["a<", "think>x", "y</thi", "nk>b <", "c"].iter().map(|p| f.feed(p)).collect();
        assert_eq!(out + &f.buf, "ab <c");
    }

    #[test]
    fn urls() {
        let e = parse_url("http://10.0.0.5:8080/ollama/").unwrap();
        assert_eq!((e.host.as_str(), e.port, e.base.as_str()), ("10.0.0.5", 8080, "/ollama"));
        assert!(parse_url("https://x").is_none());
    }

    #[test]
    fn talks_to_a_chunked_server() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().take(2) {
                let mut s = s.unwrap();
                let mut req = String::new();
                let mut buf = [0u8; 8192];
                while !(req.contains("\r\n\r\n") && {
                    let (head, body) = req.split_once("\r\n\r\n").unwrap();
                    let len = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0usize);
                    body.len() >= len
                }) {
                    let n = s.read(&mut buf).unwrap();
                    req.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                let body = if req.starts_with("GET /api/tags") {
                    r#"{"models":[{"name":"nomic-embed-text:latest"},{"name":"qwen3:8b"}]}"#.to_string() + "\n"
                } else {
                    ["1. Open ", "<think>hm</think>", "**Help**."]
                        .iter()
                        .map(|p| serde_json::json!({"message": {"content": p}, "done": false}).to_string() + "\n")
                        .collect::<String>()
                        + "{\"done\":true}\n"
                };
                let mut out = String::from("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/x-ndjson\r\n\r\n");
                for chunk in body.as_bytes().chunks(7) {
                    out += &format!("{:x}\r\n{}\r\n", chunk.len(), String::from_utf8_lossy(chunk));
                }
                out += "0\r\n\r\n";
                s.write_all(out.as_bytes()).unwrap();
            }
        });
        std::env::set_var("OLLAMA_URL", format!("http://127.0.0.1:{port}"));
        std::env::remove_var("TUTOR_MODEL");
        let st = status();
        assert_eq!(st, Status { available: true, models: vec!["qwen3:8b".into()], model: "qwen3:8b".into() });
        let msgs = build_messages("Demo", "- Tab Help", &split_sections(MANUAL), &[(true, "hi".into()), (false, "hello".into())], "How do I export?");
        assert_eq!(msgs.as_array().unwrap().len(), 4);
        assert!(msgs[0]["content"].as_str().unwrap().contains("Exporting loops"));
        let out = Arc::new(Mutex::new(String::new()));
        let o = out.clone();
        chat(msgs, "qwen3:8b".into(), Arc::new(AtomicBool::new(false)), move |e| {
            if let Event::Piece(p) = e {
                o.lock().unwrap().push_str(&p)
            }
        });
        assert_eq!(*out.lock().unwrap(), "1. Open **Help**.");
    }

}
