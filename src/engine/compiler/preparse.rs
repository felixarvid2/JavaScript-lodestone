//! A fast check of function bodies, for lazy compilation.
//!
//! [`walk`] reads one function, from its parameters on, without building
//! anything. It answers where the function ends and which names it takes
//! from outside; the parser then emits a stub, and the function is compiled
//! when it is first called ([`lazy`](super::lazy)).
//!
//! The check is one-sided. A function it accepts is one the parser accepts,
//! and the names it lists include every name the function takes from outside
//! (they may include more). Anything unusual, valid or not, makes it give up:
//! the parser then reads the function and reports what there is to report.
//! So it has no diagnostics, and a construct it does not know costs speed
//! only.
//!
//! The answers for the functions inside are kept in the [`Bodies`]
//! table, so no function is walked once per level of nesting.

use std::sync::Arc;

use oxide_core::FxHashMap;

use crate::engine::compiler::lexer::{
    Keyword, LexContext, Lexer, LexicalGoal, NumberKind, Position, Punctuator, TemplatePartKind,
    Token, TokenKind,
};

/// What the walk of one function found.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Body {
    /// Where the closing brace starts.
    pub(super) end: Position,
    /// The names the parameters and the body take from outside, each as its
    /// place in the source, once.
    pub(super) free: Box<[(u32, u32)]>,
    /// Whether it reads `this` of outside (an arrow function).
    pub(super) this: bool,
    pub(super) strict: bool,
    /// The function's `length`.
    pub(super) length: u16,
}

/// The answers by the place where the function's parameters start: `None`
/// for a function to compile at once.
pub(super) type Bodies = FxHashMap<u32, Option<Arc<Body>>>;

/// The walk gave up.
struct GiveUp;

type Walk<T = ()> = Result<T, GiveUp>;

/// Nesting after which the walk gives up, far below the parser's own limit.
const MAX_DEPTH: u32 = 250;

/// What an expression was, as far as what may follow depends on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// An identifier, also in parentheses.
    Name,
    /// `arguments`, also in parentheses.
    Arguments,
    /// A property access, also in parentheses.
    Member,
    /// An array or object literal that reads as an assignment pattern too.
    Pattern,
    /// A plain assignment, which can be a pattern's element.
    Assignment,
    /// An arrow function: the assignment expression ends with it.
    Arrow,
    /// A unary expression, which `**` does not take on its left.
    Unary,
    Other,
}

/// Where a declared name goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Declare {
    Var,
    Lexical,
}

/// The function being walked.
#[derive(Clone, Copy, Default)]
struct Function {
    arrow: bool,
    generator: bool,
    asynchronous: bool,
    super_property: bool,
    super_call: bool,
    /// A parameter list or a field initializer is being read, where `yield`
    /// and `await` end the walk.
    guarded: bool,
    uses_this: bool,
    /// It uses `super`, or `new.target` from an arrow function.
    eager: bool,
    /// Its `length`.
    length: u16,
    loops: u32,
    switches: u32,
    /// The blocks open in it.
    blocks: u32,
    /// Where its labels start.
    labels: usize,
}

/// Where the parts of a scope start in the lists.
#[derive(Clone, Copy)]
struct Scope {
    names: usize,
    vars: usize,
    lexicals: usize,
}

/// How a function's parameters are written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Function,
    Method,
    Getter,
    Setter,
    /// A class's constructor, and whether the class has a heritage.
    Constructor(bool),
}

/// What a property is called.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key<'s> {
    /// A plain identifier, which can stand for a value too.
    Name(&'s str),
    /// A keyword or a string.
    Text(&'s str),
    Other,
}

impl Key<'_> {
    fn is(self, text: &str) -> bool {
        matches!(self, Key::Name(name) | Key::Text(name) if name == text)
    }
}

/// A point to go back to.
struct Saved<'s> {
    token: Token<'s>,
    previous_end: usize,
    scope: Scope,
    function: Function,
    covers: u32,
    depth: u32,
}

/// The lists of a walk, kept for the next one.
#[derive(Debug, Default)]
pub(super) struct Lists {
    /// Per name's number, its first place.
    places: Vec<(u32, u32)>,
    /// Per number, the last search that marked it.
    marks: Vec<u32>,
    /// The names used in the open scopes and not declared in an inner one,
    /// the `var` names and parameters of the open functions and the lexical
    /// names of the open scopes. An inner scope's part is on top.
    names: Vec<u32>,
    vars: Vec<u32>,
    lexicals: Vec<u32>,
    /// Where the parameters of the open functions start.
    open: Vec<u32>,
}

struct Preparser<'s, 't> {
    lexer: Lexer<'s>,
    token: Token<'s>,
    /// The end of the last token taken.
    previous_end: usize,
    bodies: &'t mut Bodies,
    lists: Lists,
    /// Each name's number.
    numbers: FxHashMap<&'s str, u32>,
    mark: u32,
    /// Open labels, each with whether it labels a loop.
    labels: Vec<(u32, bool)>,
    /// The first of the labels of the statement being read.
    attached: usize,
    function: Function,
    /// `{a = 1}` seen so far and not taken as an assignment pattern.
    covers: u32,
    /// Where the assignment expression being read starts: an arrow function
    /// can only start there.
    start: usize,
    /// Whether that expression may hold `in`.
    in_allowed: bool,
    depth: u32,
    /// The bytes read twice, for parameters that looked like an expression.
    repeated: usize,
}

/// Binary operators, without `in`.
const fn is_binary(punctuator: Punctuator) -> bool {
    use Punctuator::*;
    matches!(
        punctuator,
        Less | LessEqual
            | Greater
            | GreaterEqual
            | EqualEqual
            | StrictEqual
            | NotEqual
            | StrictNotEqual
            | Plus
            | Minus
            | Multiply
            | Divide
            | Remainder
            | Exponent
            | ShiftLeft
            | ShiftRight
            | UnsignedShiftRight
            | BitAnd
            | BitOr
            | BitXor
            | LogicalAnd
            | LogicalOr
            | NullishCoalesce
    )
}

const fn is_compound_assignment(punctuator: Punctuator) -> bool {
    use Punctuator::*;
    matches!(
        punctuator,
        PlusAssign
            | MinusAssign
            | MultiplyAssign
            | DivideAssign
            | RemainderAssign
            | ExponentAssign
            | ShiftLeftAssign
            | ShiftRightAssign
            | UnsignedShiftRightAssign
            | BitAndAssign
            | BitOrAssign
            | BitXorAssign
            | LogicalAndAssign
            | LogicalOrAssign
            | NullishAssign
    )
}

/// How a function starts.
#[derive(Clone, Copy)]
pub(super) enum Head<'s> {
    /// Its parameters are next. The name is the one a function expression
    /// has for itself.
    Function {
        shape: Shape,
        asynchronous: bool,
        generator: bool,
        own: Option<(&'s str, usize)>,
    },
    /// The parameters of an arrow function are next.
    Arrow { asynchronous: bool },
}

/// Walks the function whose parameters start at `start`, read in the context
/// around it, unless `bodies` has it, and returns the answer.
pub(super) fn walk<'s>(
    lexer: &Lexer<'s>,
    bodies: &mut Bodies,
    lists: &mut Lists,
    start: Position,
    context: LexContext,
    head: Head<'s>,
) -> Option<Arc<Body>> {
    let at = u32::try_from(start.byte_offset).ok()?;
    if let Some(known) = bodies.get(&at) {
        return known.clone();
    }
    let mut lexer = lexer.clone();
    lexer.seek(start);
    lexer.set_context(context);
    let token = lexer.next_token().ok()?;
    let mut walk = Preparser {
        lexer,
        token,
        previous_end: start.byte_offset,
        bodies,
        lists: std::mem::take(lists),
        numbers: FxHashMap::with_capacity_and_hasher(EXPECTED_NAMES, Default::default()),
        mark: 0,
        labels: Vec::new(),
        attached: 0,
        function: Function::default(),
        covers: 0,
        start: usize::MAX,
        in_allowed: true,
        depth: 0,
        repeated: 0,
    };
    let answered = walk.outermost(head).is_ok();
    let Preparser {
        lists: mut used, ..
    } = walk;
    if !answered {
        // What holds the construct that ended the walk holds it still when
        // the parser gets there.
        for &at in &used.open {
            bodies.insert(at, None);
        }
        bodies.insert(at, None);
    }
    used.clear();
    *lists = used;
    bodies.get(&at).cloned().flatten()
}

