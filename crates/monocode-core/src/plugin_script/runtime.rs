//! One `script` plugin inside `plugin-host`: a QuickJS runtime on its own
//! thread, with the heap limit the manifest asks for, a 1 MiB stack and a
//! 250 ms CPU slice per entry into JS (architecture.md §3, "Limits inside
//! `plugin-host`"). Frames arrive on a channel; timers fire from this thread.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::allocator::{Allocator, RustAllocator};
use rquickjs::{Context, Ctx, Exception, Function, Module, Promise, Runtime, Value as JsValue};
use serde_json::{json, Value};
use socode_plugins::protocol::{
    ErrorCode, Message, WireError, MAX_REQUEST_BYTES, MAX_RESULT_BYTES,
};

use super::Output;

/// CPU time one entry into JS may take before it is interrupted.
pub const SLICE: Duration = Duration::from_millis(250);
/// Interrupts in [`INTERRUPT_WINDOW`] that end the runtime.
const INTERRUPTS: usize = 3;
const INTERRUPT_WINDOW: Duration = Duration::from_secs(60);
/// How long a runtime may take to answer `shutdown` before it ends anyway.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// QuickJS stack per runtime.
const STACK_BYTES: usize = 1024 * 1024;
/// Largest bundle a script plugin may load.
pub const MAX_MAIN_BYTES: u64 = 1024 * 1024;
/// Timers one plugin may have waiting at once.
const MAX_TIMERS: usize = 10_000;
/// Longest wait between two looks at the clock.
const IDLE_WAIT: Duration = Duration::from_secs(60);

const PRELUDE: &str = include_str!("prelude.js");

/// What a runtime needs to start, from the `init` request's `script` field.
#[derive(Debug, Clone)]
pub struct Load {
    pub key: String,
    /// The bundle, already checked to lie inside the plugin's folder.
    pub main: std::path::PathBuf,
    pub memory_mib: u32,
}

/// State the functions given to JS share with the loop.
struct Shared {
    key: String,
    out: Arc<Output>,
    timers: RefCell<HashMap<u64, Instant>>,
    exit: Cell<bool>,
    /// The prelude caught an out-of-memory error on the plugin's behalf.
    out_of_memory: Cell<bool>,
}

impl Shared {
    /// `__socode_post`: one message from the plugin, checked and sent.
    fn post(&self, json: &str) -> Result<(), String> {
        let mut value: Value = serde_json::from_str(json).map_err(|e| format!("not JSON: {e}"))?;
        let object = value.as_object_mut().ok_or("a message is a JSON object")?;
        object.insert("v".into(), json!(socode_plugins::protocol::ENVELOPE));
        object.insert("plugin".into(), json!(self.key));
        let bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        let message = Message::parse(&bytes)?;
        let limit = match message {
            Message::Res { .. } => MAX_RESULT_BYTES,
            _ => MAX_REQUEST_BYTES,
        };
        if bytes.len() > limit {
            return Err(format!("The message is larger than {} KiB.", limit / 1024));
        }
        self.out
            .send(&bytes)
            .map_err(|_| "SOCode is gone.".to_owned())
    }

    fn post_message(&self, message: Message) {
        let _ = self.out.send(&message.with_plugin(&self.key).to_bytes());
    }

    fn log(&self, level: &str, message: &str) {
        self.post_message(Message::event(
            "log",
            json!({ "level": level, "message": message }),
        ));
    }

    /// Timers that are due now, earliest first, taken off the list.
    fn take_due(&self, now: Instant) -> Vec<u64> {
        let mut timers = self.timers.borrow_mut();
        let mut due: Vec<(Instant, u64)> = timers
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, at)| (*at, *id))
            .collect();
        due.sort_unstable();
        for (_, id) in &due {
            timers.remove(id);
        }
        due.into_iter().map(|(_, id)| id).collect()
    }

    fn next_timer(&self) -> Option<Instant> {
        self.timers.borrow().values().min().copied()
    }
}

/// QuickJS's heap, bounded here: QuickJS checks its memory limit only in
/// its own allocator, and when the heap is full it may not manage to throw
/// a proper error (the plugin sees `null`), so the refusal itself is what
/// marks the runtime out of memory.
struct Heap {
    limit: usize,
    used: usize,
    exhausted: Rc<Cell<bool>>,
}

impl Heap {
    fn refuse(&self) -> *mut u8 {
        self.exhausted.set(true);
        std::ptr::null_mut()
    }
}

