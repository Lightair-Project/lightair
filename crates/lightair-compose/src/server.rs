//! The local server pages load compositions from: 127.0.0.1 on a port of its own, one thread a
//! connection. Each composition registered gets an id that every address of it starts with
//! (`/<id>/…`), so only its own files are served, along with Lightair's own addresses under
//! `/<id>/__lightair/`: the page that steps it (`harness.html`), the bundled fonts, its video
//! frames, and files a value names by absolute path.

use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The page runtime, put first in a composition's `<head>`.
pub const RUNTIME_JS: &str = include_str!("runtime.js");

/// The probe strip below the frame (device pixels tall) and its cells (device pixels wide): 24
/// cells give the frame's sequence number in bits (white: set), then an error flag, then a red
/// and a blue marker.
pub const STRIP: u32 = 4;
pub const CELL: u32 = 4;
pub const BITS: u32 = 24;

/// A composition being served.
pub struct Doc {
    /// Its folder: every file of it is served from here.
    pub folder: PathBuf,
    /// The file to open, relative to the folder ("index.html").
    pub index: String,
    /// Its own size in CSS pixels.
    pub css_size: (u32, u32),
    /// `window.__lightairInit` (JSON) without `base`, which the server adds.
    pub init: serde_json::Map<String, serde_json::Value>,
    /// Files outside the folder it may load (media its values name by absolute path).
    pub files: HashSet<PathBuf>,
    /// Every frame drawn on fresh layers (see [`crate::Spec::fresh`]).
    pub fresh: bool,
    /// A widget from a raw take: its page run again with what it was handed on air.
    pub widget: Option<lightair_widgets::take::Replay>,
}

/// A recorded widget's page reaches this server only.
const WIDGET_POLICY: &str = "default-src 'self' 'unsafe-inline' 'unsafe-eval' data: blob:; form-action 'none'";

pub struct Server {
    port: u16,
    docs: RwLock<HashMap<String, Arc<Doc>>>,
}

/// The one server of this process, started the first time it's needed.
pub fn server() -> std::io::Result<Arc<Server>> {
    static SERVER: OnceLock<Result<Arc<Server>, String>> = OnceLock::new();
    SERVER.get_or_init(|| start().map_err(|e| e.to_string())).clone().map_err(std::io::Error::other)
}

fn start() -> std::io::Result<Arc<Server>> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let server = Arc::new(Server { port, docs: RwLock::new(HashMap::new()) });
    let s = server.clone();
    std::thread::Builder::new().name("compose-server".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let s = s.clone();
            let _ = std::thread::Builder::new().name("compose-conn".into()).spawn(move || {
                let _ = s.serve(stream);
            });
        }
    })?;
    tracing::debug!(port, "composition server started");
    Ok(server)
}

