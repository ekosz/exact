//! The driver's requests, one JSON line each on stdin. While the loop waits
//! for the next one, a reply the executor queues commits when it lands, as
//! on the other hosts: the app goes on with what the reply starts (a renewal
//! after a 401) while the driver talks to a server. A seekable drive's
//! clock moves by request.

use super::{answer, refusal, tagged};
use crate::presenter::Presenter;
use exact_runner::{json::field_str, DataSource};

/// Answer one request.
pub fn handle<D: DataSource + Default>(p: &mut Presenter<D>, line: &str) -> String {
    handle_request(p, line, true)
}

/// Answer without consuming the window's next frame. A capture that consumed
/// existing damage leaves that same damage for the carrier to present.
pub fn handle_for_window<D: DataSource + Default>(p: &mut Presenter<D>, line: &str) -> String {
    let dirty = p.dirty();
    let answer = handle_request(p, line, false);
    if dirty && !p.dirty() {
        p.repaint();
    }
    answer
}

/// A window whose surface must fit its native pixels cannot substitute another display scale
/// or resize its viewport independently of the native window.
pub fn handle_for_window_at_native_scale<D: DataSource + Default>(
    p: &mut Presenter<D>,
    line: &str,
    native_scale: f32,
) -> String {
    debug_assert!(native_scale.is_finite() && native_scale > 0.0);
    let op = field_str(line, "op");
    if op.as_deref() == Some("prefer") {
        let request: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
        let value = &request["page"]["display-scale"];
        let scale = value
            .as_str()
            .and_then(|text| text.parse::<f32>().ok())
            .or_else(|| value.as_f64().map(|number| number as f32));
        if scale.is_some_and(|scale| scale.is_finite() && scale > 0. && scale != native_scale) {
            return tagged(
                p,
                line,
                refusal(
                    "display",
                    "prefer: display-scale must match the native window",
                )
                .to_string(),
            );
        }
    }
    if op.as_deref() == Some("tap") {
        if let Ok(request) = serde_json::from_str::<serde_json::Value>(line) {
            if request.get("resize").is_some() {
                if let Err(malformed) = super::parse_resize(&request) {
                    return tagged(p, line, malformed);
                }
                return tagged(
                    p,
                    line,
                    refusal(
                        "display",
                        "tap resize: the viewport follows the native window; use a headless drive to resize it",
                    )
                    .to_string(),
                );
            }
        }
    }
    handle_for_window(p, line)
}

fn handle_request<D: DataSource + Default>(
    p: &mut Presenter<D>,
    line: &str,
    headless: bool,
) -> String {
    p.agent = true;
    p.poll_images();
    // A reply whose wake the loop has not yet taken commits before this
    // operation (the loop applies the others as they land) — a
    // finished update check likewise, and the commands the last
    // operation's commits asked for run before this one is answered.
    let now = p.live_time().unwrap_or_else(|| p.host().now());
    if let Some(e) = p.pump(now) {
        eprintln!("exact: {e}");
    }
    p.poll_update();
    p.poll_development(D::default);
    p.run_commands(D::default);
    p.sync_surfaces();
    // A command is a turn of the loop for the hatches (LLP 1075.003.000.001
    // §2.5): what they asked of elements during the last one runs before
    // this one, a snapshot of it, and its caps start at nothing.
    p.hatch_command();
    p.hatch_turn();
    if matches!(
        field_str(line, "op").as_deref(),
        Some("tap" | "type" | "share" | "prefer" | "midi")
    ) {
        if let Some(now) = p.live_time() {
            p.tick(now);
        }
    }
    let reply = answer(p, line);
    p.sync_surfaces();
    let reply = p.merge_surfaces(line, reply);
    p.sync_surfaces();
    let reply = p
        .surfaces
        .error
        .take()
        .map_or(reply, |e| refusal("gpu", &e).to_string());
    p.run_commands(D::default);
    // A frame follows the tree this command left, and its new picture is
    // painted below.
    #[cfg(target_os = "linux")]
    p.web_turn(true);
    let reply = p.settle_scroll_commands(line, reply);
    // The moments this command's commits caused, after them and before its picture.
    p.hatch_moments();
    // In the headless carrier a completed paint is presentation. A command
    // may activate a generation after the initial boot's frame was counted.
    if headless && p.dirty() {
        let _ = p.frame();
        // What that frame moved under the resting pointer is hovered (#139).
        p.follow_pointer();
    }
    p.first_pixel();
    tagged(p, line, reply)
}

/// Hand each request line to `serve` until stdin closes or `serve` says to
/// stop, committing replies and pictures that land in between.
#[cfg(unix)]
pub(super) fn each_request<D: DataSource + Default>(
    p: &mut Presenter<D>,
    mut serve: impl FnMut(&mut Presenter<D>, &str) -> bool,
) {
    use std::io::Read;
    let mut pending = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        while let Some(end) = pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let Ok(line) = String::from_utf8(line) else {
                return;
            };
            if !serve(p, line.trim_end_matches(['\n', '\r'])) {
                return;
            }
        }
        // The frames follow the tree before the loop waits, after whatever
        // a request or a wake committed.
        #[cfg(target_os = "linux")]
        p.web_turn(true);
        #[cfg(target_os = "linux")]
        let web = p.web_wake_fd().unwrap_or(-1);
        #[cfg(not(target_os = "linux"))]
        let web = -1;
        let Some([input, replies, pictures, frames]) =
            wait([0, p.executor_fd(), p.image_fd(), web])
        else {
            return;
        };
        if replies || pictures || frames {
            arrived(p);
        }
        if input {
            // One read of what poll said is there: the reader holds nothing
            // back, so a line never waits behind a buffer poll cannot see.
            match std::io::stdin().lock().read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => pending.extend_from_slice(&chunk[..n]),
            }
        }
    }
}

/// Windows waits on stdin alone: its executor has no descriptor to poll,
/// so a reply commits at the next request.
#[cfg(not(unix))]
pub(super) fn each_request<D: DataSource + Default>(
    p: &mut Presenter<D>,
    mut serve: impl FnMut(&mut Presenter<D>, &str) -> bool,
) {
    use std::io::BufRead;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        if !serve(p, &line) {
            return;
        }
    }
}

/// What a wake brings between requests: replies into the runner, the
/// commands their commits asked for, loaded pictures' sizes, and what a web
/// engine's frames told. The
/// picture itself is painted at the next request, which is presentation in
/// the headless carrier.
#[cfg(unix)]
fn arrived<D: DataSource + Default>(p: &mut Presenter<D>) {
    if let Some(e) = p.pump(p.host().now()) {
        eprintln!("exact: {e}");
    }
    p.poll_update();
    p.poll_development(D::default);
    p.run_commands(D::default);
    p.poll_images();
}

/// Which of stdin, the executor, the image workers and the web engine (a
/// negative descriptor where there is none) is readable; `None` when
/// polling fails. A signal that interrupts the poll is a turn with none.
#[cfg(unix)]
#[allow(unsafe_code)] // poll through libc
fn wait(fds: [i32; 4]) -> Option<[bool; 4]> {
    let mut pfds = fds.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // SAFETY: the array is ours and sized by its length; poll reads and
    // writes only inside it.
    let result = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, -1) };
    if result < 0 {
        return (std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted)
            .then_some([false; 4]);
    }
    // A closed stdin is readable: its read answers 0 and ends the loop.
    let ready = libc::POLLIN | libc::POLLHUP | libc::POLLERR;
    Some(pfds.map(|fd| fd.revents & ready != 0))
}
