//! Recursive-descent evaluator. The grammar, from loosest to tightest binding:
//!
//! ```text
//! expression := term (('+' | '-') term)*
//! term       := implicit (('*' | '/') implicit)*
//! implicit   := factor (juxtaposed power)*
//! factor     := ('+' | '-') factor | power
//! power      := operand ('^' factor)?
//! operand    := primary '%'*
//! primary    := number | name | name '(' expression ')' | '(' expression ')'
//! ```
//!
//! Each binary level is left-associative. `^` is right-associative (`2^3^2` is `2^9`), and its
//! exponent is a `factor`, so `2^-1` is `0.5`. A unary sign binds looser than `^`, so `-2^2` is
//! `-4`. `%` is a postfix percent: it divides its operand by 100, so `50%` is `0.5` and `2^50%` is
//! `2^0.5`. Operands placed side by side multiply, and that product binds tighter than `*` and `/`,
//! so `2pi` is `2*pi` and `1/2pi` is `1/(2*pi)`. Two number literals never multiply: `2 3` is an
//! error, while `(2)3` is `6`. Evaluation happens during the parse: there is no syntax tree.

use crate::error::{CalcError, finite};
use crate::functions::{Function, constant};
use crate::lexer::{Kind, Token};

/// The deepest nesting of `factor` calls allowed. Each `(`, each unary sign and each `^` exponent
/// uses one level.
pub(crate) const MAX_DEPTH: usize = 64;

/// Parses and evaluates a token list in one pass.
pub(crate) fn evaluate_tokens(tokens: &[Token<'_>]) -> Result<f64, CalcError> {
    if tokens.is_empty() {
        return Err(CalcError::Empty);
    }
    let mut parser = Parser {
        tokens,
        next: 0,
        depth: 0,
    };
    let value = parser.expression()?;
    match tokens.get(parser.next) {
        None => Ok(value),
        Some(token) => Err(CalcError::UnexpectedToken {
            position: token.position,
        }),
    }
}

struct Parser<'t, 'a> {
    tokens: &'t [Token<'a>],
    /// Index of the next unread token.
    next: usize,
    /// Number of `factor` calls currently on the stack.
    depth: usize,
}

impl<'t, 'a> Parser<'t, 'a> {
    /// The next token, if it is a symbol.
    fn peek_symbol(&self) -> Option<char> {
        match self.tokens.get(self.next) {
            Some(Token {
                kind: Kind::Symbol(symbol),
                ..
            }) => Some(*symbol),
            _ => None,
        }
    }

    fn expression(&mut self) -> Result<f64, CalcError> {
        let mut value = self.term()?;
        while let Some(symbol @ ('+' | '-')) = self.peek_symbol() {
            self.next += 1;
            let right = self.term()?;
            value = finite(if symbol == '+' {
                value + right
            } else {
                value - right
            })?;
        }
        Ok(value)
    }

    fn term(&mut self) -> Result<f64, CalcError> {
        let mut value = self.implicit()?;
        while let Some(symbol @ ('*' | '/')) = self.peek_symbol() {
            self.next += 1;
            let right = self.implicit()?;
            value = match symbol {
                '*' => value * right,
                _ if right == 0.0 => return Err(CalcError::DivisionByZero),
                _ => value / right,
            };
            value = finite(value)?;
        }
        Ok(value)
    }

    /// Operands placed side by side multiply. The product binds tighter than `*` and `/`, so
    /// `1/2pi` is `1/(2*pi)`.
    fn implicit(&mut self) -> Result<f64, CalcError> {
        let mut value = self.factor()?;
        while self.starts_juxtaposed_operand() {
            let right = self.power()?;
            value = finite(value * right)?;
        }
        Ok(value)
    }

    /// Whether the next token continues a product without an operator. A `(` or a name always
    /// does. A number does only after a `)` or a name, so two number literals never multiply.
    fn starts_juxtaposed_operand(&self) -> bool {
        let follows_operand = self
            .next
            .checked_sub(1)
            .and_then(|index| self.tokens.get(index))
            .is_some_and(|token| matches!(token.kind, Kind::Symbol(')') | Kind::Name(_)));
        match self.tokens.get(self.next) {
            Some(Token {
                kind: Kind::Name(_) | Kind::Symbol('('),
                ..
            }) => true,
            Some(Token {
                kind: Kind::Number(_),
                ..
            }) => follows_operand,
            _ => false,
        }
    }

    /// A primary with any number of postfix `%`. Each one divides by 100, so `50%` is `0.5`.
    fn operand(&mut self) -> Result<f64, CalcError> {
        let mut value = self.primary()?;
        while self.peek_symbol() == Some('%') {
            self.next += 1;
            value /= 100.0;
        }
        Ok(value)
    }

    /// A unary sign or a power. Every nested `(`, sign and `^` exponent passes through here, so
    /// the depth limit bounds the recursion.
    fn factor(&mut self) -> Result<f64, CalcError> {
        if self.depth >= MAX_DEPTH {
            return Err(CalcError::TooDeep { max: MAX_DEPTH });
        }
        self.depth += 1;
        let result = match self.peek_symbol() {
            Some('-') => {
                self.next += 1;
                self.factor().map(|value| -value)
            }
            Some('+') => {
                self.next += 1;
                self.factor()
            }
            _ => self.power(),
        };
        self.depth -= 1;
        result
    }

    fn power(&mut self) -> Result<f64, CalcError> {
        let base = self.operand()?;
        if self.peek_symbol() != Some('^') {
            return Ok(base);
        }
        self.next += 1;
        let exponent = self.factor()?;
        if base == 0.0 && exponent < 0.0 {
            return Err(CalcError::DivisionByZero);
        }
        finite(base.powf(exponent))
    }

    fn primary(&mut self) -> Result<f64, CalcError> {
        let token = *self.tokens.get(self.next).ok_or(CalcError::UnexpectedEnd)?;
        self.next += 1;
        match token.kind {
            Kind::Number(value) => finite(value),
            Kind::Name(name) => self.name(name, token.position),
            Kind::Symbol('(') => {
                let value = self.expression()?;
                self.expect_close(token.position)?;
                Ok(value)
            }
            Kind::Symbol(_) => Err(CalcError::UnexpectedToken {
                position: token.position,
            }),
        }
    }

    /// A function call when `(` follows a function name, otherwise a constant. A `(` after a
    /// constant is left to the juxtaposition rule, so `pi(2)` is `2*pi`. Names are case-insensitive.
    fn name(&mut self, name: &str, position: usize) -> Result<f64, CalcError> {
        let lower = name.to_ascii_lowercase();
        if let (
            Some(Token {
                kind: Kind::Symbol('('),
                position: open,
            }),
            Some(function),
        ) = (
            self.tokens.get(self.next).copied(),
            Function::from_name(&lower),
        ) {
            self.next += 1;
            let argument = self.expression()?;
            self.expect_close(open)?;
            return function.apply(argument);
        }
        constant(&lower).ok_or_else(|| CalcError::UnknownName {
            position,
            name: name.to_owned(),
        })
    }

    /// Consumes the `)` that closes the `(` at `open`.
    fn expect_close(&mut self, open: usize) -> Result<(), CalcError> {
        match self.tokens.get(self.next) {
            Some(Token {
                kind: Kind::Symbol(')'),
                ..
            }) => {
                self.next += 1;
                Ok(())
            }
            Some(token) => Err(CalcError::UnexpectedToken {
                position: token.position,
            }),
            None => Err(CalcError::UnclosedParenthesis { position: open }),
        }
    }
}
