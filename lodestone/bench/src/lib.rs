//! One measurement per process: `lode-bench ENGINE TASK ARGS`, one JSON line on stdout.
//!
//! Engines: `ours`, `boa`, `quickjs`. Tasks: `parse FILE`, `startup N`, `bindings DIR N`,
//! `js2native N`, `native2js N`, `script FILE`. `run.py` drives them.

mod boa;
mod ours;
mod quickjs;

use rustix::time::{ClockId, clock_gettime};
use std::path::{Path, PathBuf};

/// The counting allocator of the memory binary.
pub trait Heap: Sync {
    fn current(&self) -> usize;
    fn reset_peak(&self);
    fn peak_since_reset(&self) -> usize;
}

/// What an engine does. An `Err` is the engine's message.
pub trait Engine {
    /// A fresh runtime and context that evaluated `1+1`.
    type Context;
    fn start(counting: bool) -> Result<Self::Context, String>;
    /// Parses and compiles a classic script without running it. Whatever the
    /// engine keeps of the compiled code stays alive in `context`.
    fn compile(context: &mut Self::Context, source: &str, name: &str) -> Result<(), String>;
    /// Compiles as a page's script is: functions may wait for their first
    /// call. The CPU time in µs.
    fn compile_lazy(_context: &mut Self::Context, _source: &str) -> Result<f64, String> {
        Err("no lazy compilation".into())
    }
    /// Sets up what `compile` needs, outside the measured interval.
    fn prepare_compile(_context: &mut Self::Context) -> Result<(), String> {
        Ok(())
    }
    /// Evaluates `source` and returns the string value of `__out`.
    fn script(context: &mut Self::Context, source: &str) -> Result<String, String>;
    /// `n` calls from a JavaScript loop to a native `add`; the CPU time in µs.
    fn js_to_native(context: &mut Self::Context, n: u32) -> Result<f64, String>;
    /// `n` calls from Rust to a JavaScript `add`; the CPU time in µs.
    fn native_to_js(context: &mut Self::Context, n: u32) -> Result<f64, String>;
}

pub const LOOP: &str = "(function(n){var s=0;for(var i=0;i<n;i++)s=nat(s,1);return s})";
pub const ADD: &str = "(function(a,b){return a+b})";
const STACK: usize = 256 << 20;

/// CPU time of the process in microseconds.
pub fn cpu_us() -> f64 {
    let t = clock_gettime(ClockId::ProcessCPUTime);
    t.tv_sec as f64 * 1e6 + t.tv_nsec as f64 / 1e3
}

fn status_kib(key: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix(key))
        .and_then(|rest| rest.split_whitespace().nth(1))
        .and_then(|kib| kib.parse().ok())
        .unwrap_or(0)
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

type Fields = Vec<(&'static str, String)>;

fn number(value: f64) -> String {
    format!("{value:.3}")
}

fn binding_scripts(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "js") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let source = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            Ok((path.display().to_string(), source))
        })
        .collect()
}

