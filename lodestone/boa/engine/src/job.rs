//! Jobs and who runs them.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use oxide_core::{JobId, ObjectId};

use crate::{Context, JsObject, JsResult, JsValue};

type JobFn = Box<dyn FnOnce(&mut Context<'_>) -> JsResult<JsValue>>;

/// A promise job.
pub struct PromiseJob(Work);

enum Work {
    /// One the engine queued.
    Engine(JobId),
    Host(JobFn),
}

impl PromiseJob {
    pub fn new<F>(run: F) -> Self
    where
        F: FnOnce(&mut Context<'_>) -> JsResult<JsValue> + 'static,
    {
        PromiseJob(Work::Host(Box::new(run)))
    }

    pub(crate) fn engine(job: JobId) -> Self {
        PromiseJob(Work::Engine(job))
    }

    pub fn call(self, context: &mut Context<'_>) -> JsResult<JsValue> {
        match self.0 {
            // A job the host runs is an entry of its own.
            Work::Engine(job) => context.op(|context| {
                let result = context.cx().run_job(job);
                let result = result.map_err(|thrown| context.thrown(thrown));
                result.map(|()| JsValue::undefined())
            }),
            Work::Host(run) => run(context),
        }
    }
}

impl std::fmt::Debug for PromiseJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PromiseJob")
    }
}

/// The future of a [`NativeAsyncJob`].
pub type JobFuture<'a> = Pin<Box<dyn Future<Output = JsResult<JsValue>> + 'a>>;

type AsyncJobFn = Box<dyn for<'a> FnOnce(&'a RefCell<&mut Context<'_>>) -> JobFuture<'a>>;

/// A job that waits on the host.
pub struct NativeAsyncJob(AsyncJobFn);

impl NativeAsyncJob {
    pub fn new<F>(run: F) -> Self
    where
        F: for<'a> FnOnce(&'a RefCell<&mut Context<'_>>) -> JobFuture<'a> + 'static,
    {
        NativeAsyncJob(Box::new(run))
    }

    pub fn call<'a>(self, context: &'a RefCell<&mut Context<'_>>) -> JobFuture<'a> {
        (self.0)(context)
    }
}

impl std::fmt::Debug for NativeAsyncJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeAsyncJob")
    }
}

/// Work the engine hands its host.
#[derive(Debug)]
#[non_exhaustive]
pub enum Job {
    PromiseJob(PromiseJob),
    AsyncJob(NativeAsyncJob),
}

impl From<PromiseJob> for Job {
    fn from(job: PromiseJob) -> Self {
        Job::PromiseJob(job)
    }
}

impl From<NativeAsyncJob> for Job {
    fn from(job: NativeAsyncJob) -> Self {
        Job::AsyncJob(job)
    }
}

/// Queues jobs and runs them.
pub trait JobExecutor: Any {
    fn enqueue_job(self: Rc<Self>, job: Job, context: &mut Context<'_>);

    fn run_jobs(self: Rc<Self>, context: &mut Context<'_>) -> JsResult<()>;
}

/// A first-in first-out queue.
#[derive(Default)]
pub struct SimpleJobExecutor(RefCell<VecDeque<PromiseJob>>);

impl SimpleJobExecutor {
    pub fn new() -> Self {
        Self::default()
    }
}

impl JobExecutor for SimpleJobExecutor {
    fn enqueue_job(self: Rc<Self>, job: Job, _: &mut Context<'_>) {
        if let Job::PromiseJob(job) = job {
            self.0.borrow_mut().push_back(job);
        }
    }

    fn run_jobs(self: Rc<Self>, context: &mut Context<'_>) -> JsResult<()> {
        loop {
            let Some(job) = self.0.borrow_mut().pop_front() else {
                return Ok(());
            };
            job.call(context)?;
        }
    }
}

/// The callback of a promise reaction, for
/// [`HostHooks`](crate::context::HostHooks). Boa's owns the function and what
/// the hook remembers; a page makes too many of them for that. This one is good
/// for the hook's call only.
#[derive(Debug)]
pub struct JobCallback(ObjectId);

impl JobCallback {
    pub(crate) fn new(callback: ObjectId) -> Self {
        JobCallback(callback)
    }

    pub fn callback(&self, context: &Context<'_>) -> JsObject {
        context.lift_object(self.0)
    }

    /// The source path its code was compiled with; `None` for a function that
    /// is not JavaScript, or without a path.
    pub fn file(&self, context: &mut Context<'_>) -> Option<Rc<str>> {
        let file = context.cx().function_file(self.0)?;
        crate::vm::is_path(&file).then_some(file)
    }
}
