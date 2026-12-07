//! An `iframe` a host shows in a web view of its own, a platform window over
//! its window at the frame's box (Windows: WebView2, `host/windows/web`).
//! What crosses between the presenter and that host:
//!
//! - **Which frames are live and what each shows** ([`Presenter::web_frames`]):
//!   its allocation, `src` and `sandbox`, as the tree has them now, painted
//!   or not, so a host follows the tree while its window draws nothing; and
//!   where the last paint put it, its content box and the part of it its
//!   ancestors' clips leave visible, in device pixels, which a host reads
//!   after a paint. A frame not shown (hidden, under a hidden route, clipped
//!   away) has no place, and its web view is hidden, not closed.
//! - **What the app posts to a frame** ([`Presenter::take_web_posts`]),
//!   `postMessage(text, iframeId)` in order.
//! - **What the web view tells back** ([`Presenter::web_frame_heard`]): its
//!   guest's `load`, `message` and `close`, a `src` it refused (`error`), and
//!   the keyboard focus it took or lost, each for the allocation and session
//!   it was made for.
//!
//! The web view is above the window's own drawing: painted content that
//! overlaps a frame's box is hidden behind it.
//!
//! A partitioned frame is refused here (LLP 1020.002 §11: Windows `later`):
//! it is not loaded in the default store, and its `navigateerror` and the
//! journal say so, once for each allocation, partition and `src`.

use super::Presenter;
use crate::paint::Rect4;
use exact_kernel::{NodeKey, NodeType, PropId, ViewId};
use exact_plan::EventKind;
use exact_runner::{DataSource, Event};
use std::collections::BTreeMap;

/// What the presenter keeps for the frames of a host that shows them.
#[derive(Default)]
pub(crate) struct Frames {
    /// Whether the journal has the line for an `iframe` nothing shows.
    pub(crate) absence_said: bool,
    engine: Engine,
    posts: Vec<(ViewId, NodeKey, String)>,
    /// The partitioned frames refused so far, with the partition and `src`
    /// each was refused for.
    refused: BTreeMap<NodeKey, (String, String)>,
    /// The engine, where the presenter drives it itself.
    #[cfg(target_os = "linux")]
    pub(crate) driven: Option<Box<host::Driven>>,
}

#[cfg(target_os = "linux")]
#[path = "web_host.rs"]
mod host;

impl Frames {
    /// A replaced runner starts a new journal and a new tree; what the host
    /// learned of its web engine stands.
    pub(crate) fn replaced(&mut self) {
        self.absence_said = false;
        self.posts.clear();
        self.refused.clear();
    }
}

/// The host's web engine, as far as the presenter knows it.
#[derive(Clone, Debug, Default, PartialEq)]
enum Engine {
    /// The host shows no frame.
    #[default]
    Absent,
    /// The host shows frames and has not yet said whether its engine runs.
    Starting,
    Running,
    /// It does not run, for this reason.
    Missing(String),
}

/// A live `iframe` as a host's web view shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct WebFrame {
    /// The node.
    pub view: ViewId,
    /// The node's allocation: a renewed node is another frame.
    pub key: NodeKey,
    /// The runner's session: a replaced runner's frames are other frames.
    pub session: u64,
    /// `src` as the app wrote it; empty when unset.
    pub src: String,
    /// `sandbox` as the app wrote it; `None` when the attribute is absent.
    pub sandbox: Option<String>,
    /// Where the last paint put it, or `None` when it is not shown.
    pub place: Option<WebFramePlace>,
}

/// A shown frame's place in the window's client area, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebFramePlace {
    /// The frame's content box: `[x, y, width, height]`.
    pub content: [i32; 4],
    /// The part of the content box its ancestors' clips leave visible,
    /// never empty: `[x, y, width, height]`.
    pub visible: [i32; 4],
}

/// What a host's web view tells about its frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebFrameHeard {
    /// The guest's document finished loading, an error page included.
    Load,
    /// The guest posted this string to its parent, from the origin of the
    /// `src` the app wrote.
    Message(String),
    /// The guest replaced its document, and its message channel closed.
    Close,
    /// The web view refused the frame's `src`, for this reason: the frame
    /// shows why, and `load` does not fire.
    Error(String),
    /// The web view took the keyboard focus (`true`) or lost it.
    Focused(bool),
    /// The person moved the focus out of the web view with Tab, or with
    /// Shift+Tab (`backward`): it goes to the page's next stop after the
    /// frame (before it), as Tab leaves an `<iframe>`'s last element.
    FocusLeft {
        /// Shift+Tab.
        backward: bool,
    },
}

impl<D: DataSource> Presenter<D> {
    /// The host shows frames in web views of its own. Until it says whether
    /// its engine runs ([`Self::web_engine`]), no absence is said.
    pub fn serve_web_frames(&mut self) {
        if self.frames.engine == Engine::Absent {
            self.frames.engine = Engine::Starting;
        }
    }