impl Lists {
    fn clear(&mut self) {
        self.places.clear();
        self.marks.clear();
        self.names.clear();
        self.vars.clear();
        self.lexicals.clear();
        self.open.clear();
    }
}

/// Room for the names of most functions from the start.
const EXPECTED_NAMES: usize = 14;

impl<'s> Preparser<'s, '_> {
    fn outermost(&mut self, head: Head<'s>) -> Walk {
        match head {
            Head::Function {
                shape,
                asynchronous,
                generator,
                own,
            } => {
                let own = own
                    .map(|(own, start)| self.number(own, start))
                    .transpose()?;
                self.function_tail(shape, asynchronous, generator, own)
            }
            Head::Arrow { asynchronous } => {
                let at = self.at();
                let name = if self.is(Punctuator::LeftParen) {
                    None
                } else {
                    let name = self.declared_identifier()?;
                    self.advance()?;
                    Some(name)
                };
                self.arrow(at, asynchronous, name, true).map(drop)
            }
        }
    }

    // ---- tokens ----

    fn advance(&mut self) -> Walk {
        self.previous_end = self.token.span.end.byte_offset;
        self.lexer
            .next_token_into(LexicalGoal::Div, &mut self.token)
            .map_err(|_| GiveUp)
    }

    fn at(&self) -> usize {
        self.token.span.start.byte_offset
    }

    fn place(&self) -> Walk<u32> {
        u32::try_from(self.at()).map_err(|_| GiveUp)
    }

    fn is(&self, punctuator: Punctuator) -> bool {
        matches!(self.token.kind, TokenKind::Punctuator(found) if found == punctuator)
    }

    fn is_keyword(&self, keyword: Keyword) -> bool {
        matches!(self.token.kind, TokenKind::Keyword(found) if found == keyword)
    }

    /// Whether the token is the plain identifier `text`.
    fn is_word(&self, text: &str) -> bool {
        matches!(self.token.kind, TokenKind::Identifier(name) if name.raw == text)
    }

    fn take(&mut self, punctuator: Punctuator) -> Walk<bool> {
        if self.is(punctuator) {
            self.advance()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn expect(&mut self, punctuator: Punctuator) -> Walk {
        if self.take(punctuator)? {
            Ok(())
        } else {
            Err(GiveUp)
        }
    }

    fn expect_keyword(&mut self, keyword: Keyword) -> Walk {
        if self.is_keyword(keyword) {
            self.advance()
        } else {
            Err(GiveUp)
        }
    }

    /// The token after the current one.
    fn peek(&self) -> Walk<Token<'s>> {
        self.lexer.clone().next_token().map_err(|_| GiveUp)
    }

    /// Changes the context, for the current token too.
    fn set_context(&mut self, context: LexContext) -> Walk {
        if self.lexer.context() == context {
            return Ok(());
        }
        self.lexer.set_context(context);
        // Only a word that is a keyword in one of the contexts can change.
        let word = match self.token.kind {
            TokenKind::Keyword(_) => true,
            TokenKind::Identifier(name) => name.keyword_hint.is_some(),
            _ => false,
        };
        if word {
            let line = self.token.line_terminator_before;
            self.lexer.seek(self.token.span.start);
            self.lexer
                .next_token_into(LexicalGoal::Div, &mut self.token)
                .map_err(|_| GiveUp)?;
            self.token.line_terminator_before = line;
        }
        Ok(())
    }

    fn strict(&self) -> bool {
        self.lexer.context().strict
    }

    fn semicolon(&mut self) -> Walk {
        if self.take(Punctuator::Semicolon)?
            || self.is(Punctuator::RightBrace)
            || self.token.line_terminator_before
        {
            return Ok(());
        }
        Err(GiveUp)
    }

    fn save(&self) -> Saved<'s> {
        Saved {
            token: self.token,
            previous_end: self.previous_end,
            scope: self.open_scope(),
            function: self.function,
            covers: self.covers,
            depth: self.depth,
        }
    }

    fn restore(&mut self, saved: Saved<'s>) -> Walk {
        self.token = saved.token;
        self.repeated += self.previous_end.saturating_sub(saved.previous_end);
        self.lexer.seek(saved.token.span.end);
        self.previous_end = saved.previous_end;
        self.lists.names.truncate(saved.scope.names);
        self.lists.vars.truncate(saved.scope.vars);
        self.lists.lexicals.truncate(saved.scope.lexicals);
        self.function = saved.function;
        self.covers = saved.covers;
        self.depth = saved.depth;
        // Nested ones repeat what is in them again and again.
        if self.repeated > 2 * self.lexer.source().len() + 10_000 {
            return Err(GiveUp);
        }
        Ok(())
    }

    fn nested<T>(&mut self, walk: impl FnOnce(&mut Self) -> Walk<T>) -> Walk<T> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(GiveUp);
        }
        let result = walk(self)?;
        self.depth -= 1;
        Ok(result)
    }

    // ---- names ----

    fn number(&mut self, text: &'s str, start: usize) -> Walk<u32> {
        if let Some(&number) = self.numbers.get(text) {
            return Ok(number);
        }
        let number = self.lists.places.len() as u32;
        self.numbers.insert(text, number);
        self.lists.places.push((
            u32::try_from(start).map_err(|_| GiveUp)?,
            u32::try_from(text.len()).map_err(|_| GiveUp)?,
        ));
        self.lists.marks.push(0);
        Ok(number)
    }

    /// The number of the identifier the token is. A word that is reserved
    /// in some context, one with an escape, and `eval` end the walk.
    fn identifier(&mut self) -> Walk<u32> {
        let TokenKind::Identifier(name) = self.token.kind else {
            return Err(GiveUp);
        };
        if name.has_escape || name.keyword_hint.is_some() || name.raw == "eval" {
            return Err(GiveUp);
        }
        self.number(name.raw, self.at())
    }

    fn text(&self, number: u32) -> &'s str {
        let (start, len) = self.lists.places[number as usize];
        &self.lexer.source()[start as usize..(start + len) as usize]
    }

    /// The identifier the token is, to declare: `arguments` may not be in
    /// strict code, and means something of its own in the rest.
    fn declared_identifier(&mut self) -> Walk<u32> {
        let name = self.identifier()?;
        if self.text(name) == "arguments" {
            return Err(GiveUp);
        }
        Ok(name)
    }

    fn declare(&mut self, name: u32, declare: Declare) {
        match declare {
            Declare::Var => self.lists.vars.push(name),
            Declare::Lexical => self.lists.lexicals.push(name),
        }
    }

    fn open_scope(&self) -> Scope {
        Scope {
            names: self.lists.names.len(),
            vars: self.lists.vars.len(),
            lexicals: self.lists.lexicals.len(),
        }
    }

    /// Marks `list[from..]`; whether no name is there twice.
    fn mark_all(marks: &mut [u32], mark: u32, list: &[u32]) -> bool {
        list.iter()
            .all(|&name| std::mem::replace(&mut marks[name as usize], mark) != mark)
    }

    /// Removes the marked names from `names[from..]`.
    fn remove_marked(&mut self, from: usize) {
        let mut kept = from;
        for at in from..self.lists.names.len() {
            let name = self.lists.names[at];
            if self.lists.marks[name as usize] != self.mark {
                self.lists.names[kept] = name;
                kept += 1;
            }
        }
        self.lists.names.truncate(kept);
    }

    /// Closes a scope: its lexical names are declared once, and none of them
    /// is a `var` of the scope or what it holds.
    fn close_scope(&mut self, scope: Scope) -> Walk {
        if self.lists.lexicals.len() == scope.lexicals {
            return Ok(());
        }
        self.mark += 1;
        let once = Self::mark_all(
            &mut self.lists.marks,
            self.mark,
            &self.lists.lexicals[scope.lexicals..],
        );
        let hides = self.lists.vars[scope.vars..]
            .iter()
            .any(|&name| self.lists.marks[name as usize] == self.mark);
        if !once || hides {
            return Err(GiveUp);
        }
        self.lists.lexicals.truncate(scope.lexicals);
        self.remove_marked(scope.names);
        Ok(())
    }

    /// Closes a function whose lists start at `scope`, at its closing brace.
    /// The names its body uses start at `names`, after those of its
    /// parameter list, which sees no `var` of the body. `own` is the name a
    /// function expression has for itself, `at` where its parameters start.
    fn close_function(
        &mut self,
        scope: Scope,
        names: usize,
        own: Option<u32>,
        at: u32,
        has_body: bool,
    ) -> Walk {
        self.close_scope(Scope { names, ..scope })?;
        self.mark += 1;
        Self::mark_all(
            &mut self.lists.marks,
            self.mark,
            &self.lists.vars[scope.vars..],
        );
        self.lists.vars.truncate(scope.vars);
        self.remove_marked(names);
        // Each name once.
        self.mark += 1;
        let mark = self.mark;
        if let Some(own) = own {
            self.lists.marks[own as usize] = mark;
        }
        let mut kept = scope.names;
        for index in scope.names..self.lists.names.len() {
            let name = self.lists.names[index];
            if std::mem::replace(&mut self.lists.marks[name as usize], mark) == mark
                || (!self.function.arrow && self.text(name) == "arguments")
            {
                continue;
            }
            self.lists.names[kept] = name;
            kept += 1;
        }
        self.lists.names.truncate(kept);
        let end = self.token.span.start;
        let lazy = has_body && !self.function.eager;
        let body = lazy.then(|| {
            Arc::new(Body {
                end,
                free: self.lists.names[scope.names..]
                    .iter()
                    .map(|&name| self.lists.places[name as usize])
                    .collect(),
                this: self.function.arrow && self.function.uses_this,
                strict: self.strict(),
                length: self.function.length,
            })
        });
        self.bodies.insert(at, body);
        self.lists.open.pop();
        Ok(())
    }

    // ---- statements ----

    fn statements_to_brace(&mut self) -> Walk {
        while !self.is(Punctuator::RightBrace) {
            self.nested(Self::statement_or_declaration)?;
        }
        Ok(())
    }

    /// `… }` as a scope.
    fn block(&mut self) -> Walk {
        let scope = self.open_scope();
        self.function.blocks += 1;
        self.statements_to_brace()?;
        self.function.blocks -= 1;
        self.close_scope(scope)?;
        self.advance()
    }

    fn statement_or_declaration(&mut self) -> Walk {
        match self.token.kind {
            TokenKind::Keyword(Keyword::Function) => {
                self.advance()?;
                return self.function_declaration(false);
            }
            TokenKind::Keyword(Keyword::Class) => {
                self.advance()?;
                let name = self.declared_identifier()?;
                self.declare(name, Declare::Lexical);
                self.advance()?;
                return self.class_tail();
            }
            TokenKind::Keyword(Keyword::Const) => {
                self.advance()?;
                self.declarations(Declare::Lexical, true)?;
                return self.semicolon();
            }
            TokenKind::Identifier(name) if name.raw == "async" => {
                if self.async_function_ahead()? {
                    self.advance()?;
                    self.advance()?;
                    return self.function_declaration(true);
                }
            }
            _ if self.is_let() => {
                // `let` before anything but a binding is a name.
                self.advance()?;
                self.declarations(Declare::Lexical, false)?;
                return self.semicolon();
            }
            // `using` declarations, and what looks like one.
            TokenKind::Identifier(name) if name.raw == "using" => return Err(GiveUp),
            _ => {}
        }
        self.statement()
    }

    fn is_let(&self) -> bool {
        self.is_keyword(Keyword::Let) || self.is_word("let")
    }

    /// Whether `function` follows `async` on its line.
    fn async_function_ahead(&self) -> Walk<bool> {
        let next = self.peek()?;
        Ok(next.kind == TokenKind::Keyword(Keyword::Function) && !next.line_terminator_before)
    }

    /// After `function`.
    fn function_declaration(&mut self, asynchronous: bool) -> Walk {
        let generator = self.take(Punctuator::Multiply)?;
        let name = self.declared_identifier()?;
        // A function of a function's own scope is a `var`. One in a block is
        // lexical there, and in sloppy code a `var` outside too: the uses
        // outside stay in the list of free names.
        self.declare(
            name,
            if self.function.blocks == 0 {
                Declare::Var
            } else {
                Declare::Lexical
            },
        );
        self.advance()?;
        self.function_tail(Shape::Function, asynchronous, generator, None)
    }

    /// After `var`, `let` or `const`.
    fn declarations(&mut self, declare: Declare, constant: bool) -> Walk {
        loop {
            let pattern = self.binding(declare)?;
            if self.take(Punctuator::Equal)? {
                self.value(true)?;
            } else if pattern || constant {
                return Err(GiveUp);
            }
            if !self.take(Punctuator::Comma)? {
                return Ok(());
            }
        }
    }

    /// A binding identifier or pattern; whether it was a pattern.
    fn binding(&mut self, declare: Declare) -> Walk<bool> {
        if self.take(Punctuator::LeftBracket)? {
            self.nested(|walk| {
                while !walk.is(Punctuator::RightBracket) {
                    if walk.take(Punctuator::Comma)? {
                        continue;
                    }
                    if walk.take(Punctuator::Ellipsis)? {
                        walk.binding(declare)?;
                        break;
                    }
                    walk.binding_element(declare)?;
                    if !walk.is(Punctuator::RightBracket) {
                        walk.expect(Punctuator::Comma)?;
                    }
                }
                walk.expect(Punctuator::RightBracket)
            })?;
            return Ok(true);
        }
        if self.take(Punctuator::LeftBrace)? {
            self.nested(|walk| {
                while !walk.is(Punctuator::RightBrace) {
                    if walk.take(Punctuator::Ellipsis)? {
                        let name = walk.declared_identifier()?;
                        walk.declare(name, declare);
                        walk.advance()?;
                        break;
                    }
                    let start = walk.at();
                    let key = walk.property_key()?;
                    if walk.take(Punctuator::Colon)? {
                        walk.binding_element(declare)?;
                    } else {
                        let Key::Name(text) = key else {
                            return Err(GiveUp);
                        };
                        if matches!(text, "eval" | "arguments") {
                            return Err(GiveUp);
                        }
                        let name = walk.number(text, start)?;
                        walk.declare(name, declare);
                        if walk.take(Punctuator::Equal)? {
                            walk.value(true)?;
                        }
                    }
                    if !walk.is(Punctuator::RightBrace) {
                        walk.expect(Punctuator::Comma)?;
                    }
                }
                walk.expect(Punctuator::RightBrace)
            })?;
            return Ok(true);
        }
        let name = self.declared_identifier()?;
        self.declare(name, declare);
        self.advance()?;
        Ok(false)
    }

    fn binding_element(&mut self, declare: Declare) -> Walk {
        self.binding(declare)?;
        if self.take(Punctuator::Equal)? {
            self.value(true)?;
        }
        Ok(())
    }

    /// A statement that is no declaration.
    fn statement(&mut self) -> Walk {
        self.attached = self.labels.len();
        self.labelled_statement()
    }

    fn labelled_statement(&mut self) -> Walk {
        let keyword = match self.token.kind {
            TokenKind::Punctuator(Punctuator::LeftBrace) => {
                self.advance()?;
                return self.nested(Self::block);
            }
            TokenKind::Punctuator(Punctuator::Semicolon) => return self.advance(),
            TokenKind::Keyword(keyword) => keyword,
            TokenKind::Identifier(name) => {
                if name.raw == "async" && self.async_function_ahead()? {
                    return Err(GiveUp);
                }
                return self.expression_statement();
            }
            _ => return self.expression_statement(),
        };
        match keyword {
            Keyword::Var => {
                self.advance()?;
                self.declarations(Declare::Var, false)?;
                self.semicolon()
            }
            Keyword::If => loop {
                self.advance()?;
                self.condition()?;
                self.nested(Self::statement)?;
                if !self.is_keyword(Keyword::Else) {
                    return Ok(());
                }
                self.advance()?;
                if !self.is_keyword(Keyword::If) {
                    return self.nested(Self::statement);
                }
            },
            Keyword::For => {
                self.attach_loop();
                self.advance()?;
                self.for_statement()
            }
            Keyword::While => {
                self.attach_loop();
                self.advance()?;
                self.condition()?;
                self.loop_body()
            }
            Keyword::Do => {
                self.attach_loop();
                self.advance()?;
                self.loop_body()?;
                self.expect_keyword(Keyword::While)?;
                self.condition()?;
                self.take(Punctuator::Semicolon)?;
                Ok(())
            }
            Keyword::Return => {
                self.advance()?;
                if !self.is(Punctuator::Semicolon)
                    && !self.is(Punctuator::RightBrace)
                    && !self.token.line_terminator_before
                {
                    self.expression(true)?;
                }
                self.semicolon()
            }
            Keyword::Break | Keyword::Continue => {
                self.advance()?;
                self.jump(keyword == Keyword::Continue)
            }
            Keyword::Throw => {
                self.advance()?;
                if self.token.line_terminator_before {
                    return Err(GiveUp);
                }
                self.expression(true)?;
                self.semicolon()
            }
            Keyword::Try => {
                self.advance()?;
                self.try_statement()
            }
            Keyword::Switch => {
                self.advance()?;
                self.switch_statement()
            }
            Keyword::Debugger => {
                self.advance()?;
                self.semicolon()
            }
            Keyword::This
            | Keyword::Null
            | Keyword::True
            | Keyword::False
            | Keyword::Delete
            | Keyword::Void
            | Keyword::Typeof
            | Keyword::New
            | Keyword::Super
            | Keyword::Import
            | Keyword::Yield
            | Keyword::Await => self.expression_statement(),
            _ => Err(GiveUp),
        }
    }

    /// Marks the labels of the loop about to be read as a loop's.
    fn attach_loop(&mut self) {
        for label in &mut self.labels[self.attached..] {
            label.1 = true;
        }
    }

    fn loop_body(&mut self) -> Walk {
        self.function.loops += 1;
        self.nested(Self::statement)?;
        self.function.loops -= 1;
        Ok(())
    }

    /// `( … )`.
    fn condition(&mut self) -> Walk {
        self.expect(Punctuator::LeftParen)?;
        self.expression(true)?;
        self.expect(Punctuator::RightParen)
    }

    fn expression_statement(&mut self) -> Walk {
        let end = self.token.span.end.byte_offset;
        let names = self.lists.names.len();
        let kind = self.expression(true)?;
        if kind == Kind::Name && self.previous_end == end && self.is(Punctuator::Colon) {
            let label = self.lists.names[names];
            self.lists.names.truncate(names);
            if self.labels[self.function.labels..]
                .iter()
                .any(|&(open, _)| open == label)
            {
                return Err(GiveUp);
            }
            let attached = self.attached;
            self.labels.push((label, false));
            self.advance()?;
            self.nested(Self::labelled_statement)?;
            self.labels.pop();
            self.attached = attached;
            return Ok(());
        }
        self.semicolon()
    }

    /// After `break` or `continue`.
    fn jump(&mut self, continues: bool) -> Walk {
        if matches!(self.token.kind, TokenKind::Identifier(_)) && !self.token.line_terminator_before
        {
            let label = self.identifier()?;
            let known = self.labels[self.function.labels..]
                .iter()
                .any(|&(open, is_loop)| open == label && (is_loop || !continues));
            if !known {
                return Err(GiveUp);
            }
            self.advance()?;
        } else if self.function.loops == 0 && (continues || self.function.switches == 0) {
            return Err(GiveUp);
        }
        self.semicolon()
    }

    /// After `try`.
    fn try_statement(&mut self) -> Walk {
        self.expect(Punctuator::LeftBrace)?;
        self.nested(Self::block)?;
        let mut handled = false;
        if self.is_keyword(Keyword::Catch) {
            handled = true;
            self.advance()?;
            // The parameter and the block in one scope: what they may both
            // declare ends the walk.
            let scope = self.open_scope();
            self.function.blocks += 1;
            if self.take(Punctuator::LeftParen)? {
                self.binding(Declare::Lexical)?;
                self.expect(Punctuator::RightParen)?;
            }
            self.expect(Punctuator::LeftBrace)?;
            self.nested(Self::statements_to_brace)?;
            self.function.blocks -= 1;
            self.close_scope(scope)?;
            self.advance()?;
        }
        if self.is_keyword(Keyword::Finally) {
            self.advance()?;
            self.expect(Punctuator::LeftBrace)?;
            return self.nested(Self::block);
        }
        if handled { Ok(()) } else { Err(GiveUp) }
    }

    /// After `switch`.
    fn switch_statement(&mut self) -> Walk {
        self.condition()?;
        self.expect(Punctuator::LeftBrace)?;
        let scope = self.open_scope();
        self.function.switches += 1;
        self.function.blocks += 1;
        let mut has_default = false;
        while !self.is(Punctuator::RightBrace) {
            if self.is_keyword(Keyword::Default) {
                if has_default {
                    return Err(GiveUp);
                }
                has_default = true;
                self.advance()?;
            } else {
                self.expect_keyword(Keyword::Case)?;
                self.expression(true)?;
            }
            self.expect(Punctuator::Colon)?;
            while !self.is(Punctuator::RightBrace)
                && !self.is_keyword(Keyword::Case)
                && !self.is_keyword(Keyword::Default)
            {
                self.nested(Self::statement_or_declaration)?;
            }
        }
        self.function.switches -= 1;
        self.function.blocks -= 1;
        self.close_scope(scope)?;
        self.advance()
    }

    /// After `for`.
    fn for_statement(&mut self) -> Walk {
        let awaits = self.is_keyword(Keyword::Await);
        if awaits {
            if !self.function.asynchronous {
                return Err(GiveUp);
            }
            self.advance()?;
        }
        self.expect(Punctuator::LeftParen)?;
        let scope = self.open_scope();
        self.function.blocks += 1;
        // Whether the head may be one of `in` and `of`.
        let mut single = true;
        if self.is(Punctuator::Semicolon) {
            single = false;
        } else if self.is_keyword(Keyword::Var) || self.is_keyword(Keyword::Const) || self.is_let()
        {
            let constant = self.is_keyword(Keyword::Const);
            let declare = if self.is_keyword(Keyword::Var) {
                Declare::Var
            } else {
                Declare::Lexical
            };
            self.advance()?;
            let pattern = self.binding(declare)?;
            if !self.is_keyword(Keyword::In) && !self.is_word("of") {
                single = false;
                if self.take(Punctuator::Equal)? {
                    self.value(false)?;
                } else if pattern || constant {
                    return Err(GiveUp);
                }
                while self.take(Punctuator::Comma)? {
                    let pattern = self.binding(declare)?;
                    if self.take(Punctuator::Equal)? {
                        self.value(false)?;
                    } else if pattern || constant {
                        return Err(GiveUp);
                    }
                }
            }
        } else {
            // `async` before `of` is not what it seems.
            if self.is_word("async") || self.is_word("using") {
                return Err(GiveUp);
            }
            let covers = self.covers;
            let kind = self.assignment(false)?;
            if self.is_keyword(Keyword::In) || self.is_word("of") {
                match kind {
                    Kind::Name | Kind::Member => {}
                    Kind::Pattern => self.covers = covers,
                    _ => return Err(GiveUp),
                }
            } else {
                single = false;
                if self.covers != covers {
                    return Err(GiveUp);
                }
                while self.take(Punctuator::Comma)? {
                    self.value(false)?;
                }
            }
            if self.covers != covers {
                return Err(GiveUp);
            }
        }
        if single {
            let of = !self.is_keyword(Keyword::In);
            if awaits && !of {
                return Err(GiveUp);
            }
            self.advance()?;
            if of {
                self.value(true)?;
            } else {
                self.expression(true)?;
            }
        } else {
            if awaits {
                return Err(GiveUp);
            }
            self.expect(Punctuator::Semicolon)?;
            if !self.is(Punctuator::Semicolon) {
                self.expression(true)?;
            }
            self.expect(Punctuator::Semicolon)?;
            if !self.is(Punctuator::RightParen) {
                self.expression(true)?;
            }
        }
        self.expect(Punctuator::RightParen)?;
        self.loop_body()?;
        self.function.blocks -= 1;
        self.close_scope(scope)
    }

    // ---- functions and classes ----

    /// From the parameter list to after the body.
    fn function_tail(
        &mut self,
        shape: Shape,
        asynchronous: bool,
        generator: bool,
        own: Option<u32>,
    ) -> Walk {
        let outer = self.function;
        let context = self.lexer.context();
        let scope = self.open_scope();
        let at = self.place()?;
        self.lists.open.push(at);
        self.function = Function {
            generator,
            asynchronous,
            super_property: shape != Shape::Function,
            super_call: shape == Shape::Constructor(true),
            guarded: true,
            labels: self.labels.len(),
            ..Function::default()
        };
        self.set_context(LexContext {
            generator,
            async_function: asynchronous,
            ..context
        })?;
        let (count, simple, rest) = self.parameters()?;
        match shape {
            Shape::Getter if count != 0 => return Err(GiveUp),
            Shape::Setter if count != 1 || rest => return Err(GiveUp),
            _ => {}
        }
        self.function_body(scope, simple, own, context, at)?;
        self.function = outer;
        Ok(())
    }

    /// `( … )` as parameters: how many, whether all are plain names, and
    /// whether the last is a rest parameter.
    fn parameters(&mut self) -> Walk<(usize, bool, bool)> {
        self.expect(Punctuator::LeftParen)?;
        let (mut count, mut simple, mut rest) = (0, true, false);
        let mut counts = true;
        while !self.is(Punctuator::RightParen) {
            count += 1;
            rest = self.take(Punctuator::Ellipsis)?;
            simple &= !self.binding(Declare::Var)? && !rest;
            if rest {
                break;
            }
            if self.take(Punctuator::Equal)? {
                simple = false;
                counts = false;
                self.value(true)?;
            }
            self.function.length += u16::from(counts);
            if !self.is(Punctuator::RightParen) {
                self.expect(Punctuator::Comma)?;
            }
        }
        self.expect(Punctuator::RightParen)?;
        Ok((count, simple, rest))
    }

    /// Ends the parameter list of the function whose lists start at `scope`
    /// and returns where the names its body uses start.
    fn close_parameters(&mut self, scope: Scope) -> Walk<usize> {
        self.mark += 1;
        if !Self::mark_all(
            &mut self.lists.marks,
            self.mark,
            &self.lists.vars[scope.vars..],
        ) {
            return Err(GiveUp);
        }
        self.remove_marked(scope.names);
        self.function.guarded = false;
        Ok(self.lists.names.len())
    }

    /// `{ … }` as a function's body, in the function's context; `context` is
    /// the one around it.
    fn function_body(
        &mut self,
        scope: Scope,
        simple: bool,
        own: Option<u32>,
        context: LexContext,
        at: u32,
    ) -> Walk {
        let names = self.close_parameters(scope)?;
        self.expect(Punctuator::LeftBrace)?;
        if matches!(self.token.kind, TokenKind::String(_)) && self.has_use_strict()? {
            if !simple {
                return Err(GiveUp);
            }
            self.set_context(LexContext {
                strict: true,
                ..self.lexer.context()
            })?;
        }
        self.nested(Self::statements_to_brace)?;
        self.close_function(scope, names, own, at, true)?;
        self.lexer.set_context(context);
        if self.lists.open.is_empty() {
            return Ok(());
        }
        self.advance()
    }

    /// Whether the body starting at the current string has a "use strict"
    /// directive.
    fn has_use_strict(&self) -> Walk<bool> {
        let mut lexer = self.lexer.clone();
        let mut token = self.token;
        loop {
            let TokenKind::String(string) = token.kind else {
                return Ok(false);
            };
            let next = lexer.next_token().map_err(|_| GiveUp)?;
            let ended = next.kind == TokenKind::Punctuator(Punctuator::Semicolon)
                || next.kind == TokenKind::Punctuator(Punctuator::RightBrace);
            if !string.has_escape && &string.raw[1..string.raw.len() - 1] == "use strict" {
                // Whether it is one can depend on the next line.
                return if ended { Ok(true) } else { Err(GiveUp) };
            }
            if !ended {
                return Ok(false);
            }
            token = lexer.next_token().map_err(|_| GiveUp)?;
        }
    }

    /// An arrow function from its parameters, which start at `at`: `( … )`,
    /// or the one `name` before the current `=>`.
    fn arrow(
        &mut self,
        at: usize,
        asynchronous: bool,
        name: Option<u32>,
        in_allowed: bool,
    ) -> Walk<Kind> {
        // An error the parser reports.
        if asynchronous && name.is_some_and(|name| self.text(name) == "await") {
            return Err(GiveUp);
        }
        let at = u32::try_from(at).map_err(|_| GiveUp)?;
        self.lists.open.push(at);
        let outer = self.function;
        let context = self.lexer.context();
        let scope = self.open_scope();
        self.function = Function {
            arrow: true,
            asynchronous,
            super_property: outer.super_property,
            super_call: outer.super_call,
            guarded: true,
            labels: self.labels.len(),
            ..Function::default()
        };
        let simple = match name {
            Some(name) => {
                self.lists.vars.push(name);
                self.function.length = 1;
                true
            }
            None => self.parameters()?.1,
        };
        if !self.is(Punctuator::Arrow) || self.token.line_terminator_before {
            return Err(GiveUp);
        }
        self.advance()?;
        self.set_context(LexContext {
            generator: false,
            async_function: asynchronous,
            ..context
        })?;
        if self.is(Punctuator::LeftBrace) {
            self.function_body(scope, simple, None, context, at)?;
        } else {
            let names = self.close_parameters(scope)?;
            self.value(in_allowed)?;
            self.close_function(scope, names, None, at, false)?;
            self.set_context(context)?;
        }
        let inner = self.function;
        self.function = Function {
            uses_this: outer.uses_this | inner.uses_this,
            eager: outer.eager | inner.eager,
            ..outer
        };
        Ok(Kind::Arrow)
    }

    /// A class from after its name.
    fn class_tail(&mut self) -> Walk {
        let context = self.lexer.context();
        self.set_context(LexContext {
            strict: true,
            ..context
        })?;
        let derived = self.is_keyword(Keyword::Extends);
        if derived {
            self.advance()?;
            let start = std::mem::replace(&mut self.start, usize::MAX);
            let covers = self.covers;
            self.nested(Self::left_hand_side)?;
            self.start = start;
            if self.covers != covers {
                return Err(GiveUp);
            }
        }
        self.expect(Punctuator::LeftBrace)?;
        let mut has_constructor = false;
        while !self.is(Punctuator::RightBrace) {
            if self.take(Punctuator::Semicolon)? {
                continue;
            }
            self.nested(|walk| walk.class_element(derived, &mut has_constructor))?;
        }
        self.lexer.set_context(context);
        self.advance()
    }

    /// Whether what follows the current word makes it a property's name.
    fn is_name_here(&self) -> Walk<bool> {
        Ok(matches!(
            self.peek()?.kind,
            TokenKind::Punctuator(
                Punctuator::LeftParen
                    | Punctuator::Equal
                    | Punctuator::Semicolon
                    | Punctuator::RightBrace
                    | Punctuator::Comma
                    | Punctuator::Colon
            )
        ))
    }

    fn class_element(&mut self, derived: bool, has_constructor: &mut bool) -> Walk {
        let mut is_static = false;
        if self.is_keyword(Keyword::Static) && !self.is_name_here()? {
            is_static = true;
            self.advance()?;
            if self.is(Punctuator::LeftBrace) {
                return Err(GiveUp);
            }
        }
        let (shape, asynchronous, generator) = self.method_prefix()?;
        let key = self.property_key()?;
        if self.is(Punctuator::LeftParen) {
            let mut shape = shape;
            if key.is("constructor") && !is_static {
                if *has_constructor || shape != Shape::Method || asynchronous || generator {
                    return Err(GiveUp);
                }
                *has_constructor = true;
                shape = Shape::Constructor(derived);
            } else if key.is("prototype") && is_static {
                return Err(GiveUp);
            }
            return self.function_tail(shape, asynchronous, generator, None);
        }
        if shape != Shape::Method
            || asynchronous
            || generator
            || key.is("constructor")
            || key.is("prototype")
        {
            return Err(GiveUp);
        }
        if self.take(Punctuator::Equal)? {
            let outer = self.function;
            let names = self.lists.names.len();
            self.function = Function {
                super_property: true,
                guarded: true,
                labels: self.labels.len(),
                ..Function::default()
            };
            self.value(true)?;
            self.function = outer;
            if self.lists.names[names..]
                .iter()
                .any(|&name| self.text(name) == "arguments")
            {
                return Err(GiveUp);
            }
        }
        self.semicolon()
    }

    /// `get`, `set`, `async` and `*` before a method's name.
    fn method_prefix(&mut self) -> Walk<(Shape, bool, bool)> {
        if self.take(Punctuator::Multiply)? {
            return Ok((Shape::Method, false, true));
        }
        let shape = match self.token.kind {
            TokenKind::Identifier(name) => match name.raw {
                "get" => Some(Shape::Getter),
                "set" => Some(Shape::Setter),
                "async" => None,
                _ => return Ok((Shape::Method, false, false)),
            },
            _ => return Ok((Shape::Method, false, false)),
        };
        if self.is_name_here()? {
            return Ok((Shape::Method, false, false));
        }
        self.advance()?;
        if self.token.line_terminator_before {
            return Err(GiveUp);
        }
        match shape {
            Some(shape) => Ok((shape, false, false)),
            None => Ok((Shape::Method, true, self.take(Punctuator::Multiply)?)),
        }
    }

    fn property_key(&mut self) -> Walk<Key<'s>> {
        let key = match self.token.kind {
            TokenKind::Identifier(name) if name.has_escape => return Err(GiveUp),
            TokenKind::Identifier(name) if name.keyword_hint.is_some() => Key::Text(name.raw),
            TokenKind::Identifier(name) => Key::Name(name.raw),
            TokenKind::Keyword(keyword) => Key::Text(keyword.as_str()),
            TokenKind::String(string) => {
                if string.has_escape {
                    return Err(GiveUp);
                }
                Key::Text(&string.raw[1..string.raw.len() - 1])
            }
            TokenKind::Number(number) => {
                if matches!(
                    number.kind,
                    NumberKind::LegacyOctal | NumberKind::LegacyDecimal
                ) {
                    return Err(GiveUp);
                }
                Key::Other
            }
            TokenKind::Punctuator(Punctuator::LeftBracket) => {
                self.advance()?;
                self.value(true)?;
                self.expect(Punctuator::RightBracket)?;
                return Ok(Key::Other);
            }
            _ => return Err(GiveUp),
        };
        self.advance()?;
        Ok(key)
    }

    // ---- expressions ----

    fn expression(&mut self, in_allowed: bool) -> Walk<Kind> {
        let mut kind = self.value(in_allowed)?;
        while self.take(Punctuator::Comma)? {
            self.value(in_allowed)?;
            kind = Kind::Other;
        }
        Ok(kind)
    }

    /// An assignment expression whose value is used.
    fn value(&mut self, in_allowed: bool) -> Walk<Kind> {
        let covers = self.covers;
        let kind = self.assignment(in_allowed)?;
        if self.covers != covers {
            return Err(GiveUp);
        }
        Ok(kind)
    }

    /// An assignment expression that may turn out to be a pattern.
    fn assignment(&mut self, in_allowed: bool) -> Walk<Kind> {
        self.nested(|walk| walk.assignment_inner(in_allowed))
    }

    fn assignment_inner(&mut self, in_allowed: bool) -> Walk<Kind> {
        if self.is_keyword(Keyword::Yield) {
            return self.yield_expression(in_allowed);
        }
        self.start = self.at();
        self.in_allowed = in_allowed;
        if matches!(self.token.kind, TokenKind::Identifier(_)) && self.arrow_follows() {
            let at = self.at();
            let name = self.declared_identifier()?;
            self.advance()?;
            return self.arrow(at, false, Some(name), in_allowed);
        }
        let covers = self.covers;
        let kind = self.binary(in_allowed)?;
        let TokenKind::Punctuator(punctuator) = self.token.kind else {
            return Ok(kind);
        };
        match punctuator {
            _ if kind == Kind::Arrow => Ok(kind),
            Punctuator::Question => {
                self.advance()?;
                self.value(true)?;
                self.expect(Punctuator::Colon)?;
                self.value(in_allowed)?;
                Ok(Kind::Other)
            }
            Punctuator::Equal => {
                match kind {
                    Kind::Name | Kind::Member => {}
                    Kind::Pattern => self.covers = covers,
                    _ => return Err(GiveUp),
                }
                self.advance()?;
                self.value(in_allowed)?;
                Ok(Kind::Assignment)
            }
            _ if is_compound_assignment(punctuator) => {
                if !matches!(kind, Kind::Name | Kind::Member) {
                    return Err(GiveUp);
                }
                self.advance()?;
                self.value(in_allowed)?;
                Ok(Kind::Other)
            }
            _ => Ok(kind),
        }
    }

    /// Whether `=>` follows the current identifier, with at most spaces
    /// between.
    fn arrow_follows(&self) -> bool {
        self.lexer.source()[self.token.span.end.byte_offset..]
            .trim_start_matches(' ')
            .starts_with("=>")
    }

    fn yield_expression(&mut self, in_allowed: bool) -> Walk<Kind> {
        if !self.function.generator || self.function.guarded {
            return Err(GiveUp);
        }
        self.advance()?;
        if self.token.line_terminator_before {
            return Ok(Kind::Other);
        }
        match self.token.kind {
            TokenKind::Punctuator(
                Punctuator::RightParen
                | Punctuator::RightBracket
                | Punctuator::RightBrace
                | Punctuator::Comma
                | Punctuator::Semicolon
                | Punctuator::Colon,
            ) => return Ok(Kind::Other),
            TokenKind::Keyword(Keyword::In) | TokenKind::Eof => return Err(GiveUp),
            _ => {}
        }
        self.take(Punctuator::Multiply)?;
        self.value(in_allowed)?;
        Ok(Kind::Other)
    }

    fn binary(&mut self, in_allowed: bool) -> Walk<Kind> {
        let mut kind = self.unary()?;
        if kind == Kind::Arrow {
            return Ok(kind);
        }
        let mut chained = false;
        let (mut coalesces, mut decides) = (false, false);
        loop {
            match self.token.kind {
                TokenKind::Punctuator(punctuator) if is_binary(punctuator) => match punctuator {
                    Punctuator::Exponent if kind == Kind::Unary => return Err(GiveUp),
                    Punctuator::NullishCoalesce => coalesces = true,
                    Punctuator::LogicalAnd | Punctuator::LogicalOr => decides = true,
                    _ => {}
                },
                TokenKind::Keyword(Keyword::Instanceof) => {}
                TokenKind::Keyword(Keyword::In) if in_allowed => {}
                _ => break,
            }
            chained = true;
            self.advance()?;
            kind = self.unary()?;
        }
        if coalesces && decides {
            return Err(GiveUp);
        }
        Ok(if chained { Kind::Other } else { kind })
    }

    fn unary(&mut self) -> Walk<Kind> {
        let deletes = match self.token.kind {
            TokenKind::Punctuator(
                Punctuator::Plus | Punctuator::Minus | Punctuator::Not | Punctuator::BitNot,
            )
            | TokenKind::Keyword(Keyword::Void | Keyword::Typeof) => false,
            TokenKind::Keyword(Keyword::Delete) => true,
            TokenKind::Punctuator(Punctuator::Increment | Punctuator::Decrement) => {
                self.advance()?;
                return match self.nested(|walk| walk.unary())? {
                    Kind::Name | Kind::Member => Ok(Kind::Other),
                    _ => Err(GiveUp),
                };
            }
            TokenKind::Keyword(Keyword::Await) => {
                if !self.function.asynchronous || self.function.guarded {
                    return Err(GiveUp);
                }
                false
            }
            _ => {
                let kind = self.left_hand_side()?;
                if self.token.line_terminator_before
                    || !(self.is(Punctuator::Increment) || self.is(Punctuator::Decrement))
                {
                    return Ok(kind);
                }
                if !matches!(kind, Kind::Name | Kind::Member) {
                    return Err(GiveUp);
                }
                self.advance()?;
                return Ok(Kind::Other);
            }
        };
        self.advance()?;
        let kind = self.nested(|walk| walk.unary())?;
        if deletes && self.strict() && matches!(kind, Kind::Name | Kind::Arguments) {
            return Err(GiveUp);
        }
        Ok(Kind::Unary)
    }

    /// `( … )` as arguments.
    fn arguments(&mut self) -> Walk {
        self.expect(Punctuator::LeftParen)?;
        while !self.is(Punctuator::RightParen) {
            self.take(Punctuator::Ellipsis)?;
            self.value(true)?;
            if !self.is(Punctuator::RightParen) {
                self.expect(Punctuator::Comma)?;
            }
        }
        self.advance()
    }

    /// The name after a dot.
    fn member_name(&mut self) -> Walk {
        match self.token.kind {
            TokenKind::Identifier(name) if !name.has_escape => self.advance(),
            TokenKind::Keyword(_) => self.advance(),
            _ => Err(GiveUp),
        }
    }

    fn left_hand_side(&mut self) -> Walk<Kind> {
        let covers = self.covers;
        let mut kind = self.primary()?;
        if kind == Kind::Arrow {
            return Ok(kind);
        }
        let mut optional = false;
        loop {
            let TokenKind::Punctuator(punctuator) = self.token.kind else {
                if let TokenKind::Template(_) = self.token.kind {
                    if optional || self.covers != covers {
                        return Err(GiveUp);
                    }
                    self.template(true)?;
                    kind = Kind::Other;
                    continue;
                }
                return Ok(kind);
            };
            match punctuator {
                Punctuator::Dot => {
                    self.advance()?;
                    self.member_name()?;
                    kind = Kind::Member;
                }
                Punctuator::LeftBracket => {
                    self.advance()?;
                    self.expression(true)?;
                    self.expect(Punctuator::RightBracket)?;
                    kind = Kind::Member;
                }
                Punctuator::LeftParen => {
                    self.arguments()?;
                    kind = Kind::Other;
                }
                Punctuator::OptionalChain => {
                    optional = true;
                    self.advance()?;
                    if self.take(Punctuator::LeftBracket)? {
                        self.expression(true)?;
                        self.expect(Punctuator::RightBracket)?;
                    } else if self.is(Punctuator::LeftParen) {
                        self.arguments()?;
                    } else {
                        self.member_name()?;
                    }
                }
                _ => return Ok(kind),
            }
            // `{a = 1}` that turned out to be a value.
            if self.covers != covers {
                return Err(GiveUp);
            }
            if optional {
                kind = Kind::Other;
            }
        }
    }

    /// A template literal, the token being its first part.
    fn template(&mut self, tagged: bool) -> Walk {
        loop {
            let TokenKind::Template(part) = self.token.kind else {
                return Err(GiveUp);
            };
            if part.invalid_escape && !tagged {
                return Err(GiveUp);
            }
            match part.kind {
                TemplatePartKind::NoSubstitution | TemplatePartKind::Tail => {
                    return self.advance();
                }
                TemplatePartKind::Head | TemplatePartKind::Middle => {
                    self.advance()?;
                    self.expression(true)?;
                    if !self.is(Punctuator::RightBrace) {
                        return Err(GiveUp);
                    }
                    self.lexer
                        .next_token_into(LexicalGoal::TemplateContinuation, &mut self.token)
                        .map_err(|_| GiveUp)?;
                }
            }
        }
    }

    fn primary(&mut self) -> Walk<Kind> {
        match self.token.kind {
            TokenKind::Identifier(name) => {
                if name.raw == "async" {
                    return self.async_word();
                }
                let name = self.identifier()?;
                self.lists.names.push(name);
                let kind = if self.text(name) == "arguments" {
                    Kind::Arguments
                } else {
                    Kind::Name
                };
                self.advance()?;
                return Ok(kind);
            }
            TokenKind::Number(number) => {
                if matches!(
                    number.kind,
                    NumberKind::LegacyOctal | NumberKind::LegacyDecimal
                ) {
                    return Err(GiveUp);
                }
                self.advance()?;
            }
            TokenKind::String(string) => {
                if string.has_legacy_octal_escape {
                    return Err(GiveUp);
                }
                self.advance()?;
            }
            TokenKind::Template(_) => self.template(false)?,
            TokenKind::Punctuator(punctuator) => match punctuator {
                Punctuator::LeftParen => return self.parenthesized(),
                Punctuator::LeftBracket => return self.nested(Self::array_literal),
                Punctuator::LeftBrace => return self.nested(Self::object_literal),
                Punctuator::Divide | Punctuator::DivideAssign => self.regexp()?,
                _ => return Err(GiveUp),
            },
            TokenKind::Keyword(keyword) => match keyword {
                Keyword::Null | Keyword::True | Keyword::False => self.advance()?,
                Keyword::This => {
                    self.function.uses_this = true;
                    self.advance()?;
                }
                Keyword::Function => {
                    self.advance()?;
                    self.function_expression(false)?;
                }
                Keyword::Class => {
                    self.advance()?;
                    if matches!(self.token.kind, TokenKind::Identifier(_)) {
                        self.declared_identifier()?;
                        self.advance()?;
                    }
                    self.class_tail()?;
                }
                Keyword::New => return self.nested(Self::new_expression),
                Keyword::Super => {
                    self.function.eager = true;
                    self.advance()?;
                    let allowed = if self.is(Punctuator::LeftParen) {
                        self.function.super_call
                    } else {
                        self.function.super_property
                            && (self.is(Punctuator::Dot) || self.is(Punctuator::LeftBracket))
                    };
                    if !allowed {
                        return Err(GiveUp);
                    }
                }
                Keyword::Import => {
                    self.advance()?;
                    self.expect(Punctuator::LeftParen)?;
                    self.value(true)?;
                    if self.take(Punctuator::Comma)? && !self.is(Punctuator::RightParen) {
                        self.value(true)?;
                        self.take(Punctuator::Comma)?;
                    }
                    self.expect(Punctuator::RightParen)?;
                }
                _ => return Err(GiveUp),
            },
            _ => return Err(GiveUp),
        }
        Ok(Kind::Other)
    }

    /// After `function`.
    fn function_expression(&mut self, asynchronous: bool) -> Walk {
        let generator = self.take(Punctuator::Multiply)?;
        let own = if self.is(Punctuator::LeftParen) {
            None
        } else {
            let name = self.declared_identifier()?;
            self.advance()?;
            Some(name)
        };
        self.nested(|walk| walk.function_tail(Shape::Function, asynchronous, generator, own))
    }

    /// `async` where an expression starts: a function, or a name.
    fn async_word(&mut self) -> Walk<Kind> {
        let at_start = self.start == self.at();
        let in_allowed = self.in_allowed;
        let next = self.peek()?;
        if !next.line_terminator_before {
            match next.kind {
                TokenKind::Keyword(Keyword::Function) => {
                    self.advance()?;
                    self.advance()?;
                    self.function_expression(true)?;
                    return Ok(Kind::Other);
                }
                TokenKind::Identifier(_) if at_start => {
                    self.advance()?;
                    let at = self.at();
                    let name = self.declared_identifier()?;
                    self.advance()?;
                    return self.arrow(at, true, Some(name), in_allowed);
                }
                TokenKind::Punctuator(Punctuator::LeftParen) if at_start => {
                    let saved = self.save();
                    let word = self.identifier()?;
                    self.lists.names.push(word);
                    self.advance()?;
                    if self.arguments_or_parameters()? {
                        return Ok(Kind::Other);
                    }
                    self.restore(saved)?;
                    self.advance()?;
                    return self.arrow(self.at(), true, None, in_allowed);
                }
                TokenKind::Punctuator(Punctuator::Arrow) => return Err(GiveUp),
                _ => {}
            }
        }
        let word = self.identifier()?;
        self.lists.names.push(word);
        self.advance()?;
        Ok(Kind::Name)
    }

    /// `( … )` after `async`: whether they are arguments, not the parameters
    /// of an arrow function.
    fn arguments_or_parameters(&mut self) -> Walk<bool> {
        let covers = self.covers;
        self.expect(Punctuator::LeftParen)?;
        while !self.is(Punctuator::RightParen) {
            self.take(Punctuator::Ellipsis)?;
            self.assignment(true)?;
            if !self.is(Punctuator::RightParen) {
                self.expect(Punctuator::Comma)?;
            }
        }
        self.advance()?;
        if self.is(Punctuator::Arrow) {
            return Ok(false);
        }
        if self.covers == covers {
            Ok(true)
        } else {
            Err(GiveUp)
        }
    }

    /// `( … )` where an expression starts: a value, or the parameters of an
    /// arrow function, which are read again as such.
    fn parenthesized(&mut self) -> Walk<Kind> {
        let at_start = self.start == self.at();
        let in_allowed = self.in_allowed;
        let saved = self.save();
        self.advance()?;
        let mut kind = Kind::Other;
        let mut arrow = self.is(Punctuator::RightParen) || self.is(Punctuator::Ellipsis);
        if !arrow {
            kind = self.assignment(true)?;
            while self.take(Punctuator::Comma)? {
                kind = Kind::Other;
                if self.is(Punctuator::RightParen) || self.is(Punctuator::Ellipsis) {
                    arrow = true;
                    break;
                }
                self.assignment(true)?;
            }
        }
        if !arrow {
            self.expect(Punctuator::RightParen)?;
            arrow = self.is(Punctuator::Arrow);
        }
        if arrow {
            if !at_start {
                return Err(GiveUp);
            }
            self.restore(saved)?;
            return self.arrow(self.at(), false, None, in_allowed);
        }
        if self.covers != saved.covers {
            return Err(GiveUp);
        }
        Ok(match kind {
            Kind::Name | Kind::Arguments | Kind::Member => kind,
            _ => Kind::Other,
        })
    }

    fn array_literal(&mut self) -> Walk<Kind> {
        self.advance()?;
        let mut pattern = true;
        while !self.is(Punctuator::RightBracket) {
            if self.take(Punctuator::Comma)? {
                continue;
            }
            let spread = self.take(Punctuator::Ellipsis)?;
            let kind = self.assignment(true)?;
            pattern &= match kind {
                Kind::Name | Kind::Member | Kind::Pattern => true,
                Kind::Assignment => !spread,
                _ => false,
            };
            if !self.is(Punctuator::RightBracket) {
                pattern &= !spread;
                self.expect(Punctuator::Comma)?;
            }
        }
        self.advance()?;
        Ok(if pattern { Kind::Pattern } else { Kind::Other })
    }

    fn object_literal(&mut self) -> Walk<Kind> {
        self.advance()?;
        let mut pattern = true;
        let mut has_prototype = false;
        while !self.is(Punctuator::RightBrace) {
            if self.take(Punctuator::Ellipsis)? {
                let kind = self.assignment(true)?;
                pattern &= matches!(kind, Kind::Name | Kind::Member);
                if !self.is(Punctuator::RightBrace) {
                    pattern = false;
                    self.expect(Punctuator::Comma)?;
                }
                continue;
            }
            let (shape, asynchronous, generator) = self.method_prefix()?;
            let start = self.at();
            let key = self.property_key()?;
            if self.is(Punctuator::LeftParen) {
                pattern = false;
                self.function_tail(shape, asynchronous, generator, None)?;
            } else if shape != Shape::Method || asynchronous || generator {
                return Err(GiveUp);
            } else if self.take(Punctuator::Colon)? {
                if key.is("__proto__") && std::mem::replace(&mut has_prototype, true) {
                    return Err(GiveUp);
                }
                let kind = self.assignment(true)?;
                pattern &= matches!(
                    kind,
                    Kind::Name | Kind::Member | Kind::Pattern | Kind::Assignment
                );
            } else {
                let Key::Name(text) = key else {
                    return Err(GiveUp);
                };
                if text == "eval" {
                    return Err(GiveUp);
                }
                pattern &= text != "arguments";
                let name = self.number(text, start)?;
                self.lists.names.push(name);
                if self.take(Punctuator::Equal)? {
                    self.value(true)?;
                    self.covers += 1;
                }
            }
            if !self.is(Punctuator::RightBrace) {
                self.expect(Punctuator::Comma)?;
            }
        }
        self.advance()?;
        Ok(if pattern { Kind::Pattern } else { Kind::Other })
    }

    /// From `new`.
    fn new_expression(&mut self) -> Walk<Kind> {
        self.advance()?;
        if self.take(Punctuator::Dot)? {
            if !self.is_word("target") {
                return Err(GiveUp);
            }
            self.function.eager |= self.function.arrow;
            self.advance()?;
            return Ok(Kind::Other);
        }
        let start = std::mem::replace(&mut self.start, usize::MAX);
        let covers = self.covers;
        if self.is_keyword(Keyword::New) {
            self.nested(Self::new_expression)?;
        } else if self.is_keyword(Keyword::Import) {
            return Err(GiveUp);
        } else {
            self.primary()?;
        }
        loop {
            if self.take(Punctuator::Dot)? {
                self.member_name()?;
            } else if self.take(Punctuator::LeftBracket)? {
                self.expression(true)?;
                self.expect(Punctuator::RightBracket)?;
            } else if matches!(self.token.kind, TokenKind::Template(_)) {
                self.template(true)?;
            } else if self.is(Punctuator::OptionalChain) {
                return Err(GiveUp);
            } else {
                break;
            }
        }
        if self.is(Punctuator::LeftParen) {
            self.arguments()?;
        }
        if self.covers != covers {
            return Err(GiveUp);
        }
        self.start = start;
        Ok(Kind::Other)
    }

    fn regexp(&mut self) -> Walk {
        self.lexer.seek(self.token.span.start);
        self.lexer
            .next_token_into(LexicalGoal::RegExp, &mut self.token)
            .map_err(|_| GiveUp)?;
        let TokenKind::RegExp(literal) = self.token.kind else {
            return Err(GiveUp);
        };
        let start = self.at() + 1;
        let pattern = self
            .lexer
            .source_range_to_js_string(start..start + literal.pattern.len())
            .ok()
            .flatten()
            .ok_or(GiveUp)?;
        super::compile_regexp(
            &pattern.utf16_units().collect::<Vec<_>>(),
            &literal.flags.encode_utf16().collect::<Vec<_>>(),
        )
        .map_err(|_| GiveUp)?;
        self.advance()
    }
}