/// A new id: 128 bits from the process's random hasher keys, the time and a counter.
fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
    let mut out = String::new();
    for salt in [0x9e37_79b9_u64, 0x85eb_ca6b] {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(n ^ salt);
        h.write_u64(now);
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

impl Server {
    /// Serves `doc` until [`Server::unregister`]: its id.
    pub fn register(&self, doc: Doc) -> String {
        let id = new_id();
        self.docs.write().insert(id.clone(), Arc::new(doc));
        id
    }

    pub fn unregister(&self, id: &str) {
        self.docs.write().remove(id);
    }

    /// Where a registered composition's files are: `http://127.0.0.1:port/<id>/`.
    pub fn base(&self, id: &str) -> String {
        format!("http://127.0.0.1:{}/{id}/", self.port)
    }

    /// The page that steps the composition (see `harness`).
    pub fn harness_url(&self, id: &str) -> String {
        format!("{}__lightair/harness.html", self.base(id))
    }

    fn serve(&self, stream: TcpStream) -> std::io::Result<()> {
        stream.set_read_timeout(Some(std::time::Duration::from_secs(120)))?;
        let _ = stream.set_nodelay(true);
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut out = stream;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let mut parts = line.split_whitespace();
            let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("/").to_string());
            let mut headers = HashMap::new();
            let mut length = 0usize;
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h)? == 0 {
                    return Ok(());
                }
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    let k = k.trim().to_ascii_lowercase();
                    if k == "content-length" {
                        length = v.trim().parse().unwrap_or(0);
                    }
                    headers.insert(k, v.trim().to_string());
                }
            }
            // (nothing here takes a body: read past one)
            if length > 0 {
                std::io::copy(&mut (&mut reader).take(length as u64), &mut std::io::sink())?;
            }
            let reply =
                if method == "GET" || method == "HEAD" { self.answer(&target, &headers) } else { Reply::status(405) };
            reply.write(&mut out, method == "HEAD")?;
        }
    }

    fn answer(&self, target: &str, headers: &HashMap<String, String>) -> Reply {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let path = percent_decode(path);
        let mut segments = path.trim_start_matches('/').splitn(2, '/');
        let first = segments.next().unwrap_or("");
        let rest = segments.next().unwrap_or("");
        let doc = self.docs.read().get(first).cloned();
        let (id, doc, rest) = match doc {
            Some(d) => (first.to_string(), d, rest.to_string()),
            // an address from the site's root (`/images/a.png`): the composition the page that
            // asked for it is from
            None => match headers.get("referer").and_then(|r| self.doc_of_url(r)) {
                Some((id, d)) => (id, d, path.trim_start_matches('/').to_string()),
                None => return Reply::status(404),
            },
        };
        let query = parse_query(query);
        if let Some(own) = rest.strip_prefix("__lightair/") {
            return self.lightair(&id, &doc, own, &query);
        }
        if let Some(w) = doc.widget.as_ref().filter(|_| rest == doc.index) {
            let segment = query.get("segment").and_then(|s| s.parse().ok()).unwrap_or(0);
            let mut run = w.payload(segment);
            let html = w.page();
            if let (Some(run), serde_json::Value::Object(outline)) = (run.as_object_mut(), w.outline()) {
                run.extend(outline);
                // promises and the like need their turn between its tasks
                let code = w.doc.widget.custom.as_ref().map_or("", |c| c.js.as_str());
                let inline = w.doc.widget.custom.as_ref().map_or("", |c| c.html.as_str());
                let waits = |s: &str| {
                    ["await", ".then(", "Promise", "queueMicrotask", "Observer"].iter().any(|w| s.contains(w))
                };
                run.insert("async".into(), (waits(code) || waits(inline)).into());
            }
            let mut init = doc.init.clone();
            init.insert("widget".into(), run);
            let page = inject(&html, &self.init_script(&id, &doc, init));
            return Reply { policy: Some(WIDGET_POLICY), ..Reply::ok("text/html; charset=utf-8", page.into_bytes()) };
        }
        // (a package widget's own files, which its page asks for beside itself)
        let package = || doc.widget.as_ref().and_then(|_| inside(&doc.folder.join("package"), &rest));
        let Some(file) = inside(&doc.folder, &rest).or_else(package) else { return Reply::status(404) };
        let Ok(bytes) = std::fs::read(&file) else { return Reply::status(404) };
        let kind = content_type(&file);
        // the runtime goes into the composition's page (a nested composition's file, fetched by
        // the runtime itself, stays as it is)
        let dest = headers.get("sec-fetch-dest").map(String::as_str).unwrap_or("document");
        if kind.starts_with("text/html") && matches!(dest, "iframe" | "document" | "frame") {
            let html = String::from_utf8_lossy(&bytes);
            return Reply::ok(kind, inject(&html, &self.init_script(&id, &doc, doc.init.clone())).into_bytes());
        }
        Reply::ok(kind, bytes)
    }

    fn init_script(&self, id: &str, doc: &Doc, mut init: serde_json::Map<String, serde_json::Value>) -> String {
        init.insert("base".into(), self.base(id).into());
        init.insert("width".into(), doc.css_size.0.into());
        init.insert("height".into(), doc.css_size.1.into());
        let json = serde_json::Value::Object(init).to_string().replace('<', "\\u003c");
        format!(
            "<script>window.__lightairInit={json};</script><script>{}</script>",
            RUNTIME_JS.replace("</script", "<\\/script")
        )
    }

    fn doc_of_url(&self, url: &str) -> Option<(String, Arc<Doc>)> {
        let rest = url.split_once("://").map_or(url, |(_, r)| r);
        let path = rest.find('/').map_or("", |i| &rest[i..]);
        let id = path.trim_start_matches('/').split('/').next()?;
        self.docs.read().get(id).cloned().map(|d| (id.to_string(), d))
    }

    /// The file a page's media address is (a composition's own file, or one registered by
    /// absolute path).
    fn media_path(&self, src: &str) -> Option<PathBuf> {
        let rest = src.split_once("://").map_or(src, |(_, r)| r);
        let (host, path) = rest.split_at(rest.find('/')?);
        if !host.starts_with("127.0.0.1") && !host.starts_with("localhost") {
            return None;
        }
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let path = percent_decode(path);
        let mut segments = path.trim_start_matches('/').splitn(2, '/');
        let id = segments.next()?;
        let rest = segments.next().unwrap_or("");
        let doc = self.docs.read().get(id).cloned()?;
        if rest == "__lightair/file" {
            let file = PathBuf::from(parse_query(query).remove("path")?);
            return doc.files.contains(&file).then_some(file);
        }
        inside(&doc.folder, rest)
    }

    fn lightair(&self, id: &str, doc: &Doc, what: &str, query: &HashMap<String, String>) -> Reply {
        match what {
            "harness.html" => Reply::ok("text/html; charset=utf-8", harness(doc).into_bytes()),
            "fonts.css" => Reply::ok("text/css; charset=utf-8", crate::fonts::css().as_bytes().to_vec()),
            "file" => {
                let Some(file) = query.get("path").map(PathBuf::from).filter(|f| doc.files.contains(f)) else {
                    return Reply::status(404);
                };
                match std::fs::read(&file) {
                    Ok(b) => Reply::ok(content_type(&file), b),
                    Err(_) => Reply::status(404),
                }
            }
            "video-info" => {
                let Some(path) = query.get("src").and_then(|s| self.media_path(s)) else { return Reply::status(404) };
                match crate::video::info(&path) {
                    Ok(i) => Reply::ok(
                        "application/json",
                        serde_json::json!({ "width": i.width, "height": i.height, "fps": i.fps, "duration_s": i.duration_ms as f64 / 1000.0 })
                            .to_string()
                            .into_bytes(),
                    ),
                    Err(e) => Reply::error(500, &e),
                }
            }
            "video" => {
                let Some(path) = query.get("src").and_then(|s| self.media_path(s)) else { return Reply::status(404) };
                let n = |k: &str| query.get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let (index, w, h) = (n("i"), n("w") as u32, n("h") as u32);
                if w == 0 || h == 0 || w > 8192 || h > 8192 {
                    return Reply::status(400);
                }
                match crate::video::frame(&path, index, (w, h)) {
                    Ok(rgba) => Reply::ok("application/octet-stream", rgba),
                    Err(e) => Reply::error(500, &e),
                }
            }
            _ => match what.strip_prefix("fonts/") {
                Some(rel) => match crate::fonts::folder().and_then(|f| inside(&f, rel)) {
                    Some(file) => match std::fs::read(&file) {
                        Ok(b) => Reply::ok(content_type(&file), b),
                        Err(_) => Reply::status(404),
                    },
                    None => Reply::status(404),
                },
                None => {
                    let _ = id;
                    Reply::status(404)
                }
            },
        }
    }
}