// SAFETY: every allocation goes to `RustAllocator`, which upholds the
// trait's contract; this only refuses some and counts sizes.
unsafe impl Allocator for Heap {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if self.used.saturating_add(size) > self.limit {
            return self.refuse();
        }
        let ptr = RustAllocator.alloc(size);
        if !ptr.is_null() {
            self.used += unsafe { RustAllocator::usable_size(ptr) };
        }
        ptr
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        if self.used.saturating_add(count.saturating_mul(size)) > self.limit {
            return self.refuse();
        }
        let ptr = RustAllocator.calloc(count, size);
        if !ptr.is_null() {
            self.used += unsafe { RustAllocator::usable_size(ptr) };
        }
        ptr
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        self.used = self
            .used
            .saturating_sub(unsafe { RustAllocator::usable_size(ptr) });
        unsafe { RustAllocator.dealloc(ptr) }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        let old = unsafe { RustAllocator::usable_size(ptr) };
        if self.used.saturating_sub(old).saturating_add(new_size) > self.limit {
            return self.refuse();
        }
        let moved = unsafe { RustAllocator.realloc(ptr, new_size) };
        if !moved.is_null() {
            self.used =
                self.used.saturating_sub(old) + unsafe { RustAllocator::usable_size(moved) };
        }
        moved
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        unsafe { RustAllocator::usable_size(ptr) }
    }
}

/// Why a runtime stopped on its own (not after `shutdown`).
pub type Ended = Option<String>;

/// Why entering JS failed.
enum Fault {
    /// The CPU slice ran out.
    Interrupted,
    /// The heap limit was reached.
    OutOfMemory,
    /// The code threw; the message is for the plugin's log.
    Thrown(String),
}

struct Engine {
    runtime: Runtime,
    context: Context,
    shared: Rc<Shared>,
    deadline: Rc<Cell<Option<Instant>>>,
    interrupted: Rc<Cell<bool>>,
    interrupts: VecDeque<Instant>,
    memory_mib: u32,
    /// The heap refused an allocation.
    exhausted: Rc<Cell<bool>>,
}

