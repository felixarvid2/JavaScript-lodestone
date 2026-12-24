//! All parts of a class are strict mode code (ECMA-262 11.2.2), the heritage and the computed
//! keys too, which are evaluated in the function the class is in. Where that function is sloppy,
//! and the expression can tell the difference, it is compiled into a strict arrow function that
//! is called in place. QuickJS runs it with the strictness of the function.

use crate::engine::api::error::Error;
use crate::engine::code::bytecode::Instruction;
use crate::engine::code::function::metadata::FunctionKind as BytecodeFunctionKind;
use crate::engine::compiler::lexer::Keyword;
use crate::engine::compiler::lexer::LexicalGoal;
use crate::engine::compiler::lexer::Punctuator;
use crate::engine::compiler::lexer::TemplatePartKind;
use crate::engine::compiler::lexer::Token;
use crate::engine::compiler::lexer::TokenKind;
use crate::engine::compiler::model::ir::IrConstant;
use crate::engine::compiler::model::ir::IrOp;
use crate::engine::compiler::model::ir::function::FunctionIrOptions;
use crate::engine::compiler::model::ir::function::FunctionKind;
use crate::engine::compiler::model::ir::function::FunctionSourceInfo;
use crate::engine::compiler::model::ir::function::ParentLink;
use crate::engine::compiler::model::ir::function::SuperCapabilities;
use crate::engine::compiler::parser::builder::FunctionBuilder;
use crate::engine::compiler::parser::context::ForHeadDelimiter;
use crate::engine::compiler::parser::context::Parser;
use crate::engine::compiler::parser::diagnostics::source_offset;
use crate::engine::compiler::parser::tokens::for_head_regexp_allowed_after;

/// Which part of a class is about to be parsed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::engine::compiler) enum ClassExpression {
    /// The current token is the first after `extends`.
    Heritage,
    /// The current token is the first after the `[` of a computed key.
    Key,
}

impl<'source> Parser<'source> {
    /// Parses a heritage or computed key with `parse`, as strict code.
    pub(in crate::engine::compiler) fn parse_class_expression_strictly(
        &mut self,
        part: ClassExpression,
        parse: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if !self.class_in_sloppy_code || !self.strictness_can_show(part) {
            return parse(self);
        }
        let parent = self.current_function;
        let child = self.functions.len();
        let definition_scope = self.current_ir().context.current_scope;
        let span = self.current().span;
        let super_capabilities = SuperCapabilities {
            super_call_allowed: self.functions[parent].super_call_allowed,
            super_allowed: self.functions[parent].super_allowed,
        };
        self.functions.push(FunctionBuilder::new(
            Some(ParentLink {
                function: parent,
                definition_scope,
            }),
            FunctionKind::Arrow,
            FunctionSourceInfo {
                span,
                definition: source_offset(span)?,
                range: None,
            },
            FunctionIrOptions {
                function_name: None,
                private_name_binding: false,
                class_constructor: false,
                derived_class_constructor: false,
                parameters: Vec::new(),
                defined_argument_count: 0,
                has_simple_parameter_list: true,
                rest_parameter: None,
                strict: true,
                super_capabilities,
            },
            &mut self.names,
        )?);
        self.functions[child].arguments_forbidden = self.functions[parent].arguments_forbidden;
        self.functions[child].context.in_function_body = true;
        self.current_function = child;
        parse(self)?;
        self.emit_instruction(Instruction::Return)?;
        self.current_function = parent;
        let constant = self.add_constant(IrConstant::Child(child))?;
        self.emit(IrOp::MakeClosure(constant))?;
        self.emit_instruction(Instruction::Call(0))?;
        self.anonymous_function_definition = None;
        Ok(())
    }

