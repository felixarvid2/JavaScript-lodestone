//! `using` and `await using` declarations.
//!
//! The first one of a scope starts a disposal record in a synthetic local
//! and a protected region that lasts to the end of the scope, shaped as a
//! try/finally: every way out of the region, abrupt ones through the parser's
//! finally controls, runs the subroutine that disposes of the record.

use crate::engine::api::error::Error;
use crate::engine::code::bytecode::Instruction;
use crate::engine::code::function::metadata::FunctionKind as BytecodeFunctionKind;
use crate::engine::compiler::lexer::Keyword;
use crate::engine::compiler::lexer::LexicalGoal;
use crate::engine::compiler::lexer::Punctuator;
use crate::engine::compiler::lexer::Token;
use crate::engine::compiler::lexer::TokenKind;
use crate::engine::compiler::model::bindings::SyntheticLocalKind;
use crate::engine::compiler::model::ir::IdentifierAccess;
use crate::engine::compiler::model::ir::IrConstant;
use crate::engine::compiler::model::scope::ScopeId;
use crate::engine::compiler::model::scope::ScopeKind;
use crate::engine::compiler::parser::context::BreakControlKind;
use crate::engine::compiler::parser::context::Parser;
use crate::engine::compiler::parser::context::UsingScope;
use crate::engine::compiler::parser::diagnostics::IdentifierContext;
use crate::engine::compiler::parser::diagnostics::lex_error;
use crate::engine::compiler::parser::diagnostics::source_offset;
use crate::engine::value::JsString;
use crate::engine::value::PrimitiveValue as Value;