    /// Whether the host's web engine runs (`Ok`), or why it does not. Without
    /// one a live frame keeps its box and draws nothing, and the journal says
    /// why once.
    pub fn web_engine(&mut self, answer: Result<(), String>) {
        self.frames.engine = match answer {
            Ok(()) => Engine::Running,
            Err(why) => Engine::Missing(why),
        };
        self.frame_absence();
    }

    /// Where a host's web engine keeps its data: in the app's own data
    /// directory, or in a temporary one for a run that keeps none (an app
    /// with no id, a drive that names no scratch store).
    pub fn web_engine_data(&self) -> std::path::PathBuf {
        let app = self.host.runner().data_ref().app_id();
        let root = crate::picker::store_root(app).ok().flatten();
        root.unwrap_or_else(|| std::env::temp_dir().join("exact"))
            .join("web")
    }

    /// Whether a host's web view shows this host's frames.
    pub fn web_frames_shown(&self) -> bool {
        self.frames.engine == Engine::Running
    }

    /// Whether the frame at `view` is one a host's web view refuses and
    /// never loads: a partitioned one.
    pub(crate) fn web_frame_refused(&self, view: ViewId) -> bool {
        self.frames.engine != Engine::Absent
            && (self.host.kernel().node(view)).is_some_and(|n| {
                n.node_type == NodeType::WebView && n.props.str(PropId::Partition).is_some()
            })
    }

    /// Why the journal says a live frame draws nothing: `None` while a host
    /// shows frames or has yet to say whether it can.
    pub(super) fn frame_absence_reason(&self) -> Option<String> {
        match &self.frames.engine {
            Engine::Absent => Some("this host has no web engine".into()),
            Engine::Missing(why) => Some(why.clone()),
            Engine::Starting | Engine::Running => None,
        }
    }

    /// Whether a host's web view takes the app's posts to its frames.
    pub(super) fn web_frames_take_posts(&self) -> bool {
        matches!(self.frames.engine, Engine::Starting | Engine::Running)
    }

    /// An ordered host→iframe string for the host's web view.
    pub(super) fn post_to_web_frame(&mut self, view: ViewId, key: NodeKey, text: &str) {
        self.frames.posts.push((view, key, text.to_owned()));
    }

    /// The posts made since the last call, in order, each with the frame's
    /// node and allocation.
    pub fn take_web_posts(&mut self) -> Vec<(ViewId, NodeKey, String)> {
        std::mem::take(&mut self.frames.posts)
    }

    /// Every live unpartitioned frame, in tree order, with its `src` and
    /// `sandbox` as the tree has them now, placed as the last paint placed it
    /// at `scale` device pixels to the CSS pixel. A partitioned frame is left
    /// out and refused at the frame, which can commit.
    pub fn web_frames(&mut self, scale: f32) -> Vec<WebFrame> {
        let kernel = self.host.kernel();
        if !kernel.has_type(NodeType::WebView) {
            self.frames.refused.clear();
            return Vec::new();
        }
        let session = self.brush.native_session;
        let ids = kernel.preorder_where(&kernel.roots(), |kind, _| kind == NodeType::WebView);
        let (mut frames, mut partitioned) = (Vec::new(), Vec::new());
        for id in ids {
            let Some(node) = kernel.node(id) else {
                continue;
            };
            let src = node.props.str(PropId::Src).unwrap_or_default().to_owned();
            if let Some(partition) = node.props.str(PropId::Partition) {
                let name = node.props.str(PropId::Id).map(str::to_owned);
                partitioned.push((id, node.key, name, partition.to_owned(), src));
                continue;
            }
            frames.push(WebFrame {
                view: id,
                key: node.key,
                session,
                src,
                sandbox: node.props.str(PropId::Sandbox).map(str::to_owned),
                place: self.web_frame_place(id, scale),
            });
        }
        self.frames
            .refused
            .retain(|key, _| partitioned.iter().any(|p| p.1 == *key));
        if self.frames.engine != Engine::Absent {
            for (view, key, name, partition, src) in partitioned {
                // An earlier refusal's handler can commit: a frame it changed
                // is refused as it is now, at the host's next call.
                let kernel = self.host.kernel();
                let same = (kernel.node(view)).is_some_and(|n| {
                    n.key == key
                        && n.props.str(PropId::Partition) == Some(partition.as_str())
                        && n.props.str(PropId::Src).unwrap_or_default() == src
                });
                if !same {
                    continue;
                }
                self.refuse_partition(view, key, name, partition, src);
            }
        }
        frames
    }

