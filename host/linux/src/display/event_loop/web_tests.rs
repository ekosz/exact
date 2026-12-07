//! The frames follow the tree before the display loop waits, after work
//! that commits late in a turn (a task's timer here).
use super::*;
use crate::display::web_fake;
use exact_painted::presenter::PainterChoice;
use std::io::Write;
use std::os::{fd::AsRawFd, unix::net::UnixStream};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

/// The engine's calls as they stood each time the loop was about to wait
/// with no deadline.
struct Waits {
    close: UnixStream,
    calls: web_fake::Calls,
    report: Sender<Vec<String>>,
}

impl Output for Waits {
    fn wait(&self, fds: &[i32], timeout: i32) -> Result<bool, String> {
        if timeout == -1 {
            let _ = self.report.send(self.calls.seen());
        }
        poll(fds, self.fd(), timeout)
    }
    fn refresh(&self) -> u32 {
        60
    }
    fn period_ms(&self) -> f64 {
        1000. / 60.
    }
    fn pending(&self) -> bool {
        false
    }
    fn sequence(&self) -> Option<u32> {
        None
    }
    fn last_flip(&self) -> Option<Duration> {
        None
    }
    fn fd(&self) -> i32 {
        self.close.as_raw_fd()
    }
    fn submit(&mut self, frame: PanelFrame) -> Result<Completion, String> {
        Ok(Completion::Shown(frame))
    }
    fn ready(&mut self) -> Result<Completion, String> {
        Err("closed".into())
    }
}

struct Quiet(UnixStream);

impl Events<()> for Quiet {
    fn fds(&self) -> Vec<i32> {
        vec![self.0.as_raw_fd()]
    }
    fn idle(&self) -> bool {
        false
    }
    fn publish(&mut self, _: Arc<Pixmap>) {}
    fn turn(&mut self, _: &mut Presenter<()>, _: impl Fn() -> f64) {}
    fn date_jumped(&self) -> bool {
        false
    }
    fn trace_requested(&self) -> bool {
        false
    }
}

/// A task removes one frame and changes another's `src` after the loop has
/// run its turn's input: before the loop waits with nothing due, the first
/// is closed and the second shows its new `src`.
#[test]
fn a_frame_a_timer_removes_or_changes_follows_before_the_loop_waits() {
    let plan = contract::compile(
        r#"component App
  state shown = true
  state src = "https://example.com/"
  task later when shown
    after(150, change)
  action change
    shown = false
    src = "https://example.org/"
  view
    column
      if shown
        iframe src="https://example.net/" width=100 height=50
      iframe src=src width=100 height=50
"#,
    )
    .unwrap()
    .encode();
    let (close, closed) = UnixStream::pair().unwrap();
    let (input, _writer) = UnixStream::pair().unwrap();
    let (report, waits) = channel();
    let thread = std::thread::spawn(move || {
        let (mut p, error) = Presenter::boot_with(
            &plan,
            (),
            (200., 200.),
            1.,
            Path::new("").to_path_buf(),
            PainterChoice::Cpu,
        )
        .unwrap();
        assert!(error.is_none(), "{error:?}");
        let calls = web_fake::serve(&mut p);
        let mut config = Config::from_env(&plan, "{}");
        (config.dev_plan, config.dev_url) = (None, None);
        let mut output = Waits {
            close: closed,
            calls,
            report,
        };
        run(
            &config,
            Instant::now(),
            p,
            &mut output,
            &mut Quiet(input),
            LaunchMarks::default(),
            || (),
        )
    });
    let first = waits
        .recv_timeout(Duration::from_secs(10))
        .expect("the loop waited with nothing due");
    let (mut close, _) = (close, ());
    let _ = close.write_all(&[1]);
    thread.join().unwrap();
    assert!(first.contains(&"destroy 1".to_owned()), "{first:?}");
    assert!(
        first.contains(&"show 2 https://example.org/".to_owned()),
        "{first:?}"
    );
}