impl<'source> Parser<'source> {
    /// Whether the current tokens start a `using` declaration, and whether
    /// it is `await using`. Both words are contextual: a line break, or
    /// anything but a binding name after them, makes them ordinary
    /// expressions. In a for head `using of` is one only when a classic
    /// declaration's `=` or `;` follows.
    pub(in crate::engine::compiler) fn using_declaration_ahead(
        &self,
        for_head: bool,
    ) -> Result<Option<bool>, Error> {
        let is_async = match &self.current().kind {
            TokenKind::Identifier(identifier) if self.is_unescaped_name(identifier, "using") => {
                false
            }
            TokenKind::Keyword(Keyword::Await)
                if matches!(
                    self.current_ir().execution_kind,
                    BytecodeFunctionKind::Async | BytecodeFunctionKind::AsyncGenerator
                ) =>
            {
                true
            }
            _ => return Ok(None),
        };
        let mut lexer = self.lexer.clone();
        lexer.seek(self.current().span.start);
        let mut next = || -> Result<Token<'source>, Error> {
            self.probe_token(&mut lexer, LexicalGoal::Div)
                .map_err(lex_error)
        };
        next()?;
        if is_async {
            let using = next()?;
            let is_using = matches!(
                &using.kind,
                TokenKind::Identifier(identifier) if self.is_unescaped_name(identifier, "using")
            );
            if !is_using || using.line_terminator_before {
                return Ok(None);
            }
        }
        let name = next()?;
        if name.line_terminator_before {
            return Ok(None);
        }
        let binds = match &name.kind {
            TokenKind::Identifier(identifier) => !identifier.escaped_reserved_word,
            TokenKind::Keyword(Keyword::Let | Keyword::Yield | Keyword::Await) => true,
            _ => false,
        };
        let is_of = matches!(
            &name.kind,
            TokenKind::Identifier(identifier) if self.is_unescaped_name(identifier, "of")
        );
        if binds && for_head && !is_async && is_of {
            let after = next()?;
            return Ok(matches!(
                after.kind,
                TokenKind::Punctuator(Punctuator::Equal | Punctuator::Semicolon)
            )
            .then_some(false));
        }
        Ok(binds.then_some(is_async))
    }

    /// A `using` declaration in a statement list: every binding has an
    /// initializer, added to the scope's record before it is initialized.
    pub(in crate::engine::compiler) fn parse_using_declarations(
        &mut self,
        is_async: bool,
    ) -> Result<(), Error> {
        let scope = self.current_ir().context.current_scope;
        if self.current_ir().scopes[scope.index()].kind == ScopeKind::Switch {
            return Err(self.syntax_here("using declarations can't appear in a case clause"));
        }
        if is_async {
            self.advance()?;
        }
        self.advance()?;
        let record = self.open_using_scope(is_async)?;
        loop {
            let (name, span) = self.register_using_binding()?;
            let initializer_span = self.current().span;
            if !self.consume_punctuator(Punctuator::Equal)? {
                return Err(Error::syntax(
                    "missing initializer for using variable",
                    self.current().span,
                ));
            }
            let site = source_offset(initializer_span)?;
            self.parse_assignment()?;
            if let Some(definition) = self.take_anonymous_function_definition() {
                let name_constant = self.add_constant(IrConstant::Primitive(Value::String(
                    JsString::try_from_utf8(self.names.name(name))?,
                )))?;
                self.emit_anonymous_set_name(definition, Instruction::SetName(name_constant))?;
            }
            self.emit_instruction(Instruction::GetLocal(record))?;
            self.emit_instruction_at(Instruction::DisposeUse(is_async), site)?;
            self.emit_identifier_at(name, span, IdentifierAccess::Initialize, site)?;
            if !self.consume_punctuator(Punctuator::Comma)? {
                break;
            }
        }
        Ok(())
    }

    /// The head of `for (using x of …)`: each iteration's value goes into a
    /// record of its own, whose region [`Self::parse_for_in_of_statement`]
    /// opens around the body.
    pub(in crate::engine::compiler) fn parse_for_using_target(
        &mut self,
        is_async: bool,
    ) -> Result<(), Error> {
        if is_async {
            self.advance()?;
        }
        self.advance()?;
        let (name, span) = self.register_using_binding()?;
        let record = self.add_dispose_local(SyntheticLocalKind::DisposeRecord)?;
        let site = source_offset(span)?;
        self.emit_instruction(Instruction::DisposeScope)?;
        self.emit_instruction(Instruction::Dup)?;
        self.emit_instruction(Instruction::PutLocal(record))?;
        self.emit_instruction_at(Instruction::DisposeUse(is_async), site)?;
        self.emit_identifier_at(name, span, IdentifierAccess::Initialize, site)?;
        self.current_ir_mut().context.for_using = Some((record, is_async));
        Ok(())
    }

    /// The constant binding a `using` declaration names.
    fn register_using_binding(
        &mut self,
    ) -> Result<
        (
            crate::engine::compiler::names::NameId,
            crate::engine::compiler::lexer::Span,
        ),
        Error,
    > {
        let token = *self.current();
        let TokenKind::Identifier(identifier) = token.kind else {
            return Err(self.syntax_here("variable name expected"));
        };
        let strict = self.current_ir().strict;
        self.validate_identifier_reservation(
            &identifier,
            token.span,
            strict,
            IdentifierContext::Variable,
        )?;
        if self.identical_name(&identifier, "let") {
            return Err(Error::syntax(
                "'let' is not a valid lexical identifier",
                token.span,
            ));
        }
        let name = self.intern_identifier(&identifier);
        self.advance()?;
        if strict && matches!(self.names.name(name), "eval" | "arguments") {
            return Err(Error::syntax(
                "invalid variable name in strict mode",
                self.current().span,
            ));
        }
        self.register_lexical_binding(name, token.span, self.current().span, true, false)?;
        Ok((name, token.span))
    }

    fn add_dispose_local(&mut self, kind: SyntheticLocalKind) -> Result<u16, Error> {
        self.functions[self.current_function].add_synthetic_local(kind, &mut self.names)
    }

    /// The current scope's record, made with its region on first use.
    fn open_using_scope(&mut self, is_async: bool) -> Result<u16, Error> {
        let scope = self.current_ir().context.current_scope;
        if let Some(open) = self.current_ir_mut().context.using_scopes.last_mut()
            && open.scope == scope
        {
            open.is_async |= is_async;
            return Ok(open.record);
        }
        let record = self.add_dispose_local(SyntheticLocalKind::DisposeRecord)?;
        self.emit_instruction(Instruction::DisposeScope)?;
        self.emit_instruction(Instruction::PutLocal(record))?;
        self.open_using_region(record, is_async)?;
        Ok(record)
    }

    /// Protects the rest of the current scope, whose resources are in
    /// `record`.
    pub(in crate::engine::compiler) fn open_using_region(
        &mut self,
        record: u16,
        is_async: bool,
    ) -> Result<(), Error> {
        let scope = self.current_ir().context.current_scope;
        let catch_jump = self.emit_instruction(Instruction::Catch(u32::MAX))?;
        let depth = self.current_ir().context.stack_depth;
        self.push_break_control(BreakControlKind::TryFinally, None, depth, 1);
        self.current_ir_mut().context.using_scopes.push(UsingScope {
            scope,
            record,
            is_async,
            catch_jump,
        });
        Ok(())
    }

    /// Ends `scope`'s region, if it has one: the normal and the exceptional
    /// way out and the subroutine both call, as a try/finally.
    pub(in crate::engine::compiler) fn close_using_scope(
        &mut self,
        scope: ScopeId,
    ) -> Result<(), Error> {
        let open = self
            .current_ir_mut()
            .context
            .using_scopes
            .pop_if(|open| open.scope == scope);
        let Some(open) = open else {
            return Ok(());
        };
        let control = self.pop_break_control()?;
        if control.kind != BreakControlKind::TryFinally {
            return Err(Error::internal("using scope lost its finally control"));
        }
        let mut gosubs = control.finally_gosubs;
        let depth = control.entry_depth - 1;
        self.require_stack_depth(depth + 1, "using scope")?;

        self.emit_instruction(Instruction::DropCatch)?;
        self.emit_instruction(Instruction::Undefined)?;
        gosubs.push(self.emit_instruction(Instruction::Gosub(u32::MAX))?);
        self.emit_instruction(Instruction::Drop)?;
        let end_jump = self.emit_instruction(Instruction::Goto(u32::MAX))?;

        // A throw out of the region: disposal starts from it and rethrows.
        let handler = self.current_ir().ops.len();
        self.patch_jump(open.catch_jump, handler)?;
        self.current_ir_mut().context.stack_depth = depth + 1;
        self.emit_instruction(Instruction::GetLocal(open.record))?;
        self.emit_instruction(Instruction::DisposeFail)?;
        self.emit_instruction(Instruction::Undefined)?;
        gosubs.push(self.emit_instruction(Instruction::Gosub(u32::MAX))?);
        self.emit_instruction(Instruction::Throw)?;

        let subroutine = self.current_ir().ops.len();
        for gosub in gosubs {
            self.patch_jump(gosub, subroutine)?;
        }
        self.current_ir_mut().context.stack_depth = depth + 2;
        if open.is_async {
            self.emit_async_disposal(open.record, depth + 2)?;
        } else {
            self.emit_instruction(Instruction::GetLocal(open.record))?;
            self.emit_instruction(Instruction::DisposeNext)?;
            self.emit_instruction(Instruction::Drop)?;
            self.emit_instruction(Instruction::Drop)?;
        }
        self.emit_instruction(Instruction::Ret)?;

        let end = self.current_ir().ops.len();
        self.patch_jump(end_jump, end)?;
        self.current_ir_mut().context.stack_depth = depth;
        Ok(())
    }

    /// `DisposeResources` with its `Await`s in the function's own frame.
    fn emit_async_disposal(&mut self, record: u16, depth: usize) -> Result<(), Error> {
        let value = self.add_dispose_local(SyntheticLocalKind::DisposeValue)?;
        let top = self.current_ir().ops.len();
        let top_target =
            u32::try_from(top).map_err(|_| Error::internal("using disposal target overflowed"))?;
        self.emit_instruction(Instruction::GetLocal(record))?;
        self.emit_instruction(Instruction::DisposeNext)?;
        let done_jump = self.emit_instruction(Instruction::IfFalse(u32::MAX))?;
        self.emit_instruction(Instruction::PutLocal(value))?;
        let catch_jump = self.emit_instruction(Instruction::Catch(u32::MAX))?;
        self.emit_instruction(Instruction::GetLocal(value))?;
        self.emit_instruction(Instruction::Await)?;
        self.emit_instruction(Instruction::Drop)?;
        self.emit_instruction(Instruction::DropCatch)?;
        self.emit_instruction(Instruction::Goto(top_target))?;

        let handler = self.current_ir().ops.len();
        self.patch_jump(catch_jump, handler)?;
        self.current_ir_mut().context.stack_depth = depth + 1;
        self.emit_instruction(Instruction::GetLocal(record))?;
        self.emit_instruction(Instruction::DisposeFail)?;
        self.emit_instruction(Instruction::Goto(top_target))?;

        let done = self.current_ir().ops.len();
        self.patch_jump(done_jump, done)?;
        self.current_ir_mut().context.stack_depth = depth + 1;
        self.emit_instruction(Instruction::Drop)?;
        Ok(())
    }
}