/// The page a stepped composition is opened in: the composition in a frame of its own size at the
/// top left, and the probe strip under it, which says which seek a painted frame shows. The
/// composition's seeks run in order, one a frame, inside the page's own animation frame, so the
/// frame that commits a seek's probe holds exactly that seek's picture.
fn harness(doc: &Doc) -> String {
    let (w, h) = doc.css_size;
    let fresh = doc.fresh;
    // a recorded widget's animations run on from frame to frame (display:none would end them):
    // the frame it's in goes undrawn instead
    let keep = doc.widget.is_some();
    let index = doc.index.trim_start_matches('/');
    let src = index.split('/').map(percent_encode).collect::<Vec<_>>().join("/");
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{{margin:0;padding:0;background:transparent;overflow:hidden}}
#c{{position:absolute;left:0;top:0;width:{w}px;height:{h}px;border:0;background:transparent;color-scheme:normal}}
#p{{position:absolute;left:0;top:{h}px}}
</style></head><body><iframe id="c" src="../{src}" scrolling="no"></iframe><canvas id="p"></canvas><script>
(function(){{
var BITS={BITS},CELL={CELL},STRIP={STRIP},FRESH={fresh},KEEP={keep};
var f=document.getElementById('c'),p=document.getElementById('p');
var dpr=window.devicePixelRatio||1;
p.width=(BITS+3)*CELL;p.height=STRIP;
p.style.width=(p.width/dpr)+'px';p.style.height=(STRIP/dpr)+'px';
var ctx=p.getContext('2d');
function log(m){{console.log('\u0001lightair:'+m);}}
function probe(seq,err){{
for(var i=0;i<BITS;i++){{ctx.fillStyle=(seq>>i)&1?'#fff':'#000';ctx.fillRect(i*CELL,0,CELL,STRIP);}}
ctx.fillStyle=err?'#fff':'#000';ctx.fillRect(BITS*CELL,0,CELL,STRIP);
ctx.fillStyle='#f00';ctx.fillRect((BITS+1)*CELL,0,CELL,STRIP);
ctx.fillStyle='#00f';ctx.fillRect((BITS+2)*CELL,0,CELL,STRIP);
}}
probe(0,false);
var q=[],busy=false,hold=false,asked=false,gone=null;
function ask(){{if(!asked){{asked=true;requestAnimationFrame(tick);}}}}
function tick(){{
asked=false;
if(busy)return;
if(hold){{hold=false;if(q.length)ask();return;}}
if(!q.length)return;
// fresh layers: the composition's page goes undrawn for one frame (display:none on its root,
// not on the frame, which Chromium would throttle), so every layer of the next is made anew
if(FRESH&&KEEP){{
if(!gone){{gone=true;f.style.visibility='hidden';probe(0,false);ask();return;}}
gone=null;f.style.visibility='';
}}else if(FRESH){{
var de=f.contentDocument&&f.contentDocument.documentElement;
// (with no seek's number: a paint of it is never taken for a frame)
if(de&&!gone){{gone=[de.style.getPropertyValue('display'),de.style.getPropertyPriority('display')];de.style.setProperty('display','none','important');probe(0,false);ask();return;}}
if(de&&gone){{if(gone[0])de.style.setProperty('display',gone[0],gone[1]);else de.style.removeProperty('display');gone=null;}}
}}
var job=q.shift();busy=true;var inside=true;
var lw=f.contentWindow&&f.contentWindow.__lightair;
var done=function(err){{
busy=false;
if(err)log('error:'+job[1]+':'+err);
probe(job[1],!!err);
// a seek finished outside the animation frame: its probe commits on the next frame, which
// must not carry the next seek too
if(!inside)hold=true;
if(q.length)ask();
}};
if(!lw){{done('the composition has no Lightair runtime');return;}}
// a recorded widget's page run from another start: loaded again first
var again=lw.needs?lw.needs(job[0]):null;
if(again!==null){{
inside=false;
// (in a frame of its own: Chromium stops a frame that's navigated many times in a few seconds)
var g=f.cloneNode(false);
g.style.visibility='';
g.addEventListener('load',function(){{
lw=f.contentWindow&&f.contentWindow.__lightair;
if(!lw){{done('the widget did not load again');return;}}
lw.loaded.then(function(){{try{{lw.seek(job[0],job[1],function(e){{done(e);if(!e)log('ready:'+job[1]);}});}}catch(e){{done(String(e));}}}});
}},{{once:true}});
g.src='../{src}?segment='+again;
f.replaceWith(g);
f=g;
return;
}}
try{{lw.seek(job[0],job[1],done);}}catch(e){{done(String(e));}}
inside=false;
}}
window.__lh={{seek:function(t,seq){{q.push([t,seq]);ask();}},
// which timed element is shown in a box at time t (`--check`), once the seeks are done
which:function(t,id,b){{
var go=function(){{
if(busy||q.length){{setTimeout(go,20);return;}}
var de=f.contentDocument&&f.contentDocument.documentElement;
if(KEEP&&gone){{gone=null;f.style.visibility='';}}
if(de&&gone){{if(gone[0])de.style.setProperty('display',gone[0],gone[1]);else de.style.removeProperty('display');gone=null;}}
var lw=f.contentWindow&&f.contentWindow.__lightair;
if(!lw||!lw.which){{log('which:'+id+':null');return;}}
try{{lw.which(t,b,function(r){{log('which:'+id+':'+JSON.stringify(r));}});}}catch(e){{log('which:'+id+':null');}}
}};go();}}}};
function loaded(){{
var lw=f.contentWindow&&f.contentWindow.__lightair;
if(!lw){{log('failed:the composition has no Lightair runtime');return;}}
lw.loaded.then(function(info){{var e=lw.loadError();if(e)log('warn:'+e);log('loaded:'+JSON.stringify(info));}});
}}
f.addEventListener('load',loaded,{{once:true}});
}})();
</script></body></html>"#
    )
}