impl Engine {
    fn new(load: &Load, out: Arc<Output>) -> Result<Self, String> {
        let exhausted = Rc::new(Cell::new(false));
        let runtime = Runtime::new_with_alloc(Heap {
            limit: load.memory_mib as usize * 1024 * 1024,
            used: 0,
            exhausted: exhausted.clone(),
        })
        .map_err(|e| e.to_string())?;
        runtime.set_max_stack_size(STACK_BYTES);
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let interrupted = Rc::new(Cell::new(false));
        let (watch, flag) = (deadline.clone(), interrupted.clone());
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let over = watch.get().is_some_and(|at| Instant::now() >= at);
            if over {
                flag.set(true);
            }
            over
        })));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        Ok(Engine {
            runtime,
            context,
            shared: Rc::new(Shared {
                key: load.key.clone(),
                out,
                timers: RefCell::new(HashMap::new()),
                exit: Cell::new(false),
                out_of_memory: Cell::new(false),
            }),
            deadline,
            interrupted,
            interrupts: VecDeque::new(),
            memory_mib: load.memory_mib,
            exhausted,
        })
    }

    /// Runs `f` in the context under a fresh CPU slice.
    fn enter<F>(&self, f: F) -> Result<(), Fault>
    where
        F: for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<()>,
    {
        self.interrupted.set(false);
        self.deadline.set(Some(Instant::now() + SLICE));
        // Reading an exception's message may run plugin code too: it stays
        // under the same slice.
        let result = self
            .context
            .with(|ctx| f(&ctx).map_err(|e| self.fault(&ctx, e)));
        self.deadline.set(None);
        result
    }

    fn fault(&self, ctx: &Ctx<'_>, error: rquickjs::Error) -> Fault {
        if self.interrupted.get() {
            let _ = ctx.catch();
            return Fault::Interrupted;
        }
        let message = if error.is_exception() {
            let thrown = ctx.catch();
            describe(&thrown)
        } else {
            error.to_string()
        };
        if self.interrupted.get() {
            return Fault::Interrupted;
        }
        if self.exhausted.get() || message.contains("out of memory") {
            Fault::OutOfMemory
        } else {
            Fault::Thrown(message)
        }
    }

    /// Installs the functions JS calls, the prelude and the bundle.
    fn load(&self, source: String) -> Result<(), String> {
        let shared = self.shared.clone();
        let setup = self.enter(move |ctx| {
            let globals = ctx.globals();
            let post_shared = shared.clone();
            globals.set(
                "__socode_post",
                Function::new(ctx.clone(), move |ctx: Ctx<'_>, json: String| {
                    post_shared
                        .post(&json)
                        .map_err(|message| Exception::throw_message(&ctx, &message))
                })?,
            )?;
            let timer_shared = shared.clone();
            globals.set(
                "__socode_timer",
                Function::new(ctx.clone(), move |ctx: Ctx<'_>, id: f64, ms: f64| {
                    let mut timers = timer_shared.timers.borrow_mut();
                    if timers.len() >= MAX_TIMERS {
                        return Err(Exception::throw_message(
                            &ctx,
                            "Too many timers are waiting.",
                        ));
                    }
                    let wait = Duration::from_millis(ms.clamp(0.0, 2_147_483_647.0) as u64);
                    timers.insert(id as u64, Instant::now() + wait);
                    Ok(())
                })?,
            )?;
            let clear_shared = shared.clone();
            globals.set(
                "__socode_clear",
                Function::new(ctx.clone(), move |id: f64| {
                    clear_shared.timers.borrow_mut().remove(&(id as u64));
                })?,
            )?;
            let exit_shared = shared.clone();
            globals.set(
                "__socode_exit",
                Function::new(ctx.clone(), move || exit_shared.exit.set(true))?,
            )?;
            let oom_shared = shared.clone();
            globals.set(
                "__socode_oom",
                Function::new(ctx.clone(), move || oom_shared.out_of_memory.set(true))?,
            )?;
            ctx.eval::<(), _>(PRELUDE)?;
            let (module, promise) = Module::declare(ctx.clone(), "main.js", source)?.eval()?;
            globals.set("__socode_main", module.namespace()?)?;
            globals.set("__socode_loaded", promise)?;
            Ok(())
        });
        match setup {
            Ok(()) => {}
            Err(fault) => return Err(self.explain(fault)),
        }
        // A bundle with top-level await settles here.
        self.pump().map_err(|fault| self.explain(fault))?;
        let failed = self.context.with(|ctx| -> Option<String> {
            let promise: Promise = ctx.globals().get("__socode_loaded").ok()?;
            let _ = ctx.globals().remove("__socode_loaded");
            match promise.result::<JsValue>() {
                Some(Err(rquickjs::Error::Exception)) => Some(describe(&ctx.catch())),
                Some(Err(error)) => Some(error.to_string()),
                _ => None,
            }
        });
        match failed {
            Some(error) => Err(format!("main.js failed: {error}")),
            None => Ok(()),
        }
    }

    fn explain(&self, fault: Fault) -> String {
        match fault {
            Fault::Interrupted => format!(
                "its code ran longer than {} ms without waiting",
                SLICE.as_millis()
            ),
            Fault::OutOfMemory => format!("it used more than {} MiB of memory", self.memory_mib),
            Fault::Thrown(message) => message,
        }
    }

    /// What a failed entry means for the runtime: `Some` ends it.
    fn after(&mut self, fault: Fault) -> Ended {
        match fault {
            Fault::Thrown(message) => {
                self.shared.log("error", &message);
                None
            }
            Fault::OutOfMemory => Some(self.explain(Fault::OutOfMemory)),
            Fault::Interrupted => {
                let now = Instant::now();
                self.interrupts.push_back(now);
                while self
                    .interrupts
                    .front()
                    .is_some_and(|at| now.duration_since(*at) > INTERRUPT_WINDOW)
                {
                    self.interrupts.pop_front();
                }
                self.shared.log(
                    "error",
                    &format!(
                        "socode: stopped code that ran longer than {} ms",
                        SLICE.as_millis()
                    ),
                );
                (self.interrupts.len() >= INTERRUPTS).then(|| {
                    format!(
                        "its code ran longer than {} ms {INTERRUPTS} times in a minute",
                        SLICE.as_millis()
                    )
                })
            }
        }
    }

    /// Runs promise jobs until none is left, each under its own slice.
    fn pump(&self) -> Result<(), Fault> {
        loop {
            self.interrupted.set(false);
            self.deadline.set(Some(Instant::now() + SLICE));
            let step = self.runtime.execute_pending_job();
            self.deadline.set(None);
            match step {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(job) => {
                    let fault = job.0.with(|ctx| {
                        self.deadline.set(Some(Instant::now() + SLICE));
                        let fault = self.fault(&ctx, rquickjs::Error::Exception);
                        self.deadline.set(None);
                        fault
                    });
                    match fault {
                        Fault::Thrown(message) => self.shared.log("error", &message),
                        other => return Err(other),
                    }
                }
            }
        }
    }

    /// `pump`, counting interrupts like any other entry.
    fn settle(&mut self) -> Ended {
        match self.pump() {
            Ok(()) => self.out_of_memory(),
            Err(fault) => self.after(fault),
        }
    }

    /// Ends the runtime once its heap ran out, caught or not.
    fn out_of_memory(&self) -> Ended {
        (self.shared.out_of_memory.get() || self.exhausted.get())
            .then(|| self.explain(Fault::OutOfMemory))
    }

    fn call_global(&self, name: &'static str, arg: CallArg) -> Result<(), Fault> {
        self.enter(move |ctx| {
            let function: Function = ctx.globals().get(name)?;
            match arg {
                CallArg::Text(text) => function.call::<_, ()>((text,)),
                CallArg::Number(n) => function.call::<_, ()>((n,)),
            }
        })
    }
}

