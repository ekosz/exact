//! What a frame's web view shows, decided without WebView2: where its `src`
//! is loaded from, the origin its guest posts from, the wrapper document
//! around it, and what the wrapper tells the arm.
//!
//! Every frame is a wrapper document whose one inner `<iframe>` carries the
//! app's `src` and `sandbox` as written, so HTML's sandbox and a browser's
//! frame `load` (an error page's included) hold as they do in a page (LLP
//! 1020 D2). The wrapper is served by the arm at a synthetic origin and is
//! the only document that may speak to the host.

use url::Url;

/// The host of the wrapper documents. WebView2 asks the arm for every
/// request to it, so it never reaches the network.
pub const WRAPPER_HOST: &str = "exact.invalid";

/// The origin of the app's own pages (`assets/`, `deck/`), which the arm
/// serves from the files beside the executable while such a page is shown.
pub const PAGES: &str = "https://app.exact.invalid";

/// The trees a page may be served from: those a web build publishes beside
/// the app's page, never the rest of what is beside the executable.
const TREES: [&str; 2] = ["assets/", "deck/"];

/// Where a frame's `src` is loaded from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A URL the inner frame loads as written: `http:`, `https:`, `data:`,
    /// `about:` or `blob:`; `about:blank` for an empty `src`.
    Url(String),
    /// One of the app's pages, at this URL under [`PAGES`].
    Page(String),
    /// Not shown, for this reason: the inner frame shows it instead.
    Refused(String),
}

/// Where `src` is loaded from.
pub fn source(src: &str) -> Source {
    let src = src.trim();
    if src.is_empty() {
        return Source::Url("about:blank".into());
    }
    match scheme(src) {
        Some(scheme) if ["http", "https"].contains(&scheme.as_str()) && synthetic(src) => {
            Source::Refused(format!(
                "{src}: {WRAPPER_HOST} is where Windows serves its frames, which an iframe cannot show"
            ))
        }
        Some(scheme) if ["http", "https", "data", "about", "blob"].contains(&scheme.as_str()) => {
            Source::Url(src.into())
        }
        Some(scheme) if scheme == "app" => Source::Refused(format!(
            "{src}: Windows does not yet show an app file in an iframe; show a page under assets/ or deck/"
        )),
        Some(_) => Source::Refused(format!(
            "{src} is not a URL an iframe loads: http, https, data, about or blob, or a page under assets/ or deck/"
        )),
        None => page(src).map_or_else(
            || Source::Refused(format!("{src} is not a file under assets/ or deck/")),
            Source::Page,
        ),
    }
}

/// Whether `url` is on the wrapper's host or the app's pages' host, whose
/// documents the arm alone serves: a guest there would share the wrapper's
/// origin or the pages' origin.
fn synthetic(url: &str) -> bool {
    let host = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    host.is_some_and(|h| {
        let h = h.trim_end_matches('.');
        h == WRAPPER_HOST || h.ends_with(&format!(".{WRAPPER_HOST}"))
    })
}

/// A URL's scheme, lowercased, as the URL parser reads one: letters, digits,
/// `+`, `-` and `.` after a letter, before the first `:` and before any `/`,
/// `?` or `#`.
fn scheme(src: &str) -> Option<String> {
    let end = src.find(':')?;
    let scheme = &src[..end];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then(|| scheme.to_ascii_lowercase())
}

/// A scheme-less `src`'s URL under [`PAGES`], resolved from the root as the
/// web resolves it beside the app's page, its query and fragment kept.
fn page(src: &str) -> Option<String> {
    if src.starts_with("//") {
        return None;
    }
    let url = Url::parse(PAGES).ok()?.join(src).ok()?;
    let path = url.path().trim_start_matches('/');
    (url.origin().ascii_serialization() == PAGES && TREES.iter().any(|t| path.starts_with(t)))
        .then(|| url.into())
}

/// The file a request for `url` under [`PAGES`] reads, under `root`; `None`
/// for one outside the page trees or one whose path a file name cannot
/// carry. The URL parser resolves dot segments, `%2e` spellings included,
/// before the trees are checked; a decoded segment that could still leave
/// its directory (`\`, a drive's `:`) is refused.
pub fn page_file(root: &std::path::Path, url: &str) -> Option<std::path::PathBuf> {
    let url = Url::parse(url).ok()?;
    if url.origin().ascii_serialization() != PAGES {
        return None;
    }
    let path = url.path().trim_start_matches('/');
    if !TREES.iter().any(|t| path.starts_with(t)) {
        return None;
    }
    let mut file = root.to_path_buf();
    for segment in path.split('/') {
        let segment = percent_decode(segment)?;
        let plain = |c: char| !matches!(c, '\\' | ':' | '\0' | '/');
        if segment.is_empty() || !segment.chars().all(plain) {
            return None;
        }
        file.push(segment);
    }
    Some(file)
}