fn run<E: Engine>(heap: Option<&dyn Heap>, args: &[String]) -> Result<Fields, String> {
    let counting = heap.is_some();
    let arg = |i: usize| args.get(i).ok_or("missing argument".to_owned());
    let count =
        |i: usize| -> Result<u32, String> { arg(i)?.parse().map_err(|_| "bad count".to_owned()) };
    let read = |path: &str| std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"));
    // Heap bytes and resident set before the measured part.
    let begin = || {
        // Resets VmHWM to the current resident set.
        let _ = std::fs::write("/proc/self/clear_refs", "5");
        let rss = status_kib("VmRSS");
        let current = heap.map_or(0, |h| {
            h.reset_peak();
            h.current()
        });
        (current, rss)
    };
    let end = |(current, rss): (usize, usize), fields: &mut Fields| {
        if let Some(heap) = heap {
            fields.push(("heap_peak", heap.peak_since_reset().to_string()));
            let kept = heap.current().saturating_sub(current);
            fields.push(("heap_kept", kept.to_string()));
        }
        let grown = status_kib("VmHWM").saturating_sub(rss);
        fields.push(("rss_peak_kib", grown.to_string()));
    };
    let mut fields = Fields::new();
    match arg(0)?.as_str() {
        "parse" => {
            let path = arg(1)?;
            let source = read(path)?;
            let mut context = E::start(counting)?;
            E::prepare_compile(&mut context)?;
            let before = begin();
            let start = cpu_us();
            let result = E::compile(&mut context, &source, path);
            fields.push(("cpu_us", number(cpu_us() - start)));
            end(before, &mut fields);
            result?;
        }
        "parse-lazy" => {
            let source = read(arg(1)?)?;
            let mut context = E::start(counting)?;
            let before = begin();
            fields.push(("cpu_us", number(E::compile_lazy(&mut context, &source)?)));
            end(before, &mut fields);
        }
        "startup" => {
            let n = count(1)?;
            if counting {
                let before = begin();
                let context = E::start(true)?;
                end(before, &mut fields);
                drop(context);
            } else {
                let start = cpu_us();
                for _ in 0..n {
                    drop(E::start(false)?);
                }
                fields.push(("cpu_us", number((cpu_us() - start) / f64::from(n))));
            }
        }
        "bindings" => {
            let scripts = binding_scripts(Path::new(arg(1)?))?;
            let n = if counting { 1 } else { count(2)? };
            let mut total = 0.0;
            let mut failed = Vec::new();
            for round in 0..n {
                let mut context = E::start(counting)?;
                E::prepare_compile(&mut context)?;
                let before = begin();
                let start = cpu_us();
                for (name, source) in &scripts {
                    if let Err(error) = E::compile(&mut context, source, name)
                        && round == 0
                    {
                        failed.push(format!("{name}: {error}"));
                    }
                }
                total += cpu_us() - start;
                if counting {
                    end(before, &mut fields);
                }
            }
            fields.push(("cpu_us", number(total / f64::from(n))));
            fields.push(("files", scripts.len().to_string()));
            let bytes: usize = scripts.iter().map(|s| s.1.len()).sum();
            fields.push(("bytes", bytes.to_string()));
            let failed: Vec<String> = failed.iter().map(|f| json_string(f)).collect();
            fields.push(("failed", format!("[{}]", failed.join(","))));
        }
        task @ ("js2native" | "native2js") => {
            let n = count(1)?;
            let mut context = E::start(counting)?;
            let us = if task == "js2native" {
                E::js_to_native(&mut context, n)?
            } else {
                E::native_to_js(&mut context, n)?
            };
            fields.push(("cpu_us", number(us)));
        }
        "script" => {
            let source = read(arg(1)?)?;
            let mut context = E::start(counting)?;
            let out = E::script(&mut context, &source)?;
            fields.push(("out", json_string(&out)));
        }
        other => return Err(format!("unknown task {other}")),
    }
    Ok(fields)
}

/// Runs the task of the command line and prints its JSON line.
pub fn main(heap: Option<&'static dyn Heap>) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let thread = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            quickjs_oxide::engine::api::core::declare_thread_stack(STACK);
            let rest = args.get(1..).unwrap_or_default();
            match args.first().map(String::as_str) {
                Some("ours") => run::<ours::Ours>(heap, rest),
                Some("boa") => run::<boa::Boa>(heap, rest),
                Some("quickjs") => run::<quickjs::QuickJs>(heap, rest),
                _ => Err("usage: lode-bench ours|boa|quickjs TASK ARGS".to_owned()),
            }
        });
    let result = thread
        .expect("start the measuring thread")
        .join()
        .unwrap_or_else(|_| Err("panic".to_owned()));
    let (ok, fields) = match result {
        Ok(fields) => (true, fields),
        Err(error) => (false, vec![("error", json_string(&error))]),
    };
    let mut line = format!("{{\"ok\":{ok}");
    for (key, value) in fields {
        line.push_str(&format!(",\"{key}\":{value}"));
    }
    println!("{line}}}");
}
