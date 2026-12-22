//! What runs, for whoever asks from a host function.

use std::path::{Path, PathBuf};

use oxide_core::FrameSite;

use crate::script::UNNAMED;
use crate::{Context, JsObject};

/// The one-based place in a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    line: u32,
    column: u32,
}

impl Position {
    pub fn line_number(self) -> u32 {
        self.line
    }

    pub fn column_number(self) -> u32 {
        self.column
    }
}

/// Where code came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourcePath {
    None,
    Eval,
    Json,
    Path(PathBuf),
}

impl SourcePath {
    fn new(file: Option<String>) -> Self {
        match file.as_deref() {
            None | Some(UNNAMED) => SourcePath::None,
            // What the engine calls code compiled from strings.
            Some("<input>") => SourcePath::Eval,
            Some(file) => SourcePath::Path(Path::new(file).to_owned()),
        }
    }
}

/// Where a frame is.
#[derive(Clone, Debug)]
pub struct CallFrameLocation {
    pub path: SourcePath,
    pub position: Option<Position>,
}

/// A running script frame.
#[derive(Clone, Debug)]
pub struct CallFrame(CallFrameLocation);

impl CallFrame {
    pub fn position(&self) -> &CallFrameLocation {
        &self.0
    }
}

impl Context<'_> {
    /// The running script frames, innermost first. In
    /// [`HostHooks::promise_rejection_tracker`](crate::context::HostHooks::promise_rejection_tracker)
    /// those of the rejection, without positions and with one for neighbours
    /// of the same file.
    pub fn stack_trace(&mut self) -> StackTrace<'_> {
        StackTrace {
            left: self.frame_count(),
            context: self.reborrow(),
            index: 0,
        }
    }

    pub fn frame_count(&mut self) -> usize {
        if let Some(past) = &*self.state.past_stack.borrow() {
            return past.len();
        }
        self.cx().frame_count()
    }
}

/// [`Context::stack_trace`].
pub struct StackTrace<'c> {
    context: Context<'c>,
    index: usize,
    left: usize,
}

impl Iterator for StackTrace<'_> {
    type Item = CallFrame;

    fn next(&mut self) -> Option<CallFrame> {
        let past = match &*self.context.state.past_stack.borrow() {
            Some(past) => Some(past.get(self.index)?.clone()),
            None => None,
        };
        let site = match past {
            Some(file) => FrameSite {
                file,
                position: None,
            },
            None => self.context.cx().frame_site(self.index)?,
        };
        self.index += 1;
        self.left -= 1;
        Some(CallFrame(CallFrameLocation {
            path: SourcePath::new(site.file),
            position: site
                .position
                .map(|(line, column)| Position { line, column }),
        }))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }

    fn count(self) -> usize {
        self.left
    }
}

impl JsObject {
    /// Where a JavaScript function's code came from.
    pub fn code_path(&self, context: &mut Context<'_>) -> Option<SourcePath> {
        let object = context.object(self).ok()?;
        let file = context.cx().function_file(object)?;
        Some(SourcePath::new(Some(file)))
    }

    /// What a bound function calls.
    pub fn bound_target(&self, context: &mut Context<'_>) -> Option<JsObject> {
        let object = context.object(self).ok()?;
        let target = context.cx().bound_target(object)?;
        Some(context.lift_object(target))
    }
}