/// `file`, a path [`page_file`] gave under `root`, with every link in it
/// followed, if it is still inside its page tree: a symbolic link or a
/// junction under `assets/` or `deck/` that leads out of that tree is not
/// served. The arm reads the path this returns, not `file`.
pub fn contained(root: &std::path::Path, file: &std::path::Path) -> Option<std::path::PathBuf> {
    let tree = file.strip_prefix(root).ok()?.components().next()?;
    let tree = root.join(tree).canonicalize().ok()?;
    let file = file.canonicalize().ok()?;
    file.starts_with(&tree).then_some(file)
}

fn percent_decode(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = segment.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A page file's `Content-Type`, by its extension, as a static server sends
/// it; text in UTF-8.
pub fn content_type(path: &std::path::Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "txt" | "md" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        _ => "application/octet-stream",
    }
}

/// The origin the guest's messages must come from, as `MessageEvent.origin`
/// spells it: `"null"` for a sandbox without `allow-same-origin`, else the
/// origin of the `src` the app wrote; `None` when no message is the app's
/// (an opaque `data:` or `about:` guest outside such a sandbox, a refusal).
pub fn guest_origin(source: &Source, sandbox: Option<&str>) -> Option<String> {
    if matches!(source, Source::Refused(_)) {
        return None;
    }
    let tokens = sandbox.map(|s| s.split_ascii_whitespace().map(str::to_ascii_lowercase));
    if let Some(mut tokens) = tokens {
        if !tokens.any(|t| t == "allow-same-origin") {
            return Some("null".into());
        }
    }
    let url = match source {
        Source::Url(url) | Source::Page(url) => Url::parse(url).ok()?,
        Source::Refused(_) => return None,
    };
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

/// The URL of frame `id`'s wrapper for its `generation`th document. An
/// `http:` guest has an `http:` wrapper: Chromium blocks an `http:` frame in
/// an `https:` page as mixed content.
pub fn wrapper_url(id: u32, generation: u32, source: &Source) -> String {
    let insecure = matches!(source, Source::Url(url) if scheme(url).as_deref() == Some("http"));
    let scheme = if insecure { "http" } else { "https" };
    format!("{scheme}://{WRAPPER_HOST}/frame/{id}/{generation}/index.html")
}

/// The wrapper document for `source` under `sandbox`, its script stamped
/// with `generation`.
///
/// The arm closes the message channel when the guest starts to replace its
/// document ([`Channel::navigation_started`]), through `__exactRevokeGuest`;
/// where it cannot tell, the inner frame's second `load` closes it. Either
/// way the wrapper says `close`, which the arm hears once. A message goes
/// out only from the inner frame's window at the expected origin while the
/// channel is open, a non-string as JSON; a host post goes in only once the
/// guest committed or spoke, and while the channel is open.
pub fn wrapper(source: &Source, sandbox: Option<&str>, generation: u32) -> String {
    let inner = match source {
        Source::Url(url) | Source::Page(url) => format!(" src=\"{}\"", attribute(url)),
        Source::Refused(why) => format!(" srcdoc=\"{}\"", attribute(&refusal(why))),
    };
    let restriction = sandbox
        .map(|s| format!(" sandbox=\"{}\"", attribute(s)))
        .unwrap_or_default();
    let origin = script_string(guest_origin(source, sandbox).as_deref());
    format!(
        r#"<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<style>html,body,iframe{{margin:0;width:100%;height:100%;border:0;display:block}}body{{overflow:hidden}}</style>
<iframe id="exact-frame" allow="fullscreen *"{inner}{restriction}></iframe>
<script>
(() => {{
  const inner = document.getElementById('exact-frame');
  const bridge = window.chrome.webview;
  const guestOrigin = {origin};
  const out = message => bridge.postMessage(JSON.stringify(Object.assign(message, {{generation: {generation}}})));
  let committed = false, connected = false, closed = false;
  window.__exactRevokeGuest = () => {{
    if (closed) return;
    closed = true;
    out({{kind: 'close'}});
  }};
  bridge.addEventListener('message', event => {{
    if (closed || (!committed && !connected) || guestOrigin === null || typeof event.data !== 'string') return;
    inner.contentWindow.postMessage(event.data, guestOrigin === 'null' ? '*' : guestOrigin);
  }});
  addEventListener('message', event => {{
    if (event.source !== inner.contentWindow || closed || guestOrigin === null || event.origin !== guestOrigin) return;
    connected = true;
    let payload = event.data;
    if (typeof payload !== 'string') {{
      try {{ payload = JSON.stringify(payload); }} catch {{ return; }}
    }}
    if (typeof payload !== 'string') return;
    out({{kind: 'message', payload}});
  }});
  inner.addEventListener('load', () => {{
    if (committed) window.__exactRevokeGuest();
    committed = true;
    out({{kind: 'load'}});
  }});
}})();
</script>
"#
    )
}

/// The app's post as the JSON `PostWebMessageAsJson` takes: a string
/// literal, which the wrapper's `message` listener receives as that string.
/// `PostWebMessageAsString` takes a NUL-terminated string, which would end
/// the post at its first NUL.
pub fn host_post(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// The page a refused `src` shows in its frame, which loads as a browser's
/// error page does.
fn refusal(why: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><style>body{{font:14px system-ui;padding:16px;color:#6b1d1d;background:#fff3f3}}</style><p>{}</p>",
        attribute(why)
    )
}

fn attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `value` as a script literal that cannot end its `<script>`.
fn script_string(value: Option<&str>) -> String {
    let literal = serde_json::to_string(&value).unwrap_or_else(|_| "null".into());
    literal.replace('<', "\\u003c")
}

/// One served document's message channel, as the arm keeps it: what the
/// wrapper of its generation says, which the app hears, and whether the
/// app's posts go in.
///
/// A message can only come from a committed document, and a document is
/// replaced only by a navigation of the guest's frame. So the frame's first
/// navigation (with its redirects, which keep its id) loads `src`, and any
/// later one replaces the document: the channel closes as it starts, before
/// the replacement can post, whether or not the first document loaded.
#[derive(Debug)]
pub struct Channel {
    generation: u32,
    first: Option<u64>,
    loaded: bool,
    heard: bool,
    closed: bool,
    /// The document's first `load` is not the guest's: the page of a
    /// refused `src`, or the same guest served again after its renderer ended.
    suppress_load: bool,
}

/// What the app hears of a channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    /// The guest's `load`.
    Load,
    /// The guest's message.
    Message(String),
    /// The channel closed.
    Close,
}

impl Channel {
    /// The channel of the `generation`th document, whose first `load` is
    /// heard unless `suppress_load`.
    pub fn new(generation: u32, suppress_load: bool) -> Self {
        Self {
            generation,
            first: None,
            loaded: false,
            heard: false,
            closed: false,
            suppress_load,
        }
    }

    /// The document's generation.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Whether the guest has loaded a document.
    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// The guest's frame starts navigation `id`: true when that replaces the
    /// guest's document and closes the channel, which happens once.
    pub fn navigation_started(&mut self, id: u64) -> bool {
        if *self.first.get_or_insert(id) == id || self.closed {
            return false;
        }
        self.closed = true;
        true
    }

    /// What wrapper `text` tells the app, if it is this generation's and the
    /// channel lets it through. The guest's `load` is heard after the channel
    /// closes, as an `<iframe>`'s fires for every document.
    pub fn told(&mut self, text: &str) -> Option<Told> {
        match bridged(text, self.generation)? {
            Bridged::Load => {
                self.loaded = true;
                (!std::mem::take(&mut self.suppress_load)).then_some(Told::Load)
            }
            Bridged::Message(_) if self.closed => None,
            Bridged::Message(payload) => {
                self.heard = true;
                Some(Told::Message(payload))
            }
            Bridged::Close if self.closed => None,
            Bridged::Close => {
                self.closed = true;
                Some(Told::Close)
            }
        }
    }

    /// Whether the app's posts go in: the guest loaded or spoke, and its
    /// channel is open.
    pub fn takes_posts(&self) -> bool {
        (self.loaded || self.heard) && !self.closed
    }
}

/// What a wrapper told the arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bridged {
    /// The inner frame's `load`.
    Load,
    /// The guest's message.
    Message(String),
    /// The guest replaced its document: its channel closed.
    Close,
}

/// What wrapper `text` says, if it is from the wrapper of `generation`.
pub fn bridged(text: &str, generation: u32) -> Option<Bridged> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if value["generation"].as_u64() != Some(u64::from(generation)) {
        return None;
    }
    match value["kind"].as_str()? {
        "load" => Some(Bridged::Load),
        "close" => Some(Bridged::Close),
        "message" => Some(Bridged::Message(value["payload"].as_str()?.to_owned())),
        _ => None,
    }
}

#[cfg(test)]
#[path = "document_tests.rs"]
mod tests;