    fn web_frame_place(&self, id: ViewId, scale: f32) -> Option<WebFramePlace> {
        let kernel = self.host.kernel();
        if self.host.route_visibility(id).0 || !self.display.allows(kernel, id) {
            return None;
        }
        let painted = self.boxes.iter().find(|b| b.id == id && b.visible)?;
        let node = kernel.node(id)?;
        let content = painted.native_content(kernel, &node)?;
        let visible = match painted.clip {
            Some(clip) => intersect(content, clip)?,
            None => content,
        };
        Some(WebFramePlace {
            content: device(content, scale)?,
            visible: device(visible, scale)?,
        })
    }

    /// A partitioned frame's `navigateerror`, as Android refuses a partition
    /// it cannot keep.
    fn refuse_partition(
        &mut self,
        view: ViewId,
        key: NodeKey,
        name: Option<String>,
        partition: String,
        src: String,
    ) {
        let refused = (partition, src);
        if self.frames.refused.get(&key) == Some(&refused) {
            return;
        }
        let message = format!(
            "partition \"{}\": {} does not yet keep an iframe's partition, so the frame is not loaded",
            refused.0,
            super::host_name()
        );
        self.frames.refused.insert(key, refused);
        let name = name.unwrap_or_else(|| view.to_string());
        self.host.log(format!("iframe {name}: {message}"));
        let record = serde_json::json!({
            "url": "", "destination": "", "navigationId": 0, "navigationType": "push",
            "title": "", "icons": [], "canGoBack": false, "canGoForward": false, "loading": false,
            "partitioned": false, "controller": "person",
            "error": "NotSupportedError", "message": message, "recovering": false,
        });
        self.frame_event(view, "navigateerror", &record.to_string());
    }

    /// What the host's web view for the frame at `view` of allocation `key`,
    /// made in `session`, tells; true when it reached a live frame.
    pub fn web_frame_heard(
        &mut self,
        view: ViewId,
        key: NodeKey,
        session: u64,
        heard: WebFrameHeard,
    ) -> bool {
        match heard {
            WebFrameHeard::Load => self.reader_frame_loaded(view, key, session),
            WebFrameHeard::Message(text) => self.reader_frame_message(view, key, session, &text),
            WebFrameHeard::Close => self.web_frame_dispatch(view, key, session, Event::Close),
            WebFrameHeard::Error(why) => {
                let error = Event::Media(EventKind::Error, why);
                self.web_frame_dispatch(view, key, session, error)
            }
            WebFrameHeard::FocusLeft { backward } => {
                if !self.live_frame(view, key, session) {
                    return false;
                }
                self.reader_frame_focused(view, key, session, false);
                // HTML's sequential focus navigation starting point, which
                // Tab moves on from while nothing has the focus.
                self.focus_start = Some(view);
                // The guest took the Tab, so the presenter saw no key: the
                // stop it lands on shows its ring as after any Tab.
                self.key_shows_ring("Tab");
                let now = self.host.now();
                if let Some(error) = self.move_focus(backward, now) {
                    self.host.log(error);
                }
                true
            }
            WebFrameHeard::Focused(focused) => {
                if !self.live_frame(view, key, session) {
                    return false;
                }
                self.reader_frame_focused(view, key, session, focused);
                // The frame holds the keyboard, as a focused `<iframe>` is
                // the page's active element: no painted node keeps it.
                if focused && self.focus.is_some() {
                    let now = self.host.now();
                    if let Some(error) = self.set_focus(None, now) {
                        self.host.log(error);
                    }
                }
                true
            }
        }
    }

    /// `event` to the unpartitioned frame it was made for, if it handles it.
    fn web_frame_dispatch(
        &mut self,
        view: ViewId,
        key: NodeKey,
        session: u64,
        event: Event,
    ) -> bool {
        let kind = match &event {
            Event::Media(kind, _) => *kind,
            _ => EventKind::Close,
        };
        if !self.live_frame(view, key, session)
            || (self.host.kernel().node(view))
                .is_some_and(|node| node.props.str(PropId::Partition).is_some())
            || !(self.host.runner().handlers_of(view)).contains(&kind)
        {
            return false;
        }
        let dispatched = self.host.dispatch_now(view, event);
        if let Some(error) = dispatched.or(self.after_commit()) {
            self.host.log(error);
        }
        true
    }
}

fn intersect(a: Rect4, b: Rect4) -> Option<Rect4> {
    let (left, top) = (a.0.max(b.0), a.1.max(b.1));
    let (right, bottom) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

/// `rect` in device pixels, each edge rounded to the nearest pixel, as the
/// painter snaps a box to the pixel grid; `None` when nothing is left.
fn device(rect: Rect4, scale: f32) -> Option<[i32; 4]> {
    let edge = |v: f32| (v * scale).round() as i32;
    let (left, top) = (edge(rect.0), edge(rect.1));
    let (right, bottom) = (edge(rect.0 + rect.2), edge(rect.1 + rect.3));
    (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
}