enum CallArg {
    Text(String),
    Number(f64),
}

/// A thrown value as text: an Error's message and stack, or the value.
fn describe(value: &JsValue<'_>) -> String {
    let text = if let Some(exception) = value.as_exception() {
        let message = exception.message().unwrap_or_default();
        match exception.stack() {
            Some(stack) if !stack.trim().is_empty() => format!("{message}\n{}", stack.trim_end()),
            _ => message,
        }
    } else if let Some(string) = value.as_string() {
        string.to_string().unwrap_or_default()
    } else {
        format!("{:?}", value.type_of())
    };
    text.chars().take(4096).collect()
}

/// Reads a plugin's bundle, refusing one outside `root` or over 1 MiB.
pub fn read_main(root: &Path, main: &Path) -> Result<String, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let main = main
        .canonicalize()
        .map_err(|e| format!("{}: {e}", main.display()))?;
    if !main.starts_with(&root) {
        return Err("main.js lies outside the plugin's folder".into());
    }
    let meta = std::fs::metadata(&main).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("main.js is not a file".into());
    }
    if meta.len() > MAX_MAIN_BYTES {
        return Err("main.js is larger than 1 MiB".into());
    }
    std::fs::read_to_string(&main).map_err(|e| format!("main.js: {e}"))
}

/// Runs one plugin until it answers `shutdown`, its channel closes, or it
/// fails. `init` is the frame that started it (answered by the prelude).
/// Returns why it ended when that was not asked for.
pub fn run(
    load: Load,
    source: String,
    init: String,
    frames: Receiver<String>,
    out: Arc<Output>,
) -> Ended {
    let mut engine = match Engine::new(&load, out.clone()) {
        Ok(engine) => engine,
        Err(error) => return Some(format!("QuickJS did not start: {error}")),
    };
    let init_id = serde_json::from_str::<Value>(&init)
        .ok()
        .and_then(|v| v["id"].as_u64())
        .unwrap_or_default();
    if let Err(error) = engine.load(source) {
        // `init` fails with why; the app stops the plugin.
        engine.shared.post_message(Message::err(
            init_id,
            WireError::new(ErrorCode::ActionFailed, error),
        ));
        return None;
    }
    let mut shutdown_by: Option<Instant> = None;
    let mut next = Some(init);
    loop {
        if let Some(frame) = next.take() {
            let head: Value = serde_json::from_str(&frame).unwrap_or_default();
            if head["kind"] == "req" && head["method"] == "shutdown" {
                shutdown_by = Some(Instant::now() + SHUTDOWN_GRACE);
            }
            if let Err(fault) = engine.call_global("__socode_deliver", CallArg::Text(frame)) {
                let interrupted = matches!(fault, Fault::Interrupted);
                // A request whose handler was stopped fails now rather than
                // at the app's deadline.
                if interrupted && head["kind"] == "req" {
                    engine.shared.post_message(Message::err(
                        head["id"].as_u64().unwrap_or_default(),
                        WireError::new(
                            ErrorCode::Timeout,
                            format!(
                                "The plugin's code ran longer than {} ms.",
                                SLICE.as_millis()
                            ),
                        ),
                    ));
                }
                if let Some(reason) = engine.after(fault) {
                    return Some(reason);
                }
            }
        }
        if let Some(reason) = engine.settle() {
            return Some(reason);
        }
        for id in engine.shared.take_due(Instant::now()) {
            if let Err(fault) = engine.call_global("__socode_fire", CallArg::Number(id as f64)) {
                if let Some(reason) = engine.after(fault) {
                    return Some(reason);
                }
            }
            if let Some(reason) = engine.settle() {
                return Some(reason);
            }
        }
        if engine.shared.exit.get() {
            return None;
        }
        let now = Instant::now();
        if shutdown_by.is_some_and(|by| now >= by) {
            return None;
        }
        let wake = [engine.shared.next_timer(), shutdown_by]
            .into_iter()
            .flatten()
            .min();
        let wait = wake.map_or(IDLE_WAIT, |at| at.saturating_duration_since(now));
        match frames.recv_timeout(wait) {
            Ok(frame) => next = Some(frame),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}
