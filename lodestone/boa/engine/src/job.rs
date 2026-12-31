//! Jobs and who runs them.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use oxide_core::JobId;

use crate::builtins_js::JsFunction;
use crate::object::{JsData, NativeObject};
use crate::{Context, JsResult, JsValue};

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

/// A callback and what the host remembers of its registration.
pub struct JobCallback {
    callback: JsFunction,
    host_defined: Rc<dyn Any>,
}

impl std::fmt::Debug for JobCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JobCallback")
    }
}

impl JobCallback {
    pub fn new<T: NativeObject + JsData>(callback: JsFunction, host_defined: T) -> Self {
        JobCallback {
            callback,
            host_defined: Rc::new(host_defined),
        }
    }

    pub(crate) fn with_registered(callback: JsFunction, host_defined: Rc<dyn Any>) -> Self {
        JobCallback {
            callback,
            host_defined,
        }
    }

    /// What the hooks noted; `None` when that is nothing.
    pub(crate) fn into_host_defined(self) -> Option<Rc<dyn Any>> {
        (!self.host_defined.is::<()>()).then_some(self.host_defined)
    }

    pub fn callback(&self) -> &JsFunction {
        &self.callback
    }

    pub fn host_defined(&self) -> &dyn Any {
        &*self.host_defined
    }
}