    /// Whether the expression ahead has something that sloppy code does otherwise: an
    /// assignment, an update, `delete` or a direct `eval`. One that suspends the function
    /// around cannot move into an arrow function, and stays where it is.
    fn strictness_can_show(&self, part: ClassExpression) -> bool {
        let mut lexer = self.lexer.clone();
        lexer.seek(self.current().span.start);
        let may_suspend = self.current_ir().execution_kind != BytecodeFunctionKind::Normal;
        let mut delimiters = self.delimiter_stack();
        // `class` and `function` in a heritage, whose braces are not the class body's.
        let mut bodies = 0usize;
        let mut goal = LexicalGoal::Div;
        let mut regexp_allowed = true;
        let mut shows = false;
        loop {
            let requested_goal = goal;
            goal = LexicalGoal::Div;
            let Ok(mut token) = self.probe_token(&mut lexer, requested_goal) else {
                return false;
            };
            if requested_goal == LexicalGoal::Div
                && regexp_allowed
                && matches!(
                    token.kind,
                    TokenKind::Punctuator(Punctuator::Divide | Punctuator::DivideAssign)
                )
            {
                lexer.seek(token.span.start);
                let Ok(regexp) = self.probe_token(&mut lexer, LexicalGoal::RegExp) else {
                    return false;
                };
                token = regexp;
            }
            if self.tells_strictness(&token) {
                shows = true;
            }
            match &token.kind {
                TokenKind::Keyword(Keyword::Await | Keyword::Yield) if may_suspend => return false,
                TokenKind::Keyword(Keyword::Class | Keyword::Function) if delimiters.is_empty() => {
                    bodies += 1;
                }
                TokenKind::Punctuator(Punctuator::LeftParen) => {
                    delimiters.push(ForHeadDelimiter::Parenthesis);
                }
                TokenKind::Punctuator(Punctuator::LeftBracket) => {
                    delimiters.push(ForHeadDelimiter::Bracket);
                }
                TokenKind::Punctuator(Punctuator::LeftBrace) => {
                    if part == ClassExpression::Heritage && delimiters.is_empty() {
                        if bodies == 0 {
                            return shows;
                        }
                        bodies -= 1;
                    }
                    delimiters.push(ForHeadDelimiter::Brace);
                }
                TokenKind::Punctuator(Punctuator::RightBrace)
                    if delimiters.last() == Some(&ForHeadDelimiter::Template) =>
                {
                    goal = LexicalGoal::TemplateContinuation;
                    regexp_allowed = true;
                    continue;
                }
                TokenKind::Punctuator(
                    Punctuator::RightParen | Punctuator::RightBracket | Punctuator::RightBrace,
                ) => {
                    if delimiters.pop().is_none() {
                        // The `]` of the computed key.
                        return shows;
                    }
                }
                TokenKind::Template(part) => match part.kind {
                    TemplatePartKind::Head => delimiters.push(ForHeadDelimiter::Template),
                    TemplatePartKind::Tail => {
                        delimiters.pop();
                    }
                    TemplatePartKind::Middle | TemplatePartKind::NoSubstitution => {}
                },
                TokenKind::Eof => return false,
                _ => {}
            }
            regexp_allowed = for_head_regexp_allowed_after(&token.kind);
        }
    }

    fn tells_strictness(&self, token: &Token<'source>) -> bool {
        match &token.kind {
            TokenKind::Keyword(Keyword::Delete) => true,
            TokenKind::Identifier(identifier) => self.identical_name(identifier, "eval"),
            TokenKind::Punctuator(punctuator) => matches!(
                punctuator,
                Punctuator::Equal
                    | Punctuator::Increment
                    | Punctuator::Decrement
                    | Punctuator::PlusAssign
                    | Punctuator::MinusAssign
                    | Punctuator::MultiplyAssign
                    | Punctuator::DivideAssign
                    | Punctuator::RemainderAssign
                    | Punctuator::ExponentAssign
                    | Punctuator::ShiftLeftAssign
                    | Punctuator::ShiftRightAssign
                    | Punctuator::UnsignedShiftRightAssign
                    | Punctuator::BitAndAssign
                    | Punctuator::BitOrAssign
                    | Punctuator::BitXorAssign
                    | Punctuator::LogicalAndAssign
                    | Punctuator::LogicalOrAssign
                    | Punctuator::NullishAssign
            ),
            _ => false,
        }
    }
}
