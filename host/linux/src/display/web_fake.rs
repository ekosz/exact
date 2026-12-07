//! A web engine for the display loop's tests: it records what the
//! presenter asked of it, one line a call.
use exact_painted::web_engine::{Engine, Input, Taken, Tell};
use exact_painted::Presenter;
use std::sync::{Arc, Mutex};

/// What the engine was asked, shared with the test.
#[derive(Clone, Default)]
pub(crate) struct Calls(pub(crate) Arc<Mutex<Vec<String>>>);

impl Calls {
    pub(crate) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
    pub(crate) fn seen(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
    fn push(&self, call: String) {
        self.0.lock().unwrap().push(call);
    }
}

struct Fake(Calls);

impl Engine for Fake {
    fn open(&mut self, _: &std::path::Path, _: &std::path::Path, _: u32, _: Tell) {}
    fn create(&mut self, id: u32) {
        self.0.push(format!("create {id}"));
    }
    fn show(&mut self, id: u32, src: &str, _: Option<&str>, _: u32) {
        self.0.push(format!("show {id} {src}"));
    }
    fn place(&mut self, _: u32, _: [i32; 2], _: f32, _: bool) {}
    fn seen(&mut self, _: bool) {}
    fn post(&mut self, _: u32, _: &str) {}
    fn input(&mut self, id: u32, input: &Input) {
        self.0.push(format!("input {id} {input:?}"));
    }
    fn take(&mut self, _: u32, _: &mut tiny_skia::Pixmap, _: bool) -> Taken {
        Taken::Nothing
    }
    fn destroy(&mut self, id: u32) {
        self.0.push(format!("destroy {id}"));
    }
}

/// `p`'s frames are this fake's; what it was asked.
pub(crate) fn serve<D: exact_runner::DataSource>(p: &mut Presenter<D>) -> Calls {
    let calls = Calls::default();
    let engine = Fake(calls.clone());
    p.serve_web_engine(
        Box::new(move || Ok(Box::new(engine) as Box<dyn Engine>)),
        std::path::PathBuf::new(),
        true,
        false,
    );
    calls
}
