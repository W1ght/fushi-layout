use fl_ffi::{
    destroy, open, read, release, send, Failure, Output, Part, ABI_MAJOR, ABI_MINOR, MAX_REQUEST,
};
use fl_host::{endpoint::PROTOCOL, ResourceKind, ResourceProvider};
use serde_json::{json, Value};
use std::sync::{Arc, Barrier};
use std::thread;

struct Fonts;
impl ResourceProvider for Fonts {
    fn read(&self, _: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        (key == "a.woff")
            .then(|| include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
    }
}

fn session(scripts: bool) -> u32 {
    open(ABI_MAJOR, ABI_MINOR, Arc::new(Fonts), scripts).unwrap()
}

fn load(scripts: bool) -> Vec<u8> {
    let html = r#"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A}</style><p id="p">first</p><script>document.getElementById("p").textContent="value"+6*7</script>"#;
    serde_json::to_vec(&json!({"op":if scripts {"load_interactive"} else {"load"},"html":html,
        "view":{"width":160,"height":128,"font_size":16,"dpr":1,"writing_mode":"horizontal-tb","theme":"light"}})).unwrap()
}

fn metadata(id: u32, out: Output) -> Value {
    let mut bytes = vec![0; out.metadata_len as usize];
    for (index, dst) in bytes.chunks_mut(13).enumerate() {
        read(id, out.handle, Part::Metadata, (index * 13) as u64, dst).unwrap();
    }
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn rejects_wrong_versions_and_invalid_input_before_execution() {
    for (major, minor) in [(0, 0), (ABI_MAJOR + 1, 0), (ABI_MAJOR, ABI_MINOR + 1)] {
        assert_eq!(
            open(major, minor, Arc::new(Fonts), false),
            Err(Failure::Version)
        );
    }
    let id = session(false);
    assert_eq!(send(0, PROTOCOL, b"{}"), Err(Failure::InvalidSession));
    assert_eq!(send(id, PROTOCOL + 1, &load(false)), Err(Failure::Version));
    for bad in [&[][..], b"{}", &[0xff], &vec![b' '; MAX_REQUEST + 1]] {
        assert_eq!(send(id, PROTOCOL, bad), Err(Failure::InvalidRequest));
    }
    let mut full = load(false);
    full.resize(MAX_REQUEST, b' ');
    let out = send(id, PROTOCOL, &full).unwrap();
    assert_eq!(metadata(id, out)["semantics"][0]["label"], "first");
    destroy(id).unwrap();
    assert_eq!(release(id, out.handle), Err(Failure::InvalidSession));
    assert_eq!(destroy(id), Err(Failure::InvalidSession));
    let next = session(false);
    assert_ne!(next, id);
    destroy(next).unwrap();
}

#[test]
fn output_ownership_exact_ranges_release_and_stale_documents() {
    let a = session(false);
    let b = session(false);
    let first = send(a, PROTOCOL, &load(false)).unwrap();
    let second = send(b, PROTOCOL, &load(false)).unwrap();
    assert_ne!(first.handle, second.handle);
    assert_eq!(release(b, first.handle), Err(Failure::WrongOwner));
    assert_eq!(
        read(a, second.handle, Part::Metadata, 0, &mut []),
        Err(Failure::WrongOwner)
    );
    assert_eq!(send(a, PROTOCOL, &load(false)), Err(Failure::Pending));
    let mut png = vec![0; first.png_len as usize];
    read(a, first.handle, Part::Png, 0, &mut png).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    read(a, first.handle, Part::Png, first.png_len, &mut []).unwrap();
    for pos in [first.png_len - 1, u64::MAX] {
        let mut dst = [7; 2];
        assert_eq!(
            read(a, first.handle, Part::Png, pos, &mut dst),
            Err(Failure::OutOfBounds)
        );
        assert_eq!(dst, [7; 2]);
    }
    let doc = metadata(a, first);
    let frame = serde_json::to_vec(
        &json!({"op":"frame","version":{"document":doc["document"],"revision":doc["revision"]}}),
    )
    .unwrap();
    release(a, first.handle).unwrap();
    release(b, second.handle).unwrap();
    assert_eq!(release(a, first.handle), Err(Failure::InvalidBuffer));
    assert_eq!(send(b, PROTOCOL, &frame), Err(Failure::Stale));
    let next = send(a, PROTOCOL, &frame).unwrap();
    assert_ne!(first.handle, next.handle);
    assert_eq!(
        read(a, first.handle, Part::Png, 0, &mut []),
        Err(Failure::InvalidBuffer)
    );
    let mut again = vec![0; next.png_len as usize];
    read(a, next.handle, Part::Png, 0, &mut again).unwrap();
    assert_eq!(again, png);
    release(a, next.handle).unwrap();
    destroy(a).unwrap();
    destroy(b).unwrap();
}

#[test]
fn script_worker_survives_handoff_between_calling_threads() {
    let id = session(true);
    let out = thread::spawn(move || send(id, PROTOCOL, &load(true)))
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(metadata(id, out)["semantics"][0]["label"], "value42");
    release(id, out.handle).unwrap();
    let closed = send(id, PROTOCOL, br#"{"op":"close"}"#).unwrap();
    assert_eq!(closed.png_len, 0);
    assert_eq!(metadata(id, closed)["closed"], true);
    release(id, closed.handle).unwrap();
    assert_eq!(send(id, PROTOCOL, &load(true)), Err(Failure::Closed));
    thread::spawn(move || destroy(id)).join().unwrap().unwrap();
}

struct Fault;
impl ResourceProvider for Fault {
    fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
        panic!("测试资源回调异常")
    }
}

#[test]
fn worker_panic_invalidates_only_its_session() {
    let bad = open(ABI_MAJOR, ABI_MINOR, Arc::new(Fault), false).unwrap();
    let good = session(false);
    assert_eq!(send(bad, PROTOCOL, &load(false)), Err(Failure::Panic));
    assert_eq!(send(bad, PROTOCOL, &load(false)), Err(Failure::Closed));
    destroy(bad).unwrap();
    let reply = send(good, PROTOCOL, &load(false)).unwrap();
    assert!(reply.png_len > 0);
    destroy(good).unwrap();
}

use std::{
    sync::{mpsc, Mutex},
    time::Duration,
};
const LIMIT: Duration = Duration::from_secs(30);

struct Paused {
    once: std::sync::Once,
    entered: mpsc::Sender<()>,
    resume: Mutex<mpsc::Receiver<()>>,
    other: u32,
}

impl ResourceProvider for Paused {
    fn read(&self, kind: ResourceKind, key: &str, max: u64) -> Option<Vec<u8>> {
        self.once.call_once(|| {
            self.entered.send(()).unwrap();
            self.resume.lock().unwrap().recv_timeout(LIMIT).unwrap();
            assert_eq!(destroy(self.other), Err(Failure::Busy));
        });
        Fonts.read(kind, key, max)
    }
}

#[test]
fn busy_session_does_not_block_other_sessions_or_allow_reentry() {
    let other = session(false);
    let (entered, ready) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    let source = Arc::new(Paused {
        once: std::sync::Once::new(),
        entered,
        resume: Mutex::new(paused),
        other,
    });
    let id = open(ABI_MAJOR, ABI_MINOR, source.clone(), false).unwrap();
    let task = thread::spawn(move || send(id, PROTOCOL, &load(false)));
    ready.recv_timeout(LIMIT).unwrap();
    let busy = send(id, PROTOCOL, &load(false));
    let close = destroy(id);
    let parallel = send(other, PROTOCOL, &load(false));
    resume.send(()).unwrap();
    assert_eq!(busy, Err(Failure::Busy));
    assert_eq!(close, Err(Failure::Busy));
    assert!(parallel.unwrap().png_len > 0);
    assert!(task.join().unwrap().unwrap().png_len > 0);
    destroy(id).unwrap();
    destroy(other).unwrap();
}

#[test]
fn concurrent_destroy_never_exposes_partial_output() {
    let id = session(false);
    let out = send(id, PROTOCOL, &load(false)).unwrap();
    assert_eq!(release(id, 0), Err(Failure::InvalidBuffer));
    let barrier = Arc::new(Barrier::new(2));
    let start = barrier.clone();
    let task = thread::spawn(move || {
        let mut dst = [0; 8];
        start.wait();
        let result = read(id, out.handle, Part::Png, 0, &mut dst);
        (result, dst)
    });
    barrier.wait();
    let stop = destroy(id);
    let (result, dst) = task.join().unwrap();
    match result {
        Ok(()) => assert_eq!(&dst, b"\x89PNG\r\n\x1a\n"),
        Err(Failure::InvalidSession | Failure::Busy) => assert_eq!(dst, [0; 8]),
        Err(e) => panic!("意外的读取错误 {e:?}"),
    }
    if stop == Err(Failure::Busy) {
        destroy(id).unwrap()
    } else {
        stop.unwrap()
    }
    assert_eq!(destroy(id), Err(Failure::InvalidSession));
}