/// `html` with `script` right after its `<head …>` (or where a head would start).
pub fn inject(html: &str, script: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let after = |tag: &str| -> Option<usize> {
        let mut from = 0;
        while let Some(i) = lower[from..].find(tag) {
            let at = from + i;
            let next = lower.as_bytes().get(at + tag.len()).copied();
            if matches!(next, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
                return lower[at..].find('>').map(|j| at + j + 1);
            }
            from = at + tag.len();
        }
        None
    };
    let at = after("<head")
        .or_else(|| after("<html"))
        .or_else(|| lower.find("<!doctype").and_then(|i| lower[i..].find('>').map(|j| i + j + 1)));
    match at {
        Some(i) => format!("{}{script}{}", &html[..i], &html[i..]),
        None => format!("{script}{html}"),
    }
}

/// `rel` inside `folder`, never above it.
fn inside(folder: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let path = folder.join(rel);
    path.is_file().then_some(path)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("ogg") => "audio/ogg",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn parse_query(q: &str) -> HashMap<String, String> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

struct Reply {
    status: u16,
    kind: &'static str,
    body: Vec<u8>,
    /// Its `Content-Security-Policy`.
    policy: Option<&'static str>,
}

impl Reply {
    fn ok(kind: &'static str, body: Vec<u8>) -> Reply {
        Reply { status: 200, kind, body, policy: None }
    }

    fn status(status: u16) -> Reply {
        Reply { status, kind: "text/plain; charset=utf-8", body: Vec::new(), policy: None }
    }

    fn error(status: u16, message: &str) -> Reply {
        Reply { status, kind: "text/plain; charset=utf-8", body: message.as_bytes().to_vec(), policy: None }
    }

    fn write(&self, out: &mut TcpStream, head_only: bool) -> std::io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            _ => "Error",
        };
        let policy = self.policy.map(|p| format!("Content-Security-Policy: {p}\r\n")).unwrap_or_default();
        let head = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\n{policy}Connection: keep-alive\r\n\r\n",
            self.status,
            self.kind,
            self.body.len()
        );
        out.write_all(head.as_bytes())?;
        if !head_only {
            out.write_all(&self.body)?;
        }
        out.flush()
    }
}
